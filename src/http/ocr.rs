//! `POST /ocr/extract` dan `GET /ocr/ready` (port `internal/httpapi/ocr.go` pada layanan Go).
//!
//! Urutan penolakannya mengikuti baseline: ukuran yang dinyatakan dan antrean penuh (sebelum badan
//! disentuh, bahkan sebelum key), key dan rate limit, OCR mati, bentuk formulir, parameter, jenis
//! yang diklaim dan data bahasa, direktori kerja, ukuran dan isi unggahan, jenis dari isinya,
//! slot antrean, lalu dokumennya. Hasilnya semua-atau-tidak-sama-sekali.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Extension;
use axum::extract::multipart::MultipartRejection;
use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::admission::Reserved;
use crate::error::ApiError;
use crate::http::face_form::{
    self as form, FieldError, Form, MAX_FIELD_BYTES, Rejection, Upload, validation_response,
};
use crate::http::log::{Meta, RequestId};
use crate::http::{AppState, no_store};
use crate::ocr::errors::unavailable;
use crate::ocr::imaging::Kind;
use crate::ocr::layout::{Document, PageOut};
use crate::ocr::service::{Cancel, Detail, Params};
use crate::ocr::tesseract::{PrivateDir, REASON_TEMP_DIR, Readiness};

const SCHEMA_VERSION: &str = "1.0";
/// Berapa lama jawaban `/ocr/ready` diulang: mesinnya ditanya lewat proses anak.
pub const READY_FOR: Duration = Duration::from_secs(5);
/// Bagian awal unggahan yang menentukan jenis dokumen.
const HEAD_BYTES: usize = 1024;
/// Batas panjang bilangan yang dibaca pydantic.
const MAX_INTEGER_CHARS: usize = 4300;
const FIELDS: [&str; 6] = [
    "file",
    "languages",
    "detail",
    "mode",
    "page_from",
    "page_to",
];

/// Jawaban `/ocr/ready` terakhir.
pub struct Probe {
    at: Instant,
    version: String,
    state: Readiness,
}

fn disabled() -> ApiError {
    ApiError::new(503, "ocr_disabled", "OCR is disabled on this service.")
}

fn request_too_large(max: u64) -> ApiError {
    ApiError::new(
        413,
        "payload_too_large",
        "The request is larger than this service accepts.",
    )
    .with("limit", "request_bytes")
    .with("max", max)
}

fn queue_full(wait: Duration) -> ApiError {
    let seconds = (wait.as_secs_f64().ceil() as u64).max(1);
    let mut e = ApiError::new(503, "busy", "The OCR queue is full; try again shortly.")
        .with("retry_after_seconds", seconds);
    e.retry_after = Some(seconds);
    e
}

/// Penolakan yang diputuskan dari kepala permintaan memutus sambungan: badannya tidak dibaca.
fn closing(refusal: ApiError) -> Response {
    let mut response = refusal.into_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// Sebelum badan dibaca: panjang yang dinyatakan, ruang di antrean, lalu anggaran memori.
fn admit(state: &AppState, headers: &HeaderMap) -> Result<Reserved, Response> {
    let cfg = &state.settings.ocr;
    let max = cfg.max_request_bytes();
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > max) {
        return Err(closing(request_too_large(max)));
    }
    if state.ocr_gate.full() {
        return Err(closing(queue_full(cfg.gate.queue_timeout)));
    }
    state
        .ocr_budget
        .take(declared.unwrap_or(max))
        .ok_or_else(|| closing(queue_full(cfg.gate.queue_timeout)))
}

pub async fn extract(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request_id: Option<Extension<RequestId>>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    // Dengan OCR mati tidak ada yang ditolak berdasar ukuran: rute sendiri yang menjelaskan.
    let reserved = if state.settings.ocr.enabled {
        match admit(&state, &headers) {
            Ok(reserved) => Some(reserved),
            Err(refusal) => return no_store(refusal),
        }
    } else {
        None
    };
    let caller = match state.guard(&headers) {
        Ok(caller) => caller,
        Err(e) => return no_store(e.into_response()),
    };
    let id = request_id.map(|Extension(id)| id.0).unwrap_or_default();
    let mut response = match serve(&state, id, multipart, reserved).await {
        Ok(response) | Err(response) => response,
    };
    response.extensions_mut().insert(Meta {
        caller,
        ..Meta::default()
    });
    no_store(response)
}

