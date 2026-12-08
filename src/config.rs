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
    /// Menyimpan pertanyaan yang belum terjawab untuk admin.
    pub unanswered_enabled: bool,
    /// Kemiripan minimum agar sebuah potongan dokumen dianggap menjawab.
    pub chat_threshold: f32,
    /// Jawaban bila informasinya tidak ada di basis pengetahuan.
    pub chat_fallback: String,
    pub chat_max_tokens: u32,
    pub chat_context_tokens: u32,
    pub chat_threads: usize,
    pub kb_dir: PathBuf,
    pub llm_server: PathBuf,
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
        let listen = p.string("FSA_LISTEN_ADDR", "127.0.0.1:8002");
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
            model_dir: base.join(p.string("FSA_MODEL_DIR", "models")),
            ort_library: base.join(p.string("FSA_ORT_LIBRARY", runtime)),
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
            unanswered_enabled: p.boolean("FSA_UNANSWERED_ENABLED", true),
            chat_threshold,
            chat_fallback: p.string("FSA_CHAT_FALLBACK", DEFAULT_FALLBACK),
            chat_max_tokens,
            chat_context_tokens,
            chat_threads,
            kb_dir: base.join(p.string("FSA_KB_DIR", "kb")),
            llm_server: base.join(p.string("FSA_LLM_SERVER", llm_server)),
        };
        if p.problems.is_empty() {
            Ok(settings)
        } else {
            Err(ConfigError(p.problems))
        }
    }
}

pub fn is_language_code(code: &str) -> bool {
    (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase())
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
    fn defaults_are_the_pilot_limits_on_loopback() {
        let s = load(&[]).unwrap();
        assert_eq!(s.listen_addr.to_string(), "127.0.0.1:8002");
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
        assert!(load(&[("FSA_DEBUG", "true")]).is_ok());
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
