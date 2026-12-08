//! `/trainer/roleplay`: karyawan berlatih membalas pelanggan.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::chat::{checked, invalid, new_session_id};
use super::kb::finish as respond;
use super::quiz::{count_of, not_found, spoken_reply};
use super::trainer::ask_model;
use super::transcribe::drain;
use super::voice::Input;
use super::{AppState, no_store};
use crate::error::ApiError;
use crate::rag::store::Category;
use crate::trainer::judge;
use crate::trainer::quiz::{obviously, shuffle};
use crate::trainer::roleplay::{RolePlay, Turn};

const DEFAULT_CUSTOMERS: u64 = 3;

async fn started(
    state: &Arc<AppState>,
    owner: &str,
    request: Request,
) -> Result<Response, ApiError> {
    let bot = state.chatbot()?;
    let input = Input::read(state, request).await?;
    spoken_reply(state, input, async |input| {
        let document_id = input.text("document_id")?;
        let count = count_of(input, DEFAULT_CUSTOMERS)?;
        let mut questions: Vec<(String, String)> = bot
            .assistant
            .questions
            .list()
            .into_iter()
            .filter(|q| q.approved && q.category == Category::Cs)
            .filter(|q| document_id.is_none() || q.document_id == document_id)
            .map(|q| (q.question, q.answer))
            .collect();
        if questions.is_empty() {
            return Err(ApiError::new(
                422,
                "no_questions",
                "Approve some `cs` questions before practising.",
            ));
        }
        shuffle(&mut questions);
        questions.truncate(count);
        let asked = questions[0].0.clone();
        let opening = ask_model(state, bot.clone(), move |model| {
            judge::as_customer(model, &asked)
        })
        .await?;
        let session_id = new_session_id()?;
        let body = json!({
            "session_id": session_id,
            "answer": opening,
            "number": 1,
            "total": questions.len(),
        });
        let session = RolePlay {
            questions,
            turns: Vec::new(),
            waiting: Some(opening),
        };
        state
            .roleplays
            .put(owner, &session_id, session, Instant::now());
        Ok((body, None))
    })
    .await
}

fn session(state: &AppState, owner: &str, id: &str) -> Result<RolePlay, ApiError> {
    state
        .roleplays
        .get(owner, id, Instant::now())
        .ok_or_else(|| not_found("practice session"))
}

async fn replied(
    state: &Arc<AppState>,
    owner: &str,
    session_id: &str,
    request: Request,
) -> Result<Response, ApiError> {
    let bot = state.chatbot()?;
    let input = Input::read(state, request).await?;
    spoken_reply(state, input, async |input| {
        let mut practice = session(state, owner, session_id)?;
        let over = || invalid("There are no more customers; call `finish`.");
        let customer = practice.waiting.clone().ok_or_else(over)?;
        let (message, transcript) = state.said(input).await?;
        let (reply, _) = checked(&message, Some(session_id.to_string()))?;
        let (question, reference) = practice
            .questions
            .get(practice.turns.len())
            .cloned()
            .ok_or_else(over)?;

        let known = obviously(&reference, &reply);
        let (question, key, given) = (question, reference.clone(), reply.clone());
        let (sesuai_sop, sopan) = ask_model(state, bot.clone(), move |model| {
            let sesuai_sop = match known {
                Some(verdict) => verdict,
                None => judge::follows_sop(model, &question, &key, &given)?,
            };
            Ok((sesuai_sop, judge::polite(model, &given)?))
        })
        .await?;
        practice.turns.push(Turn {
            customer,
            reply,
            sesuai_sop,
            sopan,
            reference_answer: reference.clone(),
        });

        let next = practice
            .questions
            .get(practice.turns.len())
            .map(|(q, _)| q.clone());
        practice.waiting = match next {
            // Penilaian sudah jadi; bila model gagal menyusun pesan, soalnya dipakai.
            Some(question) => {
                let asked = question.clone();
                Some(
                    ask_model(state, bot.clone(), move |model| {
                        judge::as_customer(model, &asked)
                    })
                    .await
                    .unwrap_or(question),
                )
            }
            None => None,
        };
        let total = practice.questions.len();
        let say = practice
            .waiting
            .clone()
            .unwrap_or_else(|| "Latihan selesai.".into());
        let body = json!({
            "session_id": session_id,
            "answer": say,
            "sesuai_sop": sesuai_sop,
            "sopan": sopan,
            "reference_answer": reference,
            "number": (practice.turns.len() + 1).min(total),
            "total": total,
            "done": practice.waiting.is_none(),
        });
        state
            .roleplays
            .put(owner, session_id, practice, Instant::now());
        Ok((body, transcript))
    })
    .await
}

async fn finished(
    state: &Arc<AppState>,
    owner: &str,
    session_id: &str,
    request: Request,
) -> Result<Response, ApiError> {
    state.chatbot()?;
    let input = Input::read(state, request).await?;
    spoken_reply(state, input, async |_| {
        let practice = session(state, owner, session_id)?;
        let count = |good: fn(&Turn) -> bool| practice.turns.iter().filter(|t| good(t)).count();
        let body: Value = json!({
            "session_id": session_id,
            "answer": practice.summary(),
            "replies": practice.turns.len(),
            "total": practice.questions.len(),
            "sesuai_sop": count(|t| t.sesuai_sop),
            "sopan": count(|t| t.sopan),
            "turns": practice.turns,
        });
        state.roleplays.remove(owner, session_id);
        Ok((body, None))
    })
    .await
}

/// Key diperiksa sebelum isi permintaan dibaca.
macro_rules! guarded {
    ($state:ident, $request:ident, |$caller:ident, $checked:ident| $work:expr) => {{
        let (parts, body) = $request.into_parts();
        let $caller = match $state.guard(&parts.headers) {
            Ok(caller) => caller,
            Err(e) => {
                drain(&parts.headers, body).await;
                return no_store(e.into_response());
            }
        };
        let $checked = Request::from_parts(parts, body);
        let result = $work.await;
        respond(result, $caller)
    }};
}

pub(super) async fn start(State(state): State<Arc<AppState>>, request: Request) -> Response {
    guarded!(state, request, |caller, checked_request| started(
        &state,
        &caller.label,
        checked_request
    ))
}

pub(super) async fn reply(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    guarded!(state, request, |caller, checked_request| replied(
        &state,
        &caller.label,
        &id,
        checked_request
    ))
}

pub(super) async fn finish(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    guarded!(state, request, |caller, checked_request| finished(
        &state,
        &caller.label,
        &id,
        checked_request
    ))
}
