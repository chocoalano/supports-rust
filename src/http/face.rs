//! `POST /face/verify-image` (port `verifyFaceImage` di `internal/httpapi/face.go`).
//!
//! Urutan penolakan sama dengan layanan Go: key dan rate limit, panjang yang dinyatakan,
//! anggaran memori dan gerbang (semuanya sebelum badan dibaca), bentuk formulir (422 `detail`),
//! jumlah rujukan, tiap berkas (jenis, ukuran, kosong), gerbang inferensi, lalu mesin.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::multipart::MultipartRejection;
use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::config::FaceSettings;
use crate::error::ApiError;
use crate::face::dto::ImageVerificationResponse;
use crate::face::errors::{invalid_upload, payload_too_large};
use crate::face::pipeline::{self, Overrides, ReferenceUpload};
use crate::http::face_form::{self as form, FieldError, Form, Upload};
use crate::http::log::Meta;
use crate::http::{AppState, no_store};

fn filename_detail(upload: &Upload) -> Value {
    upload.filename.clone().map_or(Value::Null, Value::from)
}

fn any_allowed(allowed: &[String], content_type: &str) -> bool {
    allowed
        .iter()
        .any(|a| a == "*" || a.eq_ignore_ascii_case(content_type))
}

/// `checkUpload`: jenis yang diklaim (tanpa parameter, tanpa memandang huruf), lalu ukuran, lalu
/// kosong. Jenis kosong lolos: isinya yang menentukan nanti.
fn check_upload(
    upload: &Upload,
    allowed: &[String],
    limit: u64,
    label: &str,
) -> Result<(), ApiError> {
    let content_type = upload
        .content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if !content_type.is_empty() && !any_allowed(allowed, &content_type) {
        return Err(ApiError::new(
            415,
            "unsupported_media_type",
            format!("{label} has unsupported content type '{content_type}'."),
        )
        .with("filename", filename_detail(upload))
        .with("allowed", allowed.to_vec()));
    }
    if upload.too_large {
        return Err(payload_too_large(format!(
            "{label} exceeds the maximum size of {limit} bytes."
        ))
        .with("filename", filename_detail(upload))
        .with("max_bytes", limit));
    }
    if upload.data.is_empty() {
        return Err(
            invalid_upload(format!("{label} is empty.")).with("filename", filename_detail(upload))
        );
    }
    Ok(())
}

/// `ensureImageCount`.
fn ensure_image_count(face: &FaceSettings, received: usize) -> Result<(), ApiError> {
    let (min, max) = (face.min_ref_images, face.max_ref_images);
    if (min..=max).contains(&received) {
        return Ok(());
    }
    let expected = if min == max {
        format!("exactly {min}")
    } else {
        format!("between {min} and {max}")
    };
    Err(invalid_upload(format!(
        "Expected {expected} reference images, got {received}."
    ))
    .with("received", received)
    .with("min", min)
    .with("max", max))
}

fn too_large_request() -> ApiError {
    payload_too_large("The upload is larger than this service accepts.").with("limit", "upload")
}

/// Menyetel `cancel` bila future penangan dijatuhkan sebelum pekerjaan selesai, yaitu klien
/// pergi; pekerjaan yang sedang berjalan berhenti di antara tahap.
struct CancelOnDrop {
    cancel: Arc<AtomicBool>,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }
}

pub async fn verify_image(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    // Key dan rate limit lebih dulu: badan tidak disentuh untuk pemanggil yang tidak sah.
    let caller = match state.guard(&headers) {
        Ok(caller) => caller,
        Err(e) => return no_store(e.into_response()),
    };
    let mut response = match serve(&state, &headers, multipart).await {
        Ok(body) => Json(body).into_response(),
        Err(refusal) => refusal,
    };
    response.extensions_mut().insert(Meta {
        caller,
        ..Meta::default()
    });
    no_store(response)
}

