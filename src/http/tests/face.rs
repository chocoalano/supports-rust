//! `POST /face/verify-image` lewat router sungguhan dengan mesin wajah tiruan.

use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{AppState, router};
use crate::config::Settings;
use crate::face::engine::FaceEngine;
use crate::face::testutil::{FAKE_JPEG, FAKE_NAME, FakeFace, emb, face_of, png};
use crate::http::docs;

fn settings(env: &[(&str, &str)]) -> Settings {
    let mut map: HashMap<String, String> =
        HashMap::from([("FSA_API_KEYS".into(), "uji:k1".into())]);
    for (k, v) in env {
        map.insert(k.to_string(), v.to_string());
    }
    Settings::load(&|k| map.get(k).cloned(), Path::new("/")).unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (u16, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

async fn get_json(app: &Router, path: &str) -> (u16, Value) {
    let request = Request::get(path).body(Body::empty()).unwrap();
    let (status, _, bytes) = send(app, request).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const BOUNDARY: &str = "XBOUNDARYX";
const URL: &str = "/api/v1/face/verify-image";
const COSINES: [f32; 5] = [1.0, 0.9, 0.8, 0.2, 0.1];
const CAPTURE_TAG: u8 = 100;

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

fn post(body: Vec<u8>) -> Request<Body> {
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

/// Foto rujukan ke-i: PNG berkepala sah yang dikenali mesin tiruan lewat isinya.
fn reference_payload(i: usize) -> Vec<u8> {
    png(640, 480, i as u8 + 1)
}

fn capture_payload() -> Vec<u8> {
    png(640, 480, CAPTURE_TAG)
}

fn fake() -> FakeFace {
    let mut fake = FakeFace::new();
    for (i, c) in COSINES.iter().enumerate() {
        fake = fake.with(reference_payload(i), vec![face_of(emb(*c))]);
    }
    fake.with(capture_payload(), vec![face_of(vec![1.0, 0.0])])
}

fn references(n: usize) -> Vec<Part> {
    (0..n)
        .map(|i| {
            file(
                "images",
                &format!("r{i}.png"),
                "image/png",
                reference_payload(i),
            )
        })
        .collect()
}

fn capture() -> Part {
    file("image", "capture.png", "image/png", capture_payload())
}

fn valid() -> Vec<Part> {
    let mut parts = references(5);
    parts.push(capture());
    parts
}

struct Setup {
    app: Router,
    state: Arc<AppState>,
    fake: Arc<FakeFace>,
}

fn setup_with(env: &[(&str, &str)], fake: FakeFace) -> Setup {
    let fake = Arc::new(fake);
    let state = AppState::with_face(settings(env), fake.clone());
    Setup {
        app: router(state.clone()),
        state,
        fake,
    }
}

fn setup(env: &[(&str, &str)]) -> Setup {
    setup_with(env, fake())
}

async fn call(app: &Router, request: Request<Body>) -> (u16, HeaderMap, Value) {
    let (status, headers, bytes) = send(app, request).await;
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn error_of(body: &Value) -> (&str, &str) {
    (
        body["error"]["code"].as_str().unwrap_or_default(),
        body["error"]["message"].as_str().unwrap_or_default(),
    )
}

mod admission;

#[tokio::test]
async fn a_valid_request_is_judged_and_never_cached() {
    let t = setup(&[]);
    let (status, headers, body) = call(&t.app, post(multipart(&valid()))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(body["decision"], "match");
    assert_eq!(
        (body["passed"].clone(), body["match"].clone()),
        (true.into(), true.into())
    );
    assert_eq!(body["score"], 0.9);
    assert_eq!(body["score_percent"], 90.0);
    assert_eq!(body["model"], FAKE_NAME);
    assert_eq!(body["capture"]["matched_references"], 3);
    assert_eq!(body["capture"]["image_base64"], Value::Null);
    assert_eq!(body["thresholds"]["match_threshold"], 0.35);
    assert_eq!(body["reference"]["images"][0]["filename"], "r0.png");
    assert_eq!(body["warnings"], json!([]));
    // Pemakaian pertama memuat mesin.
    assert!(t.fake.loaded());
}

#[tokio::test]
async fn form_fields_flow_into_the_verdict() {
    let t = setup(&[]);
    let mut parts = valid();
    parts.push(text("match_threshold", "0.1"));
    parts.push(text("include_capture", "true"));
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 200, "{body}");
    // Di bawah lantai 0.285: dinilai di lantai dan jawabannya melaporkan itu.
    assert_eq!(body["thresholds"]["match_threshold"], 0.285);
    assert_eq!(body["thresholds"]["reference_match_threshold"], 0.285);
    assert_eq!(body["capture"]["image_base64"], FAKE_JPEG);
}

#[tokio::test]
async fn wrong_reference_count_is_422_invalid_upload() {
    let t = setup(&[]);
    let mut parts = references(4);
    parts.push(capture());
    let (status, headers, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 422);
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(
        error_of(&body),
        (
            "invalid_upload",
            "Expected exactly 5 reference images, got 4."
        )
    );
    let details = &body["error"]["details"];
    assert_eq!(
        (
            details["received"].clone(),
            details["min"].clone(),
            details["max"].clone()
        ),
        (4.into(), 5.into(), 5.into())
    );
    // Dengan rentang, kalimatnya "between".
    let t = setup(&[("FSA_MIN_REFERENCE_IMAGES", "2")]);
    let mut parts = references(1);
    parts.push(capture());
    let (_, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(
        error_of(&body).1,
        "Expected between 2 and 5 reference images, got 1."
    );
    assert_eq!(FakeFace::count(&t.fake.decodes), 0);
}

#[tokio::test]
async fn unsupported_type_is_415() {
    let t = setup(&[]);
    let mut parts = valid();
    parts[0] = file("images", "r0.txt", "text/plain", reference_payload(0));
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 415);
    assert_eq!(
        error_of(&body),
        (
            "unsupported_media_type",
            "Reference image #1 has unsupported content type 'text/plain'."
        )
    );
    assert_eq!(body["error"]["details"]["filename"], "r0.txt");
    assert_eq!(
        body["error"]["details"]["allowed"],
        json!(["image/jpeg", "image/png", "image/webp", "image/bmp"])
    );
    // Berkas tanpa nama dilaporkan dengan `filename: null`.
    let mut parts = valid();
    let last = parts.len() - 1;
    parts[last] = Part {
        filename: None,
        ..file("image", "", "application/pdf", capture_payload())
    };
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 415);
    assert_eq!(
        error_of(&body).1,
        "Capture has unsupported content type 'application/pdf'."
    );
    assert_eq!(body["error"]["details"]["filename"], Value::Null);
}

#[tokio::test]
async fn content_types_are_compared_without_case_and_parameters() {
    let t = setup(&[]);
    let mut parts = valid();
    parts[0] = file(
        "images",
        "r0.png",
        "Image/PNG; charset=binary",
        reference_payload(0),
    );
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 200, "{body}");
    // Bagian tanpa Content-Type diteruskan: yang menentukan adalah isinya.
    let mut parts = valid();
    parts[1].content_type = None;
    let (status, _, _) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn empty_upload_is_422() {
    let t = setup(&[]);
    let mut parts = valid();
    parts[1] = file("images", "kosong.png", "image/png", Vec::new());
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 422);
    assert_eq!(
        error_of(&body),
        ("invalid_upload", "Reference image #2 is empty.")
    );
    assert_eq!(body["error"]["details"]["filename"], "kosong.png");
    let mut parts = valid();
    let last = parts.len() - 1;
    parts[last].data.clear();
    let (_, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(error_of(&body), ("invalid_upload", "Capture is empty."));
}

#[tokio::test]
async fn an_oversized_upload_is_413_with_its_limit() {
    let t = setup(&[("FSA_MAX_IMAGE_BYTES", "1000")]);
    let mut big = png(640, 480, CAPTURE_TAG);
    big.resize(1001, 0);
    let mut parts = references(5);
    parts.push(file("image", "besar.png", "image/png", big));
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 413);
    assert_eq!(
        error_of(&body),
        (
            "payload_too_large",
            "Capture exceeds the maximum size of 1000 bytes."
        )
    );
    assert_eq!(body["error"]["details"]["max_bytes"], 1000);
    assert_eq!(body["error"]["details"]["filename"], "besar.png");
    assert_eq!(FakeFace::count(&t.fake.decodes), 0);
}

#[tokio::test]
async fn files_are_refused_in_the_order_of_the_baseline() {
    let t = setup(&[]);
    // Jumlah rujukan lebih dulu daripada jenis berkas.
    let mut parts = references(4);
    parts[0].content_type = Some("text/plain".into());
    parts.push(capture());
    let (_, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(error_of(&body).0, "invalid_upload");
    // Rujukan dahulu, lalu tangkapan; kosong ditolak setelah jenis dalam satu berkas.
    let mut parts = valid();
    parts[2] = file("images", "a.png", "text/plain", Vec::new());
    let last = parts.len() - 1;
    parts[last] = file("image", "c.png", "text/plain", Vec::new());
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 415);
    assert!(
        error_of(&body)
            .1
            .starts_with("Reference image #3 has unsupported")
    );
    // Bentuk formulir mendahului jumlah rujukan.
    let (status, _, body) = call(&t.app, post(multipart(&references(4)))).await;
    assert_eq!(status, 422);
    assert_eq!(body["detail"][0]["loc"], json!(["body", "image"]));
}

#[tokio::test]
async fn gif_is_415_not_an_accepted_type() {
    let t = setup(&[]);
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&[10, 0, 10, 0, 0, 0, 0]);
    let mut parts = valid();
    // Mengaku JPEG: lolos pemeriksaan jenis yang diklaim, tetapi isinya GIF.
    parts[3] = file("images", "r3.jpg", "image/jpeg", gif);
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 415);
    assert_eq!(
        error_of(&body),
        (
            "unsupported_media_type",
            "Reference image #4 is an image/gif file, which is not an accepted image type."
        )
    );
    assert_eq!(body["error"]["details"]["content_type"], "image/gif");
}

#[tokio::test]
async fn a_missing_field_is_a_fastapi_style_422_detail() {
    let t = setup(&[]);
    let (status, _, body) = call(&t.app, post(multipart(&references(5)))).await;
    assert_eq!(status, 422);
    assert_eq!(
        body,
        json!({"detail": [{"type": "missing", "loc": ["body", "image"], "msg": "Field required", "input": null}]})
    );
    // Foto di nama field yang salah tidak dihitung.
    let parts = vec![file("photo", "p.png", "image/png", capture_payload())];
    let (_, _, body) = call(&t.app, post(multipart(&parts))).await;
    let locs: Vec<_> = body["detail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["loc"][1].clone())
        .collect();
    assert_eq!(locs, [json!("images"), json!("image")]);
}

#[tokio::test]
async fn bad_form_values_are_reported_together_with_missing_fields() {
    let t = setup(&[]);
    let mut parts = valid();
    parts.push(text("match_threshold", "2"));
    parts.push(text("include_capture", "mungkin"));
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 422);
    let detail = body["detail"].as_array().unwrap();
    assert_eq!(detail.len(), 2);
    assert_eq!(detail[0]["type"], "less_than_equal");
    assert_eq!(detail[0]["loc"], json!(["body", "match_threshold"]));
    assert_eq!(detail[1]["type"], "bool_parsing");
    assert_eq!(FakeFace::count(&t.fake.decodes), 0);
}

#[tokio::test]
async fn non_multipart_request_is_422_detail() {
    let t = setup(&[]);
    for content_type in [Some("application/json"), None] {
        let mut request = Request::post(URL).header("x-api-key", "k1");
        if let Some(c) = content_type {
            request = request.header("content-type", c);
        }
        let (status, _, body) = call(&t.app, request.body(Body::from("{}")).unwrap()).await;
        assert_eq!(status, 422, "{content_type:?}");
        let locs: Vec<_> = body["detail"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["loc"].clone())
            .collect();
        assert_eq!(locs, [json!(["body", "images"]), json!(["body", "image"])]);
    }
}

#[tokio::test]
async fn the_last_capture_wins_and_images_keep_their_order() {
    let t = setup(&[]);
    let mut parts = valid();
    // Tangkapan pertama tak terbaca; yang terakhir yang dipakai, seperti FastAPI.
    parts.insert(0, file("image", "lama.png", "image/png", png(10, 10, 99)));
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 200, "{body}");
}

