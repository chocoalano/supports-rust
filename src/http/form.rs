//! Form `multipart/form-data` transkripsi, dengan jawaban validasi seperti FastAPI.

use std::path::Path;

use axum::Json;
use axum::extract::multipart::{Field, Multipart, MultipartError};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;

use crate::error::ApiError;

/// Batas satu field teks dan seluruh field teks (Starlette).
const MAX_FIELD: usize = 1 << 20;
const MAX_ALL_FIELDS: usize = 2 << 20;
const MAX_PARTS: usize = 1000;

pub struct Upload {
    pub filename: String,
    pub content_type: Option<String>,
    /// Terhapus saat dijatuhkan.
    pub path: TempPath,
    pub size: u64,
    pub too_large: bool,
}

#[derive(Default)]
pub struct Form {
    pub audio: Option<Upload>,
    audio_text: Option<String>,
    texts: Map<String, Value>,
    /// File yang dikirim dengan nama bukan `audio`: nama -> nama file.
    files: Map<String, Value>,
    order: Vec<String>,
}

pub struct Fields {
    pub audio: Upload,
    pub language: String,
    pub include_segments: bool,
}

pub enum Rejection {
    Error(ApiError),
    /// `{"detail": ...}` apa adanya.
    Detail(StatusCode, Value),
}

impl From<ApiError> for Rejection {
    fn from(e: ApiError) -> Self {
        Rejection::Error(e)
    }
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        match self {
            Rejection::Error(e) => e.into_response(),
            Rejection::Detail(status, detail) => {
                (status, Json(json!({ "detail": detail }))).into_response()
            }
        }
    }
}

pub fn upload_too_large() -> ApiError {
    ApiError::new(
        413,
        "payload_too_large",
        "The upload is larger than this service accepts.",
    )
    .with("limit", "upload")
}

fn unreadable(e: MultipartError) -> Rejection {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        upload_too_large().into()
    } else {
        ApiError::new(
            422,
            "invalid_request",
            "The multipart body could not be read.",
        )
        .into()
    }
}

fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(255).collect()
}