/// Menyetel bendera berhenti bila future penangan dijatuhkan sebelum pekerjaan selesai, yaitu
/// klien pergi: Tesseract yang sedang berjalan dibunuh dan slot serta direktori kerja dilepas.
struct ClientLeft {
    cancel: Arc<Cancel>,
    armed: bool,
}

impl Drop for ClientLeft {
    fn drop(&mut self) {
        if self.armed {
            self.cancel.client_left();
        }
    }
}

type Refused<T> = Result<T, Response>;

fn refuse<T>(e: ApiError) -> Refused<T> {
    Err(e.into_response())
}

async fn serve(
    state: &Arc<AppState>,
    request_id: String,
    multipart: Result<Multipart, MultipartRejection>,
    reserved: Option<Reserved>,
) -> Refused<Response> {
    let cfg = &state.settings.ocr;
    if !cfg.enabled {
        return refuse(disabled());
    }
    let started = Instant::now();
    // Unggahan memakai direktori pribadi permintaan ini: ikut hilang bersamanya. Bila tidak bisa
    // dibuat, itu dikatakan di tempat baseline mengatakannya, sesudah parameter.
    let workdir = PrivateDir::new(cfg.temp_dir.as_deref(), "");

    // Bukan multipart: formulirnya kosong, jadi yang dijawab adalah field yang hilang.
    let form = match multipart {
        Ok(multipart) => form::parse(multipart, &[("file", cfg.max_upload_bytes)])
            .await
            .map_err(|rejection| match rejection {
                Rejection::Api(e) if e.code == "payload_too_large" => {
                    request_too_large(cfg.max_request_bytes()).into_response()
                }
                other => other.into_response(),
            })?,
        Err(_) => Form::default(),
    };
    let fields = read_form(&form)?;
    let params = state
        .ocr
        .parameters(
            &fields.languages,
            &fields.detail,
            &fields.mode,
            fields.from,
            fields.to,
        )
        .map_err(IntoResponse::into_response)?;
    let upload = fields.file;
    let kind = check_document(state, &upload, &params, workdir.as_ref().err().copied()).await?;
    let workdir = workdir.map_err(|_| ApiError::internal().into_response())?;

    let permit = if state.ocr_gate.full() {
        return refuse(queue_full(cfg.gate.queue_timeout));
    } else {
        state
            .ocr_gate
            .acquire()
            .await
            .map_err(IntoResponse::into_response)?
    };
    let cancel = Arc::new(Cancel::new(cfg.deadline));
    let mut watch = ClientLeft {
        cancel: cancel.clone(),
        armed: true,
    };
    let reader = state.ocr.clone();
    let job_params = params.clone();
    let job = tokio::task::spawn_blocking(move || {
        // Slot, anggaran memori, dan direktori kerja ikut pekerjaan: tetap terpakai bila klien
        // pergi dan pekerjaan belum berhenti, dan dilepas begitu ia berhenti.
        let _slot = permit;
        let _budget = reserved;
        let path = workdir.path().join("upload");
        crate::ocr::tesseract::write_private(&path, &upload.data).map_err(|e| {
            tracing::error!(error = %e.kind(), "unggahan OCR tidak bisa ditulis");
            ApiError::internal()
        })?;
        drop(upload);
        reader.read(&path, kind, &job_params, &cancel)
    });
    let outcome = job.await;
    watch.armed = false;
    let doc = match outcome {
        Ok(result) => result.map_err(IntoResponse::into_response)?,
        Err(failed) => {
            tracing::error!(
                panicked = failed.is_panic(),
                "pembacaan OCR gagal di pekerja"
            );
            return refuse(ApiError::internal());
        }
    };

    let millis = started.elapsed().as_millis();
    let payload =
        payload(&request_id, doc, &params, millis).map_err(IntoResponse::into_response)?;
    let max = cfg.max_response_bytes;
    if payload.len() as u64 > max {
        return refuse(
            ApiError::new(
                413,
                "payload_too_large",
                "The extracted text is larger than this service returns; read fewer pages at a time with page_from and page_to.",
            )
            .with("limit", "response_bytes")
            .with("max", max),
        );
    }
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        payload,
    )
        .into_response())
}

