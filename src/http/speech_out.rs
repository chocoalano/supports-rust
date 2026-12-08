//! `POST /speech/synthesize` dan `GET /speech/voices`, kontrak yang sama dengan layanan lama.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::chat::invalid;
use super::log::Meta;
use super::{AppState, no_store};
use crate::error::ApiError;
use crate::tts::{self, Synthesizer, VOICES};

const MAX_BODY: usize = 64 << 10;

#[derive(Clone)]
pub(super) enum TtsState {
    Loading,
    Ready(Arc<dyn Synthesizer>),
    Failed(&'static str),
}

/// Cara mengucapkan yang sudah diperiksa.
#[derive(Debug, Clone, Copy)]
pub(super) struct Delivery {
    pub voice: &'static str,
    pub speed: f32,
    pub gain: f32,
}

impl AppState {
    pub(super) fn voice(&self) -> Result<Arc<dyn Synthesizer>, ApiError> {
        if !self.settings.tts_enabled {
            return Err(ApiError::new(
                503,
                "tts_disabled",
                "Text-to-speech is disabled on this service.",
            ));
        }
        let unavailable = |reason: &str| {
            ApiError::new(
                503,
                "speech_engine_unavailable",
                "The text-to-speech engine is not available.",
            )
            .with("reason", reason)
        };
        match &*self.tts.read().unwrap_or_else(|e| e.into_inner()) {
            TtsState::Ready(voice) => Ok(voice.clone()),
            TtsState::Loading => Err(unavailable("loading")),
            TtsState::Failed(reason) => Err(unavailable(reason)),
        }
    }

    /// `voice`, `rate`, dan `volume` dari pemanggil.
    pub(super) fn delivery(
        &self,
        voice: Option<&str>,
        rate: Option<&str>,
        volume: Option<&str>,
    ) -> Result<Delivery, ApiError> {
        let wanted = voice.map(str::trim).filter(|v| !v.is_empty());
        let wanted = wanted.unwrap_or(&self.settings.tts_default_voice);
        let voice = VOICES.iter().find(|v| v.id == wanted).ok_or_else(|| {
            ApiError::new(422, "voice_not_available", "That voice is not available.")
        })?;
        Ok(Delivery {
            voice: voice.id,
            speed: factor("rate", rate)?,
            gain: factor("volume", volume)?,
        })
    }

    /// MP3 dari `text`. Berhenti bila pemanggilnya pergi.
    pub(super) async fn speak(
        &self,
        voice: Arc<dyn Synthesizer>,
        text: String,
        delivery: Delivery,
    ) -> Result<Vec<u8>, ApiError> {
        struct Abandon(Arc<AtomicBool>);
        impl Drop for Abandon {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let permit = self.tts_gate.acquire().await?;
        let cancel = Arc::new(AtomicBool::new(false));
        let _abandon = Abandon(cancel.clone());
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let pcm = voice.synthesize(&text, delivery.voice, delivery.speed, &cancel)?;
            tts::mp3::encode(&pcm, delivery.gain)
        })
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|e| {
            tracing::error!(error = %e, "speech synthesis failed");
            ApiError::new(
                502,
                "speech_provider_failed",
                "The text-to-speech engine could not produce audio.",
            )
        })
    }
}

/// "+10%" menjadi 1,1. Rentangnya -100% sampai +100%.
fn factor(field: &str, value: Option<&str>) -> Result<f32, ApiError> {
    let Some(value) = value else {
        return Ok(1.0);
    };
    let digits = value
        .strip_prefix(['+', '-'])
        .and_then(|v| v.strip_suffix('%'))
        .filter(|d| (1..=3).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()));
    match digits.and_then(|d| d.parse::<f32>().ok()) {
        Some(percent) if percent <= 100.0 => {
            let sign = if value.starts_with('-') { -1.0 } else { 1.0 };
            Ok(1.0 + sign * percent / 100.0)
        }
        _ => Err(invalid(format!(
            "`{field}` must be a sign, digits, and %, from -100% to +100%."
        ))),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Speech {
    text: String,
    voice: Option<String>,
    rate: Option<String>,
    volume: Option<String>,
}

pub(super) async fn synthesize(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => return no_store(e.into_response()),
    };
    let handled = async {
        let voice = state.voice()?;
        let body = axum::body::to_bytes(body, MAX_BODY).await.map_err(|_| {
            ApiError::new(413, "payload_too_large", "The request body is too large.")
        })?;
        let speech: Speech = serde_json::from_slice(&body)
            .map_err(|_| invalid("The body must be JSON: {text, voice?, rate?, volume?}."))?;
        let text = speech.text.trim().to_string();
        if text.is_empty() {
            return Err(invalid("`text` must not be empty."));
        }
        let limit = state.settings.tts_max_text_chars;
        if text.chars().count() > limit {
            return Err(ApiError::new(
                413,
                "payload_too_large",
                format!("`text` exceeds the maximum of {limit} characters."),
            ));
        }
        let delivery = state.delivery(
            speech.voice.as_deref(),
            speech.rate.as_deref(),
            speech.volume.as_deref(),
        )?;
        let mp3 = state.speak(voice, text, delivery).await?;
        Ok(([(header::CONTENT_TYPE, "audio/mpeg")], mp3).into_response())
    };
    let mut response = handled.await.unwrap_or_else(ApiError::into_response);
    response.extensions_mut().insert(Meta {
        caller,
        audio_seconds: None,
    });
    no_store(response)
}

pub(super) async fn voices(State(state): State<Arc<AppState>>, request: Request) -> Response {
    if let Err(e) = state.guard(request.headers()) {
        return no_store(e.into_response());
    }
    // Konfigurasi, bukan penemuan: daftar ini tetap ada walau model belum dimuat.
    let response = if state.settings.tts_enabled {
        Json(json!({
            "default_voice": state.settings.tts_default_voice,
            "voices": VOICES,
        }))
        .into_response()
    } else {
        state
            .voice()
            .err()
            .unwrap_or_else(ApiError::internal)
            .into_response()
    };
    no_store(response)
}
