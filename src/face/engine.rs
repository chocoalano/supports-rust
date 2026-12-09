//! Mesin wajah: batas `FaceEngine` (port `GO/internal/face/engine.go`) dan `OrtEngine`, YuNet dan
//! SFace lewat ONNX Runtime (port `GO/internal/face/opencv/engine.go`). Tanpa OpenCV: deteksi,
//! penyelarasan, dan embedding meniru `FaceDetectorYN`/`FaceRecognizerSF` (lihat `detect`,
//! `align`, `embed`).

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::config::FaceSettings;
use crate::error::ApiError;
use crate::face::detect::{RawDetection, STRIDES, YunetOutputs};
use crate::face::{align, detect, embed, imaging, models, onnx};

pub use crate::face::imaging::Image;

/// Titik kunci boleh keluar dari kotak sejauh ini (bagian sisi kotak) sebelum wajah dibuang.
const KEYPOINT_MARGIN: f64 = 0.35;
/// Lama penolakan muat diingat (`failedLoadRecheck` Go).
const FAILED_LOAD_RECHECK: Duration = Duration::from_secs(30);
/// Nama tensor model yang dikunci SHA-256 (lihat `models`).
const DETECTOR_INPUT: &str = "input";
const RECOGNIZER_INPUT: &str = "data";
const RECOGNIZER_OUTPUT: &str = "fc1";
/// Kepala keluaran YuNet dan jumlah nilai per sel.
const YUNET_HEADS: [(&str, usize); 4] = [("cls", 1), ("obj", 1), ("bbox", 4), ("kps", 10)];

/// Satu wajah yang terdeteksi dan ter-embed.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    /// 128 nilai, panjang satu.
    pub embedding: Vec<f32>,
    /// x1, y1, x2, y2, terpotong ke citra.
    pub bbox: [i32; 4],
    pub det_score: f64,
    /// Lima titik kunci YuNet dalam koordinat citra asli (dibulatkan float32 seperti Go).
    pub keypoints: [[f64; 2]; 5],
}

impl Face {
    fn sides(&self) -> (i64, i64) {
        let [x1, y1, x2, y2] = self.bbox.map(i64::from);
        ((x2 - x1).max(0), (y2 - y1).max(0))
    }

    pub fn area(&self) -> i64 {
        let (w, h) = self.sides();
        w * h
    }

    pub fn shortest_side(&self) -> i32 {
        let (w, h) = self.sides();
        i32::try_from(w.min(h)).unwrap_or(i32::MAX)
    }
}

/// Batas ke model native. Implementasi melayani satu panggilan model sekali jalan.
pub trait FaceEngine: Send + Sync {
    fn name(&self) -> &str;
    fn loaded(&self) -> bool;
    /// Memuat kedua model atau 503 `engine_unavailable` dengan `details.reason`; penolakan diingat
    /// selama 30 detik supaya deployment yang rusak tidak mencoba memuat di tiap permintaan.
    fn load(&self) -> Result<(), ApiError>;
    /// Byte tersandi menjadi citra BGR, diperkecil hingga sisi terpanjang <= `max_side`.
    fn decode(&self, payload: &[u8], max_side: u32) -> Option<Image>;
    /// Semua wajah yang layak, terbesar lebih dulu.
    fn detect(&self, img: &Image) -> Result<Vec<Face>, ApiError>;
    /// JPEG base64 dari citra yang diperkecil ke `max_side`; `None` bila gagal.
    fn encode_jpeg(&self, img: &Image, max_side: u32, quality: u8) -> Option<String>;
}

fn engine_unavailable(message: &str, reason: &'static str) -> ApiError {
    ApiError::new(503, "engine_unavailable", message).with("reason", reason)
}

fn runtime_missing() -> ApiError {
    engine_unavailable(
        "The ONNX Runtime library could not be loaded.",
        "onnxruntime_not_installed",
    )
}

/// ONNX Runtime menolak menjalankan model; rinciannya hanya di log.
fn incompatible(detail: impl std::fmt::Display) -> ApiError {
    tracing::warn!(error = %detail, "ONNX Runtime gagal menjalankan model wajah");
    engine_unavailable(
        "Failed to initialise the face engine.",
        "model_incompatible_runtime",
    )
}

/// Memuat pustaka ONNX Runtime lewat lingkungan proses yang sama dengan VAD dan suara: dua kali
/// `init_from` pada pustaka yang sama tidak boleh terjadi. Kegagalan selalu
/// `onnxruntime_not_installed` tanpa path atau pesan mentah; rinciannya ke log.
pub fn load_runtime(library: &Path) -> Result<Arc<Environment>, ApiError> {
    // Diperiksa sebelum lingkungan yang sudah ada dipakai ulang: path yang salah tetap ditolak.
    if !library.is_file() {
        tracing::warn!(library = %library.display(), "ONNX Runtime tidak ditemukan (FSA_ORT_LIBRARY)");
        return Err(runtime_missing());
    }
    let library = std::path::absolute(library).map_err(|_| runtime_missing())?;
    crate::vad::load_runtime(&library).map_err(|e| {
        tracing::warn!(library = %library.display(), error = %e, "ONNX Runtime tidak bisa dimuat");
        runtime_missing()
    })
}