async fn serve(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<ImageVerificationResponse, Response> {
    let settings = state.settings();
    let face = &settings.face;
    if !face.enabled {
        return Err(
            ApiError::new(503, "engine_unavailable", "The face engine is turned off.")
                .with("reason", "disabled")
                .into_response(),
        );
    }
    let max_body = settings.max_face_image_request_bytes();

    // Sebelum badan dibaca: panjang yang dinyatakan, anggaran memori, lalu ruang di gerbang.
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > max_body) {
        return Err(too_large_request().into_response());
    }
    let reserved = state.face_budget.take(declared.unwrap_or(max_body));
    if reserved.is_none() || state.face_gate.full() {
        return Err(state.face_gate.refusal().into_response());
    }

    // Bukan multipart: formulirnya kosong, jadi yang dijawab adalah field yang hilang.
    let form = match multipart {
        Ok(multipart) => form::parse(
            multipart,
            &[
                ("images", face.max_image_bytes),
                ("image", face.max_image_bytes),
            ],
        )
        .await
        .map_err(IntoResponse::into_response)?,
        Err(_) => Form::default(),
    };

    let mut errors: Vec<FieldError> = Vec::new();
    let images = form.files.get("images").map_or(0, Vec::len);
    if images == 0 {
        errors.push(form::missing("images"));
    }
    if form.last_file("image").is_none() {
        errors.push(form::missing("image"));
    }
    let match_threshold = form::opt_float(&form, "match_threshold", -1.0, 1.0)
        .map_err(|e| errors.push(e))
        .unwrap_or_default();
    let include_capture = form::bool_field(&form, "include_capture", false)
        .map_err(|e| errors.push(e))
        .unwrap_or_default();
    if !errors.is_empty() {
        return Err(form::validation_response(errors));
    }

    ensure_image_count(face, images).map_err(IntoResponse::into_response)?;
    // Sudah dipastikan ada oleh pemeriksaan bentuk di atas.
    let Form { mut files, .. } = form;
    let uploads = files.remove("images").unwrap_or_default();
    let Some(capture) = files.remove("image").and_then(|mut v| v.pop()) else {
        return Err(ApiError::internal().into_response());
    };
    for (i, upload) in uploads.iter().enumerate() {
        let label = format!("Reference image #{}", i + 1);
        check_upload(upload, &face.image_types, face.max_image_bytes, &label)
            .map_err(IntoResponse::into_response)?;
    }
    check_upload(&capture, &face.image_types, face.max_image_bytes, "Capture")
        .map_err(IntoResponse::into_response)?;
    let refs: Vec<ReferenceUpload> = uploads
        .into_iter()
        .enumerate()
        .map(|(index, u)| ReferenceUpload {
            index,
            filename: u.filename,
            payload: u.data,
        })
        .collect();

    // Slot inferensi dipegang selama pekerjaan model dan dilepas sebelum jawaban ditulis; ia ikut
    // ke pekerjaan, sehingga tetap terpakai bila klien pergi dan pekerjaan belum berhenti.
    let permit = state
        .face_gate
        .acquire()
        .await
        .map_err(IntoResponse::into_response)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let mut watch = CancelOnDrop {
        cancel: cancel.clone(),
        armed: true,
    };
    let worker = state.clone();
    let overrides = Overrides {
        match_threshold,
        min_match_ratio: None,
    };
    let job = tokio::task::spawn_blocking(move || {
        let _slot = permit;
        pipeline::verify_image(
            worker.face.as_ref(),
            &worker.settings.face,
            &refs,
            &capture.data,
            overrides,
            include_capture,
            &cancel,
        )
    });
    let outcome = job.await;
    watch.armed = false;
    drop(reserved);
    match outcome {
        Ok(result) => result.map_err(IntoResponse::into_response),
        Err(failed) => {
            // Isi panik mungkin memuat data permintaan: hanya jenisnya yang dicatat.
            tracing::error!(
                panicked = failed.is_panic(),
                "verifikasi foto gagal di pekerja"
            );
            Err(ApiError::internal().into_response())
        }
    }
}
