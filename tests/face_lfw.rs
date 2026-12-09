//! Diferensial `POST /face/verify-image`: jawaban layanan Go (OpenCV) yang direkam SEKALI di
//! `tests/fixtures/face_lfw_golden.json` dibandingkan dengan mesin Rust (`image` + ONNX Runtime)
//! atas masukan yang sama. Uji ini Rust murni: tidak butuh, dan tidak pernah menjalankan, Go.
//!
//! Masukan: 120 percobaan LFW (seed 7), masukan tambahan di luar jangkauan foto LFW 250 px
//! (ukuran besar, EXIF, JPEG progresif dan kroma lain, PNG/WebP/BMP, permintaan yang ditolak), dan
//! percobaan dekat ambang yang disaring dari kolam LFW memakai skor Go. Semuanya dibangkitkan
//! oleh `tests/support/inputs.rs`, kode yang sama dengan perekam
//! (`cargo run --example record_face_golden`).
//!
//! Butuh `FSA_TEST_MODEL_DIR`, `FSA_ORT_LIBRARY`, dan foto LFW dari `LFW_DIR` atau
//! `~/.cache/esas-fsa-testdata/lfw`; tanpa salah satunya uji utama melapor DILEWATI dan lulus.
//! Uji unit di bawahnya tidak butuh apa pun.

mod support;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::Request;
use esas_supports_rust::config::Settings;
use esas_supports_rust::face::engine::OrtEngine;
use esas_supports_rust::face::models::LICENSE_ACK;
use esas_supports_rust::face::pipeline::{self, Overrides, ReferenceUpload};
use esas_supports_rust::http::{AppState, router};
use http_body_util::BodyExt;
use serde_json::Value;
use support::inputs::{self, Case};
use tower::ServiceExt;

/// Selisih skor mutlak terbesar yang diizinkan antara Go (libjpeg-turbo/OpenCV) dan Rust (zune-jpeg
/// dan penyelarasan sendiri): maksimum terukur atas seluruh rekaman, dibulatkan ke atas ke
/// kelipatan 0.005 berikutnya (angka dan caranya di `docs/evidence/face-score-delta.md`).
const TOLERANCE: f64 = 0.035;
/// Sama untuk kemiripan per pasangan (`capture.similarity`, `capture_similarity`,
/// `similarity_to_group`, `cohesion`), yang tidak dirata-ratakan seperti skor.
const PAIR_TOLERANCE: f64 = 0.09;
/// Selisih terbesar `capture.face_pixels` (sisi terpendek kotak wajah, piksel).
const FACE_PIXELS_TOLERANCE: i64 = 2;
/// Di atas ini selisihnya bukan lagi selisih decoder: cacat, berhenti dan selidiki.
const HARD_STOP: f64 = 0.05;
/// Keputusan yang beda antara Go dan Rust yang melibatkan `inconclusive`, satu per satu
/// `(percobaan, keputusan Go, keputusan Rust)`. Kosong bila tidak ada; bergesernya keputusan yang
/// melibatkan `match` dan `no_match` secara langsung tidak pernah diizinkan.
const ALLOWED_DECISION_FLIPS: &[(&str, &str, &str)] = &[
    // Go skor 0.3291 (di bawah batas bawah pita 0.33), Rust 0.3622: kotak wajah tangkapan Go dan
    // Rust berbeda 5 piksel (tinggi 143 vs 138) karena selisih decoder JPEG; dengan PNG yang sama
    // persis kotak dan skornya identik.
    ("near-818", "no_match", "inconclusive"),
];
/// Perbedaan deteksi wajah ke-2 yang sah, `(percobaan, jenis)`: wajah palsu dengan skor deteksi
/// 0.8499 / 0.8490 (Rust, dan Go bila masukannya PNG yang sama) tepat di bawah ambang
/// `FSA_MIN_DET_SCORE` 0.85, sedangkan piksel JPEG Go (libjpeg-turbo) memberi skor >= 0.85. Bukan
/// cacat deteksi: PNG berpiksel sama memberi `faces_found` dan kotak yang identik di kedua sisi
/// (bukti di `docs/evidence/face-score-delta.md`). `matched_references` ikut bergeser pada
/// `near-818` karena skor kemiripan satu rujukan melewati 0.35 bersama pergeseran kotak itu.
const ALLOWED_DETECTION_DIFFS: &[(&str, &str)] = &[
    ("x-mixed_refs-1", "faces_found"),
    ("x-mixed_refs-1", "warnings"),
    ("near-517", "skip_reason"),
    ("near-818", "matched_references"),
];

const GOLDEN: &str = include_str!("fixtures/face_lfw_golden.json");

fn golden() -> Vec<Value> {
    let file: Value = serde_json::from_str(GOLDEN).expect("rekaman bukan JSON");
    file["trials"].as_array().expect("trials").clone()
}

// ------------------------------------------------------------------ perangkat

fn lfw_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("LFW_DIR").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/esas-fsa-testdata/lfw"))
    })?;
    dir.is_dir().then_some(dir)
}

struct Rig {
    engine: Arc<OrtEngine>,
    app: axum::Router,
    settings: Settings,
}

