//! Galat wajah dengan kode dan status baseline (`internal/face/errors.go`). Pesan dan rincian
//! hanya memuat angka dan nama yang boleh dibaca pemanggil, tidak pernah galat mentah.

use crate::error::ApiError;

pub fn invalid_upload(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "invalid_upload", message)
}

pub fn unsupported_media(message: impl Into<String>) -> ApiError {
    ApiError::new(415, "unsupported_media_type", message)
}

pub fn payload_too_large(message: impl Into<String>) -> ApiError {
    ApiError::new(413, "payload_too_large", message)
}

pub fn no_face_detected(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "no_face_detected", message)
}

pub fn reference_faces_unusable(message: impl Into<String>) -> ApiError {
    ApiError::new(422, "reference_faces_unusable", message)
}

/// Klien pergi sebelum jawaban siap; tidak ada yang membaca jawabannya.
pub fn client_disconnected() -> ApiError {
    ApiError::new(
        499,
        "client_disconnected",
        "The client disconnected before the answer was ready.",
    )
}
