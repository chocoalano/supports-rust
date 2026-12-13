//! Konfigurasi dari environment `FSA_*` (nama sama dengan layanan lama) dan file `KEY=VALUE`.

pub use crate::envfile::parse_env_file;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone)]
pub struct ApiKey {
    pub label: String,
    pub key: String,
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ApiKey({}, [redacted])", self.label)
    }
}

/// Batas pekerjaan aktif dan antreannya (lihat `admission::Gate`).
#[derive(Debug, Clone, PartialEq)]
pub struct GateSettings {
    pub max_concurrent: usize,
    pub queue_depth: usize,
    /// Nol berarti menunggu tanpa batas.
    pub queue_timeout: Duration,
}

/// Face (opencv_sface). Nama bidang mengikuti `FaceSettings` di layanan Go.
#[derive(Debug, Clone)]
pub struct FaceSettings {
    /// `FSA_FACE_ENABLED`: bila mati, rute wajah menjawab 503 `disabled`.
    pub enabled: bool,
    /// `FSA_FACE_MODEL_DIR`; bawaannya `<FSA_MODEL_DIR>/face`. Model wajah tidak ikut installer.
    pub model_dir: Option<PathBuf>,
    pub license_ack: String,
    pub min_det_score: f64,
    pub min_face_pixels: u32,
    pub yunet_nms: f64,
    pub yunet_top_k: u32,
    /// Nol berarti bawaan pustaka.
    pub engine_threads: usize,
    /// `FSA_ORT_LIBRARY`: pustaka ONNX Runtime 1.23.x, bawaan `lib/libonnxruntime.{dylib,so}`
    /// (`onnxruntime.dll` di Windows) di folder paket.
    pub ort_library: PathBuf,
    pub warm_up: bool,
    pub min_match_floor: f64,
    pub match_threshold: f64,
    pub frame_threshold: f64,
    pub min_match_ratio: f64,
    pub top_k_ratio: f64,
    pub top_k_min_frames: usize,
    pub min_frames_face: usize,
    pub band: f64,
    pub image_top_k: usize,
    pub min_ref_matches: usize,
    pub min_ref_images: usize,
    pub max_ref_images: usize,
    pub cohesion_thresh: f64,
    pub max_image_bytes: u64,
    pub image_max_side: u32,
    pub image_max_pixels: u64,
    pub image_types: Vec<String>,
    pub best_frame_side: u32,
    pub best_frame_quality: u8,
    pub gate: GateSettings,
    pub max_buffered_bytes: u64,
}

/// OCR (Tesseract + PDF). Nama bidang mengikuti `OCRSettings` di layanan Go.
#[derive(Debug, Clone)]
pub struct OcrSettings {
    pub enabled: bool,
    pub tesseract_binary: String,
    /// `FSA_OCR_PDFIUM_LIBRARY`: pustaka PDFium (chromium/8149), bawaan `lib/libpdfium.{dylib,so}`
    /// di folder paket. Tanpanya PNG tetap terbaca dan PDF dijawab 503 `pdf_library_not_installed`.
    pub pdfium_library: PathBuf,
    pub tessdata_dir: Option<PathBuf>,
    pub default_langs: Vec<String>,
    pub allowed_langs: Vec<String>,
    pub max_upload_bytes: u64,
    pub max_pdf_pages: usize,
    pub max_image_pixels: u64,
    pub max_page_pixels: u64,
    pub max_cum_pixels: u64,
    pub render_dpi: u32,
    /// Nol berarti sama dengan `render_dpi` (lihat `effective_min_render_dpi`).
    pub min_render_dpi: u32,
    pub max_response_bytes: u64,
    pub gate: GateSettings,
    pub deadline: Duration,
    pub engine_threads: usize,
    pub temp_dir: Option<PathBuf>,
    pub native_min_chars: usize,
    pub auto_rotate: bool,
    pub max_ocr_pages: usize,
    pub single_slot: bool,
}

impl OcrSettings {
    /// Yang diatur, bila tidak maka DPI render.
    pub fn effective_min_render_dpi(&self) -> u32 {
        if self.min_render_dpi > 0 {
            self.min_render_dpi
        } else {
            self.render_dpi
        }
    }

