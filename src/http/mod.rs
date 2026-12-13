//! API HTTP: kontrak speech-to-text yang sama dengan layanan lama.

mod chat;
mod docs;
mod face;
pub mod face_form;
mod form;
mod kb;
mod llm;
mod log;
mod ocr;
mod quiz;
mod roleplay;
mod speech_out;
mod trainer;
mod transcribe;
mod voice;

use std::sync::{Arc, RwLock};
use std::time::Instant;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router, middleware};
use serde_json::json;

use crate::admission::{Budget, Gate};
use crate::auth::{self, Authenticator, Limiter};
use crate::config::Settings;
use crate::engine::Engine;
use crate::error::ApiError;
use crate::face::engine::{FaceEngine, OrtEngine};
use crate::ocr::service::Ocr;
use crate::rag::assistant::{Assistant, Generator};
use crate::rag::session::Sessions;
use crate::trainer::guide::Walk;
use crate::trainer::live::Live;
use crate::trainer::quiz::Quiz;
use crate::trainer::roleplay::RolePlay;
use chat::{ChatState, Chatbot};
use log::Caller;
use speech_out::TtsState;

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
    chat: RwLock<ChatState>,
    sessions: Arc<Sessions>,
    guides: Live<Walk>,
    quizzes: Live<Quiz>,
    roleplays: Live<RolePlay>,
    chat_gate: Gate,
    tts: RwLock<TtsState>,
    tts_gate: Gate,
    /// Dimuat malas pada permintaan wajah pertama; layanan lain tidak menunggunya.
    face: Arc<dyn FaceEngine>,
    /// Inferensi wajah yang berjalan bersamaan dan antreannya.
    face_gate: Gate,
    /// Byte permintaan wajah yang ditahan di memori, diperiksa sebelum badan dibaca.
    face_budget: Budget,
    ocr: Arc<Ocr>,
    /// Pembacaan OCR yang berjalan bersamaan dan antreannya (`FSA_OCR_MAX_CONCURRENT`,
    /// `FSA_OCR_MAX_QUEUED`, `FSA_OCR_QUEUE_TIMEOUT_SECONDS`).
    ocr_gate: Gate,
    /// Unggahan OCR ditahan di memori sampai pembacaannya selesai: sebanyak yang muat di gerbang
    /// dan antreannya, diperiksa dari kepala permintaan sebelum badan dibaca.
    ocr_budget: Budget,
    /// Jawaban `/ocr/ready` terakhir, diulang sebentar (`ocr::READY_FOR`).
    ocr_probe: tokio::sync::Mutex<Option<ocr::Probe>>,
}

impl AppState {
    pub fn new(settings: Settings) -> Arc<Self> {
        let face = Arc::new(OrtEngine::new(settings.face.clone()));
        Self::with_face(settings, face)
    }

    /// Dengan mesin wajah sendiri; uji memakai mesin tiruan.
    pub fn with_face(settings: Settings, face: Arc<dyn FaceEngine>) -> Arc<Self> {
        let ocr = Arc::new(Ocr::new(settings.ocr.clone()));
        Self::with_engines(settings, face, ocr)
    }

    /// Dengan layanan OCR sendiri (Tesseract dan PDFium tiruan pada uji).
    pub fn with_ocr(settings: Settings, ocr: Arc<Ocr>) -> Arc<Self> {
        let face = Arc::new(OrtEngine::new(settings.face.clone()));
        Self::with_engines(settings, face, ocr)
    }

