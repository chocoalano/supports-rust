//! Gerbang model wajah: mengumpulkan semua alasan mesin belum bisa dimuat sekaligus
//! (port `Problems()` di `internal/face/opencv/engine.go`). Operator yang hanya diberi tahu
//! alasan pertama akan memasang satu berkas, memulai ulang, lalu diberi tahu yang kedua.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::FaceSettings;
use crate::error::ApiError;
use crate::face::fetch::{MODEL_FILES, ModelFile};

pub const MODEL_ID: &str = "yunet-2023mar+sface-2021dec";

/// Nilai `FSA_FACE_MODEL_LICENSE_ACK` yang membuktikan operator sudah menimbang risiko lisensi data
/// latih (syarat komersial model belum terverifikasi).
pub const LICENSE_ACK: &str =
    "yunet-2023mar+sface-2021dec:training-data-terms-unverified-i-accept-the-risk";

/// Kode masalah per berkas, urutan sama dengan [`MODEL_FILES`]: hilang, ukuran salah, checksum salah.
const FILE_CODES: [[&str; 3]; 2] = [
    [
        "detector_file_missing",
        "detector_size_mismatch",
        "detector_checksum_mismatch",
    ],
    [
        "recognizer_file_missing",
        "recognizer_size_mismatch",
        "recognizer_checksum_mismatch",
    ],
];

/// Keadaan sebuah berkas model di disk terhadap daftar terkunci.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileState {
    Valid,
    Missing,
    SizeMismatch,
    ChecksumMismatch,
}

