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
        return fail(Problem::Missing, format!("{} not found", path.display()));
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

/// Memeriksa seluruh isi model (membaca setiap byte).
pub fn verify(dir: &Path) -> Result<Verified, ModelError> {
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
    let find = |role: &str| {
        manifest
            .models
            .iter()
            .find(|m| m.role == role)
            .cloned()
            .map_or_else(
                || {
                    fail(
                        Problem::Incompatible,
                        format!("manifest has no {role} model"),
                    )
                },
                Ok,
            )
    };
    let (whisper, vad) = (find("whisper")?, find("vad")?);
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
}
