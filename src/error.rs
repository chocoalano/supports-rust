//! Envelope error publik `{"error":{"code","message","details"}}`, sama dengan layanan lama.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    pub details: Map<String, Value>,
    pub retry_after: Option<u64>,
}

/// Kode error disisipkan ke respons supaya access log bisa mencatatnya.
#[derive(Debug, Clone, Copy)]
pub struct ErrorCode(pub &'static str);

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: Map::new(),
            retry_after: None,
        }
    }

    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.details.insert(key.to_string(), value.into());
        self
    }

    pub fn busy(retry_after: u64) -> Self {
        let mut e = Self::new(503, "busy", "The service is busy; try again shortly.")
            .with("retry_after_seconds", retry_after);
        e.retry_after = Some(retry_after);
        e
    }

    pub fn rate_limited(retry_after: u64, limit: u32) -> Self {
        let mut e = Self::new(
            429,
            "rate_limited",
            format!("Too many requests. Try again in {retry_after}s."),
        )
        .with("retry_after_seconds", retry_after)
        .with("limit", limit);
        e.retry_after = Some(retry_after);
        e
    }

    pub fn internal() -> Self {
        Self::new(500, "internal_error", "Internal server error.")
    }

    pub fn body(&self) -> Value {
        json!({"error": {"code": self.code, "message": self.message, "details": self.details}})
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (status, axum::Json(self.body())).into_response();
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response.extensions_mut().insert(ErrorCode(self.code));
        response
    }
}
