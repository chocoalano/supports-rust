//! Penerimaan sebelum badan dibaca: key, rate limit, anggaran, gerbang, ukuran, dan pembatalan.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::Request;
use futures_util::stream;

use super::*;

/// Badan yang gagal diuji bila dibaca: menandai pembacaan pertamanya.
fn watched_body() -> (Body, Arc<AtomicBool>) {
    let read = Arc::new(AtomicBool::new(false));
    let flag = read.clone();
    let chunks = stream::poll_fn(move |_| {
        flag.store(true, Ordering::SeqCst);
        Poll::Ready(Some(Ok::<_, std::io::Error>(Bytes::from_static(b"x"))))
    });
    (Body::from_stream(chunks), read)
}

fn watched_request(headers: &[(&str, &str)], length: usize) -> (Request<Body>, Arc<AtomicBool>) {
    let (body, read) = watched_body();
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
    (request.body(body).unwrap(), read)
}

#[tokio::test]
async fn missing_api_key_is_401() {
    let t = setup(&[]);
    // Badan tidak boleh dibaca sebelum kunci diperiksa.
    let (request, read) = watched_request(&[], 0);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!((status, error_of(&body).0), (401, "unauthorized"));
    assert_eq!(headers["cache-control"], "no-store");
    assert!(
        !read.load(Ordering::SeqCst),
        "badan dibaca sebelum autentikasi"
    );
    let (request, read) = watched_request(&[("x-api-key", "salah")], 0);
    let (status, _, _) = call(&t.app, request).await;
    assert_eq!(status, 401);
    assert!(!read.load(Ordering::SeqCst));
}

#[tokio::test]
async fn the_rate_limit_answers_before_the_body_is_read() {
    let t = setup(&[("FSA_RATE_LIMIT_PER_MINUTE", "1")]);
    let (status, _, _) = call(&t.app, post(multipart(&valid()))).await;
    assert_eq!(status, 200);
    let (request, read) = watched_request(&[("x-api-key", "k1")], 0);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!((status, error_of(&body).0), (429, "rate_limited"));
    assert!(headers.contains_key("retry-after"));
    assert!(!read.load(Ordering::SeqCst));
}

#[tokio::test]
async fn queue_full_is_503_busy_with_retry_after() {
    let t = setup(&[
        ("FSA_MAX_CONCURRENT_INFERENCES", "1"),
        ("FSA_FACE_MAX_QUEUED", "0"),
        ("FSA_INFERENCE_QUEUE_TIMEOUT_SECONDS", "7"),
    ]);
    let held = t.state.face_gate.acquire().await.unwrap();
    let (request, read) = watched_request(&[("x-api-key", "k1")], 1000);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!(status, 503);
    assert_eq!(error_of(&body).0, "busy");
    assert_eq!(headers["retry-after"], "7");
    assert_eq!(body["error"]["details"]["retry_after_seconds"], 7);
    assert!(!read.load(Ordering::SeqCst), "ditolak sebelum badan dibaca");
    // Slot lepas: permintaan yang sama kini dilayani.
    drop(held);
    let (status, _, _) = call(&t.app, post(multipart(&valid()))).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_busy_gate_found_after_the_upload_is_also_503() {
    // Satu slot dan antrean muat satu: tidak penuh saat tiba, tetapi menunggu terlalu lama.
    let t = setup(&[
        ("FSA_MAX_CONCURRENT_INFERENCES", "1"),
        ("FSA_FACE_MAX_QUEUED", "1"),
        ("FSA_INFERENCE_QUEUE_TIMEOUT_SECONDS", "0.05"),
    ]);
    let _held = t.state.face_gate.acquire().await.unwrap();
    let (status, headers, body) = call(&t.app, post(multipart(&valid()))).await;
    assert_eq!((status, error_of(&body).0), (503, "busy"));
    assert_eq!(headers["retry-after"], "1");
    assert_eq!(FakeFace::count(&t.fake.decodes), 0);
}

#[tokio::test]
async fn the_memory_budget_refuses_before_the_body_is_read() {
    let t = setup(&[("FSA_FACE_MAX_BUFFERED_BYTES", "5000")]);
    let _other = t.state.face_budget.take(4000).unwrap();
    let (request, read) = watched_request(&[("x-api-key", "k1")], 2000);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!((status, error_of(&body).0), (503, "busy"));
    assert!(headers.contains_key("retry-after"));
    assert!(!read.load(Ordering::SeqCst));
}

#[tokio::test]
async fn body_over_2mib_but_under_limit_is_accepted() {
    // Lima rujukan dan tangkapan ~700 KB: badan ~4.2 MB, di atas batas bawaan axum 2 MiB.
    let mut fake = FakeFace::new();
    let mut parts = Vec::new();
    for (i, cosine) in COSINES.iter().enumerate() {
        let mut payload = png(640, 480, i as u8 + 1);
        payload.resize(700_000, 7);
        fake = fake.with(payload.clone(), vec![face_of(emb(*cosine))]);
        parts.push(file("images", &format!("r{i}.png"), "image/png", payload));
    }
    let mut payload = capture_payload();
    payload.resize(700_000, 7);
    fake = fake.with(payload.clone(), vec![face_of(vec![1.0, 0.0])]);
    parts.push(file("image", "c.png", "image/png", payload));
    let body = multipart(&parts);
    assert!(body.len() > 2 * 1024 * 1024, "{}", body.len());
    let t = setup_with(&[], fake);
    let (status, _, json) = call(&t.app, post(body)).await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["decision"], "match");
}

