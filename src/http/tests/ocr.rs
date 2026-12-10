//! `POST /ocr/extract` dan `GET /ocr/ready` lewat router sungguhan, dengan Tesseract dan PDFium
//! tiruan (`ocr::testutil`) kecuali disebut lain.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request};
use futures_util::stream;
use serde_json::{Value, json};

use super::{AppState, router};
use crate::config::Settings;
use crate::http::docs;
use crate::ocr::process::{self, ProcessError, ProcessSpec};
use crate::ocr::service::Ocr;
use crate::ocr::testutil::{
    FAKE_VERSION, FakeEngine, FakePage, FakePdf, Scratch, digital, png, scanned, waits_for_cancel,
    word,
};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn settings(env: &[(&str, &str)]) -> Settings {
    let mut map: std::collections::HashMap<String, String> =
        [("FSA_API_KEYS".to_string(), "uji:k1".to_string())].into();
    for (k, v) in env {
        map.insert(k.to_string(), v.to_string());
    }
    Settings::load(&|k| map.get(k).cloned(), std::path::Path::new("/")).unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (u16, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

/// OpenAPI 3.0 menulis null dengan `nullable`; JSON Schema memakai tipe `null`.
fn json_schema(node: &mut Value) {
    match node {
        Value::Array(items) => items.iter_mut().for_each(json_schema),
        Value::Object(map) => {
            map.values_mut().for_each(json_schema);
            if map.remove("nullable") == Some(Value::Bool(true)) {
                if let Some(Value::String(kind)) = map.get("type").cloned() {
                    map.insert("type".into(), json!([kind, "null"]));
                } else if let Some(all) = map.remove("allOf") {
                    map.insert("anyOf".into(), json!([{"allOf": all}, {"type": "null"}]));
                } else if let Some(Value::Array(any)) = map.get_mut("anyOf") {
                    any.push(json!({"type": "null"}));
                }
            }
        }
        _ => {}
    }
}

const BOUNDARY: &str = "XOCRBOUNDARYX";
const URL: &str = "/api/v1/ocr/extract";
const READY: &str = "/api/v1/ocr/ready";
const PDF: &[u8] = b"%PDF-1.7\n%fake\n";

struct Part {
    name: &'static str,
    filename: Option<String>,
    content_type: Option<String>,
    data: Vec<u8>,
}

fn file(name: &'static str, filename: &str, content_type: &str, data: Vec<u8>) -> Part {
    Part {
        name,
        filename: Some(filename.into()),
        content_type: Some(content_type.into()),
        data,
    }
}

fn text(name: &'static str, value: &str) -> Part {
    Part {
        name,
        filename: None,
        content_type: None,
        data: value.as_bytes().to_vec(),
    }
}

fn page_png() -> Part {
    file("file", "page.png", "image/png", png(120, 40))
}

fn multipart(parts: &[Part]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        let mut disposition = format!("Content-Disposition: form-data; name=\"{}\"", part.name);
        if let Some(f) = &part.filename {
            disposition.push_str(&format!("; filename=\"{f}\""));
        }
        out.extend_from_slice(disposition.as_bytes());
        out.extend_from_slice(b"\r\n");
        if let Some(c) = &part.content_type {
            out.extend_from_slice(format!("Content-Type: {c}\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&part.data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    out
}

fn post(parts: &[Part]) -> Request<Body> {
    let body = multipart(parts);
    Request::post(URL)
        .header("x-api-key", "k1")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header("content-length", body.len())
        .body(Body::from(body))
        .unwrap()
}

struct Setup {
    app: Router,
    state: Arc<AppState>,
    engine: Arc<FakeEngine>,
    pdf: Arc<FakePdf>,
    tmp: Scratch,
}

fn setup_with(env: &[(&str, &str)], engine: FakeEngine, pages: Vec<FakePage>) -> Setup {
    let tmp = Scratch::new("http");
    let dir = tmp.path().to_string_lossy().into_owned();
    let mut all: Vec<(&str, &str)> = vec![
        ("FSA_OCR_ENABLED", "true"),
        ("FSA_OCR_AUTO_ROTATE", "false"),
        ("FSA_OCR_TEMP_DIR", &dir),
    ];
    all.extend_from_slice(env);
    let settings = settings(&all);
    let engine = Arc::new(engine);
    let pdf = Arc::new(FakePdf::new(pages));
    let ocr = Arc::new(Ocr::with(settings.ocr.clone(), engine.clone(), pdf.clone()));
    let state = AppState::with_ocr(settings, ocr);
    Setup {
        app: router(state.clone()),
        state,
        engine,
        pdf,
        tmp,
    }
}

fn setup(env: &[(&str, &str)]) -> Setup {
    setup_with(env, FakeEngine::new(), vec![scanned(1)])
}

async fn call(app: &Router, request: Request<Body>) -> (u16, HeaderMap, Value) {
    let (status, headers, bytes) = send(app, request).await;
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(app: &Router, path: &str) -> (u16, Value) {
    let (status, _, body) = call(app, Request::get(path).body(Body::empty()).unwrap()).await;
    (status, body)
}

fn error_of(body: &Value) -> (&str, &str) {
    (
        body["error"]["code"].as_str().unwrap_or_default(),
        body["error"]["message"].as_str().unwrap_or_default(),
    )
}

/// Badan yang menandai bila dibaca.
fn watched_request(headers: &[(&str, &str)], length: usize) -> (Request<Body>, Arc<AtomicBool>) {
    let read = Arc::new(AtomicBool::new(false));
    let flag = read.clone();
    let chunks = stream::poll_fn(move |_| {
        flag.store(true, Ordering::SeqCst);
        Poll::Ready(Some(Ok::<_, std::io::Error>(Bytes::from_static(b"x"))))
    });
    let mut request = Request::post(URL).header(
        "content-type",
        format!("multipart/form-data; boundary={BOUNDARY}"),
    );
    for (k, v) in headers {
        request = request.header(*k, *v);
    }
    if length > 0 {
        request = request.header("content-length", length);
    }
    (request.body(Body::from_stream(chunks)).unwrap(), read)
}

fn schema(name: &str) -> jsonschema::Validator {
    let mut spec = docs::spec("/api/v1");
    json_schema(&mut spec);
    jsonschema::validator_for(&json!({
        "$ref": format!("#/components/schemas/{name}"),
        "components": spec["components"],
    }))
    .unwrap()
}

fn errors(validator: &jsonschema::Validator, body: &Value) -> Vec<String> {
    validator.iter_errors(body).map(|e| e.to_string()).collect()
}

/// Gerbang OCR bersatu slot: bila slotnya dilepas, yang berikutnya langsung kebagian.
async fn assert_slot_released(state: &AppState) {
    let slot = tokio::time::timeout(Duration::from_secs(5), state.ocr_gate.acquire()).await;
    assert!(slot.is_ok_and(|s| s.is_ok()), "slot OCR tidak dilepas");
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "tidak terjadi: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

// --- Jawaban ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_png_is_read_and_answered_with_meta() {
    let t = setup(&[]);
    let mut request = post(&[page_png(), text("languages", "eng")]);
    request
        .headers_mut()
        .insert("x-request-id", "ocr-uji-12345678".parse().unwrap());
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(body["success"], true);
    // Jawaban dan kepala membawa ID yang sama.
    assert_eq!(body["request_id"], "ocr-uji-12345678");
    assert_eq!(headers["x-request-id"], "ocr-uji-12345678");
    let page = &body["data"][0];
    assert_eq!(
        (&page["page"], &page["method"], &page["status"]),
        (&json!(1), &json!("ocr"), &json!("completed"))
    );
    assert_eq!(page["text"], "HELLO WORLD");
    assert_eq!(page["confidence"], 0.9);
    assert_eq!(page["rotation_applied"], 0);
    assert_eq!(page["warnings"], json!([]));
    // detail=line (bawaan): baris tanpa kata, bukan daftar kosong.
    let line = page["lines"][0].as_object().unwrap();
    assert!(!line.contains_key("words"), "{line:?}");
    assert_eq!(line["text"], "HELLO WORLD");
    let meta = body["meta"].as_object().unwrap().clone();
    assert!(meta["processing_time_ms"].is_u64());
    let mut meta = Value::Object(meta);
    meta["processing_time_ms"] = json!(0);
    assert_eq!(
        meta,
        json!({
            "schema_version": "1.0",
            "file_type": "png",
            "total_pages": 1,
            "processed_pages": 1,
            "page_from": 1,
            "page_to": 1,
            "languages": ["eng"],
            "detail": "line",
            "mode": "auto",
            "processing_time_ms": 0,
            "engine": "tesseract",
            "engine_version": FAKE_VERSION,
            "status": "completed",
        })
    );
    // Tanpa ID dari pemanggil, ID buatan layanan dipakai di keduanya.
    let (_, headers, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(
        body["request_id"],
        headers["x-request-id"].to_str().unwrap()
    );
    // Bahasa bawaan terkirim di meta.
    assert_eq!(body["meta"]["languages"], json!(["ind", "eng"]));
}

#[tokio::test]
async fn detail_decides_how_much_of_each_page_is_sent() {
    let t = setup(&[]);
    let (_, _, body) = call(&t.app, post(&[page_png(), text("detail", "page")])).await;
    assert_eq!(body["data"][0]["lines"], json!([]));
    assert_eq!(body["data"][0]["text"], "HELLO WORLD");
    assert_eq!(body["meta"]["detail"], "page");
    let (_, _, body) = call(&t.app, post(&[page_png(), text("detail", "word")])).await;
    let words = body["data"][0]["lines"][0]["words"].as_array().unwrap();
    assert_eq!(words.len(), 2);
    assert_eq!(words[1]["text"], "WORLD");
    assert!(words[1]["bounding_box"]["x"].is_f64());
}

#[tokio::test]
async fn a_pdf_is_answered_page_by_page_within_its_range() {
    let pages = vec![
        digital(1, &["Faktur nomor 0042 tanggal 1"], true),
        scanned(2),
        digital(3, &["Halaman ketiga yang tidak diminta"], true),
    ];
    let t = setup_with(&[], FakeEngine::new(), pages);
    let parts = [
        file("file", "doc.pdf", "application/pdf", PDF.to_vec()),
        text("page_to", "2"),
        text("mode", "auto"),
    ];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 200, "{body}");
    let methods: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["method"].as_str().unwrap())
        .collect();
    assert_eq!(methods, ["native", "ocr"]);
    let meta = &body["meta"];
    assert_eq!(
        (
            &meta["file_type"],
            &meta["total_pages"],
            &meta["processed_pages"]
        ),
        (&json!("pdf"), &json!(3), &json!(2))
    );
    assert_eq!(
        (&meta["page_from"], &meta["page_to"]),
        (&json!(1), &json!(2))
    );
}

#[tokio::test]
async fn a_document_without_text_is_no_text_not_an_error() {
    let t = setup_with(&[], FakeEngine::new().reading(|_, _| Ok(vec![])), vec![]);
    let (status, _, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(status, 200);
    assert_eq!(body["data"][0]["status"], "no_text");
    assert_eq!(body["data"][0]["confidence"], Value::Null);
    assert_eq!(body["meta"]["status"], "no_text");
}

#[tokio::test]
async fn response_matches_schema() {
    let validator = schema("OcrResponse");
    let mut hybrid = digital(2, &["Surat keterangan domisili"], true);
    hybrid.info.image_coverage = 0.5;
    let pages = vec![
        digital(1, &["Faktur nomor 0042 tanggal 1"], false),
        hybrid,
        scanned(3),
    ];
    let t = setup_with(&[], FakeEngine::new(), pages);
    for detail in ["page", "line", "word"] {
        for document in [
            page_png(),
            file("file", "d.pdf", "application/pdf", PDF.to_vec()),
        ] {
            let (status, _, body) = call(&t.app, post(&[document, text("detail", detail)])).await;
            assert_eq!(status, 200, "{body}");
            assert!(
                errors(&validator, &body).is_empty(),
                "{:?}\n{body}",
                errors(&validator, &body)
            );
        }
    }
    // Termasuk halaman tanpa teks.
    let t = setup_with(&[], FakeEngine::new().reading(|_, _| Ok(vec![])), vec![]);
    let (_, _, body) = call(&t.app, post(&[page_png(), text("detail", "word")])).await;
    assert!(errors(&validator, &body).is_empty(), "{body}");
    // Pemeriksa yang benar menolak jawaban yang salah.
    assert!(!validator.is_valid(&json!({"success": true})));
    let mut wrong = body.clone();
    wrong["meta"]["file_type"] = json!("jpeg");
    assert!(!validator.is_valid(&wrong));
}

#[tokio::test]
async fn languages_are_deduplicated_and_the_response_is_bounded() {
    let t = setup(&[]);
    let many = format!("{}eng", "eng,".repeat(99));
    let (status, _, body) = call(&t.app, post(&[page_png(), text("languages", &many)])).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["meta"]["languages"], json!(["eng"]));

    let long = "X".repeat(4096);
    let engine = FakeEngine::new().reading(move |_, _| Ok(vec![word(&long, Some(0.9), 1, 1, 1)]));
    let t = setup_with(&[("FSA_OCR_MAX_RESPONSE_BYTES", "1024")], engine, vec![]);
    let (status, headers, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(status, 413);
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(
        error_of(&body),
        (
            "payload_too_large",
            "The extracted text is larger than this service returns; read fewer pages at a time with page_from and page_to."
        )
    );
    assert_eq!(
        body["error"]["details"],
        json!({"limit": "response_bytes", "max": 1024})
    );
}

#[tokio::test]
async fn the_upload_stays_in_a_private_directory_that_goes_with_the_request() {
    let t = setup(&[]);
    let parts = [file("file", "d.pdf", "application/pdf", PDF.to_vec())];
    let (status, _, _) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 200);
    let opened = t.pdf.opened.lock().unwrap().clone();
    assert_eq!(opened.len(), 1);
    let (path, mode) = &opened[0];
    assert_eq!(*mode, 0o700, "{}", path.display());
    let dir = path.parent().unwrap();
    assert_eq!(dir.parent().unwrap(), t.tmp.path());
    assert!(
        dir.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("fsa-ocr-"),
        "{}",
        dir.display()
    );
    // Tidak ada yang tertinggal setelah jawaban.
    assert_eq!(t.tmp.entries(), Vec::<String>::new());
    // Juga saat permintaannya ditolak.
    *t.pdf.open_error.lock().unwrap() = Some(crate::ocr::errors::password_protected());
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!((status, error_of(&body).0), (422, "pdf_password_protected"));
    assert_eq!(t.tmp.entries(), Vec::<String>::new());
}

#[tokio::test]
async fn body_over_2mib_but_under_limit_is_accepted() {
    let t = setup(&[]);
    let mut big = PDF.to_vec();
    big.resize(3 << 20, b' ');
    let request = post(&[file("file", "big.pdf", "application/pdf", big)]);
    let (status, _, body) = call(&t.app, request).await;
    assert_eq!(status, 200, "{body}");
}

// --- Penerimaan sebelum badan dibaca ----------------------------------------------------------

#[tokio::test]
async fn ocr_disabled_is_503_ocr_disabled() {
    let t = setup(&[("FSA_OCR_ENABLED", "false")]);
    let (request, read) = watched_request(&[("x-api-key", "k1")], 1000);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!(
        (status, error_of(&body)),
        (503, ("ocr_disabled", "OCR is disabled on this service."))
    );
    assert_eq!(headers["cache-control"], "no-store");
    assert!(
        !read.load(Ordering::SeqCst),
        "badan dibaca padahal OCR mati"
    );
    // Kunci tetap diperiksa lebih dulu, dan tanpa OCR tidak ada penerimaan berdasar ukuran.
    let (request, _) = watched_request(&[], 1 << 30);
    let (status, _, body) = call(&t.app, request).await;
    assert_eq!((status, error_of(&body).0), (401, "unauthorized"));
    let app = router(AppState::new(settings(&[("FSA_API_KEYS", "")])));
    let (request, _) = watched_request(&[("x-api-key", "k1")], 10);
    let (status, _, body) = call(&app, request).await;
    assert_eq!(
        (status, error_of(&body).0),
        (503, "api_keys_not_configured")
    );
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn oversize_content_length_is_413_before_body_is_read() {
    // Batas = 1000 + 64 KiB bingkai multipart.
    let t = setup(&[("FSA_OCR_MAX_UPLOAD_BYTES", "1000")]);
    // Seperti middleware baseline: ukuran ditolak sebelum kunci diperiksa.
    for headers in [vec![], vec![("x-api-key", "k1")]] {
        let (request, read) = watched_request(&headers, 1000 + 65_536 + 1);
        let (status, headers, body) = call(&t.app, request).await;
        assert_eq!(status, 413);
        assert_eq!(
            error_of(&body),
            (
                "payload_too_large",
                "The request is larger than this service accepts."
            )
        );
        assert_eq!(
            body["error"]["details"],
            json!({"limit": "request_bytes", "max": 66_536})
        );
        assert_eq!(headers["connection"], "close");
        assert!(!read.load(Ordering::SeqCst));
    }
    // Tanpa Content-Length (chunked) yang membengkak: dihentikan saat dibaca, tetap 413.
    let mut head = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\r\n"
    )
    .into_bytes();
    head.extend(std::iter::repeat_n(b'x', 8192));
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> = std::iter::once(Ok(head))
        .chain((0..20).map(|_| Ok(vec![b'x'; 8192])))
        .collect();
    let request = Request::post(URL)
        .header("x-api-key", "k1")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from_stream(stream::iter(chunks)))
        .unwrap();
    let (status, _, body) = call(&t.app, request).await;
    assert_eq!((status, error_of(&body).0), (413, "payload_too_large"));
    assert_eq!(body["error"]["details"]["limit"], "request_bytes");
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn an_upload_over_its_own_limit_is_413_upload_bytes_and_an_empty_one_422() {
    let t = setup(&[("FSA_OCR_MAX_UPLOAD_BYTES", "1000")]);
    let mut big = PDF.to_vec();
    big.resize(1001, b' ');
    let (status, _, body) = call(
        &t.app,
        post(&[file("file", "a.pdf", "application/pdf", big)]),
    )
    .await;
    assert_eq!(status, 413);
    assert_eq!(
        error_of(&body),
        (
            "payload_too_large",
            "The upload exceeds the maximum of 1000 bytes."
        )
    );
    assert_eq!(
        body["error"]["details"],
        json!({"limit": "upload_bytes", "max": 1000})
    );
    let (status, _, body) = call(
        &t.app,
        post(&[file("file", "a.pdf", "application/pdf", vec![])]),
    )
    .await;
    assert_eq!(
        (status, error_of(&body)),
        (422, ("invalid_upload", "The upload is empty."))
    );
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn full_queue_is_503_busy() {
    let t = setup(&[
        ("FSA_OCR_MAX_CONCURRENT", "1"),
        ("FSA_OCR_MAX_QUEUED", "1"),
        ("FSA_OCR_QUEUE_TIMEOUT_SECONDS", "7"),
    ]);
    let held = t.state.ocr_gate.acquire().await.unwrap();
    let waiter = tokio::spawn({
        let state = t.state.clone();
        async move { state.ocr_gate.acquire().await.map(drop) }
    });
    wait_until("antrean terisi", || t.state.ocr_gate.full()).await;
    for headers in [vec![], vec![("x-api-key", "k1")]] {
        let (request, read) = watched_request(&headers, 1000);
        let (status, headers, body) = call(&t.app, request).await;
        assert_eq!(status, 503);
        assert_eq!(
            error_of(&body),
            ("busy", "The OCR queue is full; try again shortly.")
        );
        assert_eq!(headers["retry-after"], "7");
        assert_eq!(headers["connection"], "close");
        assert_eq!(body["error"]["details"]["retry_after_seconds"], 7);
        assert!(!read.load(Ordering::SeqCst), "ditolak sebelum badan dibaca");
    }
    drop(held);
    waiter.await.unwrap().unwrap();
    let (status, _, _) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_wait_too_long_for_the_slot_is_503_busy() {
    let t = setup(&[
        ("FSA_OCR_MAX_CONCURRENT", "1"),
        ("FSA_OCR_MAX_QUEUED", "1"),
        ("FSA_OCR_QUEUE_TIMEOUT_SECONDS", "0.05"),
    ]);
    let _held = t.state.ocr_gate.acquire().await.unwrap();
    let (status, headers, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!((status, error_of(&body).0), (503, "busy"));
    assert_eq!(headers["retry-after"], "1");
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn the_upload_budget_refuses_before_the_body_is_read() {
    // Satu slot dan satu antrean: dua unggahan sebesar batas permintaan.
    let t = setup(&[
        ("FSA_OCR_MAX_CONCURRENT", "1"),
        ("FSA_OCR_MAX_QUEUED", "1"),
        ("FSA_OCR_MAX_UPLOAD_BYTES", "1000"),
    ]);
    let _held = t.state.ocr_budget.take(2 * 66_536).unwrap();
    let (request, read) = watched_request(&[("x-api-key", "k1")], 500);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!((status, error_of(&body).0), (503, "busy"));
    assert!(headers.contains_key("retry-after"));
    assert!(!read.load(Ordering::SeqCst));
}

// --- Bentuk formulir --------------------------------------------------------------------------

#[tokio::test]
async fn missing_file_field_is_422_detail() {
    let t = setup(&[]);
    let (status, headers, body) = call(&t.app, post(&[text("languages", "eng")])).await;
    assert_eq!(status, 422);
    assert_eq!(headers["cache-control"], "no-store");
    // Baseline mengulang seluruh formulir yang dikirim, dengan nilai bawaannya.
    assert_eq!(
        body,
        json!({"detail": [{
            "type": "missing",
            "loc": ["body", "file"],
            "msg": "Field required",
            "input": {"detail": "line", "languages": "eng", "mode": "auto"},
        }]})
    );
    // Bukan multipart: formulirnya kosong, jawabannya tetap 422 `detail`.
    for content_type in [Some("application/json"), None] {
        let mut request = Request::post(URL).header("x-api-key", "k1");
        if let Some(c) = content_type {
            request = request.header("content-type", c);
        }
        let (status, _, body) = call(&t.app, request.body(Body::from("{}")).unwrap()).await;
        assert_eq!(status, 422, "{content_type:?}");
        assert_eq!(
            body["detail"],
            json!([{
                "type": "missing",
                "loc": ["body", "file"],
                "msg": "Field required",
                "input": {"detail": "line", "mode": "auto"},
            }])
        );
    }
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn unknown_form_field_is_rejected_like_go() {
    let t = setup(&[]);
    let parts = [
        page_png(),
        text("langs", "eng"),
        file("color", "c.png", "image/png", vec![1]),
        file("languages", "l.txt", "text/plain", b"eng".to_vec()),
    ];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 422);
    assert_eq!(
        body["detail"],
        json!([
            {"type": "string_type", "loc": ["body", "languages"],
             "msg": "Input should be a valid string", "input": {"filename": "l.txt"}},
            {"type": "extra_forbidden", "loc": ["body", "langs"],
             "msg": "Extra inputs are not permitted", "input": "eng"},
            {"type": "extra_forbidden", "loc": ["body", "color"],
             "msg": "Extra inputs are not permitted", "input": {"filename": "c.png"}},
        ])
    );
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn field_values_are_checked_in_field_order() {
    let t = setup(&[]);
    let parts = [
        page_png(),
        text("page_to", "0"),
        text("page_from", "1.5"),
        text("mode", "fast"),
        text("detail", "Line"),
    ];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 422);
    assert_eq!(
        body["detail"],
        json!([
            {"type": "literal_error", "loc": ["body", "detail"],
             "msg": "Input should be 'page', 'line' or 'word'", "input": "Line",
             "ctx": {"expected": "'page', 'line' or 'word'"}},
            {"type": "literal_error", "loc": ["body", "mode"],
             "msg": "Input should be 'auto', 'native' or 'ocr'", "input": "fast",
             "ctx": {"expected": "'auto', 'native' or 'ocr'"}},
            {"type": "int_parsing", "loc": ["body", "page_from"],
             "msg": "Input should be a valid integer, unable to parse string as an integer",
             "input": "1.5"},
            {"type": "greater_than_equal", "loc": ["body", "page_to"],
             "msg": "Input should be greater than or equal to 1", "input": "0",
             "ctx": {"ge": 1}},
        ])
    );
    // Bentuk bilangan pydantic: garis bawah, tanda, dan ".0" boleh; terlalu panjang ditolak.
    let long = "1".repeat(4301);
    let parts = [
        page_png(),
        text("page_from", " +1_0.00 "),
        text("page_to", &long),
    ];
    let (_, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(
        body["detail"],
        json!([{"type": "int_parsing_size", "loc": ["body", "page_to"],
                "msg": "Unable to parse input string as an integer, exceeded maximum size",
                "input": long}])
    );
    // Berkas di tempat bilangan.
    let parts = [
        page_png(),
        file("page_from", "p.txt", "text/plain", b"1".to_vec()),
    ];
    let (_, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(
        body["detail"],
        json!([{"type": "int_type", "loc": ["body", "page_from"],
                "msg": "Input should be a valid integer", "input": {"filename": "p.txt"}}])
    );
}

#[tokio::test]
async fn a_page_range_that_parses_reaches_the_document() {
    let pages = (1..=12).map(scanned).collect();
    let t = setup_with(&[], FakeEngine::new(), pages);
    let parts = [
        file("file", "d.pdf", "application/pdf", PDF.to_vec()),
        text("page_from", " +1_0.00 "),
        text("page_to", "99999999999999999999999999999999999999999999"),
    ];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        error_of(&body),
        ("invalid_request", "The document has 12 pages.")
    );
    assert_eq!(body["error"]["details"]["total_pages"], 12);
    let parts = [
        file("file", "d.pdf", "application/pdf", PDF.to_vec()),
        text("page_from", " +1_0.00 "),
    ];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (&body["meta"]["page_from"], &body["meta"]["page_to"]),
        (&json!(10), &json!(12))
    );
}

#[tokio::test]
async fn file_sent_as_text_is_a_value_error_and_too_long_a_bare_400() {
    let t = setup(&[]);
    let (status, _, body) = call(&t.app, post(&[text("file", "bukan berkas")])).await;
    assert_eq!(status, 422);
    assert_eq!(
        body["detail"],
        json!([{
            "type": "value_error",
            "loc": ["body", "file"],
            "msg": "Value error, Expected UploadFile, received: <class 'str'>",
            "input": "bukan berkas",
            "ctx": {"error": {}},
        }])
    );
    let long = "a".repeat(crate::http::face_form::MAX_FIELD_BYTES + 1);
    let (status, _, body) = call(&t.app, post(&[text("file", &long)])).await;
    assert_eq!(
        (status, body),
        (
            400,
            json!({"detail": "Part exceeded maximum size of 1024KB."})
        )
    );
}

// --- Urutan penolakan setelah formulir --------------------------------------------------------

#[tokio::test]
async fn jpeg_declared_type_is_415() {
    let t = setup(&[]);
    for declared in ["image/jpeg", "IMAGE/JPEG", "text/plain; charset=utf-8"] {
        let parts = [file("file", "x.png", declared, png(120, 40))];
        let (status, _, body) = call(&t.app, post(&parts)).await;
        assert_eq!(status, 415, "{declared}");
        assert_eq!(
            error_of(&body),
            (
                "unsupported_media_type",
                "Only PNG and PDF documents are accepted."
            )
        );
        assert_eq!(
            body["error"]["details"],
            json!({"supported": ["png", "pdf"]})
        );
    }
    // Jenis yang diterima dibandingkan tanpa huruf besar dan parameter.
    let parts = [file("file", "x.png", "Image/PNG; q=1", png(120, 40))];
    assert_eq!(call(&t.app, post(&parts)).await.0, 200);
    // Yang menentukan isinya: JPEG yang mengaku octet-stream tetap 415.
    let parts = [file(
        "file",
        "x.bin",
        "application/octet-stream",
        b"\xff\xd8\xff\xe0\x00\x10JFIF".to_vec(),
    )];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!((status, error_of(&body).0), (415, "unsupported_media_type"));
    assert_eq!(FakeEngine::count(&t.engine.reads), 1);
}

#[tokio::test]
async fn refusals_follow_the_baseline_order() {
    let t = setup_with(
        &[],
        FakeEngine::new().with_languages(&["eng", "osd"]),
        vec![],
    );
    let jpeg = |data: Vec<u8>| file("file", "x.jpg", "image/jpeg", data);
    // Parameter sebelum jenis yang diklaim.
    let (_, _, body) = call(&t.app, post(&[jpeg(vec![]), text("languages", "fra")])).await;
    assert_eq!(error_of(&body).0, "language_not_supported");
    // Jenis yang diklaim sebelum data bahasa.
    let (_, _, body) = call(&t.app, post(&[jpeg(vec![]), text("languages", "ind")])).await;
    assert_eq!(error_of(&body).0, "unsupported_media_type");
    // Data bahasa sebelum unggahan kosong.
    let empty = file("file", "x.png", "image/png", vec![]);
    let (status, _, body) = call(&t.app, post(&[empty, text("languages", "ind")])).await;
    assert_eq!(
        (status, error_of(&body).0),
        (503, "ocr_language_data_missing")
    );
    assert_eq!(body["error"]["details"]["languages"], json!(["ind"]));
    // Mode sebelum mesin: PNG tidak punya lapisan teks.
    let parts = [page_png(), text("languages", "eng"), text("mode", "native")];
    let (_, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(error_of(&body).0, "invalid_request");
    assert_eq!(FakeEngine::count(&t.engine.reads), 0);
}

#[tokio::test]
async fn an_unusable_working_directory_is_503_after_the_declared_type() {
    let t = setup(&[("FSA_OCR_TEMP_DIR", "/definitely/not/here")]);
    let (_, _, body) = call(&t.app, post(&[file("file", "x", "image/jpeg", vec![1])])).await;
    assert_eq!(error_of(&body).0, "unsupported_media_type");
    let (status, _, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(status, 503);
    assert_eq!(
        error_of(&body),
        (
            "ocr_engine_unavailable",
            "The OCR working directory cannot be used on this server."
        )
    );
    assert_eq!(
        body["error"]["details"],
        json!({"reason": "temp_dir_unusable"})
    );
}

#[tokio::test]
async fn engine_failures_keep_the_envelope_and_never_leak() {
    let engine = FakeEngine::new().reading(|_, _| {
        Err(crate::ocr::errors::engine_failed(
            "The OCR engine could not read this document.",
        ))
    });
    let t = setup_with(&[], engine, vec![]);
    let (status, _, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(
        (status, error_of(&body)),
        (
            500,
            (
                "ocr_engine_failed",
                "The OCR engine could not read this document."
            )
        )
    );
    // Slotnya kembali.
    let _slot = tokio::time::timeout(Duration::from_secs(2), t.state.ocr_gate.acquire())
        .await
        .expect("slot dilepas")
        .unwrap();
}

#[tokio::test]
async fn deadline_is_504_with_deadline_seconds() {
    let t = setup_with(
        &[
            ("FSA_OCR_PROCESSING_DEADLINE_SECONDS", "0.2"),
            ("FSA_OCR_MAX_CONCURRENT", "1"),
        ],
        waits_for_cancel(Duration::from_secs(20)),
        vec![],
    );
    let started = Instant::now();
    let (status, headers, body) = call(&t.app, post(&[page_png()])).await;
    assert_eq!(status, 504, "{body}");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(
        error_of(&body),
        (
            "processing_timeout",
            "The document took longer to read than this service allows."
        )
    );
    assert_eq!(body["error"]["details"], json!({"deadline_seconds": 0.2}));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // Slotnya kembali dan direktori kerjanya hilang.
    assert_slot_released(&t.state).await;
    assert_eq!(t.tmp.entries(), Vec::<String>::new());
}

// --- Klien yang pergi -------------------------------------------------------------------------

fn gone(pid: u32) -> bool {
    // SAFETY: sinyal 0 hanya memeriksa keberadaan proses.
    let r = unsafe { libc::kill(pid as i32, 0) };
    r == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[tokio::test]
async fn client_disconnect_kills_tesseract_child() {
    // Mesin yang membaca dengan proses anak sungguhan (`sleep 30`) lewat `ocr::process`, persis
    // seperti Tesseract: bendera berhenti yang sama membunuh kelompok prosesnya.
    let pid = Arc::new(AtomicU32::new(0));
    let seen = pid.clone();
    let engine = FakeEngine::new().reading(move |_, cancel| {
        let spec = ProcessSpec {
            path: "sleep".into(),
            args: vec!["30".into()],
            ..Default::default()
        };
        match process::run_observed(spec, cancel, &mut |p| seen.store(p, Ordering::SeqCst)) {
            Err(ProcessError::Cancelled) => Err(crate::face::errors::client_disconnected()),
            _ => Ok(vec![]),
        }
    });
    let t = setup_with(&[("FSA_OCR_MAX_CONCURRENT", "1")], engine, vec![]);
    let app = t.app.clone();
    let request = post(&[page_png()]);
    let running = tokio::spawn(async move { send(&app, request).await });
    wait_until("proses anak berjalan", || pid.load(Ordering::SeqCst) != 0).await;
    let child = pid.load(Ordering::SeqCst);
    assert!(!gone(child));
    // Satu slot, dipegang pekerjaan yang masih berjalan: yang lain tidak kebagian.
    let waiting = tokio::time::timeout(Duration::from_millis(50), t.state.ocr_gate.acquire()).await;
    assert!(
        waiting.is_err(),
        "slot terlepas padahal pekerjaan masih berjalan"
    );
    // Klien pergi: future penangan dijatuhkan.
    running.abort();
    let _ = running.await;
    wait_until("proses anak dibunuh dan dipanen", || gone(child)).await;
    let slot = tokio::time::timeout(Duration::from_secs(5), t.state.ocr_gate.acquire()).await;
    assert!(slot.is_ok_and(|s| s.is_ok()), "slot tidak dilepas");
    wait_until("direktori kerja dihapus", || t.tmp.entries().is_empty()).await;
}

#[tokio::test]
async fn client_disconnect_kills_a_real_tesseract_child() {
    let Some(binary) = crate::ocr::testutil::find_tesseract() else {
        eprintln!("DILEWATI client_disconnect_kills_a_real_tesseract_child: tesseract tidak ada");
        return;
    };
    let tmp = Scratch::new("real-kill");
    let dir = tmp.path().to_string_lossy().into_owned();
    let binary = binary.to_string_lossy().into_owned();
    let settings = settings(&[
        ("FSA_OCR_ENABLED", "true"),
        ("FSA_OCR_AUTO_ROTATE", "false"),
        ("FSA_OCR_TEMP_DIR", &dir),
        ("FSA_OCR_TESSERACT_BINARY", &binary),
        ("FSA_OCR_DEFAULT_LANGUAGES", "eng"),
        ("FSA_OCR_ALLOWED_LANGUAGES", "eng"),
    ]);
    let pdf = Arc::new(FakePdf::new(vec![]));
    let tesseract = Arc::new(crate::ocr::tesseract::Tesseract::new(settings.ocr.clone()));
    if !tesseract
        .installed_languages()
        .is_ok_and(|l| l.contains("eng"))
    {
        eprintln!("DILEWATI client_disconnect_kills_a_real_tesseract_child: eng tidak terpasang");
        return;
    }
    let ocr = Arc::new(Ocr::with(settings.ocr.clone(), tesseract, pdf));
    let state = AppState::with_ocr(settings, ocr);
    let app = router(state.clone());
    // Derau besar: Tesseract butuh puluhan detik untuk menyerah padanya.
    let request = post(&[file(
        "file",
        "noise.png",
        "image/png",
        crate::ocr::testutil::noise_png(2400, 2400),
    )]);
    let running = tokio::spawn(async move { send(&app, request).await });
    let deadline = Instant::now() + Duration::from_secs(30);
    let children = loop {
        let found = crate::ocr::testutil::processes_mentioning(tmp.path());
        if !found.is_empty() {
            break found;
        }
        assert!(
            !running.is_finished(),
            "permintaan selesai sebelum Tesseract terlihat"
        );
        assert!(Instant::now() < deadline, "Tesseract tidak pernah terlihat");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    running.abort();
    let _ = running.await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while children.iter().any(|p| !gone(*p)) {
        assert!(
            Instant::now() < deadline,
            "Tesseract yatim tertinggal: {children:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    wait_until("tidak ada proses yang menyebut direktori kerja", || {
        crate::ocr::testutil::processes_mentioning(tmp.path()).is_empty()
    })
    .await;
    wait_until("direktori kerja dihapus", || tmp.entries().is_empty()).await;
    assert_slot_released(&state).await;
}

// --- /ocr/ready -------------------------------------------------------------------------------

#[tokio::test]
async fn ready_is_open_and_503_when_tesseract_missing() {
    let validator = schema("OcrReadiness");
    // Tesseract sungguhan yang tidak ada; PDF terbaca.
    let tmp = Scratch::new("ready");
    let dir = tmp.path().to_string_lossy().into_owned();
    let settings = settings(&[
        ("FSA_OCR_ENABLED", "true"),
        ("FSA_OCR_TEMP_DIR", &dir),
        ("FSA_OCR_TESSERACT_BINARY", "/definitely/not/tesseract"),
    ]);
    let tesseract = Arc::new(crate::ocr::tesseract::Tesseract::new(settings.ocr.clone()));
    let ocr = Arc::new(Ocr::with(
        settings.ocr.clone(),
        tesseract,
        Arc::new(FakePdf::new(vec![])),
    ));
    let app = router(AppState::with_ocr(settings, ocr));
    // Tanpa kunci.
    let (status, body) = get(&app, READY).await;
    assert_eq!(status, 503);
    assert_eq!(
        body,
        json!({"status": "not_ready", "engine": "tesseract", "engine_version": "unknown",
               "reason": "engine_not_installed"})
    );
    assert!(errors(&validator, &body).is_empty(), "{body}");

    // Siap: 200 tanpa alasan.
    let t = setup(&[]);
    let (status, body) = get(&t.app, READY).await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({"status": "ready", "engine": "tesseract", "engine_version": FAKE_VERSION,
               "reason": null})
    );
    assert!(errors(&validator, &body).is_empty(), "{body}");

    // OCR mati: alasannya `disabled`, mesin tidak ditanya.
    let t = setup(&[("FSA_OCR_ENABLED", "false")]);
    let (status, body) = get(&t.app, READY).await;
    assert_eq!(status, 503);
    assert_eq!(
        body,
        json!({"status": "not_ready", "engine": "tesseract", "engine_version": null,
               "reason": "disabled"})
    );
    assert!(errors(&validator, &body).is_empty(), "{body}");
    assert_eq!(FakeEngine::count(&t.engine.asked_ready), 0);
}

#[tokio::test]
async fn ready_reports_a_missing_pdf_reader_and_a_degraded_engine() {
    let t = setup(&[]);
    *t.pdf.problem.lock().unwrap() = Some(crate::ocr::pdf::REASON_LIB_MISSING);
    let (status, body) = get(&t.app, READY).await;
    assert_eq!(
        (status, &body["reason"]),
        (503, &json!("pdf_library_not_installed"))
    );
    // Siap tetapi tidak sesuai konfigurasi: tetap 200, alasannya disebut.
    let t = setup(&[]);
    *t.engine.readiness.lock().unwrap() = crate::ocr::tesseract::Readiness {
        ready: true,
        reason: Some("orientation_data_missing".into()),
    };
    let (status, body) = get(&t.app, READY).await;
    assert_eq!((status, &body["status"]), (200, &json!("ready")));
    assert_eq!(body["reason"], "orientation_data_missing");
}

#[tokio::test]
async fn readiness_is_remembered_briefly() {
    let t = setup(&[]);
    for _ in 0..5 {
        assert_eq!(get(&t.app, READY).await.0, 200);
    }
    assert_eq!(FakeEngine::count(&t.engine.asked_ready), 1);
}

#[tokio::test]
async fn wrong_methods_are_405() {
    let t = setup(&[]);
    let (status, _) = get(&t.app, URL).await;
    assert_eq!(status, 405);
    let request = Request::post(READY).body(Body::empty()).unwrap();
    assert_eq!(call(&t.app, request).await.0, 405);
}

/// Swagger mengirim kolom yang dibiarkan kosong sebagai teks kosong: sama dengan tidak dikirim.
#[tokio::test]
async fn empty_form_values_mean_not_sent() {
    let pages = (1..=3).map(scanned).collect();
    let t = setup_with(&[], FakeEngine::new(), pages);
    let parts = [
        file("file", "d.pdf", "application/pdf", PDF.to_vec()),
        text("languages", ""),
        text("detail", ""),
        text("mode", ""),
        text("page_from", ""),
        text("page_to", ""),
    ];
    let (status, _, body) = call(&t.app, post(&parts)).await;
    assert_eq!(status, 200, "{body}");
    let meta = &body["meta"];
    assert_eq!(
        (&meta["page_from"], &meta["page_to"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(
        (&meta["detail"], &meta["mode"]),
        (&json!("line"), &json!("auto"))
    );
}
