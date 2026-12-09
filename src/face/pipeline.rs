//! Alur verifikasi foto diam (port `VerifyImage`, `DecodeImage`, `embedReferences`,
//! `referencePhase`, `applyCohesion`, dan `closestFace` di `internal/face/pipeline.go`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::config::FaceSettings;
use crate::error::ApiError;
use crate::face::dto::{
    BoundingBox, CaptureReport, ImageThresholds, ImageVerificationResponse, ReferenceImageReport,
    ReferenceReport,
};
use crate::face::engine::{Face, FaceEngine, Image};
use crate::face::errors::{
    client_disconnected, invalid_upload, no_face_detected, payload_too_large,
    reference_faces_unusable, unsupported_media,
};
use crate::face::media;
use crate::face::scoring::{Decision, Scoring, round_decimal};

/// Satu foto rujukan seperti diterima.
#[derive(Debug, Clone)]
pub struct ReferenceUpload {
    pub index: usize,
    pub filename: Option<String>,
    pub payload: Vec<u8>,
}

/// Ambang per permintaan; hanya `match_threshold` yang dibaca rute foto diam.
#[derive(Debug, Clone, Copy, Default)]
pub struct Overrides {
    pub match_threshold: Option<f64>,
    pub min_match_ratio: Option<f64>,
}

/// Rujukan yang diterima: indeks unggahannya dan wajah terbesarnya.
struct Reference {
    index: usize,
    face: Face,
}

/// Hasil fase rujukan, untuk dipakai penilaian tangkapan.
struct ReferencePhase {
    accepted: Vec<Reference>,
    reports: Vec<ReferenceImageReport>,
    cohesion: Option<f64>,
    consistent: bool,
    warnings: Vec<String>,
}

/// Permintaan yang ditinggalkan klien dihentikan di antara tahap, seperti `ctx.Err()` di Go;
/// panggilan model yang sedang berjalan dibiarkan selesai.
fn ensure_running(cancel: &AtomicBool) -> Result<(), ApiError> {
    if cancel.load(Ordering::Relaxed) {
        Err(client_disconnected())
    } else {
        Ok(())
    }
}

/// `Service.scoring`: permintaan di bawah lantai penyedia dinilai DI lantai, tidak ditolak, dan
/// jawabannya melaporkan ambang yang sungguh dipakai.
fn scoring(cfg: &FaceSettings, ov: Overrides) -> Scoring {
    let floor = cfg.min_match_floor;
    let threshold = ov
        .match_threshold
        .map(|t| if t < floor { floor } else { t });
    Scoring {
        match_threshold: cfg.match_threshold,
        frame_match_threshold: cfg.frame_threshold,
        min_match_ratio: cfg.min_match_ratio,
        inconclusive_band: cfg.band,
        top_k_ratio: cfg.top_k_ratio,
        top_k_min_frames: cfg.top_k_min_frames,
        min_frames_with_face: cfg.min_frames_face,
        image_top_k_references: cfg.image_top_k,
        min_reference_matches: cfg.min_ref_matches,
    }
    .with_overrides(threshold, ov.min_match_ratio)
}

fn bbox(face: &Face) -> BoundingBox {
    let [x1, y1, x2, y2] = face.bbox;
    BoundingBox {
        x: x1,
        y: y1,
        width: x2.saturating_sub(x1).max(0),
        height: y2.saturating_sub(y1).max(0),
    }
}

fn allows(allowed: &[String], kind: &str) -> bool {
    allowed
        .iter()
        .any(|a| a == "*" || a.eq_ignore_ascii_case(kind))
}

/// `DecodeImage`: jenis menurut isi, batas piksel dari header saja, baru dekoder mesin.
fn decode_image(
    engine: &dyn FaceEngine,
    cfg: &FaceSettings,
    payload: &[u8],
    label: &str,
) -> Result<Image, ApiError> {
    let Some(kind) = media::sniffed_image_type(payload) else {
        return Err(invalid_upload(format!(
            "{label} is not a recognisable image file."
        )));
    };
    if !allows(&cfg.image_types, kind) {
        return Err(unsupported_media(format!(
            "{label} is an {kind} file, which is not an accepted image type."
        ))
        .with("content_type", kind)
        .with("allowed", cfg.image_types.clone()));
    }
    if cfg.image_max_pixels > 0 {
        let Some((w, h)) = media::image_dimensions(payload) else {
            return Err(invalid_upload(format!(
                "{label} could not be decoded as an image."
            )));
        };
        // Bukan w*h, yang bisa tidak muat; keduanya positif.
        if u64::from(w) > cfg.image_max_pixels / u64::from(h) {
            return Err(payload_too_large(format!(
                "{label} is {w} x {h} pixels; the maximum is {} pixels.",
                cfg.image_max_pixels
            ))
            .with("width", w)
            .with("height", h)
            .with("max_pixels", cfg.image_max_pixels));
        }
    }
    engine
        .decode(payload, cfg.image_max_side)
        .ok_or_else(|| invalid_upload(format!("{label} could not be decoded as an image.")))
}

