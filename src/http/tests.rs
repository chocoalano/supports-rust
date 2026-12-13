//! Uji kontrak terhadap router dengan mesin tiruan; inferensi nyata ada di tests/.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{AppState, router};
use crate::config::Settings;
use crate::engine::{Engine, EngineError, Recognition, Segment};
use crate::testutil::{sine, wav16};

mod chat;
mod face;
mod llm;
#[cfg(unix)]
mod ocr;
mod quiz;
mod roleplay;
mod trainer;
mod tts;
mod voice;

#[derive(Default)]
struct Fake {
    answer: Mutex<Recognition>,
    /// Menahan pekerjaan sampai `release` (atau dibatalkan, bila tidak keras kepala).
    block: AtomicBool,
    stubborn: AtomicBool,
    release: AtomicBool,
    started: AtomicUsize,
    cancelled: AtomicUsize,
    languages: Mutex<Vec<Option<String>>>,
}

impl Engine for Fake {
    fn recognize(
        &self,
        _samples: &[f32],
        language: Option<&str>,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Recognition, EngineError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        self.languages
            .lock()
            .unwrap()
            .push(language.map(str::to_string));
        while self.block.load(Ordering::SeqCst) && !self.release.load(Ordering::SeqCst) {
            if cancel.load(Ordering::SeqCst) && !self.stubborn.load(Ordering::SeqCst) {
                self.cancelled.fetch_add(1, Ordering::SeqCst);
                return Err(EngineError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(self.answer.lock().unwrap().clone())
    }
}

fn spoken(language: &str, probability: Option<f64>) -> Recognition {
    Recognition {
        language: Some(language.into()),
        language_probability: probability,
        segments: vec![
            Segment {
                start: 0.0,
                end: 0.4,
                text: "halo".into(),
            },
            Segment {
                start: 0.5,
                end: 0.9,
                text: "dunia".into(),
            },
        ],
    }
}

struct Service {
    app: Router,
    engine: Arc<Fake>,
    state: Arc<AppState>,
    temp: tempfile::TempDir,
}

fn service_without_engine(env: &[(&str, &str)]) -> Service {
    let temp = tempfile::tempdir().unwrap();
    let mut map: HashMap<String, String> = [
        ("FSA_API_KEYS", "uji:k1"),
        ("FSA_STT_DEFAULT_LANGUAGE", "id"),
        ("FSA_STT_ALLOWED_LANGUAGES", "id,en"),
        ("FSA_TEMP_DIR", temp.path().to_str().unwrap()),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for (k, v) in env {
        map.insert(k.to_string(), v.to_string());
    }
    let settings = Settings::load(&|k| map.get(k).cloned(), Path::new("/")).unwrap();
    let state = AppState::new(settings);
    let engine = Arc::new(Fake::default());
    *engine.answer.lock().unwrap() = spoken("id", None);
    Service {
        app: router(state.clone()),
        engine,
        state,
        temp,
    }
}

fn service(env: &[(&str, &str)]) -> Service {
    let s = service_without_engine(env);
    s.state.set_ready(s.engine.clone(), "whisper-uji");
    s
}

enum Part<'a> {
    File(&'a str, &'a str, &'a str, &'a [u8]),
    Text(&'a str, &'a str),
}

fn upload(parts: &[Part]) -> Request<Body> {
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(b"--B\r\n");
        match part {
            Part::File(name, filename, content_type, bytes) => {
                body.extend_from_slice(format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
                ).as_bytes());
                body.extend_from_slice(bytes);
            }
            Part::Text(name, value) => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}")
                    .as_bytes(),
            ),
        }
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--B--\r\n");
    Request::post("/api/v1/speech/transcribe")
        .header("X-API-Key", "k1")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=B")
        .header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .unwrap()
}

fn second_of_audio() -> Vec<u8> {
    wav16(1, 16_000, &sine(300.0, 16_000, 1.0))
}

fn audio_request(extra: &[(&str, &str)]) -> Request<Body> {
    let audio = second_of_audio();
    let mut parts = vec![Part::File("audio", "a.wav", "audio/wav", &audio)];
    parts.extend(extra.iter().map(|(k, v)| Part::Text(k, v)));
    upload(&parts)
}

