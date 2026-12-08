//! `POST /speech/transcribe`. Urutan penolakan mengikuti layanan lama: key, ukuran body,
//! dimatikan, form, bahasa, content type, ukuran file, lalu (memegang slot) dekode dan mesin.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Request, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::Serialize;

use super::form::{Fields, Form, Rejection, Upload, upload_too_large};
use super::log::{Caller, Meta};
use super::{AppState, EngineState, no_store};
use crate::audio::{SAMPLE_RATE, read_wav};
use crate::config::{Settings, is_language_code};
use crate::engine::{EngineError, Recognition, Segment};
use crate::error::ApiError;

/// File audio ditambah bingkai multipart dan field teks.
pub fn body_limit(settings: &Settings) -> u64 {
    settings.max_audio_bytes.saturating_add(1 << 20)
}

/// Sisa upload yang ditolak dibaca lalu dibuang, supaya klien yang masih mengirim
/// menerima jawabannya dan bukan koneksi putus.
const MAX_DRAIN: usize = 128 << 20;

pub(super) async fn drain(headers: &HeaderMap, body: Body) {
    // `Expect: 100-continue`: belum ada yang dikirim, membaca justru memintanya.
    if headers.contains_key(header::EXPECT) {
        return;
    }
    let mut stream = body.into_data_stream();
    let _ = tokio::time::timeout(Duration::from_secs(60), async {
        let mut seen = 0;
        while let Some(Ok(chunk)) = stream.next().await {
            seen += chunk.len();
            if seen > MAX_DRAIN {
                break;
            }
        }
    })
    .await;
}

#[derive(Serialize)]
struct SegmentBody {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Serialize)]
struct Transcript {
    text: String,
    duration_seconds: f64,
    language: Option<String>,
    language_probability: Option<f64>,
    segments: Vec<SegmentBody>,
    processing_ms: u64,
}

/// Membatalkan pekerjaan bila future permintaan dijatuhkan (klien pergi atau batas waktu).
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn engine_unavailable(reason: &'static str) -> ApiError {
    let message = match reason {
        "loading" => "The speech-to-text engine is still starting.",
        "engine_not_installed" => "The speech-to-text engine is not installed on this server.",
        "model_not_provisioned" => "The speech-to-text model is not provisioned on this server.",
        "model_not_verified" => "The speech-to-text model on this server could not be verified.",
        "model_incompatible" => {
            "The speech-to-text model on this server is not compatible with this service."
        }
        _ => "The speech-to-text engine could not be started.",
    };
    ApiError::new(503, "speech_engine_unavailable", message).with("reason", reason)
}

fn ensure_allowed(settings: &Settings, language: &str) -> Result<(), ApiError> {
    if settings.allowed_languages.is_empty()
        || settings.allowed_languages.iter().any(|l| l == language)
    {
        return Ok(());
    }
    Err(ApiError::new(
        422,
        "language_not_supported",
        format!("Language '{language}' is not supported by this service."),
    )
    .with("language", language)
    .with("allowed", settings.allowed_languages.clone()))
}

/// `None` berarti dideteksi.
pub(super) fn requested_language(
    settings: &Settings,
    sent: &str,
) -> Result<Option<String>, ApiError> {
    if !sent.is_empty() && !is_language_code(sent) {
        return Err(ApiError::new(
            422,
            "invalid_request",
            "language must be an ISO 639 code such as 'id' or 'en'.",
        )
        .with("field", "language"));
    }
    let language = Some(sent.to_string())
        .filter(|l| !l.is_empty())
        .or_else(|| settings.default_language.clone());
    if let Some(language) = &language {
        ensure_allowed(settings, language)?;
        if whisper_rs::get_lang_id(language).is_none() {
            return Err(ApiError::new(
                422,
                "language_not_supported",
                format!("Language '{language}' is not supported by the speech engine."),
            )
            .with("language", language.as_str()));
        }
    }
    Ok(language)
}

pub(super) fn check_upload(settings: &Settings, upload: &Upload) -> Result<(), ApiError> {
    let content_type = upload
        .content_type
        .as_deref()
        .and_then(|c| c.split(';').next())
        .map(|c| c.trim().to_lowercase())
        .filter(|c| !c.is_empty());
    let filename = upload.filename.as_str();
    if let Some(content_type) = content_type
        && !settings
            .audio_types
            .iter()
            .any(|a| a == "*" || a.eq_ignore_ascii_case(&content_type))
    {
        return Err(ApiError::new(
            415,
            "unsupported_media_type",
            format!("Audio has unsupported content type '{content_type}'."),
        )
        .with("filename", filename)
        .with("allowed", settings.audio_types.clone()));
    }
    if upload.too_large {
        let limit = settings.max_audio_bytes;
        return Err(ApiError::new(
            413,
            "payload_too_large",
            format!("Audio exceeds the maximum size of {limit} bytes."),
        )
        .with("filename", filename)
        .with("max_bytes", limit));
    }
    if upload.size == 0 {
        return Err(
            ApiError::new(422, "invalid_upload", "Audio is empty.").with("filename", filename)
        );
    }
    Ok(())
}

