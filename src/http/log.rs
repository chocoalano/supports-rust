//! Access log: metadata operasional saja, tanpa nama file, audio, atau transkrip.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;

use crate::error::ErrorCode;

#[derive(Debug, Clone, Default)]
pub struct Caller {
    pub label: String,
    pub tenant: String,
}

/// Diisi handler di `response.extensions` untuk dicatat.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub caller: Caller,
    pub audio_seconds: Option<f64>,
}

/// ID permintaan yang juga dikirim di `X-Request-ID`; ada di `request.extensions` supaya jawaban
/// yang memuatnya (`OcrResponse.request_id`) memakai nilai yang sama.
#[derive(Debug, Clone)]
pub struct RequestId(pub String);

fn request_id(request: &Request) -> String {
    let inbound = request
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| {
            (8..=64).contains(&v.len())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
    if let Some(id) = inbound {
        return id.to_string();
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    format!("{nanos:016x}-{:06x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Mencatat permintaan yang ditinggalkan klien sebelum ada jawaban.
struct Pending {
    id: String,
    path: String,
    started: Instant,
    answered: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.answered {
            tracing::warn!(
                request_id = %self.id,
                path = %self.path,
                latency_ms = self.started.elapsed().as_millis() as u64,
                code = "client_disconnected",
                "request abandoned"
            );
        }
    }
}

pub async fn access_log(mut request: Request, next: Next) -> Response {
    let mut pending = Pending {
        id: request_id(&request),
        path: request.uri().path().to_string(),
        started: Instant::now(),
        answered: false,
    };
    request
        .extensions_mut()
        .insert(RequestId(pending.id.clone()));
    let method = request.method().clone();
    let mut response = next.run(request).await;
    pending.answered = true;

    let meta = response
        .extensions()
        .get::<Meta>()
        .cloned()
        .unwrap_or_default();
    let code = response.extensions().get::<ErrorCode>().map_or("", |c| c.0);
    tracing::info!(
        request_id = %pending.id,
        %method,
        path = %pending.path,
        status = response.status().as_u16(),
        latency_ms = pending.started.elapsed().as_millis() as u64,
        caller = %meta.caller.label,
        tenant = %meta.caller.tenant,
        audio_seconds = meta.audio_seconds,
        code,
        "request"
    );
    if let Ok(value) = HeaderValue::from_str(&pending.id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}
