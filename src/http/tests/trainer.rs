//! Uji pelatih chatbot: koreksi admin dan pertanyaan yang belum terjawab.

use super::chat::{Chat, chat, post, with_documents};
use super::*;
use crate::rag::assistant::tests::FALLBACK;

fn remove(path: &str) -> Request<Body> {
    Request::delete(format!("/api/v1/{path}"))
        .header("X-API-Key", "k1")
        .body(Body::empty())
        .unwrap()
}

async fn ok(c: &Chat, request: Request<Body>) -> Value {
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn ask(c: &Chat, message: &str) -> Value {
    ok(c, post("chat", json!({ "message": message }))).await
}

async fn unanswered(c: &Chat) -> Value {
    ok(c, get("/api/v1/trainer/unanswered", Some("k1"))).await
}

#[tokio::test]
async fn an_admin_correction_is_answered_word_for_word_without_the_model() {
    let c = chat(&[]);
    with_documents(&c).await;
    let saved = ok(
        &c,
        post(
            "trainer/corrections",
            json!({"question": " Bisa kirim ke Bali? ", "answer": "Bisa, ongkirnya Rp20.000."}),
        ),
    )
    .await;
    assert_eq!(keys(&saved), ["answer", "created_at", "id", "question"]);
    assert_eq!(saved["question"], "Bisa kirim ke Bali?");

    let body = ask(&c, "bisa kirim ke bali").await;
    assert_eq!(body["answer"], "Bisa, ongkirnya Rp20.000.");
    assert_eq!(body["found"], true);
    assert_eq!(body["sources"], json!([]));
    assert!(c.model.seen.lock().unwrap().is_empty());

    // Satu kata berbeda sudah bukan pertanyaan yang dikoreksi.
    assert_eq!(
        ask(&c, "Bisa kirim ke Lombok?").await["answer"],
        "Bisa, 3 hari."
    );

    let list = ok(&c, get("/api/v1/trainer/corrections", Some("k1"))).await;
    assert_eq!(list["total"], 1);
    assert_eq!(list["corrections"][0], saved);

    let path = format!("trainer/corrections/{}", saved["id"].as_str().unwrap());
    assert_eq!(ok(&c, remove(&path)).await["deleted"], saved["id"]);
    assert_eq!(call(&c.s, remove(&path)).await.0, 404);
    assert_eq!(
        ask(&c, "bisa kirim ke bali").await["answer"],
        "Bisa, 3 hari."
    );
}

#[tokio::test]
async fn a_correction_needs_a_question_and_an_answer() {
    let c = chat(&[]);
    for body in [
        json!({"question": "  ", "answer": "isi"}),
        json!({"question": "tanya", "answer": ""}),
        json!({"question": "tanya"}),
        json!({"question": "tanya", "answer": "isi", "lain": 1}),
        json!({"question": "a".repeat(2001), "answer": "isi"}),
        json!({"question": "tanya", "answer": "a".repeat(4001)}),
    ] {
        let (status, answer) = call(&c.s, post("trainer/corrections", body.clone())).await;
        assert_eq!(status, 422, "{body} {answer}");
        assert_eq!(answer["error"]["code"], "invalid_request");
    }
}

#[tokio::test]
async fn questions_that_could_not_be_answered_are_collected_for_the_admin() {
    let c = chat(&[]);
    with_documents(&c).await;
    // Di luar dokumen, lalu ditolak oleh model sendiri.
    ask(&c, "Jam berapa toko buka?").await;
    ask(&c, "jam berapa toko buka").await;
    *c.model.reply.lock().unwrap() = vec![FALLBACK.into()];
    ask(&c, "Bisa kirim ke bulan?").await;
    *c.model.reply.lock().unwrap() = vec!["Bisa.".into()];
    ask(&c, "Bisa kirim ke Bali?").await;

    let body = unanswered(&c).await;
    assert_eq!(
        (&body["total"], &body["enabled"]),
        (&json!(2), &json!(true))
    );
    let questions = body["questions"].as_array().unwrap();
    assert_eq!(keys(&questions[0]), ["last_asked", "question", "times"]);
    let times = |text: &str| {
        questions
            .iter()
            .find(|q| q["question"] == text)
            .map(|q| q["times"].clone())
    };
    assert_eq!(times("jam berapa toko buka"), Some(json!(2)));
    assert_eq!(times("Bisa kirim ke bulan?"), Some(json!(1)));

    assert_eq!(ok(&c, remove("trainer/unanswered")).await["cleared"], 2);
    assert_eq!(unanswered(&c).await["total"], 0);
}

#[tokio::test]
async fn collecting_questions_can_be_switched_off() {
    let c = chat(&[("FSA_UNANSWERED_ENABLED", "false")]);
    ask(&c, "Jam berapa toko buka?").await;
    let body = unanswered(&c).await;
    assert_eq!(
        (&body["total"], &body["enabled"]),
        (&json!(0), &json!(false))
    );
    assert!(!c.kb.path().join("trainer").exists());
}

#[tokio::test]
async fn trainer_endpoints_need_a_key_and_a_ready_chatbot() {
    let c = chat(&[]);
    for path in ["corrections", "unanswered"] {
        let uri = format!("/api/v1/trainer/{path}");
        assert_eq!(call(&c.s, get(&uri, None)).await.0, 401, "{uri}");
        let off = service(&[]);
        let (status, body) = call(&off, get(&uri, Some("k1"))).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (503, &json!("chat_unavailable"))
        );
    }
}