fn get(path: &str, key: Option<&str>) -> Request<Body> {
    let mut request = Request::get(path);
    if let Some(key) = key {
        request = request.header("X-API-Key", key);
    }
    request.body(Body::empty()).unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (u16, axum::http::HeaderMap, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn call(s: &Service, request: Request<Body>) -> (u16, Value) {
    let (status, _, body) = send(&s.app, request).await;
    (status, body)
}

async fn until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..400 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("tidak pernah terjadi: {what}");
}

fn temp_files(s: &Service) -> usize {
    std::fs::read_dir(s.temp.path()).unwrap().count()
}

#[tokio::test]
async fn a_transcript_has_the_baseline_shape() {
    let s = service(&[]);
    let (status, body) = call(&s, audio_request(&[("include_segments", "true")])).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], "halo dunia");
    assert_eq!(body["duration_seconds"], 1.0);
    assert_eq!(body["language"], "id");
    assert_eq!(body["language_probability"], Value::Null);
    assert_eq!(
        body["segments"],
        json!([
            {"start": 0.0, "end": 0.4, "text": "halo"},
            {"start": 0.5, "end": 0.9, "text": "dunia"}
        ])
    );
    assert!(body["processing_ms"].is_u64());
    assert_eq!(body.as_object().unwrap().len(), 6);
    assert_eq!(temp_files(&s), 0);
}

#[tokio::test]
async fn segments_are_empty_unless_asked_for_and_responses_are_not_cached() {
    let s = service(&[]);
    let (status, headers, body) = send(&s.app, audio_request(&[])).await;
    assert_eq!(status, 200);
    assert_eq!(body["segments"], json!([]));
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn the_language_is_the_requested_one_else_the_default_else_detected() {
    let s = service(&[]);
    call(&s, audio_request(&[("language", " EN ")])).await;
    call(&s, audio_request(&[])).await;
    assert_eq!(
        *s.engine.languages.lock().unwrap(),
        vec![Some("en".into()), Some("id".into())]
    );

    let s = service(&[("FSA_STT_DEFAULT_LANGUAGE", "")]);
    *s.engine.answer.lock().unwrap() = spoken("en", Some(0.97));
    let (_, body) = call(&s, audio_request(&[])).await;
    assert_eq!(body["language"], "en");
    assert_eq!(body["language_probability"], 0.97);
    assert_eq!(*s.engine.languages.lock().unwrap(), vec![None]);
}

#[tokio::test]
async fn silence_is_an_empty_transcript() {
    let s = service(&[("FSA_STT_DEFAULT_LANGUAGE", "")]);
    *s.engine.answer.lock().unwrap() = Recognition::default();
    let (status, body) = call(&s, audio_request(&[("include_segments", "1")])).await;
    assert_eq!(status, 200);
    assert_eq!(body["text"], "");
    assert_eq!(body["language"], Value::Null);
    assert_eq!(body["language_probability"], Value::Null);
    assert_eq!(body["segments"], json!([]));
}

#[tokio::test]
async fn language_refusals() {
    let s = service(&[]);
    let (status, body) = call(&s, audio_request(&[("language", "indonesia")])).await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "invalid_request");
    assert_eq!(body["error"]["details"]["field"], "language");

    let (status, body) = call(&s, audio_request(&[("language", "fr")])).await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "language_not_supported");
    assert_eq!(
        body["error"]["details"],
        json!({"language": "fr", "allowed": ["id", "en"]})
    );
    assert_eq!(s.engine.started.load(Ordering::SeqCst), 0);

    // terdeteksi di luar daftar
    let s = service(&[("FSA_STT_DEFAULT_LANGUAGE", "")]);
    *s.engine.answer.lock().unwrap() = spoken("fr", Some(0.9));
    let (status, body) = call(&s, audio_request(&[])).await;
    assert_eq!(status, 422);
    assert_eq!(body["error"]["code"], "language_not_supported");

    let s = service(&[("FSA_STT_ALLOWED_LANGUAGES", "")]);
    let (status, body) = call(&s, audio_request(&[("language", "qqq")])).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (422, Some("language_not_supported"))
    );
}

