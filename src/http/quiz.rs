//! Bank soal (`/trainer/questions`) dan kuis (`/trainer/quiz`).

use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::chat::{Chatbot, checked, invalid, new_session_id};
use super::kb::finish;
use super::log::Caller;
use super::trainer::{ask_model, not_saved, run, with_bot};
use super::transcribe::drain;
use super::voice::Input;
use super::{AppState, no_store};
use crate::error::ApiError;
use crate::rag::store::{Category, Document};
use crate::trainer::judge;
use crate::trainer::questions::Question;
use crate::trainer::quiz::{Marked, Quiz, obviously, shuffle};

const MAX_BODY: usize = 64 << 10;
const MAX_TEXT_CHARS: usize = 2_000;
const DEFAULT_COUNT: u64 = 5;
const MAX_COUNT: u64 = 20;

pub(super) fn not_found(what: &str) -> ApiError {
    ApiError::new(404, "not_found", format!("No such {what}."))
}

fn document(bot: &Chatbot, id: &str) -> Result<Arc<Document>, ApiError> {
    bot.assistant
        .store
        .get(id)
        .ok_or_else(|| not_found("document"))
}

fn text(name: &str, value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > MAX_TEXT_CHARS {
        return Err(invalid(format!(
            "`{name}` must hold 1 to {MAX_TEXT_CHARS} characters."
        )));
    }
    Ok(value.to_string())
}

/// Key diperiksa sebelum isi dibaca. Mengembalikan pemanggil dan isi JSON-nya.
async fn read_json<T: DeserializeOwned>(
    state: &AppState,
    request: Request,
) -> Result<(Caller, Result<T, ApiError>), Response> {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return Err(no_store(e.into_response()));
        }
    };
    let parsed = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| invalid(format!("The body is not valid: {e}"))),
        Err(_) => Err(ApiError::new(
            413,
            "payload_too_large",
            "The body is too large.",
        )),
    };
    Ok((caller, parsed))
}