async fn file(c: &Chat, category: &str, text: &str) {
    ok(
        c,
        post(
            "kb/ingest",
            json!({"title": "Kasir", "text": text, "category": category}),
        ),
    )
    .await;
}

const STEPS: &str = "# Aplikasi Kasir\n\n## Cara kirim struk\n\n1. Buka menu Transaksi.\n\
    2. Pilih transaksi,\n   lalu klik Kirim.\n3. Isi nomor pelanggan.\n\nStruk terkirim.";

async fn guide(c: &Chat, body: Value) -> Value {
    ok(c, post("trainer/guide", body)).await
}

#[tokio::test]
async fn staff_questions_are_answered_from_training_material_only() {
    let c = chat(&[]);
    with_documents(&c).await;
    ok(
        &c,
        post(
            "trainer/corrections",
            json!({"question": "Bisa kirim ke Bali?", "answer": "Koreksi pelanggan."}),
        ),
    )
    .await;
    let body = ok(
        &c,
        post("trainer/ask", json!({"message": "Bisa kirim ke Bali?"})),
    )
    .await;
    assert_eq!(body["found"], false, "{body}");
    assert!(
        body["answer"]
            .as_str()
            .unwrap()
            .contains("materi pelatihan")
    );
    assert!(c.model.seen.lock().unwrap().is_empty());
    assert_eq!(unanswered(&c).await["total"], 0);

    file(
        &c,
        "pelatihan",
        "Karyawan gudang kirim paket sebelum pukul 15.00.",
    )
    .await;
    let body = ok(
        &c,
        post("trainer/ask", json!({"message": "Kapan paket kirim?"})),
    )
    .await;
    assert_eq!(body["found"], true, "{body}");
    assert_eq!(body["answer"], "Bisa, 3 hari.");
    assert_eq!(body["sources"][0]["title"], "Kasir");
    let seen = c.model.seen.lock().unwrap();
    assert!(
        seen[0][0].content.contains("pelatih"),
        "{}",
        seen[0][0].content
    );
    let user = &seen[0].last().unwrap().content;
    assert!(
        user.contains("pukul 15.00") && !user.contains("Bali dalam 3 hari"),
        "{user}"
    );
}