fn rig() -> Option<Rig> {
    let dir = std::env::var("FSA_TEST_MODEL_DIR").ok()?;
    let library = std::env::var("FSA_ORT_LIBRARY").ok()?;
    let env: HashMap<String, String> = [
        ("FSA_API_KEYS", "uji:k1"),
        ("FSA_RATE_LIMIT_PER_MINUTE", "1000000"),
        ("FSA_FACE_MODEL_DIR", dir.as_str()),
        ("FSA_FACE_MODEL_LICENSE_ACK", LICENSE_ACK),
        ("FSA_ORT_LIBRARY", library.as_str()),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let load = || Settings::load(&|k| env.get(k).cloned(), Path::new("/")).unwrap();
    let settings = load();
    let engine = Arc::new(OrtEngine::new(settings.face.clone()));
    let app = router(AppState::with_face(load(), engine.clone()));
    Some(Rig {
        engine,
        app,
        settings,
    })
}

/// Jawaban router Rust untuk satu percobaan: `(status, badan JSON)`.
async fn through_router(app: &axum::Router, case: &Case) -> (u16, Value) {
    let (content_type, payload) = case.multipart();
    let request = Request::post("/api/v1/face/verify-image")
        .header("x-api-key", "k1")
        .header("content-type", content_type)
        .header("content-length", payload.len())
        .body(Body::from(payload))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// `verify_image` langsung di dalam proses (tanpa HTTP), dalam bentuk JSON.
fn in_process(rig: &Rig, case: &Case) -> Result<Value, (u16, &'static str)> {
    let refs: Vec<ReferenceUpload> = case
        .request_refs
        .iter()
        .enumerate()
        .map(|(index, u)| ReferenceUpload {
            index,
            filename: Some(u.filename.clone()),
            payload: u.data.clone(),
        })
        .collect();
    pipeline::verify_image(
        rig.engine.as_ref(),
        &rig.settings.face,
        &refs,
        &case.request_capture.data,
        Overrides::default(),
        false,
        &AtomicBool::new(false),
    )
    .map(|r| serde_json::to_value(r).unwrap())
    .map_err(|e| (e.status, e.code))
}

// ------------------------------------------------------------------ pembanding

fn num(v: &Value, pointer: &str) -> Option<f64> {
    v.pointer(pointer).and_then(Value::as_f64)
}

fn text<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer).and_then(Value::as_str)
}

/// `skip_reason` tiap rujukan menurut indeks: dari jawaban 200 atau dari rincian galat.
fn skip_reasons(body: &Value) -> Vec<(u64, Option<String>)> {
    let images = body
        .pointer("/reference/images")
        .or_else(|| body.pointer("/error/details/images"))
        .and_then(Value::as_array);
    images
        .into_iter()
        .flatten()
        .map(|i| {
            (
                i["index"].as_u64().unwrap_or(u64::MAX),
                i["skip_reason"].as_str().map(str::to_string),
            )
        })
        .collect()
}

fn filenames(body: &Value) -> Vec<Option<String>> {
    body.pointer("/reference/images")
        .or_else(|| body.pointer("/error/details/images"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|i| i["filename"].as_str().map(str::to_string))
        .collect()
}

/// Rincian galat tanpa angka desimal (skor deteksi dan sejenisnya): kunci lain apa adanya,
/// `images` hanya indeks, nama berkas, dan alasan lewatnya.
fn details_signature(body: &Value) -> Value {
    let mut details = body
        .pointer("/error/details")
        .cloned()
        .unwrap_or(Value::Null);
    if let Some(map) = details.as_object_mut() {
        map.remove("images");
    }
    serde_json::json!({
        "details": details,
        "skip_reasons": skip_reasons(body),
        "filenames": filenames(body),
    })
}

/// Peringatan tanpa angka (kohesi, jumlah wajah): Go dan Rust menulis angkanya dari sumber yang
/// sama, jadi yang dibandingkan kalimatnya.
fn warning_shapes(body: &Value) -> Vec<String> {
    body["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|w| {
            w.chars()
                .map(|c| if c.is_ascii_digit() { '#' } else { c })
                .collect()
        })
        .collect()
}

#[derive(Default)]
struct Series(Vec<f64>);

impl Series {
    fn add(&mut self, v: f64) {
        self.0.push(v);
    }

    fn max(&self) -> f64 {
        self.0.iter().copied().fold(0.0, f64::max)
    }

    fn mean(&self) -> f64 {
        if self.0.is_empty() {
            0.0
        } else {
            self.0.iter().sum::<f64>() / self.0.len() as f64
        }
    }

    /// Peringkat terdekat.
    fn p95(&self) -> f64 {
        let mut v = self.0.clone();
        v.sort_by(f64::total_cmp);
        match v.len() {
            0 => 0.0,
            n => v[((0.95 * n as f64).ceil() as usize).clamp(1, n) - 1],
        }
    }
}

#[derive(Default)]
struct ClassStats {
    total: usize,
    answered: usize,
    score: Series,
    pair: Series,
    face_pixels: Series,
    flips: usize,
}

