//! Uji `POST /llm/complete` dan `POST /embeddings`: model untuk aplikasi pemanggil.

use super::chat::{chat, post};
use super::*;

fn complete(body: Value) -> Request<Body> {
    post("llm/complete", body)
}

fn one(content: &str) -> Value {
    json!({ "messages": [{ "role": "user", "content": content }] })
}

#[tokio::test]
async fn the_callers_messages_reach_the_model_and_nothing_is_added() {
    let c = chat(&[]);
    let (status, body) = call(
        &c.s,
        complete(json!({
            "messages": [
                { "role": "system", "content": "Jawab dari FAKTA." },
                { "role": "user", "content": "FAKTA: sisa cuti 7. Berapa sisa cuti saya?" }
            ],
            "temperature": 0.1,
            "max_tokens": 64
        })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "Bisa, 3 hari.");
    assert_eq!(body["model"], "model-uji");
    assert_eq!(
        body["usage"],
        json!({ "prompt_tokens": 7, "completion_tokens": 2 })
    );
    let seen = c.model.seen.lock().unwrap();
    let sent: Vec<(&str, &str)> = seen[0]
        .iter()
        .map(|m| (m.role, m.content.as_str()))
        .collect();
    assert_eq!(
        sent,
        [
            ("system", "Jawab dari FAKTA."),
            ("user", "FAKTA: sisa cuti 7. Berapa sisa cuti saya?")
        ]
    );
}

#[tokio::test]
async fn a_completion_needs_a_key() {
    let c = chat(&[]);
    let request = Request::post("/api/v1/llm/complete")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(one("halo").to_string()))
        .unwrap();
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 401, "{body}");
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_request_the_model_should_not_see_is_refused() {
    let c = chat(&[]);
    for body in [
        json!({ "messages": [] }),
        json!({ "messages": [{ "role": "tool", "content": "x" }] }),
        json!({ "messages": [{ "role": "user", "content": "  " }] }),
        json!({ "messages": [{ "role": "user", "content": "x" }], "max_tokens": 0 }),
        json!({ "messages": [{ "role": "user", "content": "x" }], "temperature": 3.0 }),
        json!({ "messages": [{ "role": "user", "content": "x" }], "tools": [] }),
        one(&"a".repeat(60_001)),
    ] {
        let (status, answer) = call(&c.s, complete(body)).await;
        assert_eq!(status, 422, "{answer}");
    }
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn passages_and_queries_are_embedded_with_the_knowledge_base_model() {
    let c = chat(&[]);
    let (status, body) = call(
        &c.s,
        post(
            "embeddings",
            json!({ "input": ["kami kirim", "barang kembali"] }),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["model"], "kata-kunci");
    assert_eq!(body["dimensions"], 3);
    assert_eq!(
        body["embeddings"],
        json!([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
    );

    let (status, body) = call(
        &c.s,
        post("embeddings", json!({ "input": ["kirim"], "type": "query" })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["embeddings"], json!([[1.0, 0.0, 0.0]]));
}

#[tokio::test]
async fn embeddings_refuse_an_empty_or_oversized_batch() {
    let c = chat(&[]);
    for body in [
        json!({ "input": [] }),
        json!({ "input": [""] }),
        json!({ "input": vec!["x"; 65] }),
        json!({ "input": ["x"], "type": "lain" }),
    ] {
        let (status, answer) = call(&c.s, post("embeddings", body)).await;
        assert_eq!(status, 422, "{answer}");
    }
}