#[tokio::test]
async fn license_missing_is_503_engine_unavailable_with_reason() {
    // Mesin sungguhan tanpa ACK lisensi: tak perlu model, penolakan datang dari `problems()`.
    let state = AppState::new(settings(&[]));
    let app = router(state.clone());
    let mut real = Cursor::new(Vec::new());
    image::RgbImage::new(64, 64)
        .write_to(&mut real, image::ImageFormat::Png)
        .unwrap();
    let real = real.into_inner();
    let mut parts: Vec<Part> = (0..5)
        .map(|i| file("images", &format!("r{i}.png"), "image/png", real.clone()))
        .collect();
    parts.push(file("image", "c.png", "image/png", real));
    let (status, headers, body) = call(&app, post(multipart(&parts))).await;
    assert_eq!(status, 503);
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(error_of(&body).0, "engine_unavailable");
    assert_eq!(body["error"]["details"]["reason"], "license_ack_missing");
    // Penolakan tidak menahan slot.
    assert!(!state.face_gate.full());
}

#[tokio::test]
async fn an_engine_failure_never_leaks_its_own_words() {
    let t = setup(&[]);
    t.fake.explode.store(true, Ordering::SeqCst);
    let (status, _, bytes) = send(&t.app, post(multipart(&valid()))).await;
    assert_eq!(status, 500);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("internal_error"), "{text}");
    assert!(!text.contains("rahasia-dalam"), "{text}");
    // Slotnya kembali walau pekerjaannya panik.
    let _slot = tokio::time::timeout(Duration::from_secs(2), t.state.face_gate.acquire())
        .await
        .expect("slot dilepas")
        .unwrap();
}

