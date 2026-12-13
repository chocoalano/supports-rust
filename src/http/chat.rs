//! `POST /chat`: menjawab dari basis pengetahuan, sekaligus atau dialirkan (SSE).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::log::Meta;
use super::transcribe::drain;
use super::voice::{Aloud, Input};
use super::{AppState, no_store, now};
use crate::error::ApiError;
use crate::rag::assistant::{self, Assistant, Generator, Plan};
use crate::rag::session::{Pending, Turn};
use crate::rag::store::{Category, Hit};
use crate::tts;

/// Kalimat lebih panjang dari ini dibacakan dalam beberapa potong.
const SENTENCE_CHARS: usize = 300;
const MAX_MESSAGE_CHARS: usize = 2_000;
const MAX_SESSION_ID: usize = 64;

pub(super) struct Chatbot {
    pub assistant: Assistant,
    pub generator: Arc<dyn Generator>,
}

#[derive(Clone)]
pub(super) enum ChatState {
    Loading,
    Ready(Arc<Chatbot>),
    Failed(&'static str),
}

impl AppState {
    pub(super) fn chatbot(&self) -> Result<Arc<Chatbot>, ApiError> {
        if !self.settings.chat_enabled {
            return Err(ApiError::new(
                503,
                "chat_disabled",
                "The chatbot is disabled on this service.",
            ));
        }
        let unavailable = |reason: &str| {
            ApiError::new(503, "chat_unavailable", "The chatbot is not available.")
                .with("reason", reason)
        };
        match &*self.chat.read().unwrap_or_else(|e| e.into_inner()) {
            ChatState::Ready(bot) => Ok(bot.clone()),
            ChatState::Loading => Err(unavailable("loading")),
            ChatState::Failed(reason) => Err(unavailable(reason)),
        }
    }
}

pub(super) fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "invalid_request", message)
}

pub(super) struct Question {
    pub message: String,
    pub session_id: Option<String>,
    /// Dokumen mana yang boleh dipakai menjawab.
    pub category: Category,
}

#[derive(Serialize)]
struct Source {
    id: String,
    title: String,
    source: String,
    chunk: usize,
    score: f32,
}

impl From<Hit> for Source {
    fn from(hit: Hit) -> Self {
        Source {
            id: hit.document_id,
            title: hit.title,
            source: hit.source,
            chunk: hit.chunk,
            score: hit.score,
        }
    }
}

enum Piece {
    Token(String),
    Done { answer: String, found: bool },
    Failed,
}

pub(super) struct Reply {
    session_id: String,
    /// Dugaan sebelum model menjawab; kepastiannya ada di `Piece::Done`.
    found: bool,
    sources: Vec<Source>,
    pieces: UnboundedReceiver<Piece>,
}