#[derive(Default)]
struct Report {
    /// Pelanggaran keras: tiap baris menyebut percobaannya.
    violations: Vec<String>,
    /// `(percobaan, keputusan Go, keputusan Rust)` yang melibatkan `inconclusive`.
    flips: Vec<(String, String, String)>,
    classes: BTreeMap<String, ClassStats>,
    overall: ClassStats,
    /// Selisih terbesar per kolom turunan, untuk laporan.
    percent: Series,
    confidence: Series,
    /// `(percobaan, jenis, rincian)`: faces_found, skip_reason, warnings, matched_references.
    detection_diffs: Vec<(String, String, String)>,
}

/// Selisih mutlak dua angka JSON desimal; `None` bila salah satunya tidak ada.
fn delta(go: &Value, rust: &Value, pointer: &str) -> Option<f64> {
    Some((num(go, pointer)? - num(rust, pointer)?).abs())
}

fn compare(report: &mut Report, trial: &Value, status: u16, rust: &Value) {
    let name = trial["trial"].as_str().unwrap().to_string();
    let class = trial["class"].as_str().unwrap().to_string();
    let go = &trial["response"];
    let go_status = trial["status"].as_u64().unwrap() as u16;
    let mut bad = |what: String| report.violations.push(format!("{name}: {what}"));
    let mut local_bad: Vec<String> = Vec::new();

    if status != go_status {
        local_bad.push(format!("status Go {go_status} != Rust {status}"));
    }
    if text(go, "/error/code") != text(rust, "/error/code") {
        local_bad.push(format!(
            "error.code Go {:?} != Rust {:?}",
            text(go, "/error/code"),
            text(rust, "/error/code")
        ));
    }
    if go_status != 200 || status != 200 {
        if text(go, "/error/message") != text(rust, "/error/message") {
            local_bad.push(format!(
                "error.message Go {:?} != Rust {:?}",
                text(go, "/error/message"),
                text(rust, "/error/message")
            ));
        }
        if details_signature(go) != details_signature(rust) {
            local_bad.push(format!(
                "error.details Go {} != Rust {}",
                details_signature(go),
                details_signature(rust)
            ));
        }
    }
    let stats = report.classes.entry(class).or_default();
    stats.total += 1;
    report.overall.total += 1;
    if go_status != 200 || status != 200 {
        for line in local_bad {
            bad(line);
        }
        return;
    }

    // Kedua sisi menjawab 200.
    stats.answered += 1;
    report.overall.answered += 1;
    let mut diff = |kind: &str, detail: String| {
        report
            .detection_diffs
            .push((name.clone(), kind.to_string(), detail));
    };
    if skip_reasons(go) != skip_reasons(rust) {
        diff(
            "skip_reason",
            format!("Go {:?} != Rust {:?}", skip_reasons(go), skip_reasons(rust)),
        );
    }
    if filenames(go) != filenames(rust) {
        local_bad.push(format!(
            "filename Go {:?} != Rust {:?}",
            filenames(go),
            filenames(rust)
        ));
    }
    if go["capture"]["faces_found"] != rust["capture"]["faces_found"] {
        diff(
            "faces_found",
            format!(
                "Go {} != Rust {}",
                go["capture"]["faces_found"], rust["capture"]["faces_found"]
            ),
        );
    }
    for key in ["thresholds", "model"] {
        if go[key] != rust[key] {
            local_bad.push(format!("{key} Go {} != Rust {}", go[key], rust[key]));
        }
    }
    if warning_shapes(go) != warning_shapes(rust) {
        diff(
            "warnings",
            format!("Go {} != Rust {}", go["warnings"], rust["warnings"]),
        );
    }
    for key in [
        "/reference/submitted",
        "/reference/accepted",
        "/reference/rejected",
        "/reference/consistent",
    ] {
        if go.pointer(key) != rust.pointer(key) {
            local_bad.push(format!(
                "{key} Go {:?} != Rust {:?}",
                go.pointer(key),
                rust.pointer(key)
            ));
        }
    }
    if go["capture"]["matched_references"] != rust["capture"]["matched_references"] {
        diff(
            "matched_references",
            format!(
                "Go {} != Rust {}",
                go["capture"]["matched_references"], rust["capture"]["matched_references"]
            ),
        );
    }

    // Keputusan.
    let (go_decision, rust_decision) = (
        go["decision"].as_str().unwrap_or("?"),
        rust["decision"].as_str().unwrap_or("?"),
    );
    if go_decision != rust_decision {
        stats.flips += 1;
        report.overall.flips += 1;
        let direct = [go_decision, rust_decision].contains(&"match")
            && [go_decision, rust_decision].contains(&"no_match");
        if direct {
            local_bad.push(format!(
                "KEPUTUSAN TERBALIK {go_decision} -> {rust_decision}"
            ));
        } else {
            report
                .flips
                .push((name.clone(), go_decision.into(), rust_decision.into()));
        }
    }

    // Angka.
    let d_score = delta(go, rust, "/score");
    match d_score {
        Some(d) => {
            stats.score.add(d);
            report.overall.score.add(d);
            if d > HARD_STOP {
                local_bad.push(format!("|dscore| {d:.4} > {HARD_STOP}"));
            } else if d > TOLERANCE + 1e-9 {
                local_bad.push(format!("|dscore| {d:.4} > TOLERANCE {TOLERANCE}"));
            }
        }
        None => local_bad.push("score tidak ada di salah satu sisi".into()),
    }
    if let Some(d) = delta(go, rust, "/score_percent") {
        report.percent.add(d);
    }
    if let Some(d) = delta(go, rust, "/confidence") {
        report.confidence.add(d);
    }
    let mut pairs: Vec<(String, f64)> = Vec::new();
    for key in ["/capture/similarity", "/reference/cohesion"] {
        if let Some(d) = delta(go, rust, key) {
            pairs.push((key.into(), d));
        }
    }
    let images = |v: &Value| {
        v.pointer("/reference/images")
            .and_then(Value::as_array)
            .cloned()
    };
    if let (Some(g), Some(r)) = (images(go), images(rust)) {
        for (i, (gi, ri)) in g.iter().zip(&r).enumerate() {
            for key in ["capture_similarity", "similarity_to_group"] {
                if let (Some(a), Some(b)) = (gi[key].as_f64(), ri[key].as_f64()) {
                    pairs.push((format!("images[{i}].{key}"), (a - b).abs()));
                }
            }
        }
    }
    for (key, d) in pairs {
        stats.pair.add(d);
        report.overall.pair.add(d);
        if d > PAIR_TOLERANCE + 1e-9 {
            local_bad.push(format!("{key} berselisih {d:.4} > {PAIR_TOLERANCE}"));
        }
    }
    if let (Some(a), Some(b)) = (
        go.pointer("/capture/face_pixels").and_then(Value::as_i64),
        rust.pointer("/capture/face_pixels").and_then(Value::as_i64),
    ) {
        let d = (a - b).abs();
        stats.face_pixels.add(d as f64);
        report.overall.face_pixels.add(d as f64);
        if d > FACE_PIXELS_TOLERANCE {
            local_bad.push(format!("face_pixels Go {a} != Rust {b}"));
        }
    }
    for line in local_bad {
        bad(line);
    }
}

