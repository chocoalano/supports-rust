//! `POST /face/verify-image` dengan model asli lewat router. Butuh `FSA_TEST_MODEL_DIR` (berkas
//! YuNet dan SFace terkunci), `FSA_ORT_LIBRARY` (ONNX Runtime 1.23.x), dan foto LFW dari
//! `LFW_DIR` atau `~/.cache/esas-fsa-testdata/lfw`. Tanpa salah satunya uji melapor DILEWATI
//! dan lulus.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::Request;
use esas_supports_rust::config::Settings;
use esas_supports_rust::face::models::LICENSE_ACK;
use esas_supports_rust::http::{AppState, router};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

const BOUNDARY: &str = "XBOUNDARYX";

fn lfw() -> Option<PathBuf> {
    let dir = std::env::var_os("LFW_DIR").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/esas-fsa-testdata/lfw"))
    })?;
    dir.is_dir().then_some(dir)
}

fn photos(lfw: &Path, person: &str, n: usize) -> Vec<Vec<u8>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(lfw.join(person))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jpg"))
        .collect();
    files.sort();
    files.truncate(n);
    assert_eq!(files.len(), n, "{person} butuh {n} foto");
    files.iter().map(|f| std::fs::read(f).unwrap()).collect()
}

fn app() -> Option<axum::Router> {
    let dir = std::env::var("FSA_TEST_MODEL_DIR").ok()?;
    let library = std::env::var("FSA_ORT_LIBRARY").ok()?;
    let env: HashMap<String, String> = [
        ("FSA_API_KEYS", "uji:k1"),
        ("FSA_FACE_MODEL_DIR", dir.as_str()),
        ("FSA_FACE_MODEL_LICENSE_ACK", LICENSE_ACK),
        ("FSA_ORT_LIBRARY", library.as_str()),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let settings = Settings::load(&|k| env.get(k).cloned(), Path::new("/")).unwrap();
    Some(router(AppState::new(settings)))
}

fn body(references: &[Vec<u8>], capture: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut part = |name: &str, filename: &str, data: &[u8]| {
        out.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: image/jpeg\r\n\r\n"
            )
            .as_bytes(),
        );
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    };
    for (i, photo) in references.iter().enumerate() {
        part("images", &format!("ref{i}.jpg"), photo);
    }
    part("image", "capture.jpg", capture);
    out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    out
}

async fn verify(app: &axum::Router, references: &[Vec<u8>], capture: &[u8]) -> (u16, Value) {
    let payload = body(references, capture);
    let request = Request::post("/api/v1/face/verify-image")
        .header("x-api-key", "k1")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header("content-length", payload.len())
        .body(Body::from(payload))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn same_person_matches_and_an_impostor_does_not() {
    let (Some(app), Some(lfw)) = (app(), lfw()) else {
        eprintln!("DILEWATI: FSA_TEST_MODEL_DIR, FSA_ORT_LIBRARY, dan foto LFW harus ada");
        return;
    };
    let mut bush = photos(&lfw, "George_W_Bush", 6);
    let probe = bush.pop().unwrap();
    let impostor = photos(&lfw, "Colin_Powell", 1).remove(0);

    let (status, same) = verify(&app, &bush, &probe).await;
    assert_eq!(status, 200, "{same}");
    eprintln!(
        "orang yang sama: decision={} score={} matched_references={} cohesion={}",
        same["decision"],
        same["score"],
        same["capture"]["matched_references"],
        same["reference"]["cohesion"]
    );
    assert_eq!(same["decision"], "match", "{same}");
    assert_eq!(same["passed"], true);
    assert_eq!(same["reference"]["accepted"], 5);
    assert!(same["capture"]["matched_references"].as_u64().unwrap() >= 3);

    let (status, other) = verify(&app, &bush, &impostor).await;
    assert_eq!(status, 200, "{other}");
    eprintln!(
        "orang lain: decision={} score={}",
        other["decision"], other["score"]
    );
    assert_eq!(other["decision"], "no_match", "{other}");
    assert_eq!(other["passed"], false);
    assert!(other["score"].as_f64().unwrap() < same["score"].as_f64().unwrap());
}