/// Mengubah `nullable` (OpenAPI 3.0) menjadi bentuk JSON Schema yang dipahami `jsonschema`.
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

#[tokio::test]
async fn response_matches_schema() {
    let mut spec = docs::spec("/api/v1");
    // O API 3.0 menulis null dengan `nullable`; JSON Schema memakai tipe `null`.
    json_schema(&mut spec);
    let schema = json!({
        "$ref": "#/components/schemas/ImageVerificationResponse",
        "components": spec["components"],
    });
    let validator = jsonschema::validator_for(&schema).unwrap();
    let t = setup(&[]);
    let mut with_capture = valid();
    with_capture.push(text("include_capture", "1"));
    for parts in [valid(), with_capture] {
        let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
        assert_eq!(status, 200);
        let errors: Vec<String> = validator
            .iter_errors(&body)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{errors:?}\n{body}");
    }
    // Termasuk yang berwarna: dua wajah di tangkapan dan satu rujukan terlewati.
    let (mut fake, _) = (fake(), ());
    fake = fake.with(png(640, 480, 55), vec![]);
    let t = setup_with(&[("FSA_MIN_REFERENCE_IMAGES", "4")], fake);
    let mut parts = references(4);
    parts.push(file(
        "images",
        "kosong-wajah.png",
        "image/png",
        png(640, 480, 55),
    ));
    parts.push(capture());
    let (status, _, body) = call(&t.app, post(multipart(&parts))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["reference"]["images"][4]["skip_reason"],
        "no_face_detected"
    );
    assert!(body["reference"]["images"][4]["bbox"].is_null());
    let errors: Vec<String> = validator
        .iter_errors(&body)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // Pemeriksa yang benar menolak jawaban yang salah.
    assert!(!validator.is_valid(&json!({"passed": true})));
}