    /// Pintu awal badan permintaan OCR: unggahan ditambah bingkai multipart. Go menambahkan batas
    /// skema `extract-fields`; rute itu belum ada di tahap 1.
    pub fn max_request_bytes(&self) -> u64 {
        self.max_upload_bytes.saturating_add(64 * 1024)
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub debug: bool,
    pub api_prefix: String,
    pub listen_addr: SocketAddr,
    pub log_level: String,
    pub log_json: bool,
    /// Bila diisi, log ditulis ke berkas ini, bukan ke stderr.
    pub log_file: Option<PathBuf>,
    pub docs_enabled: bool,
    pub api_keys: Vec<ApiKey>,
    pub rate_limit_per_minute: u32,
    pub model_dir: PathBuf,
    pub ort_library: PathBuf,
    pub temp_dir: PathBuf,
    pub shutdown_timeout: Duration,

    pub stt_enabled: bool,
    pub max_concurrent: usize,
    pub max_queued: usize,
    /// Nol berarti menunggu tanpa batas.
    pub queue_timeout: Duration,
    pub deadline: Duration,
    pub cpu_threads: usize,
    pub beam_size: u32,
    pub vad_filter: bool,
    pub default_language: Option<String>,
    pub allowed_languages: Vec<String>,
    pub max_audio_bytes: u64,
    pub max_audio_seconds: f64,
    pub audio_types: Vec<String>,

    pub tts_enabled: bool,
    pub tts_default_voice: String,
    pub tts_max_text_chars: usize,

    pub chat_enabled: bool,
    /// `FSA_CHAT_MODEL`: model bahasa dari manifest (nama lengkap atau bagian namanya, misalnya
    /// `2b`). Kosong: yang pertama di manifest.
    pub chat_model: Option<String>,
    /// Menyimpan pertanyaan yang belum terjawab untuk admin.
    pub unanswered_enabled: bool,
    /// Kemiripan minimum agar sebuah potongan dokumen dianggap menjawab.
    pub chat_threshold: f32,
    /// Jawaban bila informasinya tidak ada di basis pengetahuan.
    pub chat_fallback: String,
    pub chat_max_tokens: u32,
    pub chat_context_tokens: u32,
    pub chat_threads: usize,
    /// `FSA_CHAT_GPU`: model bahasa memakai GPU (Metal di Mac). Bawaan: CPU saja.
    pub chat_gpu: bool,
    pub kb_dir: PathBuf,
    pub llm_server: PathBuf,

    pub face: FaceSettings,
    pub ocr: OcrSettings,
}

/// Diukur pada multilingual-e5-small dengan pertanyaan Indonesia: skornya berhimpit di atas.
pub const DEFAULT_THRESHOLD: f32 = 0.82;
const DEFAULT_FALLBACK: &str = "Maaf, informasi tersebut belum tersedia pada kami. \
Silakan hubungi admin atau CS kami agar dapat dibantu lebih lanjut.";

/// Hanya menyebut nama variabel dan alasan, tidak pernah nilainya.
#[derive(Debug)]
pub struct ConfigError(pub Vec<String>);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid configuration: {}", self.0.join("; "))
    }
}

impl std::error::Error for ConfigError {}