fn print_summary(report: &Report, rust_ms: u128) {
    let row = |label: &str, s: &ClassStats| {
        eprintln!(
            "{label:<24} {:>5} {:>5} | {:>8.4} {:>8.4} {:>8.4} | {:>8.4} {:>8.4} | {:>5.0} {:>5.2} | {:>5}",
            s.total,
            s.answered,
            s.score.max(),
            s.score.mean(),
            s.score.p95(),
            s.pair.max(),
            s.pair.mean(),
            s.face_pixels.max(),
            s.face_pixels.mean(),
            s.flips,
        );
    };
    eprintln!(
        "\nRINGKASAN DIFERENSIAL Go (rekaman) vs Rust ({} percobaan, {} dijawab 200, {rust_ms} ms)",
        report.overall.total, report.overall.answered
    );
    eprintln!(
        "{:<24} {:>5} {:>5} | {:>8} {:>8} {:>8} | {:>8} {:>8} | {:>5} {:>5} | {:>5}",
        "kelas", "n", "n200", "dskor mx", "mean", "p95", "pair mx", "mean", "px mx", "mean", "beda"
    );
    for (class, stats) in &report.classes {
        row(class, stats);
    }
    row("SEMUA", &report.overall);
    eprintln!(
        "score_percent max {:.4}; confidence max {:.4}; TOLERANCE {TOLERANCE}; PAIR_TOLERANCE {PAIR_TOLERANCE}",
        report.percent.max(),
        report.confidence.max()
    );
    eprintln!(
        "keputusan beda: {} (melibatkan inconclusive: {})",
        report.overall.flips,
        report.flips.len()
    );
    for (name, go, rust) in &report.flips {
        eprintln!("  {name}: Go {go} -> Rust {rust}");
    }
    eprintln!(
        "beda deteksi (faces_found, skip_reason, warnings, matched_references): {}",
        report.detection_diffs.len()
    );
    for (name, kind, detail) in &report.detection_diffs {
        eprintln!("  {name} {kind}: {detail}");
    }
}

