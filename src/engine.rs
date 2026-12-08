//! Batas antara API HTTP dan mesin transkripsi.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    /// Detik pada audio asli.
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Recognition {
    pub language: Option<String>,
    /// Hanya terisi bila bahasa dideteksi, bukan diminta.
    pub language_probability: Option<f64>,
    pub segments: Vec<Segment>,
}

#[derive(Debug)]
pub enum EngineError {
    Cancelled,
    /// Pesan untuk log; tidak pernah memuat audio atau transkrip.
    Failed(String),
}

pub trait Engine: Send + Sync {
    /// `samples`: mono 16 kHz. Bekerja sinkron sampai selesai atau `cancel` menjadi true.
    fn recognize(
        &self,
        samples: &[f32],
        language: Option<&str>,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Recognition, EngineError>;
}
