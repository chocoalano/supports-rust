//! API HTTP: kontrak speech-to-text yang sama dengan layanan lama.

mod form;
mod log;
mod transcribe;

use std::sync::{Arc, RwLock};
use std::time::Instant;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use serde_json::json;

use crate::admission::Gate;
use crate::auth::{self, Authenticator, Limiter};
use crate::config::Settings;
use crate::engine::Engine;
use crate::error::ApiError;
use log::Caller;

#[derive(Clone)]
enum EngineState {
    Loading,
    Ready(Arc<dyn Engine>),
    Failed(&'static str),
}

pub struct AppState {
    settings: Settings,
    engine: RwLock<EngineState>,
    model: RwLock<String>,
    gate: Gate,
    auth: Authenticator,
    limiter: Limiter,
}

impl AppState {
    pub fn new(settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            gate: Gate::new(
                settings.max_concurrent,
                settings.max_queued,
                settings.queue_timeout,
            ),
            auth: Authenticator::new(&settings.api_keys, settings.debug),
            limiter: Limiter::new(settings.rate_limit_per_minute),
            engine: RwLock::new(EngineState::Loading),
            model: RwLock::new("unknown".into()),
            settings,
        })
    }

    pub fn set_ready(&self, engine: Arc<dyn Engine>, model: &str) {
        *self.model.write().unwrap_or_else(|e| e.into_inner()) = model.to_string();
        *self.engine.write().unwrap_or_else(|e| e.into_inner()) = EngineState::Ready(engine);
    }

    pub fn set_failed(&self, reason: &'static str) {
        *self.engine.write().unwrap_or_else(|e| e.into_inner()) = EngineState::Failed(reason);
    }

    fn engine(&self) -> EngineState {
        self.engine
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn model(&self) -> String {
        self.model.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Key lalu rate limit, sebelum body disentuh.
    fn guard(&self, headers: &HeaderMap) -> Result<Caller, ApiError> {
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let label = self.auth.authenticate(text("x-api-key"))?;
        let tenant = auth::tenant(text("x-tenant").unwrap_or_default());
        self.limiter.allow(&label, &tenant, Instant::now())?;
        Ok(Caller { label, tenant })
    }
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn health(State(state): State<Arc<AppState>>) -> Response {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "model": state.model(),
        "model_loaded": matches!(state.engine(), EngineState::Ready(_)),
    }))
    .into_response()
}

async fn ready(State(state): State<Arc<AppState>>) -> Response {
    let enabled = state.settings.stt_enabled;
    let reason = match state.engine() {
        _ if !enabled => Some("disabled"),
        EngineState::Loading => Some("loading"),
        EngineState::Failed(reason) => Some(reason),
        EngineState::Ready(_) => None,
    };
    let (code, status) = match reason {
        None => (StatusCode::OK, "ready"),
        Some(_) => (StatusCode::SERVICE_UNAVAILABLE, "not_ready"),
    };
    let body = json!({
        "status": status,
        "stt": {"enabled": enabled, "ready": reason.is_none(), "reason": reason},
        "tts": {"enabled": false, "ready": false, "reason": "disabled"},
    });
    (code, Json(body)).into_response()
}

async fn capabilities(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = state.guard(&headers) {
        return no_store(e.into_response());
    }
    let s = &state.settings;
    let none = json!({"min": 0, "max": 0});
    no_store(
        Json(json!({
            "stt": {
                "enabled": s.stt_enabled,
                "provider": "whisper_cpp",
                "model": state.model(),
                "supported_containers": ["wav"],
                "allowed_content_types": s.audio_types,
                "max_audio_bytes": s.max_audio_bytes,
                "max_audio_seconds": s.max_audio_seconds,
                "default_language": s.default_language,
                "allowed_languages": s.allowed_languages,
            },
            "tts": {
                "enabled": false, "provider": "none", "media_type": "audio/mpeg",
                "default_voice": "default", "voices": [], "max_text_chars": 0,
                "rate": none, "volume": none, "timeout_seconds": 0.0,
            },
        }))
        .into_response(),
    )
}

/// TTS tidak ada di layanan ini; dijawab seperti layanan lama dengan TTS dimatikan.
async fn tts_disabled(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let error = match state.guard(&headers) {
        Err(e) => e,
        Ok(_) => ApiError::new(
            503,
            "tts_disabled",
            "Text-to-speech is disabled on this service.",
        ),
    };
    no_store(error.into_response())
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "detail": message }))).into_response()
}

pub fn router(state: Arc<AppState>) -> Router {
    let prefix = state.settings.api_prefix.clone();
    let path = |p: &str| format!("{prefix}{p}");
    let upload_limit = transcribe::body_limit(&state.settings) as usize;
    Router::new()
        .route(&path("/health"), get(health))
        .route(&path("/speech/ready"), get(ready))
        .route(&path("/speech/capabilities"), get(capabilities))
        .route(&path("/speech/voices"), get(tts_disabled))
        .route(&path("/speech/synthesize"), post(tts_disabled))
        .route(
            &path("/speech/transcribe"),
            post(transcribe::transcribe).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .fallback(async || detail(StatusCode::NOT_FOUND, "Not Found"))
        .method_not_allowed_fallback(async || {
            detail(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
        })
        .layer(middleware::from_fn(log::access_log))
        .with_state(state)
}

#[cfg(test)]
mod tests;