    pub fn with_engines(settings: Settings, face: Arc<dyn FaceEngine>, ocr: Arc<Ocr>) -> Arc<Self> {
        let gate = &settings.face.gate;
        let o = &settings.ocr;
        let waiting = (o.gate.max_concurrent as u64).saturating_add(o.gate.queue_depth as u64);
        Arc::new(Self {
            ocr_gate: Gate::new(
                o.gate.max_concurrent,
                o.gate.queue_depth,
                o.gate.queue_timeout,
            ),
            ocr_budget: Budget::new(waiting.saturating_mul(o.max_request_bytes())),
            ocr,
            ocr_probe: tokio::sync::Mutex::new(None),
            face_gate: Gate::new(gate.max_concurrent, gate.queue_depth, gate.queue_timeout),
            face_budget: Budget::new(settings.face.max_buffered_bytes),
            face,
            gate: Gate::new(
                settings.max_concurrent,
                settings.max_queued,
                settings.queue_timeout,
            ),
            auth: Authenticator::new(&settings.api_keys, settings.debug),
            limiter: Limiter::new(settings.rate_limit_per_minute),
            engine: RwLock::new(EngineState::Loading),
            chat: RwLock::new(ChatState::Loading),
            sessions: Arc::default(),
            guides: Live::default(),
            quizzes: Live::default(),
            roleplays: Live::default(),
            // Model bahasa memakai semua thread yang diberikan, jadi satu jawaban sekali jalan.
            chat_gate: Gate::new(1, 4, settings.queue_timeout),
            tts: RwLock::new(TtsState::Loading),
            // Satu sintesis sekali jalan: tiap model suara memakai beberapa thread sendiri.
            tts_gate: Gate::new(1, 8, settings.queue_timeout),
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

    pub fn set_tts_ready(&self, voice: Arc<dyn crate::tts::Synthesizer>) {
        *self.tts.write().unwrap_or_else(|e| e.into_inner()) = TtsState::Ready(voice);
    }

    pub fn set_tts_failed(&self, reason: &'static str) {
        *self.tts.write().unwrap_or_else(|e| e.into_inner()) = TtsState::Failed(reason);
    }

    pub fn set_chat_ready(&self, assistant: Assistant, generator: Arc<dyn Generator>) {
        *self.chat.write().unwrap_or_else(|e| e.into_inner()) =
            ChatState::Ready(Arc::new(Chatbot {
                assistant,
                generator,
            }));
    }

    pub fn set_chat_failed(&self, reason: &'static str) {
        *self.chat.write().unwrap_or_else(|e| e.into_inner()) = ChatState::Failed(reason);
    }

    fn settings(&self) -> &Settings {
        &self.settings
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
    let spoken_enabled = state.settings.tts_enabled;
    let spoken = match &*state.tts.read().unwrap_or_else(|e| e.into_inner()) {
        _ if !spoken_enabled => Some("disabled"),
        TtsState::Loading => Some("loading"),
        TtsState::Failed(reason) => Some(*reason),
        TtsState::Ready(_) => None,
    };
    let (code, status) = match reason {
        None => (StatusCode::OK, "ready"),
        Some(_) => (StatusCode::SERVICE_UNAVAILABLE, "not_ready"),
    };
    let body = json!({
        "status": status,
        "stt": {"enabled": enabled, "ready": reason.is_none(), "reason": reason},
        "tts": {"enabled": spoken_enabled, "ready": spoken.is_none(), "reason": spoken},
    });
    (code, Json(body)).into_response()
}

async fn capabilities(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = state.guard(&headers) {
        return no_store(e.into_response());
    }
    let s = &state.settings;
    let percent = json!({"min": -100, "max": 100});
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
                "enabled": s.tts_enabled,
                "provider": "supertonic",
                "media_type": "audio/mpeg",
                "default_voice": s.tts_default_voice,
                "voices": crate::tts::VOICES,
                "max_text_chars": s.tts_max_text_chars,
                "rate": percent,
                "volume": percent,
                "timeout_seconds": s.queue_timeout.as_secs_f64(),
            },
        }))
        .into_response(),
    )
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "detail": message }))).into_response()
}

/// Detik sejak 1970 (UTC).
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn router(state: Arc<AppState>) -> Router {
    let prefix = state.settings.api_prefix.clone();
    let path = |p: &str| format!("{prefix}{p}");
    let upload_limit = transcribe::body_limit(&state.settings) as usize;
    let face_limit = state.settings.max_face_image_request_bytes() as usize;
    let ocr_limit = usize::try_from(state.settings.ocr.max_request_bytes()).unwrap_or(usize::MAX);
    let docs = state.settings.docs_enabled.then(|| docs::router(&prefix));
    let api = Router::new()
        .route(&path("/health"), get(health))
        .route(&path("/speech/ready"), get(ready))
        .route(&path("/speech/capabilities"), get(capabilities))
        .route(&path("/speech/voices"), get(speech_out::voices))
        .route(&path("/speech/synthesize"), post(speech_out::synthesize))
        .route(
            &path("/speech/transcribe"),
            post(transcribe::transcribe).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/kb/ingest"),
            post(kb::ingest).layer(DefaultBodyLimit::max(kb::MAX_REQUEST)),
        )
        .route(&path("/llm/complete"), post(llm::complete))
        .route(&path("/embeddings"), post(llm::embeddings))
        .route(&path("/kb/list"), get(kb::list))
        .route(&path("/kb/{id}"), delete(kb::remove))
        .route(
            &path("/trainer/corrections"),
            get(trainer::corrections).post(trainer::correct),
        )
        .route(
            &path("/trainer/corrections/{id}"),
            delete(trainer::forget_correction),
        )
        .route(
            &path("/trainer/ask"),
            post(chat::ask).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/guide"),
            post(trainer::guide).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/questions"),
            get(quiz::questions).post(quiz::write),
        )
        .route(&path("/trainer/questions/generate"), post(quiz::generate))
        .route(
            &path("/trainer/questions/{id}"),
            put(quiz::change).delete(quiz::remove),
        )
        .route(
            &path("/trainer/quiz"),
            post(quiz::start).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/quiz/{id}/answer"),
            post(quiz::answer).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/roleplay"),
            post(roleplay::start).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/roleplay/{id}/reply"),
            post(roleplay::reply).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/roleplay/{id}/finish"),
            post(roleplay::finish).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            &path("/trainer/unanswered"),
            get(trainer::unanswered).delete(trainer::clear_unanswered),
        )
        .route(
            &path("/face/verify-image"),
            post(face::verify_image).layer(DefaultBodyLimit::max(face_limit)),
        )
        .route(
            &path("/ocr/extract"),
            post(ocr::extract).layer(DefaultBodyLimit::max(ocr_limit)),
        )
        .route(&path("/ocr/ready"), get(ocr::ready))
        .route(
            &path("/chat"),
            post(chat::chat).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .fallback(async || detail(StatusCode::NOT_FOUND, "Not Found"))
        .method_not_allowed_fallback(async || {
            detail(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
        })
        .layer(middleware::from_fn(log::access_log))
        .with_state(state);
    // Digabung sesudah lapisan log: aset dokumentasi tidak perlu dicatat.
    match docs {
        Some(docs) => api.merge(docs),
        None => api,
    }
}

#[cfg(test)]
mod tests;