fn session(model: &[u8], threads: usize) -> Result<Session, ApiError> {
    let mut builder = Session::builder().map_err(incompatible)?;
    if threads > 0 {
        builder = builder.with_intra_threads(threads).map_err(incompatible)?;
    }
    builder.commit_from_memory(model).map_err(incompatible)
}

/// Kedua sesi; kuncinya (di `OrtEngine`) membuat satu panggilan model sekali jalan.
struct Models {
    detector: Session,
    recognizer: Session,
    _environment: Arc<Environment>,
}

impl Models {
    /// Memuat kedua model lalu uji diri seperti Go: citra kosong melewati keduanya dan embedding
    /// harus 128 nilai berhingga.
    fn open(face: &FaceSettings) -> Result<Models, ApiError> {
        let environment = load_runtime(&face.ort_library)?;
        let detector = std::fs::read(models::detector_path(face))
            .map_err(|_| models::unavailable(&["detector_file_missing"]))?;
        let detector =
            onnx::free_shapes(&detector).ok_or_else(|| incompatible("detector is not ONNX"))?;
        let recognizer = std::fs::read(models::recognizer_path(face))
            .map_err(|_| models::unavailable(&["recognizer_file_missing"]))?;
        let mut m = Models {
            detector: session(&detector, face.engine_threads)?,
            recognizer: session(&recognizer, face.engine_threads)?,
            _environment: environment,
        };
        m.detect(&Image::filled(64, 64, [0; 3]), face)?;
        let feature = m.feature(&Image::filled(align::SIDE, align::SIDE, [0; 3]))?;
        if feature.len() != embed::EMBEDDING_DIM || !feature.iter().all(|v| v.is_finite()) {
            return Err(engine_unavailable(
                "The recognition model does not give the embedding this service expects.",
                "embedding_shape_mismatch",
            )
            .with("size", feature.len()));
        }
        Ok(m)
    }

    /// YuNet pada `img` (sudah diperkecil untuk detektor); hasil dalam piksel `img`.
    fn detect(&mut self, img: &Image, face: &FaceSettings) -> Result<Vec<RawDetection>, ApiError> {
        let (pw, ph, tensor) = detect::input_tensor(img);
        let input = Tensor::from_array(([1usize, 3, ph, pw], tensor)).map_err(incompatible)?;
        let outputs = self
            .detector
            .run(ort::inputs![DETECTOR_INPUT => input])
            .map_err(incompatible)?;
        let mut heads: Vec<&[f32]> = Vec::with_capacity(12);
        for (kind, per_cell) in YUNET_HEADS {
            for stride in STRIDES {
                let name = format!("{kind}_{stride}");
                let value = outputs
                    .get(name.as_str())
                    .ok_or_else(|| incompatible(format!("no output {name}")))?;
                let (_, data) = value.try_extract_tensor::<f32>().map_err(incompatible)?;
                if data.len() != (pw / stride) * (ph / stride) * per_cell {
                    return Err(incompatible(format!(
                        "output {name} has {} values",
                        data.len()
                    )));
                }
                heads.push(data);
            }
        }
        let three = |i: usize| [heads[i], heads[i + 1], heads[i + 2]];
        let outputs = YunetOutputs {
            cls: three(0),
            obj: three(3),
            bbox: three(6),
            kps: three(9),
        };
        Ok(detect::decode_yunet(
            &outputs,
            img.width(),
            img.height(),
            face.min_det_score as f32,
            face.yunet_nms as f32,
            face.yunet_top_k as usize,
        ))
    }

    /// Keluaran mentah SFace untuk citra selaras 112×112.
    fn feature(&mut self, aligned: &Image) -> Result<Vec<f32>, ApiError> {
        let side = align::SIDE as usize;
        let input = Tensor::from_array(([1usize, 3, side, side], embed::input_tensor(aligned)))
            .map_err(incompatible)?;
        let outputs = self
            .recognizer
            .run(ort::inputs![RECOGNIZER_INPUT => input])
            .map_err(incompatible)?;
        let value = outputs
            .get(RECOGNIZER_OUTPUT)
            .ok_or_else(|| incompatible("no output fc1"))?;
        let (_, data) = value.try_extract_tensor::<f32>().map_err(incompatible)?;
        Ok(data.to_vec())
    }
}

