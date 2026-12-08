//! Pelatih: koreksi chatbot, pertanyaan yang belum terjawab, dan panduan aplikasi.

use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::chat::{Chatbot, Question, answer, checked, generation_failed, invalid, owner, whole};
use super::kb::finish;
use super::log::Caller;
use super::transcribe::drain;
use super::voice::Input;
use super::{AppState, no_store, now};
use crate::error::ApiError;
use crate::rag::assistant::Generator;
use crate::rag::store::Category;
use crate::trainer::guide::{Command, Walk};

const MAX_QUESTION_CHARS: usize = 2_000;
const MAX_ANSWER_CHARS: usize = 4_000;
const MAX_BODY: usize = 64 << 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fix {
    question: String,
    answer: String,
}

pub(super) fn not_saved(e: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %e, "saving trainer data failed");
    ApiError::internal()
}

/// Menjalankan `work` di thread pekerja, karena ia membaca atau menulis berkas.
pub(super) async fn run(
    state: &AppState,
    caller: Caller,
    work: impl FnOnce(Arc<Chatbot>) -> Result<Response, ApiError> + Send + 'static,
) -> Response {
    let result = match state.chatbot() {
        Ok(bot) => tokio::task::spawn_blocking(move || work(bot))
            .await
            .unwrap_or_else(|_| Err(ApiError::internal())),
        Err(e) => Err(e),
    };
    finish(result, caller)
}

/// `run` untuk permintaan tanpa isi.
pub(super) async fn with_bot(
    state: &AppState,
    headers: &HeaderMap,
    work: impl FnOnce(Arc<Chatbot>) -> Result<Response, ApiError> + Send + 'static,
) -> Response {
    match state.guard(headers) {
        Ok(caller) => run(state, caller, work).await,
        Err(e) => no_store(e.into_response()),
    }
}

pub(super) async fn corrections(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    with_bot(&state, &headers, |bot| {
        let list = bot.assistant.corrections.list();
        let total = list.len();
        Ok(Json(json!({ "corrections": list, "total": total })).into_response())
    })
    .await
}

fn parse(body: &[u8]) -> Result<Fix, ApiError> {
    let fix: Fix = serde_json::from_slice(body)
        .map_err(|_| invalid("The body must be JSON: {question, answer}."))?;
    let (question, answer) = (fix.question.trim(), fix.answer.trim());
    if question.is_empty() || question.chars().count() > MAX_QUESTION_CHARS {
        return Err(invalid(format!(
            "`question` must hold 1 to {MAX_QUESTION_CHARS} characters."
        )));
    }
    if answer.is_empty() || answer.chars().count() > MAX_ANSWER_CHARS {
        return Err(invalid(format!(
            "`answer` must hold 1 to {MAX_ANSWER_CHARS} characters."
        )));
    }
    Ok(Fix {
        question: question.to_string(),
        answer: answer.to_string(),
    })
}

pub(super) async fn correct(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    // Isi permintaan baru dibaca setelah key diterima.
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return no_store(e.into_response());
        }
    };
    let body = axum::body::to_bytes(body, MAX_BODY).await;
    run(&state, caller, move |bot| {
        let body =
            body.map_err(|_| ApiError::new(413, "payload_too_large", "The body is too large."))?;
        let fix = parse(&body)?;
        let saved = bot
            .assistant
            .corrections
            .add(&fix.question, &fix.answer, now())
            .map_err(not_saved)?;
        Ok(Json(saved).into_response())
    })
    .await
}

pub(super) async fn forget_correction(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_bot(&state, &headers, move |bot| {
        match bot.assistant.corrections.delete(&id).map_err(not_saved)? {
            true => Ok(Json(json!({ "deleted": id })).into_response()),
            false => Err(ApiError::new(404, "not_found", "No such correction.")),
        }
    })
    .await
}

pub(super) async fn unanswered(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let enabled = state.settings.unanswered_enabled;
    with_bot(&state, &headers, move |bot| {
        let questions = match enabled {
            true => bot.assistant.unanswered.list(),
            false => Vec::new(),
        };
        let total = questions.len();
        Ok(
            Json(json!({ "questions": questions, "total": total, "enabled": enabled }))
                .into_response(),
        )
    })
    .await
}

