//! Embedding multilingual-e5-small lewat `fastembed`, dari berkas model di folder paket.

use std::path::Path;
use std::sync::{Arc, Mutex};

use fastembed::{
    InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel,
};
use ort::environment::Environment;

use super::assistant::Embedder;
use crate::manifest::ChatModels;

pub struct E5 {
    /// Dipegang selama sesi hidup; pustakanya dimuat dari folder paket.
    _runtime: Arc<Environment>,
    name: String,
    model: Mutex<TextEmbedding>,
}

fn bytes(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

impl E5 {
    pub fn load(runtime: Arc<Environment>, models: &ChatModels) -> Result<Self, String> {
        let tokenizer = TokenizerFiles {
            tokenizer_file: bytes(&models.tokenizer)?,
            config_file: bytes(&models.config)?,
            special_tokens_map_file: bytes(&models.special_tokens)?,
            tokenizer_config_file: bytes(&models.tokenizer_config)?,
        };
        let model = UserDefinedEmbeddingModel::new(bytes(&models.onnx)?, tokenizer)
            .with_pooling(Pooling::Mean);
        let model = TextEmbedding::try_new_from_user_defined(model, InitOptionsUserDefined::new())
            .map_err(|e| format!("model embedding: {e}"))?;
        let embedder = Self {
            _runtime: runtime,
            name: format!("{}@{}", models.embedding.name, models.embedding.version),
            model: Mutex::new(model),
        };
        // Ketidakcocokan model terlihat saat start, bukan pada pertanyaan pertama.
        embedder.query("uji")?;
        Ok(embedder)
    }

    fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        let mut model = self.model.lock().unwrap_or_else(|e| e.into_inner());
        // Satu per satu: pada model int8, padding antar teks menggeser skornya.
        model
            .embed(texts, Some(1))
            .map_err(|e| format!("embedding: {e}"))
    }
}

impl Embedder for E5 {
    fn model(&self) -> &str {
        &self.name
    }

    // Awalan "query:" dan "passage:" adalah bagian dari cara model e5 dilatih.
    fn query(&self, text: &str) -> Result<Vec<f32>, String> {
        let mut vectors = self.embed(vec![format!("query: {text}")])?;
        vectors.pop().ok_or_else(|| "embedding kosong".into())
    }

    fn passages(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        self.embed(texts.iter().map(|t| format!("passage: {t}")).collect())
    }
}