/// Deskripsi masukan di rekaman harus sama dengan yang dibangkitkan sekarang: kalau tidak,
/// rekaman milik masukan lain dan perbandingannya tak berarti.
fn check_descriptions(trial: &Value, case: &Case) -> Result<(), String> {
    let refs: Vec<&str> = trial["refs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if refs != case.refs.iter().map(String::as_str).collect::<Vec<_>>()
        || trial["capture"] != case.capture.as_str()
        || trial["class"] != case.class.as_str()
    {
        return Err(format!(
            "{}: masukan yang dibangkitkan tidak cocok dengan rekaman (rekam ulang?)",
            case.name
        ));
    }
    Ok(())
}

#[tokio::test]
async fn lfw_scores_within_measured_tolerance() {
    let (Some(rig), Some(lfw)) = (rig(), lfw_dir()) else {
        eprintln!(
            "DILEWATI lfw_scores_within_measured_tolerance: FSA_TEST_MODEL_DIR, FSA_ORT_LIBRARY, dan foto LFW (LFW_DIR) harus ada"
        );
        return;
    };
    let trials = golden();
    let names: Vec<String> = trials
        .iter()
        .map(|t| t["trial"].as_str().unwrap().to_string())
        .collect();
    let cases = inputs::cases_named(&lfw, &names);
    let started = std::time::Instant::now();

    let mut report = Report::default();
    let mut sampled_in_process = 0;
    for (trial, case) in trials.iter().zip(&cases) {
        if let Err(e) = check_descriptions(trial, case) {
            report.violations.push(e);
            continue;
        }
        let (status, body) = through_router(&rig.app, case).await;
        compare(&mut report, trial, status, &body);
        // Jalur dalam proses tanpa HTTP harus menjawab persis sama dengan router, kecuali tiga
        // kelas yang ditolak lapisan HTTP sebelum `verify_image` dipanggil.
        if !matches!(
            case.class.as_str(),
            "four_references" | "six_references" | "gif_declared"
        ) {
            let direct = in_process(&rig, case);
            sampled_in_process += 1;
            match direct {
                Ok(v) => {
                    if status != 200
                        || v["score"] != body["score"]
                        || v["decision"] != body["decision"]
                    {
                        report.violations.push(format!(
                            "{}: verify_image dalam proses beda dari router",
                            case.name
                        ));
                    }
                }
                Err((s, code)) => {
                    if s != status || Some(code) != text(&body, "/error/code") {
                        report.violations.push(format!(
                            "{}: verify_image dalam proses galat {s} {code}, router {status}",
                            case.name
                        ));
                    }
                }
            }
        }
    }
    print_summary(&report, started.elapsed().as_millis());
    eprintln!("jalur dalam proses dibandingkan pada {sampled_in_process} percobaan");

    // Beda deteksi harus persis sama dengan daftar izin, dan daftar yang usang ikut gagal.
    let seen: HashSet<(String, String)> = report
        .detection_diffs
        .iter()
        .map(|(n, k, _)| (n.clone(), k.clone()))
        .collect();
    let allowed_diffs: HashSet<(String, String)> = ALLOWED_DETECTION_DIFFS
        .iter()
        .map(|(n, k)| (n.to_string(), k.to_string()))
        .collect();
    for extra in seen.difference(&allowed_diffs) {
        report
            .violations
            .push(format!("beda deteksi yang tidak diizinkan: {extra:?}"));
    }
    for stale in allowed_diffs.difference(&seen) {
        report.violations.push(format!(
            "ALLOWED_DETECTION_DIFFS usang, tidak terjadi lagi: {stale:?}"
        ));
    }

    // Keputusan yang melibatkan inconclusive harus persis sama dengan daftar izin.
    let got: HashSet<(String, String, String)> = report.flips.iter().cloned().collect();
    let allowed: HashSet<(String, String, String)> = ALLOWED_DECISION_FLIPS
        .iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        .collect();
    for extra in got.difference(&allowed) {
        report
            .violations
            .push(format!("keputusan beda yang tidak diizinkan: {extra:?}"));
    }
    for stale in allowed.difference(&got) {
        report.violations.push(format!(
            "ALLOWED_DECISION_FLIPS usang, tidak terjadi lagi: {stale:?}"
        ));
    }
    assert!(
        report.violations.is_empty(),
        "{} pelanggaran:\n{}",
        report.violations.len(),
        report.violations.join("\n")
    );
    assert!(
        report.overall.answered >= 150,
        "terlalu sedikit percobaan yang dijawab"
    );
}

// ------------------------------------------------------- uji unit (tanpa env)

/// LFW sintetis: foto abu-abu bergradasi bernama seperti LFW, cukup untuk memilih percobaan dan
/// membangkitkan masukan. Dibuat sekali per proses di direktori sementara.
fn synthetic_lfw() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("esas-vision-lfw-sintetis");
        // Dua belas orang dengan 8 foto, dua dengan 3 foto (tidak boleh terpilih sebagai rujukan).
        for p in 0..14u32 {
            let person = dir.join(format!("Orang_{p:02}"));
            std::fs::create_dir_all(&person).unwrap();
            let photos = if p < 12 { 8 } else { 3 };
            for n in 1..=photos {
                let img = image::RgbImage::from_fn(250, 250, |x, y| {
                    image::Rgb([
                        (x + p * 7 + n * 3) as u8,
                        (y * 2 + n * 11) as u8,
                        ((x * y) / 250 + p) as u8,
                    ])
                });
                std::fs::write(
                    person.join(format!("Orang_{p:02}_{n:04}.jpg")),
                    inputs::jpeg_default(&img),
                )
                .unwrap();
            }
        }
        dir
    })
}

/// Masukan tambahan dari LFW sintetis, dibangkitkan sekali per proses (mahal tanpa optimasi).
fn synthetic_extras() -> &'static [Case] {
    static CASES: OnceLock<Vec<Case>> = OnceLock::new();
    CASES.get_or_init(|| inputs::extra_cases(synthetic_lfw()))
}

