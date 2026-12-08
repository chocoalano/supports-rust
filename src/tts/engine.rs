//! Supertonic 3 di atas ONNX Runtime, diadaptasi dari contoh Rust resminya (lisensi MIT):
//! https://github.com/supertone-inc/supertonic/tree/main/rust
//!
//! Empat model berurutan: perkiraan durasi, penyandi teks, penghilang derau bertahap, dan
//! vocoder. Modelnya berlisensi OpenRAIL-M.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use super::{Pcm, Synthesizer, VOICES, text};
use crate::manifest::TtsModels;

/// Panjang potongan yang dianjurkan model (karakter).
const CHUNK_CHARS: usize = 300;
/// Langkah penghilangan derau; lebih banyak lebih halus tetapi lebih lambat.
const STEPS: usize = 8;
/// Kecepatan bawaan contoh resmi.
const NATURAL_SPEED: f32 = 1.05;
/// Jeda antar potongan (detik).
const GAP: f32 = 0.3;

#[derive(Deserialize)]
struct Config {
    ae: Autoencoder,
    ttl: Latent,
}

#[derive(Deserialize)]
struct Autoencoder {
    sample_rate: u32,
    base_chunk_size: usize,
}

#[derive(Deserialize)]
struct Latent {
    chunk_compress_factor: usize,
    latent_dim: usize,
}

#[derive(Deserialize)]
struct StyleFile {
    style_ttl: StylePart,
    style_dp: StylePart,
}

#[derive(Deserialize)]
struct StylePart {
    data: Vec<Vec<Vec<f32>>>,
    dims: Vec<usize>,
}

#[derive(Clone)]
struct Matrix {
    shape: Vec<usize>,
    data: Vec<f32>,
}

impl From<StylePart> for Matrix {
    fn from(part: StylePart) -> Self {
        Matrix {
            shape: part.dims,
            data: part.data.into_iter().flatten().flatten().collect(),
        }
    }
}

struct Style {
    ttl: Matrix,
    dp: Matrix,
}

struct Sessions {
    duration: Session,
    text_encoder: Session,
    vector_estimator: Session,
    vocoder: Session,
}

pub struct Supertonic {
    _environment: Arc<Environment>,
    config: Config,
    indexer: Vec<i64>,
    male: Style,
    female: Style,
    /// `Session::run` butuh akses eksklusif; satu sintesis pada satu waktu.
    sessions: Mutex<Sessions>,
}

fn failed(e: impl std::fmt::Display) -> String {
    format!("TTS: {e}")
}

fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = std::fs::read(path).map_err(failed)?;
    serde_json::from_slice(&bytes).map_err(failed)
}

fn session(path: &Path) -> Result<Session, String> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    Session::builder()
        .map_err(failed)?
        .with_intra_threads(threads)
        .map_err(failed)?
        .commit_from_file(path)
        .map_err(failed)
}

fn tensor(shape: Vec<usize>, data: Vec<f32>) -> Result<Tensor<f32>, String> {
    Tensor::from_array((shape, data)).map_err(failed)
}