pub(super) fn new_session_id() -> Result<String, ApiError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ApiError::internal())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn valid_session_id(id: &str) -> bool {
    (1..=MAX_SESSION_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) fn generation_failed() -> ApiError {
    ApiError::new(
        502,
        "generation_failed",
        "The language model could not produce an answer.",
    )
}

/// Pesan yang sudah dirapikan dan `session_id` yang sah (dibuatkan bila tidak dikirim).
pub(super) fn checked(
    message: &str,
    session_id: Option<String>,
) -> Result<(String, String), ApiError> {
    let message = message.trim().to_string();
    if message.is_empty() || message.chars().count() > MAX_MESSAGE_CHARS {
        return Err(invalid(format!(
            "`message` must hold 1 to {MAX_MESSAGE_CHARS} characters."
        )));
    }
    let session_id = match session_id {
        Some(id) if valid_session_id(&id) => id,
        Some(_) => {
            return Err(invalid(
                "`session_id` must be 1 to 64 letters, digits, dots, dashes, or underscores.",
            ));
        }
        None => new_session_id()?,
    };
    Ok((message, session_id))
}

/// Riwayat tanya materi dan panduan tidak bercampur dengan percakapan pelanggan.
pub(super) fn owner(caller: &str, category: Category) -> String {
    match category {
        Category::Cs => caller.to_string(),
        Category::Pelatihan => format!("{caller}\npelatihan"),
        Category::Panduan => format!("{caller}\npanduan"),
    }
}

/// Pertanyaannya sendiri tidak pernah masuk log.
fn missed(bot: &Chatbot, question: &str) {
    if let Err(e) = bot.assistant.unanswered.record(question, now()) {
        tracing::warn!(error = %e, "an unanswered question could not be saved");
    }
}

/// Menyusun jawaban; potongannya mengalir lewat kanal, sehingga model berhenti begitu
/// penerimanya dijatuhkan.
pub(super) async fn answer(
    state: &AppState,
    bot: Arc<Chatbot>,
    caller: String,
    question: Question,
) -> Result<Reply, ApiError> {
    let category = question.category;
    let (message, session_id) = checked(&question.message, question.session_id)?;
    let history = state.sessions.history(&caller, &session_id, Instant::now());
    let pending = state
        .sessions
        .take_pending(&caller, &session_id, Instant::now())
        .filter(|_| category == Category::Cs);
    // `again` menandai balasan atas pertanyaan balik: tidak ditanya dua kali.
    let (plan, message, again) = tokio::task::spawn_blocking({
        let (bot, message) = (bot.clone(), message.clone());
        let collect = state.settings.unanswered_enabled && category == Category::Cs;
        move || -> Result<_, String> {
            if let Some(pending) = pending
                && let Some((plan, asked)) = bot
                    .assistant
                    .resume(category, &pending, &message, &history)?
            {
                return Ok((plan, asked, true));
            }
            let plan = bot.assistant.plan(category, &message, &history)?;
            if collect && matches!(plan, Plan::NotFound { .. }) {
                missed(&bot, &message);
            }
            Ok((plan, message, false))
        }
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|e| {
        tracing::error!(error = %e, "knowledge base search failed");
        ApiError::internal()
    })?;

    let (send, pieces) = unbounded_channel();
    let (messages, sources) = match plan {
        Plan::Corrected { answer } => {
            let turn = Turn {
                question: message,
                answer: answer.clone(),
            };
            state
                .sessions
                .remember(&caller, &session_id, turn, Instant::now());
            let _ = send.send(Piece::Token(answer.clone()));
            let _ = send.send(Piece::Done {
                answer,
                found: true,
            });
            return Ok(Reply {
                session_id,
                found: true,
                sources: Vec::new(),
                pieces,
            });
        }
        Plan::NotFound { .. } => {
            let fallback = if category == Category::Cs && !again {
                let pending = Pending {
                    question: message,
                    choices: Vec::new(),
                };
                state
                    .sessions
                    .ask(&caller, &session_id, pending, Instant::now());
                assistant::ASK_DETAIL.to_string()
            } else {
                bot.assistant.fallback(category).to_string()
            };
            let _ = send.send(Piece::Token(fallback.clone()));
            let _ = send.send(Piece::Done {
                answer: fallback,
                found: false,
            });
            return Ok(Reply {
                session_id,
                found: false,
                sources: Vec::new(),
                pieces,
            });
        }
        Plan::Answer { messages, sources } => (messages, sources),
    };

    let permit = state.chat_gate.acquire().await?;
    let sessions = state.sessions.clone();
    let session = session_id.clone();
    let collect = state.settings.unanswered_enabled && category == Category::Cs && !again;
    let offered = assistant::choices(&sources);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut text = String::new();
        let mut sent = 0;
        let result = bot.generator.generate(&messages, &mut |part| {
            text.push_str(part);
            let safe = assistant::shown(&text);
            if safe <= sent {
                return !send.is_closed();
            }
            let piece = text[sent..safe].to_string();
            sent = safe;
            send.send(Piece::Token(piece)).is_ok()
        });
        if send.is_closed() {
            return;
        }
        if let Err(e) = result {
            tracing::error!(error = %e, "answer generation failed");
            let _ = send.send(Piece::Failed);
            return;
        }
        let said = text[..sent].chars().any(char::is_alphanumeric);
        let held = text[sent..].to_string();
        let text = text.trim();
        let found = !text.is_empty() && !bot.assistant.declined(category, text);
        let answer = if found {
            let turn = Turn {
                question: message,
                answer: text.to_string(),
            };
            sessions.remember(&caller, &session, turn, Instant::now());
            if !held.is_empty() {
                let _ = send.send(Piece::Token(held));
            }
            text.to_string()
        } else {
            if collect {
                missed(&bot, &message);
            }
            let fallback = if category == Category::Cs && !again {
                let titles: Vec<&str> = offered.iter().map(|c| c.title.as_str()).collect();
                let text = assistant::clarification(&titles);
                let pending = Pending {
                    question: message,
                    choices: offered,
                };
                sessions.ask(&caller, &session, pending, Instant::now());
                text
            } else {
                bot.assistant.fallback(category).to_string()
            };
            if !said {
                let _ = send.send(Piece::Token(fallback.clone()));
            }
            fallback
        };
        let _ = send.send(Piece::Done { answer, found });
    });
    Ok(Reply {
        session_id,
        found: true,
        sources: sources.into_iter().map(Source::from).collect(),
        pieces,
    })
}

/// Menunggu jawaban lengkap: (isi respons, teks jawabannya).
pub(super) async fn whole(mut reply: Reply) -> Result<(Value, String), ApiError> {
    loop {
        match reply.pieces.recv().await {
            Some(Piece::Token(_)) => {}
            Some(Piece::Done { answer, found }) => {
                if !found {
                    reply.sources.clear();
                }
                let body = json!({
                    "answer": answer,
                    "found": found,
                    "session_id": reply.session_id,
                    "sources": reply.sources,
                });
                return Ok((body, answer));
            }
            Some(Piece::Failed) | None => return Err(generation_failed()),
        }
    }
}