async fn text_of(mut field: Field<'_>, total: &mut usize) -> Result<String, Rejection> {
    let refused = |message: &str| Rejection::Detail(StatusCode::BAD_REQUEST, message.into());
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(unreadable)? {
        bytes.extend_from_slice(&chunk);
        *total += chunk.len();
        if bytes.len() > MAX_FIELD {
            return Err(refused("Part exceeded maximum size of 1024KB."));
        }
        if *total > MAX_ALL_FIELDS {
            return Err(refused("Form fields are too large."));
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Audio dialirkan ke file sementara, tidak pernah ditahan di memori.
async fn save(
    mut field: Field<'_>,
    filename: String,
    temp_dir: &Path,
    limit: u64,
) -> Result<Upload, Rejection> {
    let broken = |e: std::io::Error| {
        tracing::error!(error = %e, "temporary file failed");
        Rejection::from(ApiError::internal())
    };
    let content_type = field.content_type().map(str::to_string);
    let (file, path) = tempfile::Builder::new()
        .prefix("esas-stt-")
        .tempfile_in(temp_dir)
        .map_err(broken)?
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let (mut size, mut too_large) = (0u64, false);
    while let Some(chunk) = field.chunk().await.map_err(unreadable)? {
        size += chunk.len() as u64;
        too_large |= size > limit;
        if !too_large {
            file.write_all(&chunk).await.map_err(broken)?;
        }
    }
    file.flush().await.map_err(broken)?;
    // Ditutup sebelum dibaca lagi oleh dekoder.
    drop(file.into_std().await);
    Ok(Upload {
        filename,
        content_type,
        path,
        size,
        too_large,
    })
}

impl Form {
    pub async fn read(
        mut multipart: Multipart,
        temp_dir: &Path,
        limit: u64,
    ) -> Result<Form, Rejection> {
        let mut form = Form::default();
        let (mut parts, mut text_bytes) = (0, 0);
        while let Some(field) = multipart.next_field().await.map_err(unreadable)? {
            parts += 1;
            if parts > MAX_PARTS {
                return Err(Rejection::Detail(
                    StatusCode::BAD_REQUEST,
                    "Too many fields. Maximum number of fields is 1000.".into(),
                ));
            }
            let name = field.name().unwrap_or_default().to_string();
            if !form.order.contains(&name) && form.order.len() < 64 {
                form.order.push(name.clone());
            }
            let filename = field.file_name().map(clean_name);
            match (name.as_str(), filename) {
                // Hanya `audio` terakhir yang dipakai; yang sebelumnya terhapus.
                ("audio", Some(filename)) => {
                    form.audio = Some(save(field, filename, temp_dir, limit).await?);
                }
                ("audio", None) => form.audio_text = Some(text_of(field, &mut text_bytes).await?),
                (_, Some(filename)) => {
                    if form.files.len() < 64 {
                        form.files.insert(name, json!({ "filename": filename }));
                    }
                }
                (_, None) => {
                    let value = text_of(field, &mut text_bytes).await?;
                    form.texts.insert(name, value.into());
                }
            }
        }
        Ok(form)
    }

    /// Audio, field teks, dan apakah ada berkas lain; untuk form percakapan.
    pub fn into_input(self) -> (Option<Upload>, Map<String, Value>, bool) {
        let extra = !self.files.is_empty() || self.audio_text.is_some();
        (self.audio, self.texts, extra)
    }

    /// Kesalahan dikumpulkan berurutan: audio, language, include_segments, lalu field asing.
    pub fn validate(mut self) -> Result<Fields, Rejection> {
        let mut errors = Vec::new();
        let error = |kind: &str, name: &str, msg: &str, input: Value| json!({"type": kind, "loc": ["body", name], "msg": msg, "input": input});
        if let Some(text) = self.audio_text.take() {
            let mut e = error(
                "value_error",
                "audio",
                "Value error, Expected UploadFile, received: <class 'str'>",
                text.into(),
            );
            e["ctx"] = json!({"error": {}});
            errors.push(e);
        } else if self.audio.is_none() {
            let mut sent = Map::new();
            sent.insert("include_segments".into(), false.into());
            sent.extend(self.texts.clone());
            errors.push(error("missing", "audio", "Field required", sent.into()));
        }
        if let Some(file) = self.files.get("language") {
            errors.push(error(
                "string_type",
                "language",
                "Input should be a valid string",
                file.clone(),
            ));
        }
        let mut include_segments = false;
        if let Some(file) = self.files.get("include_segments") {
            errors.push(error(
                "bool_type",
                "include_segments",
                "Input should be a valid boolean",
                file.clone(),
            ));
        } else if let Some(raw) = self.texts.get("include_segments").and_then(Value::as_str) {
            match raw.to_lowercase().as_str() {
                "1" | "on" | "t" | "true" | "y" | "yes" => include_segments = true,
                "0" | "off" | "f" | "false" | "n" | "no" => {}
                _ => errors.push(error(
                    "bool_parsing",
                    "include_segments",
                    "Input should be a valid boolean, unable to interpret input",
                    raw.into(),
                )),
            }
        }
        for name in &self.order {
            if matches!(name.as_str(), "audio" | "language" | "include_segments") {
                continue;
            }
            let input = self
                .texts
                .get(name)
                .or_else(|| self.files.get(name))
                .cloned()
                .unwrap_or(Value::Null);
            errors.push(error(
                "extra_forbidden",
                name,
                "Extra inputs are not permitted",
                input,
            ));
        }
        match self.audio {
            Some(audio) if errors.is_empty() => Ok(Fields {
                audio,
                language: self
                    .texts
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_lowercase(),
                include_segments,
            }),
            _ => Err(Rejection::Detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                errors.into(),
            )),
        }
    }
}