pub(super) async fn questions(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    with_bot(&state, &headers, |bot| {
        let questions = bot.assistant.questions.list();
        let total = questions.len();
        Ok(Json(json!({ "questions": questions, "total": total })).into_response())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    question: String,
    answer: String,
    document_id: Option<String>,
    category: Option<Category>,
}

/// Soal tulisan admin langsung dianggap disetujui.
pub(super) async fn write(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (caller, written) = match read_json::<Written>(&state, request).await {
        Ok(read) => read,
        Err(response) => return response,
    };
    run(&state, caller, move |bot| {
        let written = written?;
        let asked = text("question", &written.question)?;
        let answer = text("answer", &written.answer)?;
        let category = match &written.document_id {
            Some(id) => {
                let found = document(&bot, id)?.category;
                if written.category.is_some_and(|c| c != found) {
                    return Err(invalid("`category` differs from the document's."));
                }
                found
            }
            None => written.category.unwrap_or(Category::Pelatihan),
        };
        let question = Question::new(written.document_id, category, &asked, &answer, None, true);
        bot.assistant
            .questions
            .put(question.clone())
            .map_err(not_saved)?;
        Ok(Json(question).into_response())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generate {
    document_id: String,
    #[serde(default)]
    chunk: usize,
}

async fn drafted(
    state: &AppState,
    asked: Result<Generate, ApiError>,
) -> Result<Response, ApiError> {
    let bot = state.chatbot()?;
    let asked = asked?;
    let source = document(&bot, &asked.document_id)?;
    let chunks = source.chunks.len();
    let material = source
        .chunks
        .get(asked.chunk)
        .map(|c| c.text.clone())
        .ok_or_else(|| invalid(format!("`chunk` must be below {chunks}.")))?;
    let drafts = ask_model(state, bot.clone(), move |model| {
        judge::draft(model, &material)
    })
    .await?;
    let drafts = drafts
        .into_iter()
        .map(|d| {
            Question::new(
                Some(source.id.clone()),
                source.category,
                &d.question,
                &d.answer,
                Some(d.quote),
                false,
            )
        })
        .collect();
    let saved = tokio::task::spawn_blocking(move || bot.assistant.questions.draft(drafts))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(not_saved)?;
    Ok(Json(json!({
        "document_id": source.id,
        "chunk": asked.chunk,
        "chunks": chunks,
        "questions": saved,
    }))
    .into_response())
}

pub(super) async fn generate(State(state): State<Arc<AppState>>, request: Request) -> Response {
    match read_json::<Generate>(&state, request).await {
        Ok((caller, asked)) => finish(drafted(&state, asked).await, caller),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    question: Option<String>,
    answer: Option<String>,
    approved: Option<bool>,
}

pub(super) async fn change(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (caller, change) = match read_json::<Change>(&state, request).await {
        Ok(read) => read,
        Err(response) => return response,
    };
    run(&state, caller, move |bot| {
        let change = change?;
        let question = change.question.map(|q| text("question", &q)).transpose()?;
        let answer = change.answer.map(|a| text("answer", &a)).transpose()?;
        bot.assistant
            .questions
            .update(&id, question, answer, change.approved)
            .map_err(not_saved)?
            .map(|q| Json(q).into_response())
            .ok_or_else(|| not_found("question"))
    })
    .await
}

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_bot(&state, &headers, move |bot| {
        match bot.assistant.questions.delete(&id).map_err(not_saved)? {
            true => Ok(Json(json!({ "deleted": id })).into_response()),
            false => Err(not_found("question")),
        }
    })
    .await
}

/// Banyaknya soal yang diminta.
pub(super) fn count_of(input: &mut Input, default: u64) -> Result<usize, ApiError> {
    let count = input.number("count")?.unwrap_or(default);
    if !(1..=MAX_COUNT).contains(&count) {
        return Err(invalid(format!("`count` must be 1 to {MAX_COUNT}.")));
    }
    Ok(count as usize)
}

fn announced(quiz: &Quiz) -> String {
    let question = quiz.current().map_or("", |(q, _)| q.as_str());
    format!(
        "Soal {} dari {}: {question}",
        quiz.marked.len() + 1,
        quiz.questions.len()
    )
}

pub(super) async fn spoken_reply(
    state: &AppState,
    mut input: Input,
    reply: impl AsyncFnOnce(&mut Input) -> Result<(Value, Option<String>), ApiError>,
) -> Result<Response, ApiError> {
    let aloud = state.aloud(&mut input)?;
    let (body, transcript) = reply(&mut input).await?;
    let say = body["answer"].as_str().unwrap_or_default().to_string();
    let body = state
        .with_voice(body, transcript, aloud.as_ref(), &say)
        .await;
    Ok(Json(body).into_response())
}

async fn started(
    state: &Arc<AppState>,
    owner: &str,
    request: Request,
) -> Result<Response, ApiError> {
    let bot = state.chatbot()?;
    let input = Input::read(state, request).await?;
    spoken_reply(state, input, async |input| {
        let category = match input.text("category")? {
            Some(name) => Category::parse(&name)
                .ok_or_else(|| invalid("`category` must be cs, pelatihan or panduan."))?,
            None => Category::Pelatihan,
        };
        let document_id = input.text("document_id")?;
        let count = count_of(input, DEFAULT_COUNT)?;
        let mut questions: Vec<(String, String)> = bot
            .assistant
            .questions
            .list()
            .into_iter()
            .filter(|q| q.approved && q.category == category)
            .filter(|q| document_id.is_none() || q.document_id == document_id)
            .map(|q| (q.question, q.answer))
            .collect();
        if questions.is_empty() {
            return Err(ApiError::new(
                422,
                "no_questions",
                "There are no approved questions for this quiz yet.",
            ));
        }
        shuffle(&mut questions);
        questions.truncate(count);
        let quiz = Quiz {
            questions,
            marked: Vec::new(),
        };
        let session_id = new_session_id()?;
        let body = json!({
            "session_id": session_id,
            "answer": announced(&quiz),
            "question": quiz.questions[0].0,
            "number": 1,
            "total": quiz.questions.len(),
        });
        state.quizzes.put(owner, &session_id, quiz, Instant::now());
        Ok((body, None))
    })
    .await
}

async fn answered(
    state: &Arc<AppState>,
    owner: &str,
    session_id: &str,
    request: Request,
) -> Result<Response, ApiError> {
    let bot = state.chatbot()?;
    let input = Input::read(state, request).await?;
    spoken_reply(state, input, async |input| {
        let mut quiz = state
            .quizzes
            .get(owner, session_id, Instant::now())
            .ok_or_else(|| not_found("quiz session"))?;
        let (message, transcript) = state.said(input).await?;
        let (given, _) = checked(&message, Some(session_id.to_string()))?;
        let (question, reference) = quiz
            .current()
            .cloned()
            .ok_or_else(|| not_found("quiz session"))?;
        let correct = match obviously(&reference, &given) {
            Some(verdict) => verdict,
            // Sesi baru diubah setelah nilainya pasti, jadi kegagalan bisa diulang.
            None => {
                let (question, reference, given) =
                    (question.clone(), reference.clone(), given.clone());
                ask_model(state, bot.clone(), move |model| {
                    judge::same_answer(model, &question, &reference, &given)
                })
                .await?
            }
        };
        quiz.marked.push(Marked { given, correct });

        let total = quiz.questions.len();
        let done = quiz.current().is_none();
        let mut say = match correct {
            true => "Benar.".to_string(),
            false => format!(
                "Belum tepat. Jawaban yang benar: {}.",
                reference.trim_end_matches('.')
            ),
        };
        let mut body = json!({
            "session_id": session_id,
            "correct": correct,
            "reference_answer": reference,
            "question": quiz.current().map(|(q, _)| q),
            "number": (quiz.marked.len() + 1).min(total),
            "total": total,
            "done": done,
            "score": { "correct": quiz.correct(), "total": total },
        });
        if done {
            say.push_str(&format!(
                " Kuis selesai. Nilai Anda {} dari {total}.",
                quiz.correct()
            ));
            let review: Vec<Value> = quiz
                .questions
                .iter()
                .zip(&quiz.marked)
                .filter(|(_, marked)| !marked.correct)
                .map(|((question, reference), marked)| {
                    json!({
                        "question": question,
                        "reference_answer": reference,
                        "your_answer": marked.given,
                    })
                })
                .collect();
            body["review"] = review.into();
            state.quizzes.remove(owner, session_id);
        } else {
            say.push(' ');
            say.push_str(&announced(&quiz));
            state.quizzes.put(owner, session_id, quiz, Instant::now());
        }
        body["answer"] = say.into();
        Ok((body, transcript))
    })
    .await
}

pub(super) async fn start(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return no_store(e.into_response());
        }
    };
    let result = started(&state, &caller.label, Request::from_parts(parts, body)).await;
    finish(result, caller)
}

pub(super) async fn answer(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let caller = match state.guard(&parts.headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&parts.headers, body).await;
            return no_store(e.into_response());
        }
    };
    let result = answered(&state, &caller.label, &id, Request::from_parts(parts, body)).await;
    finish(result, caller)
}
