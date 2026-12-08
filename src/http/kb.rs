//! Basis pengetahuan: `POST /kb/ingest`, `GET /kb/list`, `DELETE /kb/{id}`.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::chat::{Chatbot, invalid};
use super::log::{Caller, Meta};
use super::transcribe::drain;
use super::{AppState, no_store, now};
use crate::error::ApiError;
use crate::rag::store::{Category, Document};

/// Satu dokumen.
const MAX_DOCUMENT: usize = 1 << 20;
const MAX_FILES: usize = 100;
/// Seluruh isi permintaan, termasuk bingkai multipart.
pub const MAX_REQUEST: usize = 20 << 20;
const MAX_NAME_CHARS: usize = 200;

struct Incoming {
    title: String,
    source: String,
    text: String,
    category: Category,
}

#[derive(Serialize)]
struct Summary {
    id: String,
    title: String,
    source: String,
    category: Category,
    words: usize,
    chunks: usize,
    created_at: u64,
}

impl From<&Document> for Summary {
    fn from(d: &Document) -> Self {
        Summary {
            id: d.id.clone(),
            title: d.title.clone(),
            source: d.source.clone(),
            category: d.category,
            words: d.words,
            chunks: d.chunks.len(),
            created_at: d.created_at,
        }
    }
}

fn too_large(message: &str) -> ApiError {
    ApiError::new(413, "payload_too_large", message)
}

fn short(name: &str) -> bool {
    (1..=MAX_NAME_CHARS).contains(&name.chars().count()) && !name.chars().any(char::is_control)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Article {
    title: String,
    text: String,
    source: Option<String>,
    #[serde(default)]
    category: Category,
}

fn from_json(body: &[u8]) -> Result<Incoming, ApiError> {
    let article: Article = serde_json::from_slice(body)
        .map_err(|_| invalid("The body must be JSON: {title, text, source?, category?}."))?;
    let title = article.title.trim().to_string();
    let source = article
        .source
        .map_or_else(|| title.clone(), |s| s.trim().to_string());
    if !short(&title) || !short(&source) {
        return Err(invalid(
            "`title` and `source` must hold 1 to 200 characters.",
        ));
    }
    if article.text.len() > MAX_DOCUMENT {
        return Err(too_large("A document may hold at most 1 MB of text."));
    }
    if article.text.trim().is_empty() {
        return Err(invalid("`text` is empty."));
    }
    Ok(Incoming {
        title,
        source,
        text: article.text,
        category: article.category,
    })
}

/// Judul dari heading Markdown pertama, selain itu dari nama berkasnya.
fn title_of(name: &str, text: &str) -> String {
    let heading = text
        .lines()
        .find_map(|l| l.strip_prefix("# "))
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    heading
        .unwrap_or(stem)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect()
}

fn from_file(name: &str, bytes: Vec<u8>) -> Result<Incoming, ApiError> {
    let refused = |why: &str| invalid(why).with("file", name);
    let mut text =
        String::from_utf8(bytes).map_err(|_| refused("The file is not valid UTF-8 text."))?;
    if let Some(stripped) = text.strip_prefix('\u{feff}') {
        text = stripped.to_string();
    }
    if text.trim().is_empty() {
        return Err(refused("The file is empty."));
    }
    Ok(Incoming {
        title: title_of(name, &text),
        source: name.to_string(),
        text,
        // Diisi setelah semua bidang dibaca: `category` boleh datang paling akhir.
        category: Category::default(),
    })
}

/// `category` berlaku untuk semua berkas. Semua berkas diperiksa dulu; satu saja yang ditolak berarti tidak ada yang disimpan.
async fn from_multipart(mut multipart: Multipart) -> Result<Vec<Incoming>, ApiError> {
    let unreadable = |e: axum::extract::multipart::MultipartError| {
        if e.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
            too_large("One upload may hold at most 20 MB.")
        } else {
            invalid("The multipart body could not be read.")
        }
    };
    let mut documents = Vec::new();
    let mut sources = HashSet::new();
    // Penolakan pertama disimpan; sisanya tetap dibaca supaya klien menerima jawabannya.
    let mut refusal = None;
    let mut files = 0;
    let mut category = None;
    while let Some(mut field) = multipart.next_field().await.map_err(unreadable)? {
        let labels_category = field.file_name().is_none() && field.name() == Some("category");
        files += usize::from(!labels_category);
        let name = field.file_name().map(|path| {
            // Sebagian klien mengirim path lengkap; yang disimpan hanya nama berkasnya.
            path.rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_string()
        });
        let mut bytes = Vec::new();
        let mut oversized = false;
        while let Some(chunk) = field.chunk().await.map_err(unreadable)? {
            oversized |= bytes.len() + chunk.len() > MAX_DOCUMENT;
            if !oversized && refusal.is_none() {
                bytes.extend_from_slice(&chunk);
            }
        }
        if refusal.is_some() {
            continue;
        }
        if labels_category {
            let value = std::str::from_utf8(&bytes).ok();
            match value.and_then(|v| Category::parse(v.trim())) {
                Some(value) if category.is_none() => category = Some(value),
                _ => {
                    refusal = Some(invalid(
                        "`category` must be sent once: cs, pelatihan or panduan.",
                    ));
                }
            }
            continue;
        }
        let checked = match name {
            _ if files > MAX_FILES => Err(too_large("One upload may hold at most 100 files.")),
            None => Err(invalid("Only files and `category` are accepted.")),
            Some(name) if !short(&name) => Err(invalid("A file name is too long or empty.")),
            Some(name) => {
                let lower = name.to_ascii_lowercase();
                if !(lower.ends_with(".md") || lower.ends_with(".txt")) {
                    Err(ApiError::new(
                        415,
                        "unsupported_media_type",
                        "Only .md and .txt files are accepted.",
                    )
                    .with("file", name))
                } else if oversized {
                    Err(too_large("A file may hold at most 1 MB.").with("file", name))
                } else if !sources.insert(name.clone()) {
                    Err(invalid("Two files have the same name.").with("file", name))
                } else {
                    from_file(&name, bytes)
                }
            }
        };
        match checked {
            Ok(document) => documents.push(document),
            Err(e) => refusal = Some(e),
        }
    }
    match refusal {
        Some(e) => Err(e),
        None if documents.is_empty() => Err(invalid("No file was uploaded.")),
        None => {
            let category = category.unwrap_or_default();
            documents.iter_mut().for_each(|d| d.category = category);
            Ok(documents)
        }
    }
}

