//! Mesin nyata: Silero VAD (ONNX Runtime) lalu whisper.cpp.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};

use ort::environment::Environment;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, get_lang_str,
};

use crate::audio::SAMPLE_RATE;
use crate::config::Settings;
use crate::cpu;
use crate::engine::{Engine, EngineError, Recognition, Segment};
use crate::manifest::{self, Verified};
use crate::segmentation::{Chunk, speech_chunks};
use crate::vad::{self, SileroVad};

/// whisper.cpp tidak memproses audio di bawah 1 detik.
const MIN_SAMPLES: usize = SAMPLE_RATE as usize * 11 / 10;

#[derive(Debug, Clone)]
pub struct LoadError {
    pub reason: &'static str,
    pub detail: String,
}

fn load_error(reason: &'static str) -> impl Fn(String) -> LoadError {
    move |detail| LoadError { reason, detail }
}

pub struct WhisperEngine {
    context: WhisperContext,
    vad: SileroVad,
    threads: usize,
    beam_size: u32,
    vad_filter: bool,
}

impl WhisperEngine {
    /// Urutan pemeriksaan: CPU, model, runtime, VAD, Whisper. Alasan pertama yang gagal
    /// dilaporkan, sehingga model rusak berbeda dari pustaka yang gagal dimuat.
    pub fn load(settings: &Settings) -> Result<(WhisperEngine, Verified), LoadError> {
        let missing = cpu::missing_features();
        if !missing.is_empty() {
            return Err(load_error("cpu_not_supported")(format!(
                "CPU lacks: {}",
                missing.join(", ")
            )));
        }
        let models = manifest::verify(&settings.model_dir).map_err(|e| LoadError {
            reason: e.problem.reason(),
            detail: e.detail,
        })?;
        let runtime =
            vad::load_runtime(&settings.ort_library).map_err(load_error("engine_not_installed"))?;
        Ok((Self::open(settings, &models, runtime)?, models))
    }

    /// Membuka model yang sudah diverifikasi.
    pub fn open(
        settings: &Settings,
        models: &Verified,
        runtime: Arc<Environment>,
    ) -> Result<WhisperEngine, LoadError> {
        let vad = SileroVad::load(runtime, &models.vad_path)
            .map_err(load_error("engine_failed_to_load"))?;

        static LOGGING: Once = Once::new();
        LOGGING.call_once(whisper_rs::install_logging_hooks);
        let mut parameters = WhisperContextParameters::default();
        parameters.use_gpu(false);
        let context = WhisperContext::new_with_params(&models.whisper_path, parameters)
            .map_err(|e| load_error("engine_failed_to_load")(format!("whisper: {e}")))?;

        Ok(WhisperEngine {
            context,
            vad,
            threads: settings.cpu_threads,
            beam_size: settings.beam_size,
            vad_filter: settings.vad_filter,
        })
    }
}

impl WhisperEngine {
    fn parameters<'a>(
        &self,
        language: Option<&'a str>,
        cancel: &Arc<AtomicBool>,
    ) -> FullParams<'a, 'static> {
        let strategy = if self.beam_size > 1 {
            SamplingStrategy::BeamSearch {
                beam_size: self.beam_size as i32,
                patience: -1.0,
            }
        } else {
            SamplingStrategy::Greedy { best_of: 1 }
        };
        let mut params = FullParams::new(strategy);
        params.set_n_threads(self.threads as i32);
        params.set_language(language);
        params.set_translate(false);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        // `set_abort_callback_safe` di whisper-rs 0.16 meng-cast pointer yang salah.
        // SAFETY: pemanggil memegang `cancel` sampai `full` selesai.
        unsafe {
            params.set_abort_callback(Some(should_abort));
            params.set_abort_callback_user_data(Arc::as_ptr(cancel) as *mut c_void);
        }
        params
    }
}

unsafe extern "C" fn should_abort(flag: *mut c_void) -> bool {
    // SAFETY: `flag` menunjuk AtomicBool yang hidup selama pemanggilan `full`.
    unsafe { &*(flag as *const AtomicBool) }.load(Ordering::Relaxed)
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

impl Engine for WhisperEngine {
    fn recognize(
        &self,
        samples: &[f32],
        language: Option<&str>,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Recognition, EngineError> {
        let cancelled = || cancel.load(Ordering::Relaxed);
        let failed = |e: whisper_rs::WhisperError| {
            if cancelled() {
                EngineError::Cancelled
            } else {
                EngineError::Failed(format!("whisper: {e}"))
            }
        };

        let chunks = if self.vad_filter {
            speech_chunks(&self.vad.probabilities(samples, cancel)?, samples.len())
        } else {
            vec![Chunk {
                start: 0,
                end: samples.len(),
            }]
        };
        let mut result = Recognition {
            language: language.map(str::to_string),
            ..Recognition::default()
        };
        if chunks.is_empty() {
            return Ok(result);
        }
        if cancelled() {
            return Err(EngineError::Cancelled);
        }

        let mut state = self.context.create_state().map_err(failed)?;
        if language.is_none() {
            // Deteksi dari ucapan saja, paling banyak jendela 30 detik pertama.
            let mut head: Vec<f32> = chunks
                .iter()
                .flat_map(|c| &samples[c.start..c.end])
                .copied()
                .take(30 * SAMPLE_RATE as usize)
                .collect();
            head.resize(head.len().max(MIN_SAMPLES), 0.0);
            state.pcm_to_mel(&head, self.threads).map_err(failed)?;
            let (id, probabilities) = state.lang_detect(0, self.threads).map_err(failed)?;
            result.language = get_lang_str(id).map(str::to_string);
            result.language_probability = probabilities
                .get(id as usize)
                .map(|p| (*p as f64 * 10_000.0).round() / 10_000.0);
        }
        let spoken = result.language.clone();

        for chunk in chunks {
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            let mut speech = samples[chunk.start..chunk.end].to_vec();
            speech.resize(speech.len().max(MIN_SAMPLES), 0.0);
            let run = state.full(self.parameters(spoken.as_deref(), cancel), &speech);
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            run.map_err(failed)?;

            for segment in state.as_iter() {
                let text = segment.to_str_lossy().map_err(failed)?.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                // Timestamp whisper.cpp dalam satuan 10 ms.
                let (start, end) = chunk.to_original(
                    segment.start_timestamp() as f64 / 100.0,
                    segment.end_timestamp() as f64 / 100.0,
                );
                result.segments.push(Segment {
                    start: round3(start),
                    end: round3(end),
                    text,
                });
            }
        }
        Ok(result)
    }
}