#[tokio::test]
async fn malformed_forms_answer_like_fastapi() {
    let s = service(&[]);
    let (status, body) = call(&s, upload(&[Part::Text("language", "id")])).await;
    assert_eq!(status, 422);
    assert_eq!(
        body,
        json!({"detail": [{"type": "missing", "loc": ["body", "audio"],
        "msg": "Field required", "input": {"include_segments": false, "language": "id"}}]})
    );

    let (status, body) = call(
        &s,
        audio_request(&[("include_segments", "mungkin"), ("beam", "5")]),
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(body["detail"][0]["type"], "bool_parsing");
    assert_eq!(
        body["detail"][1],
        json!({"type": "extra_forbidden", "loc": ["body", "beam"],
        "msg": "Extra inputs are not permitted", "input": "5"})
    );

    let (status, body) = call(&s, upload(&[Part::Text("audio", "bukan file")])).await;
    assert_eq!(status, 422);
    assert_eq!(body["detail"][0]["type"], "value_error");
    assert_eq!(temp_files(&s), 0);
}

#[tokio::test]
async fn upload_refusals_never_reach_the_engine() {
    let s = service(&[
        ("FSA_STT_MAX_AUDIO_BYTES", "1000"),
        ("FSA_STT_MAX_AUDIO_SECONDS", "1"),
    ]);
    let big = vec![0u8; 1001];
    let cases: [(&[u8], &str, u16, &str); 4] = [
        (b"ID3 mp3", "audio/mpeg", 415, "unsupported_media_type"),
        (&big, "audio/wav", 413, "payload_too_large"),
        (b"", "audio/wav", 422, "invalid_upload"),
        (
            b"ID3 mp3 sebagai octet-stream",
            "application/octet-stream",
            422,
            "invalid_upload",
        ),
    ];
    for (bytes, content_type, status, code) in cases {
        let (got, body) = call(
            &s,
            upload(&[Part::File("audio", "x.bin", content_type, bytes)]),
        )
        .await;
        assert_eq!(
            (got, body["error"]["code"].as_str()),
            (status, Some(code)),
            "{body}"
        );
        if status == 413 {
            assert_eq!(
                body["error"]["details"],
                json!({"filename": "x.bin", "max_bytes": 1000})
            );
        }
    }
    // 2 detik pada 4 kHz 8-bit tidak muat di 1000 byte, jadi pakai batas byte lain.
    let s2 = service(&[("FSA_STT_MAX_AUDIO_SECONDS", "1")]);
    let long = wav16(1, 16_000, &vec![0; 32_000]);
    let (got, body) = call(
        &s2,
        upload(&[Part::File("audio", "l.wav", "audio/wav", &long)]),
    )
    .await;
    assert_eq!(
        (got, body["error"]["code"].as_str()),
        (422, Some("audio_too_long"))
    );
    assert_eq!(
        s.engine.started.load(Ordering::SeqCst) + s2.engine.started.load(Ordering::SeqCst),
        0
    );
    assert_eq!(temp_files(&s) + temp_files(&s2), 0);
}

#[tokio::test]
async fn a_declared_body_over_the_limit_is_refused_before_parsing() {
    let s = service(&[("FSA_STT_MAX_AUDIO_BYTES", "1000")]);
    let huge = vec![0u8; 2 << 20];
    let (status, body) = call(
        &s,
        upload(&[Part::File("audio", "x.wav", "audio/wav", &huge)]),
    )
    .await;
    assert_eq!(status, 413);
    assert_eq!(body["error"]["code"], "payload_too_large");
    assert_eq!(body["error"]["details"]["limit"], "upload");
}

#[tokio::test]
async fn a_key_is_required_and_the_rate_is_limited() {
    let s = service(&[("FSA_RATE_LIMIT_PER_MINUTE", "1")]);
    let mut request = audio_request(&[]);
    request.headers_mut().remove("X-API-Key");
    let (status, body) = call(&s, request).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (401, Some("unauthorized"))
    );
    assert_eq!(call(&s, audio_request(&[])).await.0, 200);
    let (status, headers, body) = send(&s.app, audio_request(&[])).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (429, Some("rate_limited"))
    );
    assert!(headers.contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn readiness_follows_the_engine() {
    let s = service_without_engine(&[]);
    let (status, body) = call(&s, get("/api/v1/speech/ready", None)).await;
    assert_eq!(status, 503);
    assert_eq!(
        body,
        json!({"status": "not_ready",
        "stt": {"enabled": true, "ready": false, "reason": "loading"},
        "tts": {"enabled": true, "ready": false, "reason": "loading"}})
    );
    assert_eq!(call(&s, get("/api/v1/health", None)).await.0, 200);
    let (status, body) = call(&s, audio_request(&[])).await;
    assert_eq!(status, 503);
    assert_eq!(body["error"]["code"], "speech_engine_unavailable");
    assert_eq!(body["error"]["details"]["reason"], "loading");

    s.state.set_failed("model_not_verified");
    let (status, body) = call(&s, get("/api/v1/speech/ready", None)).await;
    assert_eq!(
        (status, body["stt"]["reason"].as_str()),
        (503, Some("model_not_verified"))
    );

    s.state.set_ready(s.engine.clone(), "whisper-uji");
    let (status, body) = call(&s, get("/api/v1/speech/ready", None)).await;
    assert_eq!(status, 200);
    assert_eq!(body["status"], "ready");
    let (_, health) = call(&s, get("/api/v1/health", None)).await;
    assert_eq!(
        health,
        json!({"status": "ok", "version": env!("CARGO_PKG_VERSION"),
        "model": "whisper-uji", "model_loaded": true})
    );
}

#[tokio::test]
async fn disabled_speech_to_text() {
    let s = service(&[("FSA_STT_ENABLED", "false")]);
    let (status, body) = call(&s, audio_request(&[])).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (503, Some("stt_disabled"))
    );
    assert_eq!(call(&s, get("/api/v1/speech/ready", None)).await.0, 503);
}

