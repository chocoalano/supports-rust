//! Chatbot customer service berbasis dokumen (RAG).

pub mod assistant;
pub mod chunk;
pub mod embed;
pub mod llm;
pub mod session;
pub mod store;

use std::sync::Arc;

use crate::config::Settings;
use crate::manifest::{self, ChatModels};
use crate::vad;

/// Mengapa chatbot tidak bisa dipakai; `reason` dibaca pemanggil API.
#[derive(Debug)]
pub struct Unavailable {
    pub reason: &'static str,
    pub detail: String,
}

fn because<E: std::fmt::Display>(reason: &'static str) -> impl Fn(E) -> Unavailable {
    move |e| Unavailable {
        reason,
        detail: e.to_string(),
    }
}

/// Memeriksa model dan program model bahasa lalu memuat embedding. Tidak menulis apa pun.
pub fn load_embedder(settings: &Settings) -> Result<(embed::E5, ChatModels), Unavailable> {
    let models = manifest::verify_chat(&settings.model_dir, settings.chat_model.as_deref())
        .map_err(|e| Unavailable {
            reason: e.problem.reason(),
            detail: e.detail,
        })?;
    if !settings.llm_server.is_file() {
        return Err(Unavailable {
            reason: "llm_not_installed",
            detail: format!("{} not found", settings.llm_server.display()),
        });
    }
    let runtime =
        vad::load_runtime(&settings.ort_library).map_err(because("engine_not_installed"))?;
    let embedder = embed::E5::load(runtime, &models).map_err(because("embedding_failed"))?;
    Ok((embedder, models))
}

/// `load_embedder` ditambah basis pengetahuan di `FSA_KB_DIR`.
pub fn load(settings: &Settings) -> Result<(assistant::Assistant, ChatModels), Unavailable> {
    let (embedder, models) = load_embedder(settings)?;
    let store = store::Store::open(&settings.kb_dir)
        .map_err(|e| format!("{}: {e}", settings.kb_dir.display()))
        .map_err(because("kb_not_writable"))?;
    let assistant = assistant::Assistant::new(
        store,
        Arc::new(embedder),
        settings.chat_threshold,
        settings.chat_fallback.clone(),
    );
    Ok((assistant, models))
}