impl Settings {
    /// `base` adalah folder paket (tempat executable); path relatif diselesaikan terhadapnya.
    pub fn load(
        env: &dyn Fn(&str) -> Option<String>,
        base: &Path,
    ) -> Result<Settings, ConfigError> {
        let mut p = Parser {
            env,
            problems: Vec::new(),
        };

        let debug = p.boolean("FSA_DEBUG", false);
        let listen = p.string("FSA_LISTEN_ADDR", "0.0.0.0:8002");
        let listen_addr: SocketAddr = listen.parse().unwrap_or_else(|_| {
            p.fail("FSA_LISTEN_ADDR", "must be IP:port, e.g. 127.0.0.1:8002");
            SocketAddr::from(([127, 0, 0, 1], 8002))
        });
        let api_keys = p.api_keys();
        if debug && api_keys.is_empty() && !listen_addr.ip().is_loopback() {
            p.fail(
                "FSA_DEBUG",
                "true without FSA_API_KEYS needs a loopback FSA_LISTEN_ADDR",
            );
        }

        let max_concurrent = p.number("FSA_STT_MAX_CONCURRENT", 2usize);
        if max_concurrent == 0 {
            p.fail("FSA_STT_MAX_CONCURRENT", "must be 1 or more");
        }
        let mut cpu_threads = p.number("FSA_STT_CPU_THREADS", 0usize);
        if cpu_threads == 0 {
            let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
            cpu_threads = (cores / max_concurrent.max(1)).clamp(1, 8);
        }
        let beam_size = p.number("FSA_STT_BEAM_SIZE", 1u32);
        if !(1..=8).contains(&beam_size) {
            p.fail("FSA_STT_BEAM_SIZE", "must be between 1 and 8");
        }
        let max_audio_bytes = p.number("FSA_STT_MAX_AUDIO_BYTES", 100 * 1024 * 1024u64);
        if max_audio_bytes == 0 {
            p.fail("FSA_STT_MAX_AUDIO_BYTES", "must be greater than 0");
        }
        let max_audio_seconds = p.positive("FSA_STT_MAX_AUDIO_SECONDS", 1800.0);
        let deadline = p.positive(
            "FSA_STT_PROCESSING_DEADLINE_SECONDS",
            (2.0 * max_audio_seconds).max(120.0),
        );

        let default_language =
            Some(p.string("FSA_STT_DEFAULT_LANGUAGE", "")).filter(|v| !v.is_empty());
        let allowed_languages = p.list("FSA_STT_ALLOWED_LANGUAGES", &[]);
        if !allowed_languages.iter().all(|c| is_language_code(c)) {
            p.fail(
                "FSA_STT_ALLOWED_LANGUAGES",
                "must hold lowercase ISO 639 codes",
            );
        }
        if let Some(language) = &default_language {
            if !is_language_code(language) {
                p.fail(
                    "FSA_STT_DEFAULT_LANGUAGE",
                    "must be a lowercase ISO 639 code",
                );
            } else if !allowed_languages.is_empty() && !allowed_languages.contains(language) {
                p.fail(
                    "FSA_STT_DEFAULT_LANGUAGE",
                    "is not in FSA_STT_ALLOWED_LANGUAGES",
                );
            }
        }

        let tts_default_voice = p.string("FSA_TTS_DEFAULT_VOICE", "default");
        if !crate::tts::VOICES.iter().any(|v| v.id == tts_default_voice) {
            p.fail(
                "FSA_TTS_DEFAULT_VOICE",
                "must be default, id_male, or id_female",
            );
        }
        let tts_max_text_chars = p.number("FSA_TTS_MAX_TEXT_CHARS", 3000usize);
        if tts_max_text_chars == 0 {
            p.fail("FSA_TTS_MAX_TEXT_CHARS", "must be 1 or more");
        }
        let chat_threshold = p.number("FSA_CHAT_THRESHOLD", DEFAULT_THRESHOLD);
        if !(0.0..=1.0).contains(&chat_threshold) {
            p.fail("FSA_CHAT_THRESHOLD", "must be between 0 and 1");
        }
        let chat_max_tokens = p.number("FSA_CHAT_MAX_TOKENS", 400u32);
        if chat_max_tokens == 0 {
            p.fail("FSA_CHAT_MAX_TOKENS", "must be 1 or more");
        }
        // Di bawah ini tiga potongan dokumen sudah tidak muat.
        let chat_context_tokens = p.number("FSA_CHAT_CONTEXT_TOKENS", 6144u32);
        if chat_context_tokens < 4096 {
            p.fail("FSA_CHAT_CONTEXT_TOKENS", "must be 4096 or more");
        }
        let mut chat_threads = p.number("FSA_CHAT_THREADS", 0usize);
        if chat_threads == 0 {
            chat_threads = std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .clamp(1, 8);
        }
        let llm_server = if cfg!(windows) {
            "llama/llama-server.exe"
        } else {
            "llama/llama-server"
        };

        let runtime = if cfg!(windows) {
            "onnxruntime.dll"
        } else if cfg!(target_os = "macos") {
            "lib/libonnxruntime.dylib"
        } else {
            "lib/libonnxruntime.so"
        };
        let temp = std::env::temp_dir();
        let model_dir = base.join(p.string("FSA_MODEL_DIR", "models"));
        let ort_library = base.join(p.string("FSA_ORT_LIBRARY", runtime));
        let face = p.face(base, &model_dir, &ort_library);
        let ocr_enabled = p.boolean("FSA_OCR_ENABLED", false);
        let ocr = p.ocr(base, ocr_enabled);
        let settings = Settings {
            debug,
            api_prefix: p
                .string("FSA_API_PREFIX", "/api/v1")
                .trim_end_matches('/')
                .to_string(),
            listen_addr,
            log_level: p.string("FSA_LOG_LEVEL", "info").to_lowercase(),
            log_json: p.string("FSA_LOG_FORMAT", "text") == "json",
            log_file: p.raw("FSA_LOG_FILE").map(|path| base.join(path)),
            docs_enabled: p.boolean("FSA_DOCS_ENABLED", true),
            api_keys,
            rate_limit_per_minute: p.number("FSA_RATE_LIMIT_PER_MINUTE", 60u32),
            model_dir,
            ort_library,
            temp_dir: base.join(p.string("FSA_TEMP_DIR", &temp.to_string_lossy())),
            shutdown_timeout: p.seconds("FSA_SHUTDOWN_TIMEOUT_SECONDS", 120.0),
            stt_enabled: p.boolean("FSA_STT_ENABLED", true),
            max_concurrent,
            max_queued: p.number("FSA_STT_MAX_QUEUED", 4usize),
            queue_timeout: p.seconds("FSA_STT_QUEUE_TIMEOUT_SECONDS", 60.0),
            deadline: Duration::from_secs_f64(deadline),
            cpu_threads,
            beam_size,
            vad_filter: p.boolean("FSA_STT_VAD_FILTER", true),
            default_language,
            allowed_languages,
            max_audio_bytes,
            max_audio_seconds,
            audio_types: p.list(
                "FSA_STT_ALLOWED_AUDIO_TYPES",
                &[
                    "audio/wav",
                    "audio/x-wav",
                    "audio/wave",
                    "audio/vnd.wave",
                    "application/octet-stream",
                ],
            ),
            tts_enabled: p.boolean("FSA_TTS_ENABLED", true),
            tts_default_voice,
            tts_max_text_chars,
            chat_enabled: p.boolean("FSA_CHAT_ENABLED", true),
            chat_model: p.raw("FSA_CHAT_MODEL"),
            unanswered_enabled: p.boolean("FSA_UNANSWERED_ENABLED", true),
            chat_threshold,
            chat_fallback: p.string("FSA_CHAT_FALLBACK", DEFAULT_FALLBACK),
            chat_max_tokens,
            chat_context_tokens,
            chat_threads,
            chat_gpu: p.boolean("FSA_CHAT_GPU", false),
            kb_dir: base.join(p.string("FSA_KB_DIR", "kb")),
            llm_server: base.join(p.string("FSA_LLM_SERVER", llm_server)),
            face,
            ocr,
        };
        if p.problems.is_empty() {
            Ok(settings)
        } else {
            Err(ConfigError(p.problems))
        }
    }
}