async fn store(bot: Arc<Chatbot>, documents: Vec<Incoming>) -> Result<Vec<Summary>, ApiError> {
    let now = now();
    tokio::task::spawn_blocking(move || {
        documents
            .into_iter()
            .map(|d| {
                bot.assistant
                    .ingest(&d.title, &d.source, &d.text, d.category, now)
                    .map(|stored| Summary::from(&*stored))
            })
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|e| {
        tracing::error!(error = ?e, "ingest failed");
        ApiError::internal()
    })
}

pub(super) fn finish(result: Result<Response, ApiError>, caller: Caller) -> Response {
    let mut response = result.unwrap_or_else(ApiError::into_response);
    response.extensions_mut().insert(Meta {
        caller,
        audio_seconds: None,
    });
    no_store(response)
}

/// `parts` milik permintaan asli, karena batas ukuran dari rute menempel di sana.
async fn read_and_store(state: &AppState, parts: Parts, body: Body) -> Result<Response, ApiError> {
    let bot = match state.chatbot() {
        Ok(bot) => bot,
        Err(e) => {
            drain(&parts.headers, body).await;
            return Err(e);
        }
    };
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let documents = if content_type.starts_with("multipart/form-data") {
        let multipart = Multipart::from_request(Request::from_parts(parts, body), &())
            .await
            .map_err(|_| invalid("The multipart body could not be read."))?;
        from_multipart(multipart).await?
    } else if content_type.starts_with("application/json") {
        let body = axum::body::to_bytes(body, MAX_REQUEST)
            .await
            .map_err(|_| too_large("A document may hold at most 1 MB of text."))?;
        vec![from_json(&body)?]
    } else {
        drain(&parts.headers, body).await;
        return Err(ApiError::new(
            415,
            "unsupported_media_type",
            "Send application/json or multipart/form-data.",
        ));
    };
    let stored = store(bot, documents).await?;
    Ok(Json(json!({ "documents": stored })).into_response())
}

pub(super) async fn ingest(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return no_store(e.into_response());
        }
    };
    let result = read_and_store(&state, parts, body).await;
    finish(result, caller)
}

pub(super) async fn list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let caller = match state.guard(&headers) {
        Ok(caller) => caller,
        Err(e) => return no_store(e.into_response()),
    };
    let result = state.chatbot().map(|bot| {
        let documents: Vec<Summary> = bot
            .assistant
            .store
            .list()
            .iter()
            .map(|d| Summary::from(&**d))
            .collect();
        let total = documents.len();
        Json(json!({ "documents": documents, "total": total })).into_response()
    });
    finish(result, caller)
}

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let caller = match state.guard(&headers) {
        Ok(caller) => caller,
        Err(e) => return no_store(e.into_response()),
    };
    let result = state
        .chatbot()
        .and_then(|bot| match bot.assistant.remove(&id) {
            Ok(true) => Ok(Json(json!({ "deleted": id })).into_response()),
            Ok(false) => Err(ApiError::new(404, "not_found", "No such document.")),
            Err(e) => {
                tracing::error!(error = %e, "removing a document failed");
                Err(ApiError::internal())
            }
        });
    finish(result, caller)
}