/// `embed` Go: kotak dibulatkan setengah-ke-genap dan dipotong ke citra, dibuang bila sisi
/// terpendeknya < `min_face_pixels` atau titik kunci keluar dari margin 0.35; lalu penyelarasan dan
/// SFace dari piksel asli. `row` dalam koordinat citra asli.
fn embed_row(
    models: &mut Models,
    src: &Image,
    row: &[f64; 15],
    min_face_pixels: u32,
) -> Result<Option<Face>, ApiError> {
    if !row.iter().all(|v| v.is_finite()) {
        return Ok(None);
    }
    let (w, h) = (i64::from(src.width()), i64::from(src.height()));
    let round = |v: f64| v.round_ties_even() as i64;
    let (x1, y1) = (round(row[0]).max(0), round(row[1]).max(0));
    let (x2, y2) = (round(row[0] + row[2]).min(w), round(row[1] + row[3]).min(h));
    // Jenuh: keluaran model dari citra bermusuhan tidak boleh membuat luapan.
    let (bw, bh) = (x2.saturating_sub(x1), y2.saturating_sub(y1));
    if bw <= 0 || bh <= 0 || bw.min(bh) < i64::from(min_face_pixels) {
        return Ok(None);
    }
    let (mx, my) = (KEYPOINT_MARGIN * bw as f64, KEYPOINT_MARGIN * bh as f64);
    let mut keypoints = [[0f64; 2]; 5];
    for (i, kp) in keypoints.iter_mut().enumerate() {
        // Baris diberikan ke alignCrop sebagai float32.
        let (px, py) = (
            f64::from(row[4 + 2 * i] as f32),
            f64::from(row[5 + 2 * i] as f32),
        );
        if px < x1 as f64 - mx || px > x2 as f64 + mx || py < y1 as f64 - my || py > y2 as f64 + my
        {
            return Ok(None);
        }
        *kp = [px, py];
    }
    let aligned = align::warp_112(src, &align::similarity_to_template(&keypoints));
    let Some(embedding) = embed::finish(&models.feature(&aligned)?) else {
        return Ok(None);
    };
    let clamp = |v: i64| i32::try_from(v).unwrap_or(i32::MAX);
    Ok(Some(Face {
        embedding,
        bbox: [clamp(x1), clamp(y1), clamp(x2), clamp(y2)],
        det_score: f64::from(row[14] as f32),
        keypoints,
    }))
}

/// YuNet + SFace di dalam proses. Model dimuat malas pada panggilan pertama.
pub struct OrtEngine {
    face: FaceSettings,
    /// Kunci pemuatan dan penolakan terakhir (`loadMu`, `refused`, `refusedAt` Go).
    refused: Mutex<Option<(Instant, ApiError)>>,
    /// Diisi sekali saat muat berhasil; kuncinya `callMu` Go.
    models: OnceLock<Mutex<Models>>,
}

impl OrtEngine {
    pub fn new(face: FaceSettings) -> OrtEngine {
        OrtEngine {
            face,
            refused: Mutex::new(None),
            models: OnceLock::new(),
        }
    }

    fn open(&self) -> Result<Models, ApiError> {
        let problems = models::problems(&self.face);
        if !problems.is_empty() {
            return Err(models::unavailable(&problems));
        }
        Models::open(&self.face)
    }
}

impl FaceEngine for OrtEngine {
    fn name(&self) -> &str {
        models::MODEL_ID
    }

    fn loaded(&self) -> bool {
        self.models.get().is_some()
    }

    fn load(&self) -> Result<(), ApiError> {
        let mut refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        if self.loaded() {
            return Ok(());
        }
        if let Some((at, error)) = refused.as_ref()
            && at.elapsed() < FAILED_LOAD_RECHECK
        {
            return Err(error.clone());
        }
        match self.open() {
            Ok(m) => {
                let _ = self.models.set(Mutex::new(m));
                *refused = None;
                Ok(())
            }
            Err(e) => {
                *refused = Some((Instant::now(), e.clone()));
                Err(e)
            }
        }
    }

    fn decode(&self, payload: &[u8], max_side: u32) -> Option<Image> {
        imaging::decode(payload, max_side)
    }

    fn detect(&self, img: &Image) -> Result<Vec<Face>, ApiError> {
        self.load()?;
        if img.is_empty() {
            return Ok(Vec::new());
        }
        let (scale, size) = detect::detector_size(img.width(), img.height());
        let small = size.map(|(w, h)| imaging::resize_area(img, w, h));
        let input = small.as_ref().unwrap_or(img);
        let Some(models) = self.models.get() else {
            return Err(engine_unavailable(
                "The face engine was closed.",
                "engine_closed",
            ));
        };
        let mut models = models.lock().unwrap_or_else(PoisonError::into_inner);
        let mut faces = Vec::new();
        for detection in models.detect(input, &self.face)? {
            let raw = detection.row();
            let row = detect::to_original(&raw, scale);
            if let Some(face) = embed_row(&mut models, img, &row, self.face.min_face_pixels)? {
                faces.push(face);
            }
        }
        faces.sort_by_key(|f| std::cmp::Reverse(f.area()));
        Ok(faces)
    }