/// Menolak, sebelum dokumen dibaca, yang bisa ditolak: jenis yang diklaim dan data bahasa,
/// direktori kerja, ukuran, kosong, lalu jenis dari isinya.
async fn check_document(
    state: &Arc<AppState>,
    upload: &Upload,
    params: &Params,
    workdir_problem: Option<&'static str>,
) -> Refused<Kind> {
    let cfg = &state.settings.ocr;
    // `accepts` bisa menjalankan `tesseract --list-langs`: memblokir.
    let (reader, declared, wanted) = (
        state.ocr.clone(),
        upload.content_type.clone(),
        params.clone(),
    );
    match tokio::task::spawn_blocking(move || reader.accepts(&declared, &wanted)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return refuse(e),
        Err(_) => return refuse(ApiError::internal()),
    }
    if let Some(reason) = workdir_problem {
        debug_assert_eq!(reason, REASON_TEMP_DIR);
        return refuse(unavailable(
            "The OCR working directory cannot be used on this server.",
            reason,
        ));
    }
    if upload.too_large {
        return refuse(
            ApiError::new(
                413,
                "payload_too_large",
                format!(
                    "The upload exceeds the maximum of {} bytes.",
                    cfg.max_upload_bytes
                ),
            )
            .with("limit", "upload_bytes")
            .with("max", cfg.max_upload_bytes),
        );
    }
    if upload.data.is_empty() {
        return refuse(ApiError::new(422, "invalid_upload", "The upload is empty."));
    }
    let head = &upload.data[..upload.data.len().min(HEAD_BYTES)];
    state
        .ocr
        .identify(head, params)
        .map_err(IntoResponse::into_response)
}

// --- Jawaban ------------------------------------------------------------------------------

#[derive(Serialize)]
struct Meta200 {
    schema_version: &'static str,
    file_type: String,
    total_pages: u32,
    processed_pages: usize,
    page_from: u32,
    page_to: u32,
    languages: Vec<String>,
    detail: &'static str,
    mode: &'static str,
    processing_time_ms: u64,
    engine: String,
    engine_version: String,
    status: &'static str,
}

#[derive(Serialize)]
struct Answer {
    success: bool,
    request_id: String,
    data: Vec<PageOut>,
    meta: Meta200,
}

/// Jawaban yang sudah berbentuk byte, supaya batasnya dikenakan pada yang benar-benar keluar.
fn payload(
    request_id: &str,
    doc: Document,
    params: &Params,
    millis: u128,
) -> Result<Vec<u8>, ApiError> {
    let mut pages = doc.pages;
    let completed = pages.iter().any(|p| p.status == "completed");
    for page in &mut pages {
        match params.detail {
            Detail::Page => page.lines.clear(),
            // Kata hanya untuk `word`: pada `line` kuncinya tidak ada, bukan daftar kosong.
            Detail::Line => page.lines.iter_mut().for_each(|l| l.words.clear()),
            Detail::Word => {}
        }
    }
    let answer = Answer {
        success: true,
        request_id: request_id.to_string(),
        meta: Meta200 {
            schema_version: SCHEMA_VERSION,
            file_type: doc.file_type,
            total_pages: doc.total_pages,
            processed_pages: pages.len(),
            page_from: doc.page_from,
            page_to: doc.page_to,
            languages: params.languages.clone(),
            detail: params.detail.as_str(),
            mode: params.mode.as_str(),
            processing_time_ms: u64::try_from(millis).unwrap_or(u64::MAX),
            engine: doc.engine,
            engine_version: doc.engine_version,
            status: if completed { "completed" } else { "no_text" },
        },
        data: pages,
    };
    serde_json::to_vec(&answer).map_err(|_| ApiError::internal())
}

// --- Formulir (`OcrExtractForm`, extra="forbid") ----------------------------------------------

struct Fields {
    file: Upload,
    languages: String,
    detail: String,
    mode: String,
    from: Option<i128>,
    to: Option<i128>,
}

/// Mengumpulkan penolakan formulir tertutup dalam bentuk yang ditulis baseline: galat per field
/// menurut urutan field, lalu field asing menurut urutan kirim.
struct Check<'a> {
    form: &'a Form,
    invalid: Vec<FieldError>,
}