/// Pra-pemrosesan seperti contoh resmi: bentuk NFKD, tanpa emoji, diakhiri tanda baca,
/// dan diapit penanda bahasa.
fn prepare(chunk: &str) -> String {
    let mut text: String = chunk
        .nfkd()
        .filter(|c| !matches!(*c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF))
        .map(|c| match c {
            '–' | '—' | '‑' => '-',
            '“' | '”' => '"',
            '‘' | '’' | '´' | '`' => '\'',
            '_' | '[' | ']' | '|' | '/' | '#' | '→' | '←' => ' ',
            other => other,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !text.ends_with(['.', '!', '?', ';', ':', ',', '"', '\'', ')']) {
        text.push('.');
    }
    format!("<id>{text}</id>")
}

/// Derau normal baku (Box-Muller di atas xorshift).
fn noise(count: usize) -> Result<Vec<f32>, String> {
    let mut seed = [0u8; 8];
    getrandom::fill(&mut seed).map_err(failed)?;
    let mut state = u64::from_le_bytes(seed) | 1;
    let mut uniform = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        ((state >> 11) as f64 / (1u64 << 53) as f64).max(f64::MIN_POSITIVE)
    };
    Ok((0..count)
        .map(|_| {
            let radius = (-2.0 * uniform().ln()).sqrt();
            (radius * (std::f64::consts::TAU * uniform()).cos()) as f32
        })
        .collect())
}

impl Supertonic {
    /// Memuat model dan mengucapkan satu kata, supaya ketidakcocokan terlihat saat start.
    pub fn load(environment: Arc<Environment>, models: &TtsModels) -> Result<Self, String> {
        let style = |path: &Path| -> Result<Style, String> {
            let file: StyleFile = json(path)?;
            Ok(Style {
                ttl: file.style_ttl.into(),
                dp: file.style_dp.into(),
            })
        };
        let voice = Self {
            _environment: environment,
            config: json(&models.config)?,
            indexer: json(&models.indexer)?,
            male: style(&models.male)?,
            female: style(&models.female)?,
            sessions: Mutex::new(Sessions {
                duration: session(&models.duration)?,
                text_encoder: session(&models.text_encoder)?,
                vector_estimator: session(&models.vector_estimator)?,
                vocoder: session(&models.vocoder)?,
            }),
        };
        voice.synthesize("Siap.", "default", 1.0, &AtomicBool::new(false))?;
        Ok(voice)
    }

    fn infer(
        &self,
        sessions: &mut Sessions,
        chunk: &str,
        style: &Style,
        speed: f32,
        cancel: &AtomicBool,
    ) -> Result<Vec<f32>, String> {
        // Karakter di luar kamus model dibuang.
        let ids: Vec<i64> = prepare(chunk)
            .chars()
            .filter_map(|c| self.indexer.get(c as usize).copied())
            .filter(|id| *id >= 0)
            .collect();
        let length = ids.len();
        let ids = || Tensor::from_array((vec![1, length], ids.clone())).map_err(failed);
        let mask = || tensor(vec![1, 1, length], vec![1.0; length]);
        let style_ttl = || tensor(style.ttl.shape.clone(), style.ttl.data.clone());

        let outputs = sessions
            .duration
            .run(ort::inputs![
                "text_ids" => ids()?,
                "style_dp" => tensor(style.dp.shape.clone(), style.dp.data.clone())?,
                "text_mask" => mask()?,
            ])
            .map_err(failed)?;
        let (_, duration) = outputs["duration"]
            .try_extract_tensor::<f32>()
            .map_err(failed)?;
        let seconds = duration.first().copied().unwrap_or(0.0) / speed;
        drop(outputs);

        let outputs = sessions
            .text_encoder
            .run(ort::inputs![
                "text_ids" => ids()?,
                "style_ttl" => style_ttl()?,
                "text_mask" => mask()?,
            ])
            .map_err(failed)?;
        let (shape, data) = outputs["text_emb"]
            .try_extract_tensor::<f32>()
            .map_err(failed)?;
        let embedding = Matrix {
            shape: shape.iter().map(|d| *d as usize).collect(),
            data: data.to_vec(),
        };
        drop(outputs);

        let rate = self.config.ae.sample_rate;
        let samples = (seconds * rate as f32) as usize;
        let step = self.config.ae.base_chunk_size * self.config.ttl.chunk_compress_factor;
        let frames = samples.div_ceil(step.max(1)).max(1);
        let channels = self.config.ttl.latent_dim * self.config.ttl.chunk_compress_factor;
        let shape = vec![1, channels, frames];
        let mut latent = noise(channels * frames)?;

        for current in 0..STEPS {
            if cancel.load(Ordering::Relaxed) {
                return Err("TTS: dibatalkan".into());
            }
            let outputs = sessions
                .vector_estimator
                .run(ort::inputs![
                    "noisy_latent" => tensor(shape.clone(), latent.clone())?,
                    "text_emb" => tensor(embedding.shape.clone(), embedding.data.clone())?,
                    "style_ttl" => style_ttl()?,
                    "latent_mask" => tensor(vec![1, 1, frames], vec![1.0; frames])?,
                    "text_mask" => mask()?,
                    "current_step" => tensor(vec![1], vec![current as f32])?,
                    "total_step" => tensor(vec![1], vec![STEPS as f32])?,
                ])
                .map_err(failed)?;
            let (_, denoised) = outputs["denoised_latent"]
                .try_extract_tensor::<f32>()
                .map_err(failed)?;
            latent = denoised.to_vec();
        }

        let outputs = sessions
            .vocoder
            .run(ort::inputs!["latent" => tensor(shape, latent)?])
            .map_err(failed)?;
        let (_, wave) = outputs["wav_tts"]
            .try_extract_tensor::<f32>()
            .map_err(failed)?;
        Ok(wave[..samples.min(wave.len())].to_vec())
    }
}

impl Synthesizer for Supertonic {
    fn synthesize(
        &self,
        spoken: &str,
        voice: &str,
        speed: f32,
        cancel: &AtomicBool,
    ) -> Result<Pcm, String> {
        let voice = VOICES
            .iter()
            .find(|v| v.id == voice)
            .ok_or_else(|| failed(format!("suara tidak dikenal: {voice}")))?;
        let style = if voice.gender == "female" {
            &self.female
        } else {
            &self.male
        };
        let speed = (NATURAL_SPEED * speed).clamp(0.7, 2.0);
        let rate = self.config.ae.sample_rate;
        let mut samples = Vec::new();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        for chunk in text::sentences(&text::spoken(spoken), CHUNK_CHARS) {
            if cancel.load(Ordering::Relaxed) {
                return Err("TTS: dibatalkan".into());
            }
            if !samples.is_empty() {
                samples.resize(samples.len() + (GAP * rate as f32) as usize, 0.0);
            }
            samples.extend(self.infer(&mut sessions, &chunk, style, speed, cancel)?);
        }
        if samples.is_empty() {
            return Err("TTS: tidak ada yang bisa diucapkan".into());
        }
        Ok(Pcm { samples, rate })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_tagged_as_indonesian_and_closed_with_punctuation() {
        assert_eq!(prepare("Halo  dunia 😀"), "<id>Halo dunia.</id>");
        assert_eq!(prepare("a/b “c”?"), "<id>a b \"c\"?</id>");
    }

    #[test]
    fn noise_is_roughly_standard_normal() {
        let values = noise(20_000).unwrap();
        let mean = values.iter().sum::<f32>() / values.len() as f32;
        let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / values.len() as f32;
        assert!(
            mean.abs() < 0.05 && (variance - 1.0).abs() < 0.08,
            "{mean} {variance}"
        );
    }
}
