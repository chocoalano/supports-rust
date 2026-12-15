//! `doctor`: target, lokasi aset, versi runtime dan model, dan apakah semuanya cocok.
//! Setiap pemeriksaan dijalankan sendiri supaya satu kegagalan tidak menutupi yang lain.

use std::path::Path;

use serde::Serialize;

use crate::config::Settings;
use crate::face::engine::{FaceEngine, OrtEngine};
use crate::manifest::{self, ModelEntry};
use crate::rag;
use crate::tts;
use crate::whisper::WhisperEngine;
use crate::{cpu, vad};

#[derive(Debug, Serialize)]
pub struct Check {
    pub ok: bool,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

impl Check {
    fn passed() -> Self {
        Self {
            ok: true,
            reason: None,
            detail: None,
        }
    }

    fn failed(reason: &str, detail: impl Into<String>) -> Self {
        Self {
            ok: false,
            reason: Some(reason.into()),
            detail: Some(detail.into()),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Models {
    #[serde(flatten)]
    pub check: Check,
    pub dir: String,
    pub items: Vec<ModelEntry>,
}

#[derive(Debug, Serialize)]
pub struct Runtime {
    #[serde(flatten)]
    pub check: Check,
    pub library: String,
    pub build_info: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub ok: bool,
    pub version: &'static str,
    pub commit: &'static str,
    pub target: &'static str,
    pub base_dir: String,
    pub config_file: Option<String>,
    pub listen: String,
    pub api_keys: usize,
    pub whisper_cpp: &'static str,
    pub cpu_required: &'static str,
    pub cpu: Check,
    pub temp_dir: Check,
    pub models: Models,
    pub runtime: Runtime,
    /// Memuat VAD dan Whisper sungguhan; hanya bila tiga di atas lulus.
    pub engine: Check,
    /// Model chatbot dan embedding; lulus bila chatbot dimatikan.
    pub chat: Check,
    /// Hanya model bahasa yang belum ada: installer rilis tidak membawanya, jadi `chat` gagal
    /// tetapi `ok` tidak ikut turun. Dipasang dengan `pasang-model-bahasa`.
    pub language_model_pending: bool,
    /// Model suara; lulus bila text-to-speech dimatikan.
    pub tts: Check,
    /// Kemiripan wajah: modelnya dipasang operator dan tidak ikut installer, jadi hasilnya tidak
    /// memengaruhi `ok`; lulus bila dimatikan.
    pub face: Check,
    /// OCR: mati bawaannya, dan Tesseract dipasang operator, jadi hasilnya tidak memengaruhi `ok`.
    pub ocr_enabled: bool,
    pub ocr: Check,
    pub warnings: Vec<String>,
}

/// Model wajah dan lisensinya diperiksa seperti saat permintaan pertama; bila lengkap, ikut dimuat.
fn face_check(settings: &Settings) -> Check {
    if !settings.face.enabled {
        return Check::passed();
    }
    let problems = crate::face::models::problems(&settings.face);
    if !problems.is_empty() {
        return Check::failed(problems[0], problems.join(", "));
    }
    match OrtEngine::new(settings.face.clone()).load() {
        Ok(()) => Check::passed(),
        Err(e) => {
            let reason = e
                .details
                .get("reason")
                .and_then(|r| r.as_str())
                .unwrap_or("engine_failed_to_load");
            Check::failed(reason, e.message)
        }
    }
}

/// Tesseract, data bahasa bawaan, dan pembaca PDF diperiksa seperti `GET /ocr/ready`, ditambah
/// bahasa bawaan yang dibutuhkan permintaan tanpa `languages`.
fn ocr_check(settings: &Settings) -> Check {
    if !settings.ocr.enabled {
        return Check::passed();
    }
    let ocr = crate::ocr::service::Ocr::new(settings.ocr.clone());
    let state = ocr.ready();
    if !state.ready {
        let reason = state
            .reason
            .unwrap_or_else(|| "engine_failed_to_run".into());
        return Check::failed(&reason, format!("{} {}", ocr.name(), ocr.version()));
    }
    let wanted = ocr.parameters("", "line", "auto", None, None);
    match wanted.and_then(|params| ocr.accepts("", &params)) {
        Ok(()) => Check::passed(),
        Err(e) => {
            let reason = e
                .details
                .get("reason")
                .and_then(|r| r.as_str())
                .unwrap_or(e.code);
            let languages = e
                .details
                .get("languages")
                .map(ToString::to_string)
                .unwrap_or_default();
            Check::failed(reason, format!("{} {languages}", e.message))
        }
    }
}

pub fn run(settings: &Settings, base: &Path, config_file: Option<&Path>) -> Report {
    let missing = cpu::missing_features();
    let cpu = if missing.is_empty() {
        Check::passed()
    } else {
        Check::failed(
            "cpu_not_supported",
            format!("CPU lacks: {}", missing.join(", ")),
        )
    };
    let temp_dir = match tempfile::tempfile_in(&settings.temp_dir) {
        Ok(_) => Check::passed(),
        Err(e) => Check::failed(
            "temp_dir_not_writable",
            format!("{}: {e}", settings.temp_dir.display()),
        ),
    };

    let verified = manifest::verify(&settings.model_dir);
    let models = Models {
        check: match &verified {
            Ok(_) => Check::passed(),
            Err(e) => Check::failed(e.problem.reason(), e.detail.clone()),
        },
        dir: settings.model_dir.display().to_string(),
        items: verified
            .as_ref()
            .map(|v| vec![v.whisper.clone(), v.vad.clone()])
            .unwrap_or_default(),
    };

    let loaded = vad::load_runtime(&settings.ort_library);
    let runtime = Runtime {
        check: match &loaded {
            Ok(_) => Check::passed(),
            Err(e) => Check::failed("engine_not_installed", e.clone()),
        },
        library: settings.ort_library.display().to_string(),
        build_info: loaded.is_ok().then(|| ort::info().to_string()),
    };

    let engine = match (cpu.ok, verified, loaded) {
        (true, Ok(models), Ok(environment)) => {
            match WhisperEngine::open(settings, &models, environment) {
                Ok(_) => Check::passed(),
                Err(e) => Check::failed(e.reason, e.detail),
            }
        }
        _ => Check::failed("not_checked", "perbaiki pemeriksaan di atas dahulu"),
    };

    let chat = match settings.chat_enabled.then(|| rag::load_embedder(settings)) {
        None | Some(Ok(_)) => Check::passed(),
        Some(Err(e)) => Check::failed(e.reason, e.detail),
    };

    let tts = match settings.tts_enabled.then(|| tts::load(settings)) {
        None | Some(Ok(_)) => Check::passed(),
        Some(Err((reason, detail))) => Check::failed(reason, detail),
    };

    let language_model_pending = settings.chat_enabled
        && !chat.ok
        && manifest::language_model_missing(&settings.model_dir, settings.chat_model.as_deref());
    let face = face_check(settings);
    let ocr = ocr_check(settings);

    let mut warnings = Vec::new();
    if settings.api_keys.is_empty() && !settings.debug {
        warnings.push("FSA_API_KEYS kosong: semua permintaan transkripsi akan dijawab 503".into());
    }
    if settings.debug {
        warnings.push("FSA_DEBUG aktif".into());
    }
    if settings.listen_addr.ip().is_loopback() {
        warnings.push(format!(
            "FSA_LISTEN_ADDR {} hanya bisa dihubungi dari komputer ini; komputer lain akan timeout (isi 0.0.0.0:{} agar bisa)",
            settings.listen_addr,
            settings.listen_addr.port()
        ));
    } else {
        warnings.push("mendengarkan di luar loopback: pastikan TLS dan kontrol akses".into());
    }

    Report {
        ok: cpu.ok
            && temp_dir.ok
            && models.check.ok
            && runtime.check.ok
            && engine.ok
            && (chat.ok || language_model_pending)
            && tts.ok,
        version: env!("CARGO_PKG_VERSION"),
        commit: env!("BUILD_COMMIT"),
        target: env!("BUILD_TARGET"),
        base_dir: base.display().to_string(),
        config_file: config_file.map(|p| p.display().to_string()),
        listen: settings.listen_addr.to_string(),
        api_keys: settings.api_keys.len(),
        whisper_cpp: whisper_rs::get_whisper_version(),
        cpu_required: cpu::required_features(),
        cpu,
        temp_dir,
        models,
        runtime,
        engine,
        chat,
        language_model_pending,
        tts,
        face,
        ocr_enabled: settings.ocr.enabled,
        ocr,
        warnings,
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let line =
            |f: &mut std::fmt::Formatter<'_>, name: &str, c: &Check| match (&c.reason, &c.detail) {
                _ if c.ok => writeln!(f, "[ OK  ] {name}"),
                (Some(reason), Some(detail)) => writeln!(f, "[GAGAL] {name}: {reason} - {detail}"),
                _ => writeln!(f, "[GAGAL] {name}"),
            };
        writeln!(
            f,
            "esas-supports {} (commit {}, {})",
            self.version, self.commit, self.target
        )?;
        writeln!(f, "folder paket : {}", self.base_dir)?;
        writeln!(
            f,
            "konfigurasi  : {}",
            self.config_file.as_deref().unwrap_or("(environment saja)")
        )?;
        writeln!(
            f,
            "alamat       : {} ({} API key)",
            self.listen, self.api_keys
        )?;
        writeln!(f, "whisper.cpp  : {}", self.whisper_cpp)?;
        line(f, &format!("CPU ({})", self.cpu_required), &self.cpu)?;
        line(f, "folder sementara", &self.temp_dir)?;
        line(
            f,
            &format!("model di {}", self.models.dir),
            &self.models.check,
        )?;
        for m in &self.models.items {
            writeln!(
                f,
                "        {} {} ({}, {}) sha256 {}",
                m.name, m.version, m.format, m.file, m.sha256
            )?;
        }
        line(
            f,
            &format!("ONNX Runtime di {}", self.runtime.library),
            &self.runtime.check,
        )?;
        if let Some(info) = &self.runtime.build_info {
            writeln!(f, "        {info}")?;
        }
        line(f, "mesin transkripsi", &self.engine)?;
        if self.language_model_pending {
            writeln!(
                f,
                "[BELUM] chatbot: model bahasa belum dipasang (jalankan pasang-model-bahasa): {}",
                self.chat.detail.as_deref().unwrap_or("")
            )?;
        } else {
            line(f, "chatbot (model dan embedding)", &self.chat)?;
        }
        line(f, "suara (text-to-speech)", &self.tts)?;
        // Model wajah dipasang operator; belum terpasang tidak membuat layanan tidak siap.
        match (&self.face.ok, &self.face.detail) {
            (true, _) => writeln!(f, "[ OK  ] kemiripan wajah")?,
            (false, detail) => writeln!(
                f,
                "[BELUM] kemiripan wajah (opsional): {} -> `esas-supports face status` menjelaskan langkahnya",
                detail.as_deref().unwrap_or("belum siap")
            )?,
        }
        // OCR juga dipasang operator: yang belum siap tidak membuat layanan tidak siap.
        match (self.ocr_enabled, &self.ocr.ok, &self.ocr.detail) {
            (false, _, _) => writeln!(
                f,
                "[ OK  ] OCR (dimatikan; FSA_OCR_ENABLED=true untuk menyalakan)"
            )?,
            (true, true, _) => writeln!(f, "[ OK  ] OCR (Tesseract)")?,
            (true, false, detail) => writeln!(
                f,
                "[BELUM] OCR (opsional): {} - {}",
                self.ocr.reason.as_deref().unwrap_or("belum siap"),
                detail.as_deref().unwrap_or_default()
            )?,
        }
        for warning in &self.warnings {
            writeln!(f, "[PERHATIAN] {warning}")?;
        }
        writeln!(f, "{}", if self.ok { "SIAP" } else { "TIDAK SIAP" })
    }
}