#[tokio::test]
async fn every_optional_value_is_null_not_absent() {
    let mut fake = fake();
    fake = fake.with(png(640, 480, 55), vec![]);
    let t = setup_with(&[("FSA_MIN_REFERENCE_IMAGES", "4")], fake);
    let mut parts = references(4);
    parts.push(file("images", "x.png", "image/png", png(640, 480, 55)));
    parts.push(capture());
    let (_, _, body) = call(&t.app, post(multipart(&parts))).await;
    let skipped = &body["reference"]["images"][4];
    let mut keys: Vec<_> = skipped.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "bbox",
            "best_video_similarity",
            "capture_similarity",
            "detection_score",
            "face_detected",
            "filename",
            "index",
            "mean_video_similarity",
            "similarity_to_group",
            "skip_reason"
        ]
    );
    assert!(skipped["best_video_similarity"].is_null());
}

#[tokio::test]
async fn swagger_documents_verify_image_and_the_live_router_serves_it() {
    let app = router(AppState::new(settings(&[])));
    let (status, spec) = get_json(&app, "/openapi.json").await;
    assert_eq!(status, 200);
    assert!(spec["paths"]["/api/v1/face/verify-image"]["post"].is_object());
    assert!(spec["components"]["schemas"]["ImageVerificationResponse"].is_object());
    // Rute hidup: tanpa key dijawab 401 (bukan 404) dan tidak pernah disimpan cache.
    let request = Request::post(URL).body(Body::empty()).unwrap();
    let (status, headers, _) = send(&app, request).await;
    assert_eq!(status, 401);
    assert_eq!(headers["cache-control"], "no-store");
    let _ = set(&[]);
}

#[tokio::test]
async fn a_switched_off_face_engine_answers_503_disabled() {
    let t = setup(&[("FSA_FACE_ENABLED", "false")]);
    let (status, headers, body) = call(&t.app, post(multipart(&valid()))).await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(error_of(&body).0, "engine_unavailable");
    assert_eq!(body["error"]["details"]["reason"], "disabled");
    assert_eq!(FakeFace::count(&t.fake.decodes), 0);
}