impl Check<'_> {
    /// Baseline mengulang objek berkasnya di tempat berkas dipakai sebagai teks; namanya cukup.
    fn echo(&self, name: &str) -> Value {
        if let Some(v) = self.form.fields.get(name) {
            return Value::from(v.clone());
        }
        if let Some(filename) = self.form.strays.get(name) {
            return json!({ "filename": filename });
        }
        match self.form.last_file(name) {
            Some(u) => json!({ "filename": u.filename.clone().unwrap_or_default() }),
            None => Value::Null,
        }
    }

    fn add(&mut self, kind: &'static str, name: &str, msg: &str, input: Value, ctx: Option<Value>) {
        let ctx = ctx.and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        });
        self.invalid
            .push(FieldError::new(kind, name, msg, input, ctx));
    }

    /// Field wajib yang tidak dikirim: baseline mengulang seluruh formulir yang dikirim, dengan
    /// nilai bawaan bagi yang tidak.
    fn missing(&mut self) {
        let mut sent = Map::new();
        sent.insert("detail".into(), "line".into());
        sent.insert("mode".into(), "auto".into());
        for key in &self.form.order {
            sent.insert(key.clone(), self.echo(key));
        }
        for (key, value) in &self.form.fields {
            sent.insert(key.clone(), value.clone().into());
        }
        self.add(
            "missing",
            "file",
            "Field required",
            Value::Object(sent),
            None,
        );
    }

    /// Berkas dari field `file`; yang bukan berkas dilaporkan, dan yang terlalu panjang sebagai
    /// teks adalah 400 polos seperti batas parser Starlette.
    fn file(&mut self) -> Refused<Option<Upload>> {
        let Some(upload) = self.form.last_file("file") else {
            match self.form.fields.get("file") {
                Some(text) => self.not_a_file(text.clone()),
                None => self.missing(),
            }
            return Ok(None);
        };
        if !upload.not_file {
            return Ok(Some(upload.clone()));
        }
        if upload.too_large || upload.data.len() > MAX_FIELD_BYTES {
            return Err((
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"detail": "Part exceeded maximum size of 1024KB."})),
            )
                .into_response());
        }
        self.not_a_file(String::from_utf8_lossy(&upload.data).into_owned());
        Ok(None)
    }

    fn not_a_file(&mut self, text: String) {
        self.add(
            "value_error",
            "file",
            "Value error, Expected UploadFile, received: <class 'str'>",
            text.into(),
            Some(json!({"error": {}})),
        );
    }

    fn text(&mut self, name: &str) -> String {
        if self.form.strays.contains_key(name) {
            let input = self.echo(name);
            self.add(
                "string_type",
                name,
                "Input should be a valid string",
                input,
                None,
            );
            return String::new();
        }
        self.form.fields.get(name).cloned().unwrap_or_default()
    }

    fn literal(&mut self, name: &str, default: &str, expected: &str, allowed: [&str; 3]) -> String {
        let sent = self.form.fields.get(name).filter(|v| !v.is_empty());
        if sent.is_none() && !self.form.strays.contains_key(name) {
            return default.to_string();
        }
        if let Some(raw) = sent
            && allowed.contains(&raw.as_str())
        {
            return raw.clone();
        }
        let input = self.echo(name);
        self.add(
            "literal_error",
            name,
            &format!("Input should be {expected}"),
            input,
            Some(json!({ "expected": expected })),
        );
        default.to_string()
    }

    /// Halaman: bilangan bulat sekurangnya 1, dalam bentuk yang diterima pydantic.
    fn page(&mut self, name: &str) -> Option<i128> {
        if self.form.strays.contains_key(name) {
            let input = self.echo(name);
            self.add(
                "int_type",
                name,
                "Input should be a valid integer",
                input,
                None,
            );
            return None;
        }
        let raw = self
            .form
            .fields
            .get(name)
            .filter(|v| !v.is_empty())?
            .clone();
        let trimmed = raw.trim();
        if trimmed.len() > MAX_INTEGER_CHARS {
            self.add(
                "int_parsing_size",
                name,
                "Unable to parse input string as an integer, exceeded maximum size",
                raw.into(),
                None,
            );
            return None;
        }
        let Some((negative, digits)) = pydantic_integer(trimmed) else {
            self.add(
                "int_parsing",
                name,
                "Input should be a valid integer, unable to parse string as an integer",
                raw.into(),
                None,
            );
            return None;
        };
        let value = digits.trim_start_matches('0');
        if negative || value.is_empty() {
            self.add(
                "greater_than_equal",
                name,
                "Input should be greater than or equal to 1",
                raw.into(),
                Some(json!({"ge": 1})),
            );
            return None;
        }
        // Dokumen tidak sepanjang itu: bilangan di atas `i128` dijenuhkan, lalu ditolak pembaca.
        Some(value.parse::<i128>().unwrap_or(i128::MAX))
    }

    fn extras(&mut self) {
        for name in self.form.order.clone() {
            if !FIELDS.contains(&name.as_str()) {
                let input = self.echo(&name);
                self.add(
                    "extra_forbidden",
                    &name,
                    "Extra inputs are not permitted",
                    input,
                    None,
                );
            }
        }
    }
}