fn event(name: &str, data: Value) -> Result<Event, Infallible> {
    Ok(Event::default().event(name).data(data.to_string()))
}

struct Streaming {
    state: Arc<AppState>,
    pieces: Option<UnboundedReceiver<Piece>>,
    aloud: Option<Aloud>,
    /// Jawaban yang belum membentuk kalimat utuh.
    unsaid: String,
    sentences: VecDeque<String>,
    spoken: usize,
    /// Event penutup, dikirim sesudah semua kalimat dibacakan.
    closing: Option<Result<Event, Infallible>>,
}

impl Streaming {
    fn hear(&mut self, finished: bool) {
        if self.aloud.is_none() {
            return;
        }
        let ready = if finished {
            std::mem::take(&mut self.unsaid)
        } else {
            tts::text::take_complete(&mut self.unsaid)
        };
        self.sentences
            .extend(tts::text::sentences(&ready, SENTENCE_CHARS));
    }

    /// Event berikutnya, atau `None` bila aliran selesai. Teks selalu didahulukan; suara
    /// tiap kalimat menyusul.
    async fn next(mut self) -> Option<(Result<Event, Infallible>, Self)> {
        if let (Some(sentence), Some(aloud)) = (self.sentences.pop_front(), &self.aloud) {
            let next = match self.state.read_aloud(aloud, &sentence).await {
                Ok(mut audio) => {
                    audio["index"] = self.spoken.into();
                    self.spoken += 1;
                    event("audio", audio)
                }
                Err(e) => {
                    self.aloud = None;
                    self.sentences.clear();
                    event("audio_error", json!({ "code": e.code }))
                }
            };
            return Some((next, self));
        }
        let Some(pieces) = &mut self.pieces else {
            return self.closing.take().map(|closing| (closing, self));
        };
        match pieces.recv().await {
            Some(Piece::Token(text)) => {
                self.unsaid.push_str(&text);
                self.hear(false);
                Some((event("token", json!({ "text": text })), self))
            }
            Some(Piece::Done { answer, found }) => {
                self.pieces = None;
                self.hear(true);
                self.closing = Some(event("done", json!({ "answer": answer, "found": found })));
                Box::pin(self.next()).await
            }
            Some(Piece::Failed) | None => {
                self.pieces = None;
                self.sentences.clear();
                let e = generation_failed();
                let error = event("error", json!({ "code": e.code, "message": e.message }));
                Some((error, self))
            }
        }
    }
}

fn streamed(
    state: Arc<AppState>,
    reply: Reply,
    transcript: Option<String>,
    aloud: Option<Aloud>,
) -> Response {
    let mut meta = json!({
        "session_id": reply.session_id,
        "found": reply.found,
        "sources": reply.sources,
    });
    if let Some(transcript) = transcript {
        meta["transcript"] = transcript.into();
    }
    let rest = stream::unfold(
        Streaming {
            state,
            pieces: Some(reply.pieces),
            aloud,
            unsaid: String::new(),
            sentences: VecDeque::new(),
            spoken: 0,
            closing: None,
        },
        Streaming::next,
    );
    Sse::new(stream::iter([event("meta", meta)]).chain(rest))
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn wants_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"))
}

pub(super) async fn chat(State(state): State<Arc<AppState>>, request: Request) -> Response {
    converse(state, request, Category::Cs).await
}

/// `POST /trainer/ask`: sama seperti chat, dari materi pelatihan.
pub(super) async fn ask(State(state): State<Arc<AppState>>, request: Request) -> Response {
    converse(state, request, Category::Pelatihan).await
}

async fn converse(state: Arc<AppState>, request: Request, category: Category) -> Response {
    let headers = request.headers().clone();
    let caller = match state.guard(&headers) {
        Ok(caller) => caller,
        Err(e) => {
            drain(&headers, request.into_body()).await;
            return no_store(e.into_response());
        }
    };
    let handled = async {
        let bot = match state.chatbot() {
            Ok(bot) => bot,
            Err(e) => {
                drain(&headers, request.into_body()).await;
                return Err(e);
            }
        };
        let mut input = Input::read(&state, request).await?;
        let aloud = state.aloud(&mut input)?;
        let session_id = input.text("session_id")?;
        let stream = input.flag("stream")? || wants_stream(&headers);
        let (message, transcript) = state.said(&mut input).await?;
        input.done()?;
        let question = Question {
            message,
            session_id,
            category,
        };
        let owner = owner(&caller.label, category);
        let reply = answer(&state, bot, owner, question).await?;
        if stream {
            Ok(streamed(state.clone(), reply, transcript, aloud))
        } else {
            let (body, said) = whole(reply).await?;
            let body = state
                .with_voice(body, transcript, aloud.as_ref(), &said)
                .await;
            Ok(Json(body).into_response())
        }
    };
    let mut response = handled.await.unwrap_or_else(ApiError::into_response);
    response.extensions_mut().insert(Meta {
        caller,
        audio_seconds: None,
    });
    no_store(response)
}