/// SHA-256 hanya dihitung bila ukuran cocok.
pub(crate) fn inspect(path: &Path, file: &ModelFile) -> FileState {
    let Ok(meta) = std::fs::metadata(path) else {
        return FileState::Missing;
    };
    if !meta.is_file() {
        return FileState::Missing;
    }
    if meta.len() != file.size {
        return FileState::SizeMismatch;
    }
    match sha256_file(path) {
        Ok(sum) if sum == file.sha256 => FileState::Valid,
        _ => FileState::ChecksumMismatch,
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// Semua alasan mesin belum bisa dimuat; kosong berarti siap. Berhenti lebih awal hanya setelah
/// `model_dir_not_set` dan `model_dir_missing`, seperti Go (tanpa direktori tak ada berkas untuk diperiksa).
pub fn problems(face: &FaceSettings) -> Vec<&'static str> {
    let mut found = Vec::new();
    if face.license_ack != LICENSE_ACK {
        found.push("license_ack_missing");
    }
    let Some(dir) = face
        .model_dir
        .as_deref()
        .filter(|d| !d.as_os_str().is_empty())
    else {
        found.push("model_dir_not_set");
        return found;
    };
    if !dir.is_dir() {
        found.push("model_dir_missing");
        return found;
    }
    for (file, codes) in MODEL_FILES.iter().zip(FILE_CODES) {
        match inspect(&dir.join(file.name), file) {
            FileState::Valid => {}
            FileState::Missing => found.push(codes[0]),
            FileState::SizeMismatch => found.push(codes[1]),
            FileState::ChecksumMismatch => found.push(codes[2]),
        }
    }
    found
}

fn path_of(face: &FaceSettings, index: usize) -> PathBuf {
    face.model_dir
        .clone()
        .unwrap_or_default()
        .join(MODEL_FILES[index].name)
}

pub fn detector_path(face: &FaceSettings) -> PathBuf {
    path_of(face, 0)
}

pub fn recognizer_path(face: &FaceSettings) -> PathBuf {
    path_of(face, 1)
}

/// 503 `engine_unavailable`: `details.reason` alasan pertama, `details.reasons` semuanya.
pub fn unavailable(reasons: &[&str]) -> ApiError {
    let first = reasons.first().copied().unwrap_or("unknown");
    ApiError::new(
        503,
        "engine_unavailable",
        format!("The face engine cannot load: {first}."),
    )
    .with("reason", first)
    .with("reasons", reasons.to_vec())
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

    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esas-vision-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn all_problems_reported_at_once() {
        let f = face(&[("FSA_FACE_MODEL_DIR", "/tidak/ada/sama/sekali")]);
        assert_eq!(problems(&f), ["license_ack_missing", "model_dir_missing"]);
        // Tanpa pengaturan, modelnya dicari di `<FSA_MODEL_DIR>/face`: tidak ada, jadi hilang.
        let f = face(&[]);
        assert_eq!(f.model_dir.as_deref(), Some(Path::new("/models/face")));
        assert_eq!(problems(&f), ["license_ack_missing", "model_dir_missing"]);
        let mut f = face(&[]);
        f.model_dir = None;
        assert_eq!(problems(&f), ["license_ack_missing", "model_dir_not_set"]);
    }

    #[test]
    fn wrong_ack_is_missing() {
        let dir = tempdir("wrong-ack");
        let f = face(&[
            ("FSA_FACE_MODEL_DIR", dir.to_str().unwrap()),
            ("FSA_FACE_MODEL_LICENSE_ACK", "yunet-2023mar+sface-2021dec"),
        ]);
        let found = problems(&f);
        assert_eq!(found[0], "license_ack_missing");
        // Direktori ada tetapi kosong: kedua berkas dilaporkan sekaligus.
        assert_eq!(
            found,
            [
                "license_ack_missing",
                "detector_file_missing",
                "recognizer_file_missing"
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn checksum_mismatch_detected() {
        let dir = tempdir("checksum");
        std::fs::write(
            dir.join(MODEL_FILES[0].name),
            vec![0u8; MODEL_FILES[0].size as usize],
        )
        .unwrap();
        // Ukuran recognizer salah, jadi SHA-256-nya tidak dihitung.
        std::fs::write(dir.join(MODEL_FILES[1].name), b"kecil").unwrap();
        let f = face(&[
            ("FSA_FACE_MODEL_DIR", dir.to_str().unwrap()),
            ("FSA_FACE_MODEL_LICENSE_ACK", LICENSE_ACK),
        ]);
        assert_eq!(
            problems(&f),
            ["detector_checksum_mismatch", "recognizer_size_mismatch"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Memakai model asli bila `FSA_TEST_MODEL_DIR` diisi; tanpa itu uji dilewati (SHA model asli
    /// tidak bisa dipalsukan, jadi jalur lulus tidak bisa diuji dengan berkas buatan).
    #[test]
    fn ok_when_files_and_ack_match() {
        let Some(dir) = std::env::var_os("FSA_TEST_MODEL_DIR") else {
            eprintln!("DILEWATI ok_when_files_and_ack_match: FSA_TEST_MODEL_DIR tidak diisi");
            return;
        };
        let dir = PathBuf::from(dir);
        let f = face(&[
            ("FSA_FACE_MODEL_DIR", dir.to_str().unwrap()),
            ("FSA_FACE_MODEL_LICENSE_ACK", LICENSE_ACK),
        ]);
        assert_eq!(problems(&f), Vec::<&str>::new());
        assert_eq!(
            detector_path(&f),
            dir.join("face_detection_yunet_2023mar.onnx")
        );
        assert_eq!(
            recognizer_path(&f),
            dir.join("face_recognition_sface_2021dec.onnx")
        );
    }

    /// `scripts/fetch_assets.py face-models` memasang apa yang tertulis di `assets.lock.json`;
    /// daftar di kode ini yang diperiksa saat memuat, jadi keduanya harus sama.
    #[test]
    fn the_download_lock_matches_the_files_the_service_checks() {
        let lock: serde_json::Value =
            serde_json::from_str(include_str!("../../deps/assets.lock.json")).unwrap();
        let files = lock["face_models"]["files"].as_array().unwrap();
        assert_eq!(lock["face_models"]["id"], MODEL_ID);
        assert_eq!(files.len(), MODEL_FILES.len());
        for (entry, file) in files.iter().zip(MODEL_FILES) {
            assert_eq!(entry["role"], file.role);
            assert_eq!(entry["file"], file.name);
            assert_eq!(entry["size"], file.size);
            assert_eq!(entry["sha256"], file.sha256);
            assert_eq!(entry["source"], file.url);
        }
    }

    #[test]
    fn unavailable_has_reason_and_reasons() {
        let e = unavailable(&["license_ack_missing", "model_dir_not_set"]);
        assert_eq!((e.status, e.code), (503, "engine_unavailable"));
        assert_eq!(
            e.message,
            "The face engine cannot load: license_ack_missing."
        );
        assert_eq!(e.details["reason"], "license_ack_missing");
        assert_eq!(
            e.details["reasons"],
            serde_json::json!(["license_ack_missing", "model_dir_not_set"])
        );
    }
}
