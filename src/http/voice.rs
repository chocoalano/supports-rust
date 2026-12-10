//! Masukan percakapan: JSON, atau form berisi rekaman `audio` yang ditranskripsi dulu.

use std::sync::Arc;

use axum::extract::{FromRequest, Multipart, Request};
use axum::http::header;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use super::AppState;
use super::chat::invalid;
use super::form::{Form, Rejection, Upload};
use super::speech_out::Delivery;
use super::transcribe::{check_upload, recognize, requested_language};
use crate::error::ApiError;
use crate::tts::Synthesizer;

const MAX_JSON: usize = 64 << 10;

/// Field permintaan yang belum dipakai, dan rekamannya bila ada.
pub(super) struct Input {
    fields: Map<String, Value>,
    pub audio: Option<Upload>,
}

impl Input {
    pub async fn read(state: &AppState, request: Request) -> Result<Input, ApiError> {
        let multipart = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("multipart/form-data"));
        if !multipart {
            let body = axum::body::to_bytes(request.into_body(), MAX_JSON)
                .await
                .map_err(|_| invalid("The request body is too large."))?;
            // Sebagian permintaan (misalnya menutup latihan) tidak perlu isi apa pun.
            if body.is_empty() {
                return Ok(Input {
                    fields: Map::new(),
                    audio: None,
                });
            }
            let fields = serde_json::from_slice(&body)
                .map_err(|_| invalid("The body must be a JSON object or multipart form data."))?;
            return Ok(Input {
                fields,
                audio: None,
            });
        }
        let refused = |rejection: Rejection| match rejection {
            Rejection::Error(e) => e,
            Rejection::Detail(..) => invalid("The multipart body could not be read."),
        };
        let multipart = Multipart::from_request(request, &())
            .await
            .map_err(|_| invalid("The multipart body could not be read."))?;
        let settings = &state.settings;
        let (audio, mut fields, extra) =
            Form::read(multipart, &settings.temp_dir, settings.max_audio_bytes)
                .await
                .map_err(refused)?
                .into_input();
        if extra {
            return Err(invalid("The only file a conversation accepts is `audio`."));
        }
        // Seperti FastAPI: field form yang kosong berarti tidak dikirim.
        fields.retain(|_, value| value.as_str() != Some(""));
        Ok(Input { fields, audio })
    }

    pub fn text(&mut self, name: &str) -> Result<Option<String>, ApiError> {
        match self.fields.remove(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(invalid(format!("`{name}` must be a string."))),
        }
    }

    /// Form mengirim "true"; JSON mengirim true.
    pub fn flag(&mut self, name: &str) -> Result<bool, ApiError> {
        match self.fields.remove(name) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(value)) => Ok(value),
            Some(Value::String(text)) if text == "true" => Ok(true),
            Some(Value::String(text)) if text == "false" => Ok(false),
            Some(_) => Err(invalid(format!("`{name}` must be true or false."))),
        }
    }

    pub fn number(&mut self, name: &str) -> Result<Option<u64>, ApiError> {
        let value = match self.fields.remove(name) {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::String(text)) => text.parse().ok(),
            Some(value) => value.as_u64(),
        };
        value
            .map(Some)
            .ok_or_else(|| invalid(format!("`{name}` must be a whole number.")))
    }

    /// Field yang tidak dikenal ditolak, bukan diabaikan diam-diam.
    pub fn done(self) -> Result<(), ApiError> {
        match self.fields.keys().next() {
            Some(name) => Err(invalid(format!("Unknown field `{name}`."))),
            None => Ok(()),
        }
    }
}

/// Suara yang diminta untuk jawaban.
#[derive(Clone)]
pub(super) struct Aloud {
    voice: Arc<dyn Synthesizer>,
    delivery: Delivery,
}

impl AppState {
    /// Diperiksa sebelum menjawab, supaya permintaan yang tidak bisa dipenuhi cepat ditolak.
    pub(super) fn aloud(&self, input: &mut Input) -> Result<Option<Aloud>, ApiError> {
        let speak = input.flag("speak")?;
        let voice = input.text("voice")?;
        if !speak {
            return Ok(None);
        }
        Ok(Some(Aloud {
            voice: self.voice()?,
            delivery: self.delivery(voice.as_deref(), None, None)?,
        }))
    }

    /// `{mime, base64}` dari `text`.
    pub(super) async fn read_aloud(&self, aloud: &Aloud, text: &str) -> Result<Value, ApiError> {
        let mp3 = self
            .speak(aloud.voice.clone(), text.to_string(), aloud.delivery)
            .await?;
        Ok(json!({"mime": "audio/mpeg", "base64": STANDARD.encode(mp3)}))
    }

    /// Menambahkan `transcript` dan `audio` ke jawaban percakapan.
    pub(super) async fn with_voice(
        &self,
        mut body: Value,
        transcript: Option<String>,
        aloud: Option<&Aloud>,
        say: &str,
    ) -> Value {
        if let Some(transcript) = transcript {
            body["transcript"] = transcript.into();
        }
        if let Some(aloud) = aloud {
            // Jawaban sudah jadi; kegagalan suara tidak membuangnya.
            match self.read_aloud(aloud, say).await {
                Ok(audio) => body["audio"] = audio,
                Err(e) => body["audio_error"] = e.code.into(),
            }
        }
        body
    }

    /// Pesan pemanggil: field `message`, atau ucapan di dalam `audio`.
    /// Mengembalikan (pesan, transkrip bila berasal dari suara).
    pub(super) async fn said(
        self: &Arc<Self>,
        input: &mut Input,
    ) -> Result<(String, Option<String>), ApiError> {
        let message = input.text("message")?;
        let upload = input.audio.take();
        let Some(upload) = upload else {
            let message = message.ok_or_else(|| invalid("`message` or `audio` is required."))?;
            return Ok((message, None));
        };
        if message.is_some() {
            return Err(invalid("Send either `message` or `audio`, not both."));
        }
        let settings = &self.settings;
        if !settings.stt_enabled {
            return Err(ApiError::new(
                503,
                "stt_disabled",
                "Speech-to-text is disabled on this service.",
            ));
        }
        let language = input.text("language")?.unwrap_or_default();
        let language = requested_language(settings, &language.trim().to_lowercase())?;
        check_upload(settings, &upload)?;
        let (_, recognition) = recognize(self, upload, language).await?;
        let text = recognition
            .segments
            .iter()
            .map(|s| s.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if text.is_empty() {
            return Err(ApiError::new(
                422,
                "no_speech",
                "No speech was found in the audio.",
            ));
        }
        Ok((text.clone(), Some(text)))
    }
}
