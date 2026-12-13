//! Model bahasa dan embedding untuk aplikasi pemanggil: `POST /llm/complete` dan
//! `POST /embeddings`. Tidak membaca basis pengetahuan dan tidak menyimpan apa pun; izin
//! atas isi yang dikirim adalah tanggung jawab pemanggil.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::chat::{generation_failed, invalid};
use super::kb::finish;
use super::log::Caller;
use super::transcribe::drain;
use super::{AppState, no_store};
use crate::error::ApiError;
use crate::rag::assistant::{CompletionOptions, Message};

const MAX_BODY: usize = 1 << 20;
const MAX_MESSAGES: usize = 64;
const MAX_PROMPT_CHARS: usize = 60_000;
const MAX_TOKENS: u32 = 2_048;
const MAX_INPUTS: usize = 64;
const MAX_INPUT_CHARS: usize = 8_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prompt {
    messages: Vec<Said>,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
    json_schema: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    role: Role,
    content: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    System,
    User,
    Assistant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    input: Vec<String>,
    #[serde(default, rename = "type")]
    kind: Kind,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Passage,
    Query,
}

/// Key diperiksa sebelum isi dibaca.
async fn received<T: DeserializeOwned>(
    state: &AppState,
    request: Request,
    shape: &str,
) -> Result<(Caller, Result<T, ApiError>), Response> {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return Err(no_store(e.into_response()));
        }
    };
    let read = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| ApiError::new(413, "payload_too_large", "The body is too large."))
        .and_then(|raw| {
            serde_json::from_slice(&raw)
                .map_err(|_| invalid(format!("The body must be JSON: {shape}.")))
        });
    Ok((caller, read))
}

fn checked(
    prompt: Prompt,
    default_tokens: u32,
) -> Result<(Vec<Message>, CompletionOptions), ApiError> {
    if prompt.messages.is_empty() || prompt.messages.len() > MAX_MESSAGES {
        return Err(invalid(format!(
            "`messages` must hold 1 to {MAX_MESSAGES} entries."
        )));
    }
    if prompt.messages.iter().any(|m| m.content.trim().is_empty()) {
        return Err(invalid("Every message needs a non-empty `content`."));
    }
    let size: usize = prompt
        .messages
        .iter()
        .map(|m| m.content.chars().count())
        .sum();
    if size > MAX_PROMPT_CHARS {
        return Err(invalid(format!(
            "`messages` must hold at most {MAX_PROMPT_CHARS} characters in total."
        )));
    }
    let temperature = prompt.temperature.unwrap_or(0.2);
    if !(0.0..=2.0).contains(&temperature) {
        return Err(invalid("`temperature` must be between 0 and 2."));
    }
    let max_tokens = prompt.max_tokens.unwrap_or(default_tokens);
    if !(1..=MAX_TOKENS).contains(&max_tokens) {
        return Err(invalid(format!(
            "`max_tokens` must be between 1 and {MAX_TOKENS}."
        )));
    }
    let messages = prompt
        .messages
        .into_iter()
        .map(|said| Message {
            role: match said.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
            },
            content: said.content,
        })
        .collect();
    let options = CompletionOptions {
        temperature,
        max_tokens,
        schema: prompt.json_schema,
    };
    Ok((messages, options))
}

pub(super) async fn complete(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let shape = "{messages, temperature?, max_tokens?, json_schema?}";
    let (caller, prompt) = match received::<Prompt>(&state, request, shape).await {
        Ok(received) => received,
        Err(response) => return response,
    };
    let handled = async {
        let bot = state.chatbot()?;
        let (messages, options) = checked(prompt?, state.settings.chat_max_tokens)?;
        let permit = state.chat_gate.acquire().await?;
        // Penerimanya dijatuhkan bersama permintaan ini bila pemanggil memutus sambungan.
        let (send, answer) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let result = bot
                .generator
                .complete(&messages, &options, &mut || !send.is_closed());
            let model = bot.generator.model();
            if send.send((model, result)).is_err() {
                tracing::debug!("the caller left before the answer was ready");
            }
        });
        let (model, result) = answer.await.map_err(|_| ApiError::internal())?;
        let done = result.map_err(|e| {
            tracing::error!(error = %e, "completion failed");
            generation_failed()
        })?;
        Ok(Json(json!({
            "content": done.text.trim(),
            "model": model,
            "usage": {
                "prompt_tokens": done.prompt_tokens,
                "completion_tokens": done.completion_tokens,
            },
        }))
        .into_response())
    }
    .await;
    finish(handled, caller)
}

pub(super) async fn embeddings(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (caller, batch) = match received::<Batch>(&state, request, "{input, type?}").await {
        Ok(received) => received,
        Err(response) => return response,
    };
    let handled = async {
        let bot = state.chatbot()?;
        let batch = batch?;
        let fits =
            |text: &String| !text.trim().is_empty() && text.chars().count() <= MAX_INPUT_CHARS;
        if batch.input.is_empty() || batch.input.len() > MAX_INPUTS || !batch.input.iter().all(fits)
        {
            return Err(invalid(format!(
                "`input` must hold 1 to {MAX_INPUTS} texts of 1 to {MAX_INPUT_CHARS} characters."
            )));
        }
        let query = matches!(batch.kind, Kind::Query);
        let (model, vectors) =
            tokio::task::spawn_blocking(move || bot.assistant.embed(batch.input, query))
                .await
                .map_err(|_| ApiError::internal())?
                .map_err(|e| {
                    tracing::error!(error = %e, "embedding failed");
                    ApiError::internal()
                })?;
        Ok(Json(json!({
            "model": model,
            "dimensions": vectors.first().map_or(0, Vec::len),
            "embeddings": vectors,
        }))
        .into_response())
    }
    .await;
    finish(handled, caller)
}
