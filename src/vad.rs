//! Silero VAD (ONNX) lewat ONNX Runtime yang dimuat dari folder paket.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::engine::EngineError;
use crate::segmentation::WINDOW;

/// Sampel dari window sebelumnya yang ikut dibaca model.
const CONTEXT: usize = 64;
const STATE: usize = 2 * 128;

/// Memuat pustaka ONNX Runtime sekali per proses. `library` harus path absolut.
/// Selama nilai kembaliannya hidup, seluruh sesi memakai lingkungan yang sama.
pub fn load_runtime(library: &Path) -> Result<Arc<Environment>, String> {
    static ENVIRONMENT: Mutex<Option<Arc<Environment>>> = Mutex::new(None);
    let mut current = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(environment) = current.as_ref() {
        return Ok(environment.clone());
    }
    ort::init_from(library)
        .map_err(|e| e.to_string())?
        .with_telemetry(false)
        .commit();
    let environment = ort::environment::get_environment().map_err(|e| e.to_string())?;
    *current = Some(environment.clone());
    Ok(environment)
}

pub struct SileroVad {
    _environment: Arc<Environment>,
    model: Vec<u8>,
}

fn failed(e: impl std::fmt::Display) -> EngineError {
    EngineError::Failed(format!("VAD: {e}"))
}

impl SileroVad {
    /// Memuat model dan menjalankan satu window agar ketidakcocokan terlihat saat start.
    pub fn load(environment: Arc<Environment>, path: &Path) -> Result<Self, String> {
        let model = std::fs::read(path).map_err(|e| format!("VAD model: {e}"))?;
        let vad = Self {
            _environment: environment,
            model,
        };
        match vad.probabilities(&[0.0; WINDOW], &AtomicBool::new(false)) {
            Ok(_) => Ok(vad),
            Err(EngineError::Failed(detail)) => Err(detail),
            Err(EngineError::Cancelled) => Err("VAD: cancelled".into()),
        }
    }

    /// Satu probabilitas per `WINDOW` sampel. Sesi dibuat per pekerjaan sehingga tidak
    /// ada pekerjaan yang menunggu pekerjaan lain.
    pub fn probabilities(
        &self,
        samples: &[f32],
        cancel: &AtomicBool,
    ) -> Result<Vec<f32>, EngineError> {
        let mut session = Session::builder()
            .map_err(failed)?
            .with_intra_threads(1)
            .map_err(failed)?
            .with_inter_threads(1)
            .map_err(failed)?
            .commit_from_memory(&self.model)
            .map_err(failed)?;

        let mut state = vec![0.0f32; STATE];
        let mut input = vec![0.0f32; CONTEXT + WINDOW];
        let mut out = Vec::with_capacity(samples.len().div_ceil(WINDOW));
        for window in samples.chunks(WINDOW) {
            if cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Cancelled);
            }
            input.copy_within(WINDOW.., 0);
            input[CONTEXT..].fill(0.0);
            input[CONTEXT..CONTEXT + window.len()].copy_from_slice(window);
            let outputs = session
                .run(ort::inputs![
                    "input" => Tensor::from_array(([1, CONTEXT + WINDOW], input.clone())).map_err(failed)?,
                    "state" => Tensor::from_array(([2, 1, 128], state.clone())).map_err(failed)?,
                    "sr" => Tensor::from_array(([1], vec![16_000i64])).map_err(failed)?,
                ])
                .map_err(failed)?;
            let (_, probability) = outputs["output"]
                .try_extract_tensor::<f32>()
                .map_err(failed)?;
            out.push(
                probability
                    .first()
                    .copied()
                    .ok_or_else(|| failed("empty output"))?,
            );
            let (_, next) = outputs["stateN"]
                .try_extract_tensor::<f32>()
                .map_err(failed)?;
            if next.len() != STATE {
                return Err(failed("unexpected state size"));
            }
            state.copy_from_slice(next);
        }
        Ok(out)
    }
}
