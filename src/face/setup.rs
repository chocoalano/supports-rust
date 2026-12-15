//! Persiapan kemiripan wajah bagi operator: apa yang masih kurang, mengunduh model, dan
//! mencatat pernyataan lisensi. Dipakai perintah `esas-supports face ...`, yang dipanggil
//! jendela kontrol dan installer, jadi aturannya satu: yang menentukan "siap" adalah
//! [`models::problems`], yang juga dipakai layanan saat memuat mesin.

use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::config::FaceSettings;
use crate::envfile;
use crate::face::fetch::{MODEL_FILES, ModelFile};
use crate::face::models::{self, FileState, LICENSE_ACK};

/// Nama kunci di `esas.env`.
pub const LICENSE_KEY: &str = "FSA_FACE_MODEL_LICENSE_ACK";

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Setup {
    /// `FSA_FACE_ENABLED`.
    pub enabled: bool,
    /// Pernyataan lisensi sudah ada di konfigurasi dan nilainya benar.
    pub license_accepted: bool,
    /// Kedua berkas model ada dan sah.
    pub models_ready: bool,
    /// Rute wajah akan menjawab sesudah layanan dimulai ulang: menyala, model sah, pernyataan ada.
    pub ready: bool,
    pub model_dir: String,
    /// Kode alasan yang sama dengan `details.reason` di jawaban 503 rute wajah.
    pub problems: Vec<&'static str>,
    /// Ukuran berkas yang masih harus diunduh (byte).
    pub download_bytes: u64,
}

pub fn status(face: &FaceSettings) -> Setup {
    let problems = models::problems(face);
    let dir = face
        .model_dir
        .as_deref()
        .filter(|d| !d.as_os_str().is_empty());
    let download_bytes = MODEL_FILES
        .iter()
        .filter(|file| {
            dir.is_none_or(|dir| models::inspect(&dir.join(file.name), file) != FileState::Valid)
        })
        .map(|file| file.size)
        .sum();
    let models_ready = download_bytes == 0 && dir.is_some();
    Setup {
        enabled: face.enabled,
        license_accepted: face.license_ack == LICENSE_ACK,
        models_ready,
        ready: face.enabled && problems.is_empty(),
        model_dir: dir.map(|d| d.display().to_string()).unwrap_or_default(),
        problems,
        download_bytes,
    }
}

impl std::fmt::Display for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mark = |ok: bool| if ok { "[ OK  ]" } else { "[ !!  ]" };
        writeln!(
            f,
            "{} model wajah{}",
            mark(self.models_ready),
            if self.models_ready {
                String::new()
            } else {
                format!(
                    " belum lengkap: jalankan `esas-supports face download` ({} MB)",
                    self.download_bytes.div_ceil(1_000_000)
                )
            }
        )?;
        writeln!(
            f,
            "{} pernyataan lisensi{}",
            mark(self.license_accepted),
            if self.license_accepted {
                ""
            } else {
                " belum ada: jalankan `esas-supports face accept` setelah membaca BACA-DULU.md"
            }
        )?;
        if !self.enabled {
            writeln!(f, "[ !!  ] FSA_FACE_ENABLED=false: rute wajah dimatikan")?;
        }
        write!(
            f,
            "Verifikasi wajah: {}",
            if self.ready {
                "siap (mulai ulang layanan bila baru diubah)"
            } else {
                "belum siap"
            }
        )
    }
}

/// Mencatat pernyataan lisensi di `esas.env`. Aktif sesudah layanan dimulai ulang.
pub fn accept(config: &Path) -> Result<(), String> {
    envfile::set_value(config, LICENSE_KEY, LICENSE_ACK)
        .map_err(|e| format!("{} tidak bisa diubah: {e}", config.display()))
}