    fn encode_jpeg(&self, img: &Image, max_side: u32, quality: u8) -> Option<String> {
        imaging::encode_jpeg(img, max_side, quality)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn face(env: &[(&str, &str)]) -> FaceSettings {
        let map: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        crate::config::Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
            .unwrap()
            .face
    }

    fn reason(e: &ApiError) -> &str {
        e.details["reason"].as_str().unwrap()
    }

    #[test]
    fn unavailable_without_models_or_ack() {
        let engine = OrtEngine::new(face(&[]));
        let e = engine.load().unwrap_err();
        assert_eq!((e.status, e.code), (503, "engine_unavailable"));
        assert_eq!(reason(&e), "license_ack_missing");
        assert_eq!(
            e.details["reasons"],
            serde_json::json!(["license_ack_missing", "model_dir_missing"])
        );
        assert!(!engine.loaded());
        // Penolakan diingat: panggilan berikutnya, termasuk lewat detect, memberi galat yang sama.
        let again = engine.detect(&Image::filled(8, 8, [0; 3])).unwrap_err();
        assert_eq!(reason(&again), "license_ack_missing");
        assert_eq!(engine.name(), "yunet-2023mar+sface-2021dec");

        let engine = OrtEngine::new(face(&[(
            "FSA_FACE_MODEL_LICENSE_ACK",
            crate::face::models::LICENSE_ACK,
        )]));
        assert_eq!(reason(&engine.load().unwrap_err()), "model_dir_missing");
    }

    #[test]
    fn onnxruntime_missing_is_reported_with_stable_code() {
        let missing = Path::new("/tidak/ada/esas-vision/libonnxruntime.dylib");
        let e = load_runtime(missing).unwrap_err();
        assert_eq!((e.status, e.code), (503, "engine_unavailable"));
        assert_eq!(reason(&e), "onnxruntime_not_installed");
        assert!(!e.message.contains("/tidak/ada"), "{}", e.message);
        assert!(!e.body().to_string().contains("/tidak/ada"));

        // Dengan model asli dan ACK, mesin tetap menolak dengan kode yang sama.
        let Some(dir) = std::env::var_os("FSA_TEST_MODEL_DIR") else {
            eprintln!("DILEWATI separuh uji: FSA_TEST_MODEL_DIR tidak diisi");
            return;
        };
        let engine = OrtEngine::new(face(&[
            ("FSA_FACE_MODEL_DIR", dir.to_str().unwrap()),
            (
                "FSA_FACE_MODEL_LICENSE_ACK",
                crate::face::models::LICENSE_ACK,
            ),
            ("FSA_ORT_LIBRARY", missing.to_str().unwrap()),
        ]));
        assert_eq!(
            reason(&engine.load().unwrap_err()),
            "onnxruntime_not_installed"
        );
    }

    #[test]
    fn refusal_is_remembered_instead_of_rechecked() {
        let dir = std::env::temp_dir().join(format!("esas-vision-refusal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = OrtEngine::new(face(&[
            ("FSA_FACE_MODEL_DIR", dir.to_str().unwrap()),
            (
                "FSA_FACE_MODEL_LICENSE_ACK",
                crate::face::models::LICENSE_ACK,
            ),
        ]));
        assert_eq!(reason(&engine.load().unwrap_err()), "detector_file_missing");
        // Berkas muncul (ukurannya salah): pemeriksaan ulang akan memberi `detector_size_mismatch`,
        // tetapi dalam 30 detik penolakan lama yang dikembalikan.
        for file in crate::face::fetch::MODEL_FILES {
            std::fs::write(dir.join(file.name), b"bukan model").unwrap();
        }
        assert_eq!(
            crate::face::models::problems(&engine.face)[0],
            "detector_size_mismatch"
        );
        assert_eq!(reason(&engine.load().unwrap_err()), "detector_file_missing");
        assert!(!engine.loaded());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn face_area_and_shortest_side() {
        let f = Face {
            embedding: Vec::new(),
            bbox: [10, 20, 50, 100],
            det_score: 0.9,
            keypoints: [[0.0; 2]; 5],
        };
        assert_eq!((f.area(), f.shortest_side()), (40 * 80, 40));
        let flat = Face {
            bbox: [10, 20, 5, 100],
            ..f
        };
        assert_eq!((flat.area(), flat.shortest_side()), (0, 0));
    }
}