const MIB: u64 = 1 << 20;

impl Settings {
    /// Batas badan `/face/verify-image`: gambar uji, semua gambar acuan, dan bingkai multipart.
    pub fn max_face_image_request_bytes(&self) -> u64 {
        let f = &self.face;
        (f.max_ref_images as u64 + 1)
            .saturating_mul(f.max_image_bytes)
            .saturating_add(MIB)
    }
}

pub fn is_language_code(code: &str) -> bool {
    (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase())
}

/// Letak bawaan PDFium relatif terhadap folder paket (pola yang sama dengan ONNX Runtime).
pub const PDFIUM_LIBRARY: &str = if cfg!(windows) {
    "pdfium.dll"
} else if cfg!(target_os = "macos") {
    "lib/libpdfium.dylib"
} else {
    "lib/libpdfium.so"
};

/// Kode bahasa Tesseract: `ind`, `eng`, `chi_sim`.
fn is_tesseract_language(code: &str) -> bool {
    let (head, tail) = match code.split_once('_') {
        Some((head, tail)) => (head, Some(tail)),
        None => (code, None),
    };
    head.len() == 3
        && head.bytes().all(|b| b.is_ascii_lowercase())
        && tail
            .is_none_or(|t| (2..=8).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_lowercase()))
}

struct Parser<'a> {
    env: &'a dyn Fn(&str) -> Option<String>,
    problems: Vec<String>,
}

