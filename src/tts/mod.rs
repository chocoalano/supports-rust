//! Text-to-speech lokal.

pub mod engine;
pub mod mp3;
pub mod text;

use std::sync::atomic::AtomicBool;

use crate::config::Settings;
use crate::{manifest, vad};

/// Audio mono.
#[derive(Debug, Clone, PartialEq)]
pub struct Pcm {
    pub samples: Vec<f32>,
    pub rate: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Voice {
    pub id: &'static str,
    pub label: &'static str,
    pub language: &'static str,
    pub gender: &'static str,
}

/// Nama suara sama dengan layanan lama, sehingga pemanggil tidak perlu diubah.
pub const VOICES: [Voice; 3] = [
    Voice {
        id: "default",
        label: "Bahasa Indonesia - Default",
        language: "id-ID",
        gender: "male",
    },
    Voice {
        id: "id_male",
        label: "Bahasa Indonesia - Pria",
        language: "id-ID",
        gender: "male",
    },
    Voice {
        id: "id_female",
        label: "Bahasa Indonesia - Wanita",
        language: "id-ID",
        gender: "female",
    },
];

/// Memeriksa model suara lalu memuatnya. Error: (kode `reason`, rincian untuk log).
pub fn load(settings: &Settings) -> Result<engine::Supertonic, (&'static str, String)> {
    let models =
        manifest::verify_tts(&settings.model_dir).map_err(|e| (e.problem.reason(), e.detail))?;
    let environment =
        vad::load_runtime(&settings.ort_library).map_err(|e| ("engine_not_installed", e))?;
    engine::Supertonic::load(environment, &models).map_err(|e| ("engine_failed_to_load", e))
}

pub trait Synthesizer: Send + Sync {
    /// `voice` salah satu id di [`VOICES`]; `speed` 1.0 = biasa.
    fn synthesize(
        &self,
        text: &str,
        voice: &str,
        speed: f32,
        cancel: &AtomicBool,
    ) -> Result<Pcm, String>;
}