fn person_of(path: &Path) -> String {
    path.parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn splitmix64_matches_the_reference_vector() {
    // Keluaran acuan splitmix64 (Vigna) untuk benih 0.
    let mut rng = inputs::SplitMix64::new(0);
    assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
    assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
    assert_eq!(rng.next_u64(), 0x06C4_5D18_8009_454F);
}

#[test]
fn pick_trials_is_deterministic_for_a_seed() {
    let lfw = synthetic_lfw();
    let a = inputs::pick_trials(lfw, 7, 30);
    assert_eq!(a, inputs::pick_trials(lfw, 7, 30));
    assert_ne!(a, inputs::pick_trials(lfw, 8, 30));
    // Awalan yang sama: 120 percobaan memuat 30 percobaan pertama apa adanya.
    assert_eq!(a[..], inputs::pick_trials(lfw, 7, 120)[..30]);
}

#[test]
fn pick_trials_uses_only_people_with_seven_or_more_photos() {
    let lfw = synthetic_lfw();
    // `Orang_12` dan `Orang_13` hanya punya 3 foto: tidak boleh jadi pemilik rujukan.
    let mut owners = HashSet::new();
    for trial in inputs::pick_trials(lfw, 7, 200) {
        let owner = person_of(&trial.refs[0]);
        assert!(owner.as_str() < "Orang_12", "rujukan dari {owner}");
        owners.insert(owner);
    }
    assert!(owners.len() > 6, "{owners:?}");
}

#[test]
fn genuine_capture_is_a_sixth_photo_of_the_same_person_and_impostor_is_another_person() {
    let lfw = synthetic_lfw();
    let trials = inputs::pick_trials(lfw, 7, 200);
    assert!(trials.iter().any(|t| t.genuine) && trials.iter().any(|t| !t.genuine));
    for (t, trial) in trials.iter().enumerate() {
        assert_eq!(trial.genuine, t % 2 == 0, "percobaan genap genuine");
        let owner = person_of(&trial.refs[0]);
        assert!(trial.refs.iter().all(|r| person_of(r) == owner));
        let distinct: HashSet<&PathBuf> = trial.refs.iter().collect();
        assert_eq!(distinct.len(), 5, "lima rujukan berbeda");
        if trial.genuine {
            assert_eq!(person_of(&trial.capture), owner);
            assert!(
                !trial.refs.contains(&trial.capture),
                "foto keenam, bukan salah satu rujukan"
            );
        } else {
            assert_ne!(person_of(&trial.capture), owner);
        }
        assert!(lfw.join(&trial.capture).is_file());
    }
}

#[tokio::test]
async fn multipart_body_roundtrips_through_the_form_parser() {
    use axum::Json;
    use axum::extract::Multipart;
    use axum::routing::post;
    use esas_supports_rust::http::face_form as form;

    let app = axum::Router::new().route(
        "/",
        post(|multipart: Multipart| async move {
            let form = form::parse(multipart, &[("images", 1 << 20), ("image", 1 << 20)])
                .await
                .unwrap();
            let files = |name: &str| -> Vec<Value> {
                form.files
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(|u| {
                        serde_json::json!({
                            "filename": u.filename,
                            "content_type": u.content_type,
                            "data": u.data,
                        })
                    })
                    .collect()
            };
            Json(serde_json::json!({
                "fields": form.fields,
                "images": files("images"),
                "image": files("image"),
            }))
        }),
    );
    let first: Vec<u8> = (0..=255u8).chain(0..=255u8).collect();
    let second = b"\r\n--tidak-pembatas\r\n".to_vec();
    let capture = vec![0xff, 0xd8, 0xff, 0x00, b'\r', b'\n'];
    let (content_type, body) = support::multipart::body(
        &[("include_capture", "true")],
        &[
            ("images", "foto-é-1.jpg", first.clone()),
            ("images", "kedua.png", second.clone()),
            ("image", "capture.webp", capture.clone()),
        ],
    );
    let response = app
        .oneshot(
            Request::post("/")
                .header("content-type", content_type)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let got: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(got["fields"]["include_capture"], "true");
    let to_bytes = |v: &Value| -> Vec<u8> {
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_u64().unwrap() as u8)
            .collect()
    };
    assert_eq!(got["images"][0]["filename"], "foto-é-1.jpg");
    assert_eq!(got["images"][0]["content_type"], "image/jpeg");
    assert_eq!(to_bytes(&got["images"][0]), first);
    assert_eq!(got["images"][1]["filename"], "kedua.png");
    assert_eq!(got["images"][1]["content_type"], "image/png");
    assert_eq!(to_bytes(&got["images"][1]), second);
    assert_eq!(got["image"][0]["filename"], "capture.webp");
    assert_eq!(got["image"][0]["content_type"], "image/webp");
    assert_eq!(to_bytes(&got["image"][0]), capture);
}

#[test]
fn golden_file_has_expected_trials_with_unique_names_and_both_classes() {
    let trials = golden();
    let names: HashSet<&str> = trials
        .iter()
        .map(|t| t["trial"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), trials.len(), "nama percobaan harus unik");

    let lfw: Vec<&Value> = trials.iter().filter(|t| t["class"] == "lfw").collect();
    assert_eq!(lfw.len(), inputs::LFW_TRIALS);
    let tuples: HashSet<String> = lfw
        .iter()
        .map(|t| format!("{}|{}", t["refs"], t["capture"]))
        .collect();
    assert_eq!(tuples.len(), lfw.len(), "percobaan LFW dengan jalur unik");
    let genuine = lfw.iter().filter(|t| t["genuine"] == true).count();
    assert_eq!(genuine, lfw.len() / 2, "separuh genuine, separuh impostor");
    for (i, t) in lfw.iter().enumerate() {
        assert_eq!(t["trial"], format!("lfw-{i:03}"));
        assert_eq!(t["genuine"], i % 2 == 0);
        assert_eq!(t["refs"].as_array().unwrap().len(), 5);
        assert_eq!(t["status"], 200);
        assert!(t["score"].is_f64() && t["decision"].is_string(), "{t}");
        // Genuine yang tidak cocok atau impostor yang cocok boleh ada, tapi harus terjawab.
        assert!(t["capture_matched_references"].is_u64());
    }

    // Kelas tambahan yang wajib ada, dengan status yang sesuai.
    let classes: HashSet<&str> = trials
        .iter()
        .map(|t| t["class"].as_str().unwrap())
        .collect();
    for class in [
        "up1000",
        "up2400",
        "exif",
        "progressive",
        "chroma444",
        "chroma422",
        "png",
        "webp_lossless",
        "mixed_refs",
        "filename_utf8",
        "no_face_capture",
        "small_face",
        "four_references",
        "gif_declared",
        "png_huge_header",
        "near_threshold",
    ] {
        assert!(classes.contains(class), "kelas {class} hilang");
    }
    let status_of = |class: &str| -> HashSet<u64> {
        trials
            .iter()
            .filter(|t| t["class"] == class)
            .map(|t| t["status"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(status_of("four_references"), HashSet::from([422]));
    assert_eq!(status_of("gif_declared"), HashSet::from([415]));
    assert_eq!(status_of("png_huge_header"), HashSet::from([413]));
    assert_eq!(status_of("no_face_capture"), HashSet::from([422]));
    assert_eq!(status_of("up2400"), HashSet::from([200]));
    let utf8 = trials
        .iter()
        .find(|t| t["class"] == "filename_utf8")
        .unwrap();
    assert_eq!(
        utf8["response"]["reference"]["images"][0]["filename"],
        "foto-é-1.jpg"
    );
    for t in &trials {
        let ok = t["status"] == 200;
        assert_eq!(ok, t["error_code"].is_null(), "{}", t["trial"]);
        assert_eq!(ok, t["score"].is_f64(), "{}", t["trial"]);
        assert!(
            t["response"].pointer("/capture/image_base64").is_none(),
            "citra tidak boleh ikut rekaman"
        );
    }
    assert!(
        GOLDEN.len() < 400_000,
        "rekaman terlalu besar: {}",
        GOLDEN.len()
    );
}

#[test]
fn generated_inputs_are_deterministic() {
    let lfw = synthetic_lfw();
    let mut a = inputs::lfw_cases(lfw, inputs::LFW_TRIALS);
    a.extend(synthetic_extras().iter().cloned());
    let b = inputs::all_cases(lfw);
    assert!(a.len() >= inputs::LFW_TRIALS + 40, "{}", a.len());
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(x.name, y.name);
        assert_eq!(x.class, y.class);
        assert_eq!(x.refs, y.refs);
        assert_eq!(x.capture, y.capture);
        assert_eq!(x.request_refs, y.request_refs, "{}", x.name);
        assert_eq!(x.request_capture, y.request_capture, "{}", x.name);
    }
    let names: HashSet<&str> = a.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names.len(), a.len(), "nama unik");
    // Badan multipart pun sama persis.
    assert_eq!(a[3].multipart(), b[3].multipart());
}

#[test]
fn generated_inputs_cover_the_demanded_classes() {
    let cases = synthetic_extras();
    let case = |name: &str| cases.iter().find(|c| c.name == name).expect(name);
    let dims = |bytes: &[u8]| {
        let img = image::load_from_memory(bytes).unwrap();
        (img.width(), img.height())
    };
    let long = |bytes: &[u8]| {
        let (w, h) = dims(bytes);
        w.max(h)
    };
    assert_eq!(long(&case("x-up1000-0").request_capture.data), 1000);
    assert_eq!(long(&case("x-up2400-0").request_capture.data), 2400);
    // Progresif: penanda SOF2; kroma 4:4:4 dan 4:2:2 dari faktor sampling komponen pertama.
    let sof = |bytes: &[u8]| -> (u8, u8) {
        let at = bytes
            .windows(2)
            .position(|w| w[0] == 0xff && matches!(w[1], 0xc0 | 0xc2))
            .unwrap();
        (bytes[at + 1], bytes[at + 11])
    };
    assert_eq!(sof(&case("x-progressive-0").request_capture.data).0, 0xc2);
    assert_eq!(
        sof(&case("x-chroma444-0").request_capture.data),
        (0xc0, 0x11)
    );
    assert_eq!(
        sof(&case("x-chroma422-0").request_capture.data),
        (0xc0, 0x21)
    );
    assert!(case("x-png-0").request_capture.data.starts_with(b"\x89PNG"));
    assert_eq!(
        &case("x-webp_lossless-0").request_capture.data[8..12],
        b"WEBP"
    );
    assert!(case("x-bmp-0").request_capture.data.starts_with(b"BM"));
    assert_eq!(
        case("x-filename_utf8-0").request_refs[0].filename,
        "foto-é-1.jpg"
    );
    assert_eq!(case("x-four_references-0").request_refs.len(), 4);
    assert_eq!(case("x-six_references-0").request_refs.len(), 6);
    assert_eq!(
        case("x-gif_declared-0").request_capture.filename,
        "capture.gif"
    );
    assert!(
        case("x-gif_sniffed-0")
            .request_capture
            .data
            .starts_with(b"GIF8")
    );
    let huge = &case("x-png_huge_header-0").request_capture.data;
    assert_eq!(dims_from_png_header(huge), (60_000, 60_000));
    // Format campuran: tiga jenis berkas berbeda di antara rujukan.
    let kinds: HashSet<&str> = case("x-mixed_refs-0")
        .request_refs
        .iter()
        .map(|r| r.filename.rsplit('.').next().unwrap())
        .collect();
    assert!(kinds.len() >= 3, "{kinds:?}");
    // Mutlak di bawah 40 piksel.
    assert!(long(&case("x-small_face-0").request_capture.data) <= 80);
}

fn dims_from_png_header(png: &[u8]) -> (u32, u32) {
    (
        u32::from_be_bytes(png[16..20].try_into().unwrap()),
        u32::from_be_bytes(png[20..24].try_into().unwrap()),
    )
}

#[test]
fn exif_rotated_input_is_actually_rotated() {
    let lfw = synthetic_lfw();
    let cases = synthetic_extras();
    for (name, orientation) in [("x-exif-0", 6u16), ("x-exif-2", 3), ("x-exif-3", 8)] {
        let bytes = &cases
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .request_capture
            .data;
        // Tanpa orientasi (`image` biasa): piksel tersimpan, sudah diputar.
        let raw = image::load_from_memory(bytes).unwrap().to_rgb8();
        // Dekoder layanan memutar menurut tag EXIF sehingga wajah tegak lagi.
        let upright = esas_supports_rust::face::imaging::decode(bytes, 0).unwrap();
        let (uw, uh) = (upright.width(), upright.height());
        // Citra tegak berbentuk lanskap (lebih lebar dari tinggi), simpanannya tidak (kecuali 180).
        assert!(uw > uh, "{name}: tegak {uw}x{uh}");
        if orientation == 3 {
            assert_eq!((raw.width(), raw.height()), (uw, uh));
        } else {
            assert_eq!(
                (raw.width(), raw.height()),
                (uh, uw),
                "{name}: simpanan diputar"
            );
        }
        // Isi sama dengan citra tampilan asli (dalam galat JPEG), dan jauh dari simpanan mentah.
        let display = inputs::landscape(&inputs::decode_rgb(
            &std::fs::read(lfw.join(person_dir_of(cases, name))).unwrap(),
        ));
        assert_eq!((display.width(), display.height()), (uw, uh));
        let mean_diff = |a: &dyn Fn(u32, u32) -> [u8; 3]| -> f64 {
            let mut total = 0u64;
            for y in 0..uh {
                for x in 0..uw {
                    let d = display.get_pixel(x, y).0;
                    let p = a(x, y);
                    total += (0..3).map(|c| u64::from(d[c].abs_diff(p[c]))).sum::<u64>();
                }
            }
            total as f64 / f64::from(uw * uh * 3)
        };
        let to_rgb = |bgr: [u8; 3]| [bgr[2], bgr[1], bgr[0]];
        let rotated = mean_diff(&|x, y| to_rgb(upright.pixel(x, y)));
        assert!(
            rotated < 8.0,
            "{name}: tegak berbeda {rotated:.2} dari tampilan"
        );
        if orientation != 3 {
            let unrotated = mean_diff(&|x, y| {
                raw.get_pixel(x.min(raw.width() - 1), y.min(raw.height() - 1))
                    .0
            });
            assert!(
                unrotated > 2.0 * rotated,
                "{name}: {unrotated:.2} vs {rotated:.2}"
            );
        }
    }
}

/// Foto LFW sumber tangkapan `name` (dari keterangannya `gen:exifN:<jalur>`).
fn person_dir_of(cases: &[Case], name: &str) -> PathBuf {
    let case = cases.iter().find(|c| c.name == name).unwrap();
    PathBuf::from(case.capture.rsplit(':').next().unwrap())
}

#[test]
fn tolerance_constants_are_sane() {
    const {
        assert!(
            TOLERANCE <= HARD_STOP,
            "di atas HARD_STOP itu cacat, bukan toleransi"
        )
    };
    for tolerance in [TOLERANCE, PAIR_TOLERANCE] {
        let steps = tolerance / 0.005;
        assert!(
            (steps - steps.round()).abs() < 1e-9,
            "kelipatan 0.005: {tolerance}"
        );
        assert!(tolerance > 0.0);
    }
    // Selisih keputusan yang diizinkan selalu melibatkan inconclusive.
    for (name, go, rust) in ALLOWED_DECISION_FLIPS {
        assert!(
            [go, rust].contains(&&"inconclusive") && go != rust,
            "{name}: {go} -> {rust}"
        );
    }
}
