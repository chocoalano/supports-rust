//! Galat OCR dengan kode, status, dan pesan baseline (`GO/internal/ocr/errors.go`).

use std::time::Duration;

use crate::error::ApiError;

pub fn invalid_request(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "invalid_request", message)
}

/// Tenggat pembacaan habis; `deadline_seconds` adalah `FSA_OCR_PROCESSING_DEADLINE_SECONDS`
/// (float, seperti baseline menuliskannya).
pub fn processing_timeout(deadline: Duration) -> ApiError {
    ApiError::new(
        504,
        "processing_timeout",
        "The document took longer to read than this service allows.",
    )
    .with("deadline_seconds", deadline.as_secs_f64())
}

pub fn invalid_upload(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "invalid_upload", message)
}

pub fn too_large(message: impl Into<String>, limit: &str) -> ApiError {
    ApiError::new(413, "payload_too_large", message).with("limit", limit)
}

pub fn unsupported_media() -> ApiError {
    ApiError::new(
        415,
        "unsupported_media_type",
        "Only PNG and PDF documents are accepted.",
    )
    .with("supported", vec!["png", "pdf"])
}

pub fn decode_failed(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "document_decode_failed", message)
}

pub fn engine_failed(message: impl Into<String>) -> ApiError {
    ApiError::new(500, "ocr_engine_failed", message)
}

pub fn unavailable(message: impl Into<String>, reason: &str) -> ApiError {
    ApiError::new(503, "ocr_engine_unavailable", message).with("reason", reason)
}

pub fn language_data_missing() -> ApiError {
    ApiError::new(
        503,
        "ocr_language_data_missing",
        "Language data for this request is not installed on this server.",
    )
    .with("reason", crate::ocr::tesseract::REASON_LANG_MISSING)
}

/// Sisi halaman terpanjang yang masih dibaca mesin (Tesseract menyimpan koordinat dalam 16 bit).
pub const MAX_IMAGE_SIDE: usize = 32_767;

pub fn image_side_too_long() -> ApiError {
    too_large(
        format!(
            "A page is longer than {MAX_IMAGE_SIDE} pixels on one side, which is more than the OCR engine reads."
        ),
        "image_side_pixels",
    )
    .with("max", MAX_IMAGE_SIDE)
}

pub fn password_protected() -> ApiError {
    ApiError::new(
        422,
        "pdf_password_protected",
        "The PDF is password protected and cannot be read.",
    )
}