#[tokio::test]
async fn capabilities_report_the_limits_and_a_switched_off_tts() {
    let s = service(&[("FSA_TTS_ENABLED", "false")]);
    assert_eq!(
        call(&s, get("/api/v1/speech/capabilities", None)).await.0,
        401
    );
    let (status, body) = call(&s, get("/api/v1/speech/capabilities", Some("k1"))).await;
    assert_eq!(status, 200);
    assert_eq!(body["stt"]["supported_containers"], json!(["wav"]));
    assert_eq!(body["stt"]["max_audio_bytes"], 104_857_600);
    assert_eq!(body["stt"]["max_audio_seconds"], 1800.0);
    assert_eq!(body["stt"]["default_language"], "id");
    assert_eq!(body["stt"]["allowed_languages"], json!(["id", "en"]));
    assert_eq!(body["stt"]["model"], "whisper-uji");
    assert_eq!(body["tts"]["enabled"], false);
    for request in [
        get("/api/v1/speech/voices", Some("k1")),
        Request::post("/api/v1/speech/synthesize")
            .header("X-API-Key", "k1")
            .body(Body::from("{}"))
            .unwrap(),
    ] {
        let (status, body) = call(&s, request).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (503, Some("tts_disabled"))
        );
    }
}

#[tokio::test]
async fn unknown_routes_and_methods_answer_like_fastapi() {
    let s = service(&[]);
    assert_eq!(
        call(&s, get("/nope", None)).await,
        (404, json!({"detail": "Not Found"}))
    );
    let (status, headers, body) = send(&s.app, get("/api/v1/speech/transcribe", None)).await;
    assert_eq!(
        (status, body),
        (405, json!({"detail": "Method Not Allowed"}))
    );
    assert!(headers.contains_key(header::ALLOW));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_is_refused_and_the_service_recovers() {
    let s = service(&[("FSA_STT_MAX_CONCURRENT", "1"), ("FSA_STT_MAX_QUEUED", "0")]);
    s.engine.block.store(true, Ordering::SeqCst);
    let first = tokio::spawn(s.app.clone().oneshot(audio_request(&[])));
    until("pekerjaan pertama berjalan", || {
        s.engine.started.load(Ordering::SeqCst) == 1
    })
    .await;
    let (status, headers, body) = send(&s.app, audio_request(&[])).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (503, Some("busy"))
    );
    assert!(headers.contains_key(header::RETRY_AFTER));
    s.engine.release.store(true, Ordering::SeqCst);
    assert_eq!(first.await.unwrap().unwrap().status(), 200);
    assert_eq!(call(&s, audio_request(&[])).await.0, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timed_out_job_keeps_its_slot_until_the_native_work_ends() {
    let s = service(&[
        ("FSA_STT_MAX_CONCURRENT", "1"),
        ("FSA_STT_MAX_QUEUED", "0"),
        ("FSA_STT_PROCESSING_DEADLINE_SECONDS", "0.2"),
    ]);
    s.engine.block.store(true, Ordering::SeqCst);
    s.engine.stubborn.store(true, Ordering::SeqCst);
    let (status, body) = call(&s, audio_request(&[])).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (504, Some("speech_timeout"))
    );
    assert_eq!(
        call(&s, audio_request(&[])).await.1["error"]["code"],
        "busy"
    );
    assert_eq!(temp_files(&s), 1);

    s.engine.release.store(true, Ordering::SeqCst);
    until("file sementara dibersihkan", || temp_files(&s) == 0).await;
    assert_eq!(call(&s, audio_request(&[])).await.0, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_leaves_cancels_its_job() {
    let s = service(&[("FSA_STT_MAX_CONCURRENT", "1"), ("FSA_STT_MAX_QUEUED", "0")]);
    s.engine.block.store(true, Ordering::SeqCst);
    let request = tokio::spawn(s.app.clone().oneshot(audio_request(&[])));
    until("pekerjaan berjalan", || {
        s.engine.started.load(Ordering::SeqCst) == 1
    })
    .await;
    // hyper menjatuhkan future ini saat koneksi ditutup
    request.abort();
    until("pekerjaan dibatalkan", || {
        s.engine.cancelled.load(Ordering::SeqCst) == 1
    })
    .await;
    until("file sementara dibersihkan", || temp_files(&s) == 0).await;
    s.engine.block.store(false, Ordering::SeqCst);
    assert_eq!(call(&s, audio_request(&[])).await.0, 200);
}

async fn text_of(s: &Service, path: &str) -> (u16, String) {
    let response = s.app.clone().oneshot(get(path, None)).await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn swagger_documents_the_api_without_needing_the_internet() {
    let s = service(&[]);
    let (status, spec) = call(&s, get("/openapi.json", None)).await;
    assert_eq!(status, 200);
    assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));
    for path in [
        "health",
        "speech/ready",
        "speech/capabilities",
        "speech/transcribe",
    ] {
        assert!(
            spec["paths"][format!("/api/v1/{path}")].is_object(),
            "{path}"
        );
    }
    assert_eq!(
        spec["components"]["securitySchemes"]["ApiKey"]["name"],
        "X-API-Key"
    );

    let (status, page) = text_of(&s, "/docs/").await;
    assert_eq!(status, 200);
    assert!(page.contains("swagger-ui"));
    let (_, setup) = text_of(&s, "/docs/swagger-initializer.js").await;
    assert!(setup.contains("/openapi.json"), "{setup}");
    // Validator bawaan Swagger UI menghubungi server di internet.
    assert!(setup.contains(r#""validatorUrl": "none""#), "{setup}");
    for asset in ["swagger-ui-bundle.js", "swagger-ui.css"] {
        assert_eq!(
            text_of(&s, &format!("/docs/{asset}")).await.0,
            200,
            "{asset}"
        );
    }
}

/// Swagger UI membuat `<audio src=URL-permintaan>` untuk respons audio. Browser mengambil URL itu
/// lagi dengan GET tanpa API key, jadi endpoint POST ini tidak pernah terdengar. Initializer
/// kita memutar audionya dari data respons itu sendiri.
#[tokio::test]
async fn swagger_plays_audio_from_the_response_instead_of_asking_the_server_again() {
    let s = service(&[]);
    let (status, setup) = text_of(&s, "/docs/swagger-initializer.js").await;
    assert_eq!(status, 200);
    // Tetap memuat konfigurasi yang wajib: spesifikasi lokal dan tanpa validator di internet.
    assert!(setup.contains(r#""url": "/openapi.json""#), "{setup}");
    assert!(setup.contains(r#""validatorUrl": "none""#), "{setup}");
    assert!(setup.contains("SwaggerUIBundle("), "{setup}");
    // Respons `audio/*` (blob) dan balasan JSON berisi `audio.base64` (chat, pelatih, kuis).
    assert!(setup.contains("responseBody"), "{setup}");
    assert!(setup.contains("createObjectURL"), "{setup}");
    assert!(setup.contains("base64"), "{setup}");
}

#[tokio::test]
async fn documented_paths_follow_the_configured_prefix() {
    let s = service(&[("FSA_API_PREFIX", "/v9")]);
    let (_, spec) = call(&s, get("/openapi.json", None)).await;
    let paths: Vec<&String> = spec["paths"].as_object().unwrap().keys().collect();
    assert!(!paths.is_empty());
    assert!(paths.iter().all(|p| p.starts_with("/v9/")), "{paths:?}");
}

fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn documented_shapes_match_real_answers() {
    let s = service(&[]);
    let (_, spec) = call(&s, get("/openapi.json", None)).await;
    let schema = |name: &str| keys(&spec["components"]["schemas"][name]["properties"]);
    let (_, transcript) = call(&s, audio_request(&[("include_segments", "true")])).await;
    assert_eq!(schema("Transcript"), keys(&transcript));
    assert_eq!(schema("Segment"), keys(&transcript["segments"][0]));
    let (_, ready) = call(&s, get("/api/v1/speech/ready", None)).await;
    assert_eq!(schema("Readiness"), keys(&ready));
    let (_, health) = call(&s, get("/api/v1/health", None)).await;
    assert_eq!(schema("Health"), keys(&health));
}

#[tokio::test]
async fn documentation_can_be_turned_off() {
    let s = service(&[("FSA_DOCS_ENABLED", "false")]);
    assert_eq!(text_of(&s, "/docs/").await.0, 404);
    assert_eq!(text_of(&s, "/openapi.json").await.0, 404);
}

/// Dokumentasi Swagger berbahasa Indonesia: teks yang disalin dari kontrak layanan lama harus
/// diterjemahkan. Kata-kata ini tidak muncul dalam kalimat Indonesia.
#[test]
fn swagger_text_is_written_in_indonesian() {
    const ENGLISH: [&str; 12] = [
        "the", "of", "and", "is", "are", "with", "this", "that", "to", "for", "not", "when",
    ];
    fn walk(node: &Value, found: &mut Vec<String>) {
        match node {
            Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
            Value::Object(map) => {
                for (key, value) in map {
                    match value.as_str() {
                        Some(text) if key == "description" || key == "summary" => {
                            // Isi `kode` adalah nama field dan nilai, bukan kalimat.
                            let prose = text.split('`').step_by(2).collect::<Vec<_>>().join(" ");
                            let english = prose
                                .split(|c: char| !c.is_ascii_alphabetic() && c != '-')
                                .any(|w| ENGLISH.contains(&w.to_ascii_lowercase().as_str()));
                            if english {
                                found.push(text.to_string());
                            }
                        }
                        _ => walk(value, found),
                    }
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(&super::docs::spec("/api/v1"), &mut found);
    assert!(found.is_empty(), "belum berbahasa Indonesia: {found:#?}");
}

/// Swagger UI mengisi sendiri kolom formulir yang tidak punya contoh: angka menjadi `1`, teks
/// menjadi `string`, lalu ikut terkirim. `match_threshold=1` membuat semua wajah `no_match`, dan
/// `page_to=1` diam-diam hanya membaca halaman pertama. Kolom opsional harus tampil kosong.
#[test]
fn swagger_does_not_prefill_optional_form_fields() {
    let spec = super::docs::spec("/api/v1");
    let mut prefilled = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        let Some(schema) = item.pointer("/post/requestBody/content/multipart~1form-data/schema")
        else {
            continue;
        };
        let schema = match schema["$ref"].as_str() {
            Some(name) => &spec["components"]["schemas"][name.rsplit('/').next().unwrap()],
            None => schema,
        };
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        for (name, field) in schema["properties"].as_object().unwrap() {
            let chosen_for_the_user = field.get("example").is_some()
                || field.get("default").is_some()
                || field.get("enum").is_some();
            let typed = matches!(
                field["type"].as_str(),
                Some("string" | "number" | "integer")
            ) && field["format"] != "binary";
            if typed && !chosen_for_the_user && !required.contains(&Value::from(name.clone())) {
                prefilled.push(format!("{path} {name}"));
            }
        }
    }
    assert!(prefilled.is_empty(), "akan diisi sendiri: {prefilled:?}");
}