/// Mengunduh berkas yang belum sah ke `dir` dengan `curl` (ada di Windows 10 ke atas, macOS, dan
/// Linux), lalu memeriksa ukuran dan SHA-256 sebelum memakai nama akhirnya. Berkas yang sudah
/// sah dilewati, jadi aman diulang.
pub fn download(
    dir: &Path,
    files: &[ModelFile],
    curl: &str,
    mut say: impl FnMut(String),
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("folder {}: {e}", dir.display()))?;
    for file in files {
        let target = dir.join(file.name);
        if models::inspect(&target, file) == FileState::Valid {
            say(format!("{}: sudah ada dan sah", file.name));
            continue;
        }
        say(format!("{}: mengunduh ({} byte)", file.name, file.size));
        let part = dir.join(format!("{}.part", file.name));
        let _ = std::fs::remove_file(&part);
        let output = Command::new(curl)
            .args([
                "--location",
                "--fail",
                "--silent",
                "--show-error",
                "--retry",
                "3",
                "--retry-delay",
                "3",
                "--connect-timeout",
                "20",
                "--max-time",
                "900",
                "--output",
            ])
            .arg(&part)
            .arg(file.url)
            .output()
            .map_err(|e| format!("{curl} tidak bisa dijalankan: {e}"))?;
        if !output.status.success() {
            let _ = std::fs::remove_file(&part);
            return Err(format!(
                "{}: unduhan gagal: {}",
                file.name,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        if models::inspect(&part, file) != FileState::Valid {
            let _ = std::fs::remove_file(&part);
            return Err(format!(
                "{}: ukuran atau SHA-256 tidak cocok; berkas dibuang, ulangi",
                file.name
            ));
        }
        std::fs::rename(&part, &target)
            .map_err(|e| format!("{}: tidak bisa dipasang: {e}", file.name))?;
        say(format!("{}: terpasang", file.name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn face(dir: Option<PathBuf>, ack: &str, enabled: bool) -> FaceSettings {
        let mut face = crate::config::Settings::load(
            &|k| (k == "FSA_API_KEYS").then(|| "t:k".to_string()),
            Path::new("/"),
        )
        .unwrap()
        .face;
        face.model_dir = dir;
        face.license_ack = ack.into();
        face.enabled = enabled;
        face
    }

    /// Berkas palsu yang ukuran dan SHA-256-nya benar untuk sebuah `ModelFile` uji.
    fn fake(dir: &Path, name: &'static str, body: &[u8]) -> ModelFile {
        use sha2::{Digest, Sha256};
        std::fs::write(dir.join(name), body).unwrap();
        ModelFile {
            role: "uji",
            name,
            size: body.len() as u64,
            sha256: Box::leak(models::hex(&Sha256::digest(body)).into_boxed_str()),
            url: Box::leak(format!("file://{}", dir.join(name).display()).into_boxed_str()),
        }
    }

    #[test]
    fn a_fresh_install_needs_both_the_models_and_the_statement() {
        let dir = tempfile::tempdir().unwrap();
        let setup = status(&face(Some(dir.path().join("face")), "", true));
        assert!(!setup.models_ready && !setup.license_accepted && !setup.ready);
        assert_eq!(setup.problems[0], "license_ack_missing");
        assert_eq!(
            setup.download_bytes,
            MODEL_FILES.iter().map(|f| f.size).sum::<u64>()
        );
        let text = setup.to_string();
        assert!(
            text.contains("face download") && text.contains("face accept"),
            "{text}"
        );
    }

    #[test]
    fn the_statement_alone_is_not_enough_and_neither_are_the_models_alone() {
        let dir = tempfile::tempdir().unwrap();
        let setup = status(&face(Some(dir.path().to_path_buf()), LICENSE_ACK, true));
        assert!(setup.license_accepted && !setup.models_ready && !setup.ready);
        assert!(setup.problems.contains(&"detector_file_missing"));
        assert_eq!(setup.model_dir, dir.path().display().to_string());
    }

    #[test]
    fn nothing_is_ready_when_the_route_is_switched_off() {
        let setup = status(&face(None, LICENSE_ACK, false));
        assert!(!setup.enabled && !setup.ready);
        assert_eq!(setup.problems, ["model_dir_not_set"]);
    }

    #[test]
    fn accepting_writes_the_exact_statement_the_service_requires() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("esas.env");
        std::fs::write(&config, "FSA_API_KEYS=a:b\n# FSA_FACE_MODEL_LICENSE_ACK=\n").unwrap();
        accept(&config).unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        let values = envfile::parse_env_file(&text);
        assert_eq!(values[LICENSE_KEY], LICENSE_ACK);
        assert_eq!(values["FSA_API_KEYS"], "a:b");
        accept(&config).unwrap();
        assert_eq!(
            std::fs::read_to_string(&config)
                .unwrap()
                .matches(LICENSE_KEY)
                .count(),
            2, // satu komentar contoh, satu nilai
        );
        // Tanpa berkas konfigurasi, jawabannya galat yang jelas, bukan berkas baru yang tersasar.
        assert!(
            accept(&dir.path().join("tidak-ada.env"))
                .unwrap_err()
                .contains("tidak bisa diubah")
        );
    }

    #[cfg(unix)]
    #[test]
    fn downloading_installs_only_what_checks_out_and_skips_what_is_already_valid() {
        let source = tempfile::tempdir().unwrap();
        let a = fake(source.path(), "a.onnx", b"isi a");
        let b = fake(source.path(), "b.onnx", b"isi b");
        let target = tempfile::tempdir().unwrap();
        let dir = target.path().join("face");
        let mut said = Vec::new();
        download(&dir, &[a, b], "curl", |line| said.push(line)).unwrap();
        assert_eq!(std::fs::read(dir.join("a.onnx")).unwrap(), b"isi a");
        assert_eq!(std::fs::read(dir.join("b.onnx")).unwrap(), b"isi b");
        assert!(!dir.join("a.onnx.part").exists());
        // Diulang: tidak mengunduh lagi.
        said.clear();
        download(&dir, &[a, b], "curl", |line| said.push(line)).unwrap();
        assert!(said.iter().all(|l| l.contains("sudah ada")), "{said:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_download_with_the_wrong_checksum_is_thrown_away() {
        let source = tempfile::tempdir().unwrap();
        let mut bad = fake(source.path(), "c.onnx", b"isi asli");
        bad.sha256 = "0".repeat(64).leak();
        let target = tempfile::tempdir().unwrap();
        let error = download(target.path(), &[bad], "curl", |_| {}).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        assert!(!target.path().join("c.onnx").exists());
        assert!(!target.path().join("c.onnx.part").exists());
    }

    #[test]
    fn a_failed_transfer_says_why_and_leaves_nothing_behind() {
        let target = tempfile::tempdir().unwrap();
        let missing = ModelFile {
            role: "uji",
            name: "d.onnx",
            size: 1,
            sha256: "00",
            url: "file:///tidak/ada/sama/sekali",
        };
        let error = download(target.path(), &[missing], "curl", |_| {}).unwrap_err();
        assert!(error.contains("d.onnx"), "{error}");
        assert!(!target.path().join("d.onnx.part").exists());
        let error =
            download(target.path(), &[missing], "program-yang-tidak-ada", |_| {}).unwrap_err();
        assert!(error.contains("tidak bisa dijalankan"), "{error}");
    }
}