/// `^[+-]?[0-9]+(_[0-9]+)*(\.0+)?$`: tanda negatif dan angka-angkanya tanpa garis bawah.
fn pydantic_integer(text: &str) -> Option<(bool, String)> {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    if fraction.is_some_and(|f| f.is_empty() || !f.bytes().all(|b| b == b'0')) {
        return None;
    }
    let (negative, unsigned) = match whole.as_bytes().first() {
        Some(b'-') => (true, &whole[1..]),
        Some(b'+') => (false, &whole[1..]),
        _ => (false, whole),
    };
    let groups: Vec<&str> = unsigned.split('_').collect();
    if groups
        .iter()
        .any(|g| g.is_empty() || !g.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((negative, groups.concat()))
}

fn read_form(form: &Form) -> Refused<Fields> {
    let mut check = Check {
        form,
        invalid: Vec::new(),
    };
    let file = check.file()?;
    let languages = check.text("languages");
    let detail = check.literal(
        "detail",
        "line",
        "'page', 'line' or 'word'",
        ["page", "line", "word"],
    );
    let mode = check.literal(
        "mode",
        "auto",
        "'auto', 'native' or 'ocr'",
        ["auto", "native", "ocr"],
    );
    let from = check.page("page_from");
    let to = check.page("page_to");
    check.extras();
    match (file, check.invalid.is_empty()) {
        (Some(file), true) => Ok(Fields {
            file,
            languages,
            detail,
            mode,
            from,
            to,
        }),
        _ => Err(validation_response(check.invalid)),
    }
}

// --- /ocr/ready -----------------------------------------------------------------------------

fn readiness(engine: &str, status: &str, version: Value, reason: Value) -> Value {
    json!({
        "status": status,
        "engine": engine,
        "engine_version": version,
        "reason": reason,
    })
}

/// Terbuka seperti `/health`: pemeriksa tidak punya key. Hanya berkata siap atau mengapa tidak.
pub async fn ready(State(state): State<Arc<AppState>>) -> Response {
    let engine = state.ocr.name();
    if !state.settings.ocr.enabled {
        let body = readiness(engine, "not_ready", Value::Null, "disabled".into());
        return no_store((StatusCode::SERVICE_UNAVAILABLE, axum::Json(body)).into_response());
    }
    // Mesinnya ditanya lewat proses anak, jadi satu jawaban diulang beberapa detik.
    let mut probe = state.ocr_probe.lock().await;
    if probe.as_ref().is_none_or(|p| p.at.elapsed() >= READY_FOR) {
        let reader = state.ocr.clone();
        match tokio::task::spawn_blocking(move || (reader.version(), reader.ready())).await {
            Ok((version, state)) => {
                *probe = Some(Probe {
                    at: Instant::now(),
                    version,
                    state,
                });
            }
            Err(_) => return no_store(ApiError::internal().into_response()),
        }
    }
    let Some(known) = probe.as_ref() else {
        return no_store(ApiError::internal().into_response());
    };
    let (status, code) = if known.state.ready {
        ("ready", StatusCode::OK)
    } else {
        ("not_ready", StatusCode::SERVICE_UNAVAILABLE)
    };
    let text = |s: &str| if s.is_empty() { Value::Null } else { s.into() };
    let body = readiness(
        engine,
        status,
        text(&known.version),
        text(known.state.reason.as_deref().unwrap_or_default()),
    );
    no_store((code, axum::Json(body)).into_response())
}