/// `embedReferences`: wajah terbesar tiap foto; foto tanpa wajah dilewati dan dilaporkan.
fn embed_references(
    engine: &dyn FaceEngine,
    cfg: &FaceSettings,
    refs: &[ReferenceUpload],
    cancel: &AtomicBool,
) -> Result<(Vec<Reference>, Vec<ReferenceImageReport>), ApiError> {
    let mut accepted = Vec::new();
    let mut reports = Vec::new();
    for upload in refs {
        ensure_running(cancel)?;
        let label = format!("Reference image #{}", upload.index + 1);
        let img = decode_image(engine, cfg, &upload.payload, &label)?;
        let mut faces = engine.detect(&img)?.into_iter();
        let mut report = ReferenceImageReport {
            index: upload.index,
            filename: upload.filename.clone(),
            face_detected: false,
            detection_score: None,
            bbox: None,
            skip_reason: None,
            similarity_to_group: None,
            best_video_similarity: None,
            mean_video_similarity: None,
            capture_similarity: None,
        };
        let Some(face) = faces.next() else {
            report.skip_reason = Some("no_face_detected".into());
            reports.push(report);
            continue;
        };
        report.face_detected = true;
        report.detection_score = Some(round_decimal(face.det_score, 4));
        report.bbox = Some(bbox(&face));
        if faces.len() > 0 {
            report.skip_reason = Some("multiple_faces_largest_used".into());
        }
        reports.push(report);
        accepted.push(Reference {
            index: upload.index,
            face,
        });
    }
    Ok((accepted, reports))
}

/// Hasil kali dalam seperti matmul float32 numpy lalu `clip` ke [-1, 1] (`dot32` Go).
fn dot32(a: &[f32], b: &[f32]) -> f64 {
    let sum = a.iter().zip(b).fold(0f32, |s, (x, y)| s + x * y);
    f64::from(sum).clamp(-1.0, 1.0)
}

fn report_of(
    reports: &mut [ReferenceImageReport],
    index: usize,
) -> Option<&mut ReferenceImageReport> {
    reports.iter_mut().find(|r| r.index == index)
}

/// Rerata kemiripan antarpasangan rujukan; `similarity_to_group` tiap foto ditulis ke laporannya
/// (rerata terhadap rujukan lain). `None` bila kurang dari dua yang diterima.
fn apply_cohesion(accepted: &[Reference], reports: &mut [ReferenceImageReport]) -> Option<f64> {
    let n = accepted.len();
    if n < 2 {
        return None;
    }
    let mut total = 0.0;
    for (i, a) in accepted.iter().enumerate() {
        let sum: f64 = accepted
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, b)| dot32(&a.face.embedding, &b.face.embedding))
            .sum();
        if let Some(report) = report_of(reports, a.index) {
            report.similarity_to_group = Some(round_decimal(sum / (n - 1) as f64, 4));
        }
        total += sum;
    }
    Some(total / (n * (n - 1)) as f64)
}

/// `referencePhase`: embed, tolak bila terlalu sedikit yang layak, lalu kekompakan dan peringatan.
fn reference_phase(
    engine: &dyn FaceEngine,
    cfg: &FaceSettings,
    refs: &[ReferenceUpload],
    cancel: &AtomicBool,
) -> Result<ReferencePhase, ApiError> {
    let (accepted, mut reports) = embed_references(engine, cfg, refs, cancel)?;
    let need = cfg.min_ref_images;
    if accepted.len() < need {
        let images = serde_json::to_value(&reports).map_err(|_| ApiError::internal())?;
        return Err(reference_faces_unusable(format!(
            "Not enough reference photos contain a usable face ({}/{need} accepted).",
            accepted.len()
        ))
        .with("accepted", accepted.len())
        .with("required", need)
        .with("images", images));
    }
    let cohesion = apply_cohesion(&accepted, &mut reports);
    let consistent = cohesion.is_none_or(|c| c >= cfg.cohesion_thresh);
    let mut warnings = Vec::new();
    if let Some(c) = cohesion.filter(|_| !consistent) {
        warnings.push(format!(
            "The reference photos do not look like the same person (cohesion {c:.2} < {:.2}).",
            cfg.cohesion_thresh
        ));
    }
    if accepted.len() < refs.len() {
        warnings.push(format!(
            "{} reference photo(s) were skipped; see reference.images for the reason.",
            refs.len() - accepted.len()
        ));
    }
    Ok(ReferencePhase {
        accepted,
        reports,
        cohesion,
        consistent,
        warnings,
    })
}