pub(super) async fn clear_unanswered(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    with_bot(&state, &headers, |bot| {
        let cleared = bot.assistant.unanswered.clear().map_err(not_saved)?;
        Ok(Json(json!({ "cleared": cleared })).into_response())
    })
    .await
}

/// Menjalankan model bahasa untuk satu tugas pelatih, bergiliran dengan chat.
pub(super) async fn ask_model<T: Send + 'static>(
    state: &AppState,
    bot: Arc<Chatbot>,
    work: impl FnOnce(&dyn Generator) -> Result<T, String> + Send + 'static,
) -> Result<T, ApiError> {
    let permit = state.chat_gate.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work(&*bot.generator)
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|e| {
        tracing::error!(error = %e, "the trainer got no usable answer from the model");
        generation_failed()
    })
}

const WHAT_TO_DO: &str = "Sebutkan dulu apa yang ingin Anda lakukan di aplikasi.";

fn step_of(session_id: &str, walk: &Walk) -> Value {
    json!({
        "session_id": session_id,
        "answer": walk.say(),
        "found": true,
        "done": walk.done,
        "step": walk.at + 1,
        "total": walk.steps.len(),
        "title": walk.title,
    })
}

/// Jawaban panduan yang bukan langkah bernomor.
fn without_steps(session_id: &str, answer: &str, found: bool) -> Value {
    json!({
        "session_id": session_id,
        "answer": answer,
        "found": found,
        "done": found,
        "step": null,
        "total": null,
        "title": null,
    })
}

async fn guided(
    state: &Arc<AppState>,
    caller: &Caller,
    request: Request,
) -> Result<Response, ApiError> {
    let bot = match state.chatbot() {
        Ok(bot) => bot,
        Err(e) => {
            let headers = request.headers().clone();
            drain(&headers, request.into_body()).await;
            return Err(e);
        }
    };
    let mut input = Input::read(state, request).await?;
    let aloud = state.aloud(&mut input)?;
    let session_id = input.text("session_id")?;
    let (message, transcript) = state.said(&mut input).await?;
    input.done()?;
    let (message, session_id) = checked(&message, session_id)?;
    let owner = owner(&caller.label, Category::Panduan);

    let body = if let Some(command) = Command::of(&message) {
        match state.guides.get(&owner, &session_id, Instant::now()) {
            Some(mut walk) => {
                walk.apply(command);
                let body = step_of(&session_id, &walk);
                state.guides.put(&owner, &session_id, walk, Instant::now());
                body
            }
            None => without_steps(&session_id, WHAT_TO_DO, false),
        }
    } else {
        let procedure = tokio::task::spawn_blocking({
            let (bot, message) = (bot.clone(), message.clone());
            move || bot.assistant.procedure(&message)
        })
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|e| {
            tracing::error!(error = %e, "searching the guides failed");
            ApiError::internal()
        })?;
        match procedure {
            Some(procedure) => {
                let walk = Walk::new(procedure.title, procedure.steps);
                let body = step_of(&session_id, &walk);
                state.guides.put(&owner, &session_id, walk, Instant::now());
                body
            }
            // Panduan tanpa daftar bernomor tetap bisa ditanyakan.
            None => {
                let question = Question {
                    message,
                    session_id: Some(session_id.clone()),
                    category: Category::Panduan,
                };
                let reply = answer(state, bot, owner.clone(), question).await?;
                let (reply, said) = whole(reply).await?;
                let found = reply["found"] == true;
                if found {
                    // "lanjut" sesudah ini tidak boleh meneruskan prosedur yang lama.
                    state.guides.remove(&owner, &session_id);
                }
                without_steps(&session_id, &said, found)
            }
        }
    };
    let say = body["answer"].as_str().unwrap_or_default().to_string();
    let body = state
        .with_voice(body, transcript, aloud.as_ref(), &say)
        .await;
    Ok(Json(body).into_response())
}

pub(super) async fn guide(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return no_store(e.into_response());
        }
    };
    let result = guided(&state, &caller, Request::from_parts(parts, body)).await;
    finish(result, caller)
}