/// Dekode dan inferensi di thread sendiri. Slot dan file sementara ikut dipindahkan ke
/// sana: keduanya baru dilepas setelah kerja native benar-benar berakhir.
pub(super) async fn recognize(
    state: &Arc<AppState>,
    upload: Upload,
    language: Option<String>,
) -> Result<(f64, Recognition), ApiError> {
    let permit = state.gate.acquire().await?;
    let engine = state.engine();
    let max_seconds = state.settings.max_audio_seconds;
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel_on_drop = CancelOnDrop(cancel.clone());

    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let upload = upload;
        let abandoned = || {
            ApiError::new(
                499,
                "client_disconnected",
                "The client disconnected before the answer was ready.",
            )
        };
        if cancel.load(Ordering::SeqCst) {
            return Err(abandoned());
        }
        let samples = read_wav(&upload.path, max_seconds)?;
        let engine = match engine {
            EngineState::Ready(engine) => engine,
            EngineState::Loading => return Err(engine_unavailable("loading")),
            EngineState::Failed(reason) => return Err(engine_unavailable(reason)),
        };
        let seconds = samples.len() as f64 / SAMPLE_RATE as f64;
        match engine.recognize(&samples, language.as_deref(), &cancel) {
            Ok(recognition) => Ok((seconds, recognition)),
            Err(EngineError::Cancelled) => Err(abandoned()),
            Err(EngineError::Failed(detail)) => {
                tracing::error!(%detail, "transcription failed");
                Err(ApiError::internal())
            }
        }
    });

    match tokio::time::timeout(state.settings.deadline, job).await {
        Err(_) => Err(ApiError::new(
            504,
            "speech_timeout",
            "Transcription took too long and was stopped.",
        )),
        Ok(Err(join)) => {
            tracing::error!(error = %join, "transcription worker panicked");
            Err(ApiError::internal())
        }
        Ok(Ok(result)) => result,
    }
}

async fn handle(
    state: &Arc<AppState>,
    request: Request,
    meta: &mut Meta,
) -> Result<Transcript, Rejection> {
    let settings = &state.settings;
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let guarded = state.guard(request.headers()).and_then(|caller| {
        if declared.is_some_and(|n| n > body_limit(settings)) {
            Err(upload_too_large())
        } else if !settings.stt_enabled {
            Err(ApiError::new(
                503,
                "stt_disabled",
                "Speech-to-text is disabled on this service.",
            ))
        } else {
            Ok(caller)
        }
    });
    let caller: Caller = match guarded {
        Ok(caller) => caller,
        Err(error) => {
            let (parts, body) = request.into_parts();
            drain(&parts.headers, body).await;
            return Err(error.into());
        }
    };
    meta.caller = caller;

    // Content type bukan multipart: tidak ada field, jadi `audio` dilaporkan hilang.
    let form = match Multipart::from_request(request, &()).await {
        Ok(multipart) => {
            Form::read(multipart, &settings.temp_dir, settings.max_audio_bytes).await?
        }
        Err(_) => Form::default(),
    };
    let Fields {
        audio,
        language,
        include_segments,
    } = form.validate()?;
    let requested = requested_language(settings, &language)?;
    check_upload(settings, &audio)?;

    let started = Instant::now();
    let (seconds, recognition) = recognize(state, audio, requested.clone()).await?;
    meta.audio_seconds = Some((seconds * 1000.0).round() / 1000.0);

    let text = recognition
        .segments
        .iter()
        .map(|s| s.text.as_str())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // Tidak diminta dan tidak ada ucapan: "bahasa" model hanyalah bawaannya.
    let silent = requested.is_none() && text.trim().is_empty();
    let detected = recognition.language.filter(|_| !silent);
    if requested.is_none()
        && let Some(language) = &detected
    {
        ensure_allowed(settings, language)?;
    }
    Ok(Transcript {
        text,
        duration_seconds: meta.audio_seconds.unwrap_or_default(),
        language_probability: recognition
            .language_probability
            .filter(|_| requested.is_none() && !silent),
        language: detected,
        segments: if include_segments {
            recognition
                .segments
                .into_iter()
                .map(|Segment { start, end, text }| SegmentBody { start, end, text })
                .collect()
        } else {
            Vec::new()
        },
        processing_ms: started.elapsed().as_millis() as u64,
    })
}

pub async fn transcribe(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let mut meta = Meta::default();
    let mut response = match handle(&state, request, &mut meta).await {
        Ok(transcript) => Json(transcript).into_response(),
        Err(rejection) => rejection.into_response(),
    };
    response.extensions_mut().insert(meta);
    no_store(response)
}