/// Indeks maksimum pertama (`np.argmax`).
fn argmax(row: &[f64]) -> usize {
    let mut best = 0;
    for (i, v) in row.iter().enumerate() {
        if *v > row[best] {
            best = i;
        }
    }
    best
}

/// Wajah yang paling dekat dengan salah satu rujukan, bukan yang terbesar: orang lewat tidak boleh
/// menjatuhkan skor. Memberi posisi wajah dan baris kemiripannya terhadap rujukan yang diterima.
fn closest_face(faces: &[Face], refs: &[Reference]) -> (usize, Vec<f64>) {
    let mut best = (0, f64::NEG_INFINITY, Vec::new());
    for (i, face) in faces.iter().enumerate() {
        let row: Vec<f64> = refs
            .iter()
            .map(|r| dot32(&face.embedding, &r.face.embedding))
            .collect();
        let top = row.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if top > best.1 || best.2.is_empty() {
            best = (i, top, row);
        }
    }
    (best.0, best.2)
}

/// `VerifyImage`. `cancel` dibaca di antara tahap; pemanggil mengisinya saat klien pergi.
pub fn verify_image(
    engine: &dyn FaceEngine,
    cfg: &FaceSettings,
    refs: &[ReferenceUpload],
    capture: &[u8],
    ov: Overrides,
    include_capture: bool,
    cancel: &AtomicBool,
) -> Result<ImageVerificationResponse, ApiError> {
    let started = Instant::now();
    let sc = scoring(cfg, ov);
    let ReferencePhase {
        accepted,
        mut reports,
        cohesion,
        consistent,
        mut warnings,
    } = reference_phase(engine, cfg, refs, cancel)?;
    ensure_running(cancel)?;
    let img = decode_image(engine, cfg, capture, "Capture")?;
    ensure_running(cancel)?;
    let faces = engine.detect(&img)?;
    if faces.is_empty() {
        return Err(no_face_detected("No usable face was found in the capture.")
            .with("min_det_score", cfg.min_det_score)
            .with("min_face_pixels", cfg.min_face_pixels));
    }
    let (pos, row) = closest_face(&faces, &accepted);
    let face = &faces[pos];
    if faces.len() > 1 {
        warnings.push(format!(
            "{} faces appeared in the capture; the closest match was used. Ask for a picture with nobody else in frame.",
            faces.len()
        ));
    }
    let best_ref = argmax(&row);
    let best_sim = row[best_ref];
    let matched_refs = row
        .iter()
        .filter(|v| **v >= sc.frame_match_threshold)
        .count();
    for (reference, similarity) in accepted.iter().zip(&row) {
        if let Some(report) = report_of(&mut reports, reference.index) {
            report.capture_similarity = Some(round_decimal(*similarity, 4));
        }
    }
    let score = sc.aggregate_references(&row);
    let decision = sc.decide_image(score, matched_refs, &mut |w| warnings.push(w));

    let mut capture_report = CaptureReport {
        face_detected: true,
        faces_found: faces.len(),
        detection_score: Some(round_decimal(face.det_score, 4)),
        bbox: Some(bbox(face)),
        face_pixels: Some(face.shortest_side()),
        similarity: Some(round_decimal(best_sim, 4)),
        matched: best_sim >= sc.frame_match_threshold,
        best_reference_index: Some(best_ref),
        matched_references: matched_refs,
        image_base64: None,
    };
    if include_capture {
        capture_report.image_base64 = engine
            .encode_jpeg(&img, cfg.best_frame_side, cfg.best_frame_quality)
            .filter(|encoded| !encoded.is_empty());
    }
    let matched = decision == Decision::Match;
    Ok(ImageVerificationResponse {
        passed: matched,
        matched,
        decision,
        score: round_decimal(score, 4),
        score_percent: round_decimal(score.max(0.0) * 100.0, 2),
        confidence: round_decimal(sc.confidence(score, decision), 4),
        thresholds: ImageThresholds {
            match_threshold: sc.match_threshold,
            reference_match_threshold: sc.frame_match_threshold,
            min_reference_matches: sc.min_reference_matches,
            top_k_references: sc.image_top_k_references,
            inconclusive_band: sc.inconclusive_band,
        },
        reference: ReferenceReport {
            submitted: refs.len(),
            accepted: accepted.len(),
            rejected: refs.len() - accepted.len(),
            cohesion: cohesion.map(|c| round_decimal(c, 4)),
            consistent,
            images: reports,
        },
        capture: capture_report,
        warnings,
        model: engine.name().to_string(),
        processing_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

#[cfg(test)]
mod tests;
