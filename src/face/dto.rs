//! Model jawaban `/face/verify-image` (port `internal/face/dto.go`). Nilai opsional diserialisasi
//! sebagai `null`, tidak pernah dihilangkan, seperti FastAPI tanpa `exclude_none`.

use serde::Serialize;

use crate::face::scoring::Decision;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoundingBox {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceImageReport {
    pub index: usize,
    pub filename: Option<String>,
    pub face_detected: bool,
    pub detection_score: Option<f64>,
    pub bbox: Option<BoundingBox>,
    pub skip_reason: Option<String>,
    pub similarity_to_group: Option<f64>,
    /// Hanya untuk klip video; pada foto diam selalu `null`.
    pub best_video_similarity: Option<f64>,
    pub mean_video_similarity: Option<f64>,
    pub capture_similarity: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceReport {
    pub submitted: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub cohesion: Option<f64>,
    pub consistent: bool,
    pub images: Vec<ReferenceImageReport>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImageThresholds {
    pub match_threshold: f64,
    pub reference_match_threshold: f64,
    pub min_reference_matches: usize,
    pub top_k_references: usize,
    pub inconclusive_band: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaptureReport {
    pub face_detected: bool,
    pub faces_found: usize,
    pub detection_score: Option<f64>,
    pub bbox: Option<BoundingBox>,
    pub face_pixels: Option<i32>,
    pub similarity: Option<f64>,
    pub matched: bool,
    pub best_reference_index: Option<usize>,
    pub matched_references: usize,
    pub image_base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImageVerificationResponse {
    pub passed: bool,
    #[serde(rename = "match")]
    pub matched: bool,
    pub decision: Decision,
    pub score: f64,
    pub score_percent: f64,
    pub confidence: f64,
    pub thresholds: ImageThresholds,
    pub reference: ReferenceReport,
    pub capture: CaptureReport,
    /// Selalu larik, juga bila kosong.
    pub warnings: Vec<String>,
    pub model: String,
    pub processing_ms: u64,
}