#[tokio::test]
async fn a_numbered_procedure_is_walked_one_step_per_turn() {
    let c = chat(&[]);
    file(&c, "panduan", STEPS).await;
    let first = guide(&c, json!({"message": "Bagaimana cara kirim struk?"})).await;
    assert_eq!(
        keys(&first),
        [
            "answer",
            "done",
            "found",
            "session_id",
            "step",
            "title",
            "total"
        ]
    );
    assert_eq!(first["title"], "Cara kirim struk");
    assert_eq!((&first["step"], &first["total"]), (&json!(1), &json!(3)));
    assert_eq!(
        first["answer"],
        "Cara kirim struk.\nLangkah 1 dari 3: Buka menu Transaksi."
    );
    let id = first["session_id"].clone();
    let mut say = Vec::new();
    for message in ["lanjut", "ulangi", "Lanjut ya kak.", "lanjut", "lanjut"] {
        let body = guide(&c, json!({"message": message, "session_id": id})).await;
        say.push((
            body["step"].clone(),
            body["done"].clone(),
            body["answer"].clone(),
        ));
    }
    let second = json!("Langkah 2 dari 3: Pilih transaksi, lalu klik Kirim.");
    let over = json!("Semua langkah sudah selesai.");
    assert_eq!(
        say,
        [
            (json!(2), json!(false), second.clone()),
            (json!(2), json!(false), second),
            (
                json!(3),
                json!(false),
                json!("Langkah 3 dari 3: Isi nomor pelanggan.")
            ),
            (json!(3), json!(true), over.clone()),
            (json!(3), json!(true), over),
        ]
    );
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_command_without_a_procedure_asks_what_the_user_wants_to_do() {
    let c = chat(&[]);
    file(&c, "panduan", STEPS).await;
    for body in [
        json!({"message": "lanjut"}),
        json!({"message": "lanjut", "session_id": "tidak-dikenal"}),
        json!({"message": "siapa presiden Prancis?"}),
    ] {
        let answer = guide(&c, body).await;
        assert_eq!(answer["found"], false, "{answer}");
        assert_eq!(answer["step"], Value::Null);
    }
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_guide_without_numbered_steps_is_answered_from_the_guide_documents() {
    let c = chat(&[]);
    file(&c, "panduan", "Tombol kirim ada di pojok kanan atas layar.").await;
    let body = guide(&c, json!({"message": "Di mana tombol kirim?"})).await;
    assert_eq!(body["found"], true, "{body}");
    assert_eq!(body["answer"], "Bisa, 3 hari.");
    assert_eq!((&body["step"], &body["done"]), (&Value::Null, &json!(true)));
    let seen = c.model.seen.lock().unwrap();
    assert!(seen[0].last().unwrap().content.contains("pojok kanan atas"));
}

#[tokio::test]
async fn the_guide_can_be_spoken_to_and_reads_the_step_aloud() {
    let c = chat(&[]);
    let voice = Arc::new(super::tts::Voice::default());
    c.s.state.set_tts_ready(voice.clone());
    file(&c, "panduan", STEPS).await;
    super::voice::hears(&c.s, "cara kirim struk");
    let request = super::voice::spoken("trainer/guide", &[("speak", "true")]);
    let first = ok(&c, request).await;
    assert_eq!(first["transcript"], "cara kirim struk", "{first}");
    assert_eq!(first["audio"]["mime"], "audio/mpeg");
    super::voice::hears(&c.s, "Lanjut.");
    let id = first["session_id"].as_str().unwrap();
    let request = super::voice::spoken("trainer/guide", &[("session_id", id)]);
    assert_eq!(ok(&c, request).await["step"], 2);
    assert!(voice.seen.lock().unwrap()[0].0.contains("Langkah 1 dari 3"));
}

#[tokio::test]
async fn swagger_describes_voice_and_trainer_endpoints_with_their_fields() {
    let c = chat(&[]);
    let (_, spec) = call(&c.s, get("/openapi.json", None)).await;
    let fields = |operation: &Value, media: &str| {
        let schema = &operation["requestBody"]["content"][media]["schema"];
        schema["properties"]
            .as_object()
            .map(|p| p.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    };
    for (path, method, json_fields) in [
        ("speech/synthesize", "post", "rate text voice volume"),
        ("speech/voices", "get", ""),
        ("chat", "post", "message session_id speak stream voice"),
        (
            "trainer/ask",
            "post",
            "message session_id speak stream voice",
        ),
        ("trainer/guide", "post", "message session_id speak voice"),
        ("trainer/questions", "get", ""),
        (
            "trainer/questions",
            "post",
            "answer category document_id question",
        ),
        ("trainer/questions/generate", "post", "chunk document_id"),
        ("trainer/questions/{id}", "put", "answer approved question"),
        ("trainer/questions/{id}", "delete", ""),
        (
            "trainer/quiz",
            "post",
            "category count document_id speak voice",
        ),
        ("trainer/quiz/{id}/answer", "post", "message speak voice"),
        ("trainer/roleplay", "post", "count document_id speak voice"),
        ("trainer/roleplay/{id}/reply", "post", "message speak voice"),
        ("trainer/roleplay/{id}/finish", "post", "speak voice"),
        ("trainer/corrections", "get", ""),
        ("trainer/corrections", "post", "answer question"),
        ("trainer/corrections/{id}", "delete", ""),
        ("trainer/unanswered", "get", ""),
        ("trainer/unanswered", "delete", ""),
    ] {
        let operation = &spec["paths"][format!("/api/v1/{path}")][method];
        assert!(operation.is_object(), "{method} {path}");
        assert_eq!(operation["security"], json!([{"ApiKey": []}]), "{path}");
        let mut seen = fields(operation, "application/json");
        seen.sort();
        assert_eq!(seen.join(" "), json_fields, "{method} {path}");
        if path.contains("{id}") {
            assert_eq!(operation["parameters"][0]["name"], "id", "{path}");
        }
    }
    // Percakapan juga menerima rekaman.
    for path in [
        "chat",
        "trainer/ask",
        "trainer/guide",
        "trainer/quiz/{id}/answer",
        "trainer/roleplay/{id}/reply",
    ] {
        let operation = &spec["paths"][format!("/api/v1/{path}")]["post"];
        let form = fields(operation, "multipart/form-data");
        for field in ["audio", "language", "speak", "voice"] {
            assert!(form.iter().any(|f| f == field), "{path}: {form:?}");
        }
    }
}
