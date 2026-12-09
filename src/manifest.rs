//! `models/manifest.json`: model apa yang seharusnya ada, dan apakah salinan ini masih utuh.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MANIFEST_FILE: &str = "manifest.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub role: String,
    pub name: String,
    pub version: String,
    pub format: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub source: String,
    pub license: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    /// `major.minor` layanan yang cocok dengan model ini.
    pub compatible_service: String,
    pub models: Vec<ModelEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Missing,
    Corrupt,
    Incompatible,
}

impl Problem {
    /// Kode `details.reason` yang dibaca pemanggil.
    pub fn reason(self) -> &'static str {
        match self {
            Problem::Missing => "model_not_provisioned",
            Problem::Corrupt => "model_not_verified",
            Problem::Incompatible => "model_incompatible",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelError {
    pub problem: Problem,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct Verified {
    pub whisper: ModelEntry,
    pub whisper_path: PathBuf,
    pub vad: ModelEntry,
    pub vad_path: PathBuf,
}

/// `major.minor` dari versi layanan ini.
pub fn service_line() -> String {
    format!(
        "{}.{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR")
    )
}

fn fail<T>(problem: Problem, detail: impl Into<String>) -> Result<T, ModelError> {
    Err(ModelError {
        problem,
        detail: detail.into(),
    })
}

/// Byte awal file ggml (0x67676d6c little-endian).
const GGML_MAGIC: [u8; 4] = 0x6767_6d6c_u32.to_le_bytes();
/// Vocab terkecil model multilingual; model khusus Inggris punya 51864.
const MULTILINGUAL_VOCAB: i32 = 51_865;

fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut block)?;
        if n == 0 {
            break;
        }
        hasher.update(&block[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn check(dir: &Path, entry: &ModelEntry, format: &str) -> Result<PathBuf, ModelError> {
    let name = &entry.file;
    if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name) {
        return fail(Problem::Corrupt, "manifest names a path, not a file");
    }
    if entry.format != format {
        return fail(
            Problem::Incompatible,
            format!(
                "{name}: format must be {format}, manifest says {}",
                entry.format
            ),
        );
    }
    let path = dir.join(name);
    let Ok(meta) = std::fs::metadata(&path) else {
        // Model bahasa dipasang terpisah dari installer: operator perlu tahu dari mana mengambilnya.
        return fail(
            Problem::Missing,
            format!(
                "{} not found; get it from {} ({} bytes, sha256 {})",
                path.display(),
                entry.source,
                entry.size,
                entry.sha256
            ),
        );
    };
    if !meta.is_file() {
        return fail(
            Problem::Missing,
            format!("{} is not a file", path.display()),
        );
    }
    if meta.len() != entry.size {
        return fail(
            Problem::Corrupt,
            format!("{name}: {} bytes, manifest says {}", meta.len(), entry.size),
        );
    }
    match sha256_of(&path) {
        Ok(digest) if digest.eq_ignore_ascii_case(&entry.sha256) => Ok(path),
        Ok(_) => fail(Problem::Corrupt, format!("{name}: SHA-256 mismatch")),
        Err(e) => fail(Problem::Corrupt, format!("{name}: unreadable ({e})")),
    }
}

fn check_whisper_header(path: &Path) -> Result<(), ModelError> {
    let mut header = [0u8; 8];
    let read = File::open(path).and_then(|mut f| f.read_exact(&mut header));
    if read.is_err() || header[..4] != GGML_MAGIC {
        return fail(Problem::Incompatible, "whisper model is not a ggml file");
    }
    let vocab = i32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if vocab < MULTILINGUAL_VOCAB {
        return fail(Problem::Incompatible, "whisper model is not multilingual");
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct TtsModels {
    pub duration: PathBuf,
    pub text_encoder: PathBuf,
    pub vector_estimator: PathBuf,
    pub vocoder: PathBuf,
    pub config: PathBuf,
    pub indexer: PathBuf,
    pub male: PathBuf,
    pub female: PathBuf,
}

/// Model suara juga diperiksa sendiri.
pub fn verify_tts(dir: &Path) -> Result<TtsModels, ModelError> {
    let manifest = read(dir)?;
    let part = |role: &str, format: &str| check(dir, &find(&manifest, role)?, format);
    Ok(TtsModels {
        duration: part("tts-duration", "onnx")?,
        text_encoder: part("tts-text-encoder", "onnx")?,
        vector_estimator: part("tts-vector-estimator", "onnx")?,
        vocoder: part("tts-vocoder", "onnx")?,
        config: part("tts-config", "json")?,
        indexer: part("tts-indexer", "json")?,
        male: part("tts-voice-male", "json")?,
        female: part("tts-voice-female", "json")?,
    })
}

#[derive(Debug, Clone)]
pub struct ChatModels {
    pub embedding: ModelEntry,
    pub onnx: PathBuf,
    pub tokenizer: PathBuf,
    pub config: PathBuf,
    pub special_tokens: PathBuf,
    pub tokenizer_config: PathBuf,
    pub llm: ModelEntry,
    pub llm_path: PathBuf,
}

fn read(dir: &Path) -> Result<Manifest, ModelError> {
    let manifest_path = dir.join(MANIFEST_FILE);
    let Ok(raw) = std::fs::read(&manifest_path) else {
        return fail(
            Problem::Missing,
            format!("{} not found", manifest_path.display()),
        );
    };
    let manifest: Manifest = match serde_json::from_slice(&raw) {
        Ok(m) => m,
        Err(e) => return fail(Problem::Corrupt, format!("{MANIFEST_FILE}: {e}")),
    };
    if manifest.schema != 1 {
        return fail(
            Problem::Incompatible,
            format!("manifest schema {} is not supported", manifest.schema),
        );
    }
    if manifest.compatible_service != service_line() {
        return fail(
            Problem::Incompatible,
            format!(
                "models are for service {}, this is {}",
                manifest.compatible_service,
                service_line()
            ),
        );
    }
    Ok(manifest)
}

fn find(manifest: &Manifest, role: &str) -> Result<ModelEntry, ModelError> {
    match manifest.models.iter().find(|m| m.role == role) {
        Some(entry) => Ok(entry.clone()),
        None => fail(
            Problem::Incompatible,
            format!("manifest has no {role} model"),
        ),
    }
}

/// Model bahasa yang dipilih lewat `FSA_CHAT_MODEL`: nama lengkap di manifest, atau satu bagian
/// namanya (`4b` untuk `qwen3.5-4b-instruct`). Tanpa pilihan dipakai yang pertama di manifest.
fn find_llm(manifest: &Manifest, wanted: Option<&str>) -> Result<ModelEntry, ModelError> {
    let all: Vec<&ModelEntry> = manifest.models.iter().filter(|m| m.role == "llm").collect();
    let names = || {
        all.iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let Some(wanted) = wanted.map(str::trim).filter(|w| !w.is_empty()) else {
        return match all.first() {
            Some(first) => Ok((*first).clone()),
            None => fail(Problem::Incompatible, "manifest has no llm model"),
        };
    };
    if let Some(exact) = all.iter().find(|m| m.name.eq_ignore_ascii_case(wanted)) {
        return Ok((*exact).clone());
    }
    let parts: Vec<&&ModelEntry> = all
        .iter()
        .filter(|m| m.name.split('-').any(|p| p.eq_ignore_ascii_case(wanted)))
        .collect();
    match parts.as_slice() {
        [one] => Ok((***one).clone()),
        [] => fail(
            Problem::Incompatible,
            format!(
                "FSA_CHAT_MODEL={wanted} matches no language model; available: {}",
                names()
            ),
        ),
        _ => fail(
            Problem::Incompatible,
            format!(
                "FSA_CHAT_MODEL={wanted} is ambiguous; available: {}",
                names()
            ),
        ),
    }
}

/// Memeriksa seluruh isi model transkripsi (membaca setiap byte).
pub fn verify(dir: &Path) -> Result<Verified, ModelError> {
    let manifest = read(dir)?;
    let (whisper, vad) = (find(&manifest, "whisper")?, find(&manifest, "vad")?);
    let whisper_path = check(dir, &whisper, "ggml")?;
    check_whisper_header(&whisper_path)?;
    let vad_path = check(dir, &vad, "onnx")?;
    Ok(Verified {
        whisper,
        whisper_path,
        vad,
        vad_path,
    })
}

/// Berkas model bahasa belum ada di folder model. Installer rilis memang tidak membawanya
/// (lihat `pasang-model-bahasa`), jadi keadaan ini bukan kerusakan paket.
pub fn language_model_missing(dir: &Path, wanted: Option<&str>) -> bool {
    read(dir)
        .and_then(|manifest| find_llm(&manifest, wanted))
        .is_ok_and(|entry| !dir.join(&entry.file).exists())
}

/// Model chatbot diperiksa terpisah, supaya transkripsi tetap jalan tanpanya. `wanted` adalah
/// `FSA_CHAT_MODEL` (lihat `find_llm`).
pub fn verify_chat(dir: &Path, wanted: Option<&str>) -> Result<ChatModels, ModelError> {
    let manifest = read(dir)?;
    let part = |role: &str, format: &str| check(dir, &find(&manifest, role)?, format);
    let onnx = part("embedding", "onnx")?;
    let tokenizer = part("embedding-tokenizer", "json")?;
    let config = part("embedding-config", "json")?;
    let special_tokens = part("embedding-special-tokens", "json")?;
    let tokenizer_config = part("embedding-tokenizer-config", "json")?;
    let llm = find_llm(&manifest, wanted)?;
    let llm_path = check(dir, &llm, "gguf")?;
    let mut magic = [0u8; 4];
    let read = File::open(&llm_path).and_then(|mut f| f.read_exact(&mut magic));
    if read.is_err() || &magic != b"GGUF" {
        return fail(Problem::Incompatible, "language model is not a GGUF file");
    }
    Ok(ChatModels {
        embedding: find(&manifest, "embedding")?,
        onnx,
        tokenizer,
        config,
        special_tokens,
        tokenizer_config,
        llm,
        llm_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ggml(n_vocab: i32) -> Vec<u8> {
        let mut bytes = 0x6767_6d6c_u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&n_vocab.to_le_bytes());
        bytes.extend_from_slice(&[7; 32]);
        bytes
    }

    fn entry(role: &str, format: &str, file: &str, bytes: &[u8]) -> ModelEntry {
        ModelEntry {
            role: role.into(),
            name: format!("{role}-uji"),
            version: "1".into(),
            format: format.into(),
            file: file.into(),
            size: bytes.len() as u64,
            sha256: Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            source: "uji".into(),
            license: "MIT".into(),
        }
    }

    /// Folder model yang sehat; `change` boleh merusaknya sebelum manifest ditulis.
    fn provision(whisper: &[u8], change: impl FnOnce(&mut Manifest)) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let vad = b"onnx-uji".to_vec();
        std::fs::write(dir.path().join("w.bin"), whisper).unwrap();
        std::fs::write(dir.path().join("v.onnx"), &vad).unwrap();
        let mut manifest = Manifest {
            schema: 1,
            compatible_service: service_line(),
            models: vec![
                entry("whisper", "ggml", "w.bin", whisper),
                entry("vad", "onnx", "v.onnx", &vad),
            ],
        };
        change(&mut manifest);
        std::fs::write(
            dir.path().join(MANIFEST_FILE),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        dir
    }

    fn problem(dir: &Path) -> Problem {
        verify(dir).unwrap_err().problem
    }

    #[test]
    fn an_intact_model_directory_is_accepted() {
        let dir = provision(&ggml(51_865), |_| {});
        let got = verify(dir.path()).unwrap();
        assert_eq!(got.whisper_path, dir.path().join("w.bin"));
        assert_eq!(got.vad.name, "vad-uji");
    }

    #[test]
    fn missing_files_are_reported_as_missing() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(problem(empty.path()), Problem::Missing);
        let dir = provision(&ggml(51_865), |_| {});
        std::fs::remove_file(dir.path().join("v.onnx")).unwrap();
        assert_eq!(problem(dir.path()), Problem::Missing);
    }

    #[test]
    fn altered_content_is_reported_as_corrupt() {
        let dir = provision(&ggml(51_865), |_| {});
        let mut same_size = ggml(51_865);
        *same_size.last_mut().unwrap() ^= 1;
        std::fs::write(dir.path().join("w.bin"), same_size).unwrap();
        assert_eq!(problem(dir.path()), Problem::Corrupt);

        let dir = provision(&ggml(51_865), |_| {});
        std::fs::write(dir.path().join("w.bin"), b"terpotong").unwrap();
        assert_eq!(problem(dir.path()), Problem::Corrupt);

        let dir = provision(&ggml(51_865), |_| {});
        std::fs::write(dir.path().join(MANIFEST_FILE), b"{rusak").unwrap();
        assert_eq!(problem(dir.path()), Problem::Corrupt);
    }

    #[test]
    fn a_manifest_may_not_point_outside_its_directory() {
        let dir = provision(&ggml(51_865), |m| m.models[0].file = "../w.bin".into());
        assert_eq!(problem(dir.path()), Problem::Corrupt);
    }

    #[test]
    fn models_for_something_else_are_incompatible() {
        let cases = [
            provision(&ggml(51_865), |m| m.compatible_service = "9.9".into()),
            provision(&ggml(51_865), |m| m.schema = 2),
            provision(&ggml(51_865), |m| m.models[0].format = "ctranslate2".into()),
            provision(&ggml(51_865), |m| m.models.truncate(1)),
            // model khusus Inggris
            provision(&ggml(51_864), |_| {}),
            // bukan file ggml
            provision(b"GGUFxxxxxxxxxxxx", |_| {}),
        ];
        for dir in &cases {
            assert_eq!(problem(dir.path()), Problem::Incompatible);
        }
    }

    const CHAT: [(&str, &str, &str); 6] = [
        ("embedding", "onnx", "e.onnx"),
        ("embedding-tokenizer", "json", "tokenizer.json"),
        ("embedding-config", "json", "config.json"),
        ("embedding-special-tokens", "json", "special.json"),
        (
            "embedding-tokenizer-config",
            "json",
            "tokenizer_config.json",
        ),
        ("llm", "gguf", "m.gguf"),
    ];

    fn provision_chat(llm: &[u8]) -> tempfile::TempDir {
        let llm = llm.to_vec();
        let mut files = Vec::new();
        for (role, format, file) in CHAT {
            let bytes = if role == "llm" {
                llm.clone()
            } else {
                role.as_bytes().to_vec()
            };
            files.push((entry(role, format, file, &bytes), bytes));
        }
        let dir = provision(&ggml(51_865), |m| {
            m.models.extend(files.iter().map(|(e, _)| e.clone()));
        });
        for (entry, bytes) in &files {
            std::fs::write(dir.path().join(&entry.file), bytes).unwrap();
        }
        dir
    }

    #[test]
    fn chatbot_models_are_verified_apart_from_speech() {
        let dir = provision_chat(b"GGUFisi-model");
        let got = verify_chat(dir.path(), None).unwrap();
        assert_eq!(got.embedding.name, "embedding-uji");
        assert_eq!(got.onnx, dir.path().join("e.onnx"));
        assert_eq!(got.tokenizer, dir.path().join("tokenizer.json"));
        assert_eq!(got.config, dir.path().join("config.json"));
        assert_eq!(got.special_tokens, dir.path().join("special.json"));
        assert_eq!(
            got.tokenizer_config,
            dir.path().join("tokenizer_config.json")
        );
        assert_eq!(got.llm_path, dir.path().join("m.gguf"));

        // Model chatbot yang hilang tidak mengganggu transkripsi.
        std::fs::remove_file(dir.path().join("m.gguf")).unwrap();
        assert_eq!(
            verify_chat(dir.path(), None).unwrap_err().problem,
            Problem::Missing
        );
        assert!(verify(dir.path()).is_ok());

        let speech_only = provision(&ggml(51_865), |_| {});
        assert_eq!(
            verify_chat(speech_only.path(), None).unwrap_err().problem,
            Problem::Incompatible
        );
        let wrong = provision_chat(b"bukan-gguf");
        assert_eq!(
            verify_chat(wrong.path(), None).unwrap_err().problem,
            Problem::Incompatible
        );
        let altered = provision_chat(b"GGUFisi-model");
        std::fs::write(altered.path().join("e.onnx"), b"Embedding").unwrap();
        assert_eq!(
            verify_chat(altered.path(), None).unwrap_err().problem,
            Problem::Corrupt
        );
    }

    /// Dua model bahasa di manifest: `FSA_CHAT_MODEL` memilih, tanpa pilihan yang pertama dipakai.
    #[test]
    fn the_language_model_is_chosen_by_name_or_size_alias() {
        let dir = provision_chat(b"GGUF-empat-b");
        let mut manifest = read(dir.path()).unwrap();
        for entry in manifest.models.iter_mut().filter(|m| m.role == "llm") {
            entry.name = "qwen-4b-instruct".into();
        }
        let small = b"GGUF-dua-b";
        let mut second = entry("llm", "gguf", "kecil.gguf", small);
        second.name = "qwen-2b-instruct".into();
        manifest.models.push(second);
        std::fs::write(dir.path().join("kecil.gguf"), small).unwrap();
        std::fs::write(
            dir.path().join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let chosen = |wanted: Option<&str>| verify_chat(dir.path(), wanted).map(|c| c.llm.name);
        assert_eq!(chosen(None).unwrap(), "qwen-4b-instruct");
        assert_eq!(chosen(Some("")).unwrap(), "qwen-4b-instruct");
        assert_eq!(chosen(Some("4b")).unwrap(), "qwen-4b-instruct");
        assert_eq!(chosen(Some("2B")).unwrap(), "qwen-2b-instruct");
        assert_eq!(
            chosen(Some(" Qwen-2b-Instruct ")).unwrap(),
            "qwen-2b-instruct"
        );

        let unknown = chosen(Some("9b")).unwrap_err();
        assert_eq!(unknown.problem, Problem::Incompatible);
        assert!(
            unknown.detail.contains("qwen-2b-instruct"),
            "{}",
            unknown.detail
        );
        // "qwen" ada di kedua nama: tidak boleh menebak.
        let ambiguous = chosen(Some("qwen")).unwrap_err();
        assert!(
            ambiguous.detail.contains("ambiguous"),
            "{}",
            ambiguous.detail
        );

        // Berkas model yang dipilih yang menentukan "belum dipasang", bukan model lain.
        std::fs::remove_file(dir.path().join("kecil.gguf")).unwrap();
        assert!(language_model_missing(dir.path(), Some("2b")));
        assert!(!language_model_missing(dir.path(), Some("4b")));
        assert_eq!(chosen(Some("2b")).unwrap_err().problem, Problem::Missing);
    }

    /// Installer tidak membawa model bahasa: manifest tetap memuatnya, berkasnya yang belum ada.
    /// Pesannya harus menunjuk tempat mengunduh, bukan hanya "tidak ditemukan".
    #[test]
    fn a_language_model_that_was_not_installed_says_where_to_get_it() {
        let dir = provision_chat(b"GGUFisi-model");
        std::fs::remove_file(dir.path().join("m.gguf")).unwrap();
        let e = verify_chat(dir.path(), None).unwrap_err();
        assert_eq!(e.problem, Problem::Missing);
        assert_eq!(e.problem.reason(), "model_not_provisioned");
        assert!(e.detail.contains("uji"), "{}", e.detail); // `source` dari entri manifest
        assert!(e.detail.contains("sha256"), "{}", e.detail);
        // Hanya chatbot yang terpengaruh.
        assert!(verify(dir.path()).is_ok());
        assert!(language_model_missing(dir.path(), None));
        // Berkas ada tetapi rusak itu kerusakan, bukan "belum dipasang".
        std::fs::write(dir.path().join("m.gguf"), b"GGUFrusak").unwrap();
        assert!(!language_model_missing(dir.path(), None));
        // Folder tanpa manifest bukan "belum dipasang" juga.
        assert!(!language_model_missing(
            Path::new("/tidak/ada/sama/sekali"),
            None
        ));
    }

    const TTS: [(&str, &str, &str); 8] = [
        ("tts-duration", "onnx", "dp.onnx"),
        ("tts-text-encoder", "onnx", "te.onnx"),
        ("tts-vector-estimator", "onnx", "ve.onnx"),
        ("tts-vocoder", "onnx", "vo.onnx"),
        ("tts-config", "json", "tts.json"),
        ("tts-indexer", "json", "indexer.json"),
        ("tts-voice-male", "json", "m.json"),
        ("tts-voice-female", "json", "f.json"),
    ];

    #[test]
    fn voice_models_are_verified_apart_from_speech_recognition() {
        let files: Vec<_> = TTS
            .iter()
            .map(|(role, format, file)| (entry(role, format, file, role.as_bytes()), role))
            .collect();
        let dir = provision(&ggml(51_865), |m| {
            m.models.extend(files.iter().map(|(e, _)| e.clone()));
        });
        for (entry, bytes) in &files {
            std::fs::write(dir.path().join(&entry.file), bytes.as_bytes()).unwrap();
        }
        let got = verify_tts(dir.path()).unwrap();
        assert_eq!(got.vocoder, dir.path().join("vo.onnx"));
        assert_eq!(got.female, dir.path().join("f.json"));

        std::fs::remove_file(dir.path().join("vo.onnx")).unwrap();
        assert_eq!(
            verify_tts(dir.path()).unwrap_err().problem,
            Problem::Missing
        );
        assert!(verify(dir.path()).is_ok());
        let speech_only = provision(&ggml(51_865), |_| {});
        assert_eq!(
            verify_tts(speech_only.path()).unwrap_err().problem,
            Problem::Incompatible
        );
    }
}