impl Parser<'_> {
    fn fail(&mut self, name: &str, why: &str) {
        self.problems.push(format!("{name}: {why}"));
    }

    /// Nilai kosong sama dengan tidak diisi.
    fn raw(&self, name: &str) -> Option<String> {
        (self.env)(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn string(&self, name: &str, default: &str) -> String {
        self.raw(name).unwrap_or_else(|| default.to_string())
    }

    fn boolean(&mut self, name: &str, default: bool) -> bool {
        let Some(value) = self.raw(name) else {
            return default;
        };
        match value.to_lowercase().as_str() {
            "1" | "true" | "yes" | "on" | "t" | "y" => true,
            "0" | "false" | "no" | "off" | "f" | "n" => false,
            _ => {
                self.fail(name, "must be a boolean");
                default
            }
        }
    }

    fn number<T: std::str::FromStr>(&mut self, name: &str, default: T) -> T {
        let Some(value) = self.raw(name) else {
            return default;
        };
        value.parse().unwrap_or_else(|_| {
            self.fail(name, "must be a non-negative integer");
            default
        })
    }

    fn float(&mut self, name: &str, default: f64) -> f64 {
        let Some(value) = self.raw(name) else {
            return default;
        };
        match value.parse::<f64>() {
            Ok(v) if v.is_finite() && (0.0..=1e9).contains(&v) => v,
            _ => {
                self.fail(name, "must be a number from 0 to 1e9");
                default
            }
        }
    }

    fn positive(&mut self, name: &str, default: f64) -> f64 {
        let value = self.float(name, default);
        if value > 0.0 {
            value
        } else {
            self.fail(name, "must be greater than 0");
            default
        }
    }

    fn seconds(&mut self, name: &str, default: f64) -> Duration {
        Duration::from_secs_f64(self.float(name, default))
    }

    /// Daftar dipisah koma.
    fn list(&self, name: &str, default: &[&str]) -> Vec<String> {
        match self.raw(name) {
            Some(value) => value
                .split(',')
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .collect(),
            None => default.iter().map(|v| v.to_string()).collect(),
        }
    }

    /// Angka berhingga, boleh negatif (ambang kemiripan kosinus).
    fn finite(&mut self, name: &str, default: f64) -> f64 {
        let Some(value) = self.raw(name) else {
            return default;
        };
        match value.parse::<f64>() {
            Ok(v) if v.is_finite() => v,
            _ => {
                self.fail(name, "must be a finite number");
                default
            }
        }
    }

    fn enumerated(&mut self, name: &str, default: &str, allowed: &[&str]) -> String {
        match self.raw(name) {
            Some(v) if allowed.contains(&v.as_str()) => v,
            Some(_) => {
                self.fail(name, &format!("must be one of {}", allowed.join("|")));
                default.to_string()
            }
            None => default.to_string(),
        }
    }

    /// Path relatif diselesaikan terhadap folder paket; yang absolut dibiarkan.
    fn path(&self, name: &str, base: &Path) -> Option<PathBuf> {
        self.raw(name).map(|path| base.join(path))
    }

    fn gate(
        &mut self,
        concurrent: (&str, usize),
        queued: (&str, usize),
        timeout: (&str, f64),
    ) -> GateSettings {
        GateSettings {
            max_concurrent: self.number(concurrent.0, concurrent.1),
            queue_depth: self.number(queued.0, queued.1),
            queue_timeout: self.seconds(timeout.0, timeout.1),
        }
    }

    fn face(&mut self, base: &Path, model_dir: &Path, ort_library: &Path) -> FaceSettings {
        self.enumerated("FSA_FACE_PROVIDER", "opencv_sface", &["opencv_sface"]);
        let match_threshold = self.finite("FSA_MATCH_THRESHOLD", 0.35);
        // Ambang frame mengikuti ambang cocok hanya bila itu diisi eksplisit.
        let frame_default = if self.raw("FSA_MATCH_THRESHOLD").is_some() {
            match_threshold
        } else {
            0.35
        };
        let face = FaceSettings {
            enabled: self.boolean("FSA_FACE_ENABLED", true),
            model_dir: Some(
                self.path("FSA_FACE_MODEL_DIR", base)
                    .unwrap_or_else(|| model_dir.join("face")),
            ),
            license_ack: self.string("FSA_FACE_MODEL_LICENSE_ACK", ""),
            min_det_score: self.finite("FSA_MIN_DET_SCORE", 0.85),
            min_face_pixels: self.number("FSA_MIN_FACE_PIXELS", 40),
            yunet_nms: self.finite("FSA_YUNET_NMS_THRESHOLD", 0.3),
            yunet_top_k: self.number("FSA_YUNET_TOP_K", 50),
            engine_threads: self.number("FSA_FACE_ENGINE_THREADS", 0),
            ort_library: ort_library.to_path_buf(),
            warm_up: self.boolean("FSA_WARM_UP_ON_STARTUP", true),
            min_match_floor: self.finite("FSA_MIN_MATCH_THRESHOLD", 0.285),
            match_threshold,
            frame_threshold: self.finite("FSA_FRAME_MATCH_THRESHOLD", frame_default),
            min_match_ratio: self.finite("FSA_MIN_MATCH_RATIO", 0.6),
            top_k_ratio: self.finite("FSA_TOP_K_RATIO", 0.3),
            top_k_min_frames: self.number("FSA_TOP_K_MIN_FRAMES", 3),
            min_frames_face: self.number("FSA_MIN_FRAMES_WITH_FACE", 3),
            band: self.finite("FSA_INCONCLUSIVE_BAND", 0.02),
            image_top_k: self.number("FSA_IMAGE_TOP_K_REFERENCES", 3),
            min_ref_matches: self.number("FSA_MIN_REFERENCE_MATCHES", 3),
            min_ref_images: self.number("FSA_MIN_REFERENCE_IMAGES", 5),
            max_ref_images: self.number("FSA_MAX_REFERENCE_IMAGES", 5),
            cohesion_thresh: self.finite("FSA_REFERENCE_COHESION_THRESHOLD", 0.35),
            max_image_bytes: self.number("FSA_MAX_IMAGE_BYTES", 8 * MIB),
            image_max_side: self.number("FSA_IMAGE_MAX_SIDE", 1600),
            image_max_pixels: self.number("FSA_IMAGE_MAX_PIXELS", 100_000_000),
            image_types: self.list(
                "FSA_ALLOWED_IMAGE_TYPES",
                &["image/jpeg", "image/png", "image/webp", "image/bmp"],
            ),
            best_frame_side: self.number("FSA_BEST_FRAME_MAX_SIDE", 640),
            best_frame_quality: self.number("FSA_BEST_FRAME_QUALITY", 85),
            gate: self.gate(
                ("FSA_MAX_CONCURRENT_INFERENCES", 2),
                ("FSA_FACE_MAX_QUEUED", 200),
                ("FSA_INFERENCE_QUEUE_TIMEOUT_SECONDS", 20.0),
            ),
            max_buffered_bytes: self.number("FSA_FACE_MAX_BUFFERED_BYTES", 256 * MIB),
        };
        if face.gate.max_concurrent < 1 {
            self.fail("FSA_MAX_CONCURRENT_INFERENCES", "must be 1 or more");
        }
        // Ukuran seluruh permintaan adalah kelipatan ini; satu gigabita masih muat.
        if face.max_image_bytes == 0 || face.max_image_bytes > 1 << 30 {
            self.fail(
                "FSA_MAX_IMAGE_BYTES",
                "must be more than 0 and at most 1073741824",
            );
        }
        // K = max(ini, ceil(rasio * n)): nol dengan rasio nol membuat rerata 0/0.
        if face.top_k_min_frames < 1 {
            self.fail("FSA_TOP_K_MIN_FRAMES", "must be 1 or more");
        }
        if face.max_buffered_bytes == 0 {
            self.fail("FSA_FACE_MAX_BUFFERED_BYTES", "must be more than 0");
        }
        face
    }

    fn ocr(&mut self, base: &Path, enabled: bool) -> OcrSettings {
        let tesseract = self.string("FSA_OCR_TESSERACT_BINARY", "tesseract");
        // Nama polos dicari di PATH; yang memuat folder diselesaikan terhadap folder paket.
        let tesseract_binary = if tesseract.contains(['/', '\\']) {
            base.join(&tesseract).to_string_lossy().into_owned()
        } else {
            tesseract
        };
        let langs = ["ind", "eng"];
        let ocr = OcrSettings {
            enabled,
            tesseract_binary,
            pdfium_library: base.join(self.string("FSA_OCR_PDFIUM_LIBRARY", PDFIUM_LIBRARY)),
            tessdata_dir: self.path("FSA_OCR_TESSDATA_DIR", base),
            default_langs: self.list("FSA_OCR_DEFAULT_LANGUAGES", &langs),
            allowed_langs: self.list("FSA_OCR_ALLOWED_LANGUAGES", &langs),
            max_upload_bytes: self.number("FSA_OCR_MAX_UPLOAD_BYTES", 20 * MIB),
            max_pdf_pages: self.number("FSA_OCR_MAX_PDF_PAGES", 30),
            max_image_pixels: self.number("FSA_OCR_MAX_IMAGE_PIXELS", 40_000_000),
            max_page_pixels: self.number("FSA_OCR_MAX_RENDERED_PAGE_PIXELS", 20_000_000),
            max_cum_pixels: self.number("FSA_OCR_MAX_CUMULATIVE_RENDERED_PIXELS", 200_000_000),
            render_dpi: self.number("FSA_OCR_RENDER_DPI", 300),
            min_render_dpi: self.number("FSA_OCR_MIN_RENDER_DPI", 0),
            max_response_bytes: self.number("FSA_OCR_MAX_RESPONSE_BYTES", 8 * MIB),
            gate: self.gate(
                ("FSA_OCR_MAX_CONCURRENT", 2),
                ("FSA_OCR_MAX_QUEUED", 4),
                ("FSA_OCR_QUEUE_TIMEOUT_SECONDS", 15.0),
            ),
            deadline: self.seconds("FSA_OCR_PROCESSING_DEADLINE_SECONDS", 90.0),
            engine_threads: self.number("FSA_OCR_ENGINE_THREADS", 1),
            temp_dir: self.path("FSA_OCR_TEMP_DIR", base),
            native_min_chars: self.number("FSA_OCR_NATIVE_MIN_CHARS", 20),
            auto_rotate: self.boolean("FSA_OCR_AUTO_ROTATE", true),
            max_ocr_pages: self.number("FSA_OCR_MAX_OCR_PAGES", 30),
            single_slot: self.boolean("FSA_OCR_SINGLE_SLOT", false),
        };

        // Tanpa "nol berarti tanpa batas": semua ini membatasi kerja pada dokumen asing.
        let positive: [(&str, bool); 13] = [
            ("FSA_OCR_MAX_UPLOAD_BYTES", ocr.max_upload_bytes > 0),
            ("FSA_OCR_MAX_PDF_PAGES", ocr.max_pdf_pages > 0),
            ("FSA_OCR_MAX_IMAGE_PIXELS", ocr.max_image_pixels > 0),
            ("FSA_OCR_MAX_RENDERED_PAGE_PIXELS", ocr.max_page_pixels > 0),
            (
                "FSA_OCR_MAX_CUMULATIVE_RENDERED_PIXELS",
                ocr.max_cum_pixels > 0,
            ),
            ("FSA_OCR_RENDER_DPI", ocr.render_dpi > 0),
            ("FSA_OCR_MAX_OCR_PAGES", ocr.max_ocr_pages > 0),
            ("FSA_OCR_MAX_RESPONSE_BYTES", ocr.max_response_bytes > 0),
            ("FSA_OCR_MAX_CONCURRENT", ocr.gate.max_concurrent > 0),
            ("FSA_OCR_MAX_QUEUED", ocr.gate.queue_depth > 0),
            (
                "FSA_OCR_QUEUE_TIMEOUT_SECONDS",
                !ocr.gate.queue_timeout.is_zero(),
            ),
            (
                "FSA_OCR_PROCESSING_DEADLINE_SECONDS",
                !ocr.deadline.is_zero(),
            ),
            ("FSA_OCR_ENGINE_THREADS", ocr.engine_threads > 0),
        ];
        for (name, ok) in positive {
            if !ok {
                self.fail(name, "must be greater than 0");
            }
        }
        if ocr.min_render_dpi > ocr.render_dpi {
            self.fail(
                "FSA_OCR_MIN_RENDER_DPI",
                "must not exceed FSA_OCR_RENDER_DPI",
            );
        }
        for (name, codes) in [
            ("FSA_OCR_DEFAULT_LANGUAGES", &ocr.default_langs),
            ("FSA_OCR_ALLOWED_LANGUAGES", &ocr.allowed_langs),
        ] {
            if codes.is_empty() {
                self.fail(name, "must name at least one language");
            } else if !codes.iter().all(|c| is_tesseract_language(c)) {
                self.fail(name, "holds a value that is not a Tesseract language code");
            }
        }
        if !ocr
            .default_langs
            .iter()
            .all(|c| ocr.allowed_langs.contains(c))
        {
            self.fail(
                "FSA_OCR_DEFAULT_LANGUAGES",
                "is not in FSA_OCR_ALLOWED_LANGUAGES",
            );
        }
        ocr
    }

    /// `label:key,label2:key2`; key tanpa label diberi label "default".
    fn api_keys(&mut self) -> Vec<ApiKey> {
        let mut keys: Vec<ApiKey> = Vec::new();
        for (i, entry) in self.list("FSA_API_KEYS", &[]).iter().enumerate() {
            let (label, key) = match entry.split_once(':') {
                Some((label, key)) if label.trim().is_empty() => (format!("key-{i}"), key),
                Some((label, key)) => (label.trim().to_string(), key),
                None if i == 0 => ("default".to_string(), entry.as_str()),
                None => (format!("default-{i}"), entry.as_str()),
            };
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            if keys.iter().any(|k| k.label == label) {
                self.fail("FSA_API_KEYS", "has more than one key for one label");
            }
            keys.push(ApiKey {
                label,
                key: key.to_string(),
            });
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(pairs: &[(&str, &str)]) -> Result<Settings, ConfigError> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Settings::load(&|k| map.get(k).cloned(), Path::new("/opt/esas pakét"))
    }

    #[test]
    fn defaults_are_the_pilot_limits_on_every_interface() {
        let s = load(&[]).unwrap();
        assert_eq!(s.listen_addr.to_string(), "0.0.0.0:8002");
        assert_eq!(s.api_prefix, "/api/v1");
        assert_eq!(s.max_audio_bytes, 100 * 1024 * 1024);
        assert_eq!(s.max_audio_seconds, 1800.0);
        assert_eq!((s.max_concurrent, s.max_queued), (2, 4));
        assert_eq!(s.deadline, Duration::from_secs(3600));
        assert!(s.stt_enabled && s.vad_filter && s.cpu_threads >= 1);
        assert_eq!(s.default_language, None);
        assert!(s.api_keys.is_empty());
    }

    #[test]
    fn the_chat_model_is_optional_and_taken_as_written() {
        assert_eq!(load(&[]).unwrap().chat_model, None);
        let s = load(&[("FSA_CHAT_MODEL", "2b")]).unwrap();
        assert_eq!(s.chat_model.as_deref(), Some("2b"));
    }

    #[test]
    fn asset_paths_are_relative_to_the_package_not_the_working_directory() {
        let s = load(&[]).unwrap();
        assert_eq!(s.model_dir, Path::new("/opt/esas pakét/models"));
        assert!(s.ort_library.starts_with("/opt/esas pakét"));
        let s = load(&[
            ("FSA_MODEL_DIR", "data/m"),
            ("FSA_ORT_LIBRARY", "/usr/x.so"),
        ])
        .unwrap();
        assert_eq!(s.model_dir, Path::new("/opt/esas pakét/data/m"));
        assert_eq!(s.ort_library, Path::new("/usr/x.so"));
    }

    #[test]
    fn the_chatbot_is_on_with_bounded_answers_and_a_polite_fallback() {
        let s = load(&[]).unwrap();
        assert!(s.chat_enabled);
        assert_eq!(s.chat_threshold, DEFAULT_THRESHOLD);
        assert_eq!((s.chat_max_tokens, s.chat_context_tokens), (400, 6144));
        assert!(s.chat_threads >= 1);
        assert!(!s.chat_gpu, "bawaan CPU saja");
        assert!(load(&[("FSA_CHAT_GPU", "true")]).unwrap().chat_gpu);
        assert!(s.chat_fallback.contains("Maaf"), "{}", s.chat_fallback);
        assert!(s.chat_fallback.contains("CS"), "{}", s.chat_fallback);
        assert_eq!(s.kb_dir, Path::new("/opt/esas pakét/kb"));
        assert!(s.llm_server.starts_with("/opt/esas pakét/llama"));

        let s = load(&[("FSA_CHAT_THRESHOLD", "0.72")]).unwrap();
        assert_eq!(s.chat_threshold, 0.72);
        for (name, bad) in [
            ("FSA_CHAT_THRESHOLD", "1.5"),
            ("FSA_CHAT_THRESHOLD", "-0.1"),
            ("FSA_CHAT_THRESHOLD", "tinggi"),
            ("FSA_CHAT_MAX_TOKENS", "0"),
            ("FSA_CHAT_CONTEXT_TOKENS", "1000"),
        ] {
            let error = load(&[(name, bad)]).unwrap_err();
            assert!(error.0.iter().any(|p| p.starts_with(name)), "{error}");
        }
    }

    #[test]
    fn api_keys_accept_labels_and_bare_keys() {
        let s = load(&[("FSA_API_KEYS", "hrms:abc, def ,:ghi,empty:")]).unwrap();
        let got: Vec<(&str, &str)> = s
            .api_keys
            .iter()
            .map(|k| (k.label.as_str(), k.key.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![("hrms", "abc"), ("default-1", "def"), ("key-2", "ghi")]
        );
        assert!(!format!("{:?}", s.api_keys).contains("abc"));
    }

    #[test]
    fn every_problem_is_reported_by_name_without_its_value() {
        let e = load(&[
            ("FSA_STT_MAX_CONCURRENT", "0"),
            ("FSA_STT_MAX_AUDIO_SECONDS", "rahasia"),
            ("FSA_LISTEN_ADDR", "nowhere"),
            ("FSA_STT_DEFAULT_LANGUAGE", "fr"),
            ("FSA_STT_ALLOWED_LANGUAGES", "id,en"),
        ])
        .unwrap_err()
        .to_string();
        for name in [
            "FSA_STT_MAX_CONCURRENT",
            "FSA_STT_MAX_AUDIO_SECONDS",
            "FSA_LISTEN_ADDR",
            "FSA_STT_DEFAULT_LANGUAGE",
        ] {
            assert!(e.contains(name), "{e}");
        }
        assert!(!e.contains("rahasia"), "{e}");
    }

    #[test]
    fn debug_without_keys_is_only_allowed_on_loopback() {
        assert!(load(&[("FSA_DEBUG", "true"), ("FSA_LISTEN_ADDR", "127.0.0.1:8002")]).is_ok());
        // Bawaannya semua antarmuka, jadi tanpa key mode debug ditolak.
        assert!(load(&[("FSA_DEBUG", "true")]).is_err());
        assert!(load(&[("FSA_DEBUG", "true"), ("FSA_LISTEN_ADDR", "0.0.0.0:8002")]).is_err());
    }

    #[test]
    fn env_file_lines_are_parsed() {
        let got = parse_env_file(
            "\u{feff}# komentar\r\nA=1\r\n\r\nexport B = \"dua kata\" \nC='x#y'\nrusak\nD=\n",
        );
        assert_eq!(got.get("A").map(String::as_str), Some("1"));
        assert_eq!(got.get("B").map(String::as_str), Some("dua kata"));
        assert_eq!(got.get("C").map(String::as_str), Some("x#y"));
        assert_eq!(got.get("D").map(String::as_str), Some(""));
        assert_eq!(got.len(), 4);
    }
}