#[tokio::test]
async fn body_over_limit_is_413() {
    // Batas = (5 + 1) * 100000 + 1 MiB = 1648576 byte.
    let t = setup(&[("FSA_MAX_IMAGE_BYTES", "100000")]);
    // Panjang yang dinyatakan sudah melebihi batas: ditolak tanpa membaca apa pun.
    let (request, read) = watched_request(&[("x-api-key", "k1")], 1_648_577);
    let (status, headers, body) = call(&t.app, request).await;
    assert_eq!(status, 413);
    assert_eq!(error_of(&body).0, "payload_too_large");
    assert_eq!(headers["cache-control"], "no-store");
    assert!(!read.load(Ordering::SeqCst));
    // Tanpa Content-Length (chunked) yang membengkak: dihentikan saat dibaca, tetap 413.
    let mut head = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"images\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    head.extend(std::iter::repeat_n(b'x', 8192));
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> = std::iter::once(Ok(head))
        .chain((0..300).map(|_| Ok(vec![b'x'; 8192])))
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
    // Di bawah batas tetap lewat, tanpa atau dengan Content-Length.
    let (status, _, _) = call(&t.app, post(multipart(&valid()))).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn client_disconnect_sets_cancel() {
    let fake = fake();
    let latch = fake.hold_detect();
    let t = setup_with(
        &[
            ("FSA_MAX_CONCURRENT_INFERENCES", "1"),
            ("FSA_FACE_MAX_QUEUED", "0"),
        ],
        fake,
    );
    let request = post(multipart(&valid()));
    let app = t.app.clone();
    let call = tokio::spawn(async move { send(&app, request).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !latch.entered() {
        assert!(
            std::time::Instant::now() < deadline,
            "mesin tidak pernah dipakai"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Mesin sedang bekerja pada rujukan pertama dan memegang satu-satunya slot.
    assert!(t.state.face_gate.full());
    // Klien pergi: future penangan dijatuhkan.
    call.abort();
    let _ = call.await;
    latch.release();
    // Pekerjaan berhenti di antara tahap dan slot kembali; rujukan kedua tidak diproses.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let _slot = loop {
        match t.state.face_gate.acquire().await {
            Ok(slot) => break slot,
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "slot tidak pernah dilepas"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    };
    assert_eq!(FakeFace::count(&t.fake.detects), 1);
}

#[tokio::test]
async fn a_finished_request_does_not_leave_cancel_set_for_the_next() {
    let t = setup(&[("FSA_MAX_CONCURRENT_INFERENCES", "1")]);
    for _ in 0..2 {
        let (status, _, _) = call(&t.app, post(multipart(&valid()))).await;
        assert_eq!(status, 200);
    }
    assert_eq!(FakeFace::count(&t.fake.detects), 12);
}
