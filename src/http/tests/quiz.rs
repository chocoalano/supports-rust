//! Uji bank soal dan kuis.

use super::chat::{Chat, chat, post};
use super::*;

fn send(method: &str, path: &str, body: Value) -> Request<Body> {
    let mut request = post(path, body);
    *request.method_mut() = method.parse().unwrap();
    request
}

async fn ok(c: &Chat, request: Request<Body>) -> Value {
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 200, "{body}");
    body
}

const MATERIAL: &str = "Barang bisa kembali maksimal 7 hari sejak diterima.";

async fn upload(c: &Chat, text: &str) -> String {
    let body = ok(
        c,
        post(
            "kb/ingest",
            json!({"title": "Retur", "text": text, "category": "pelatihan"}),
        ),
    )
    .await;
    body["documents"][0]["id"].as_str().unwrap().to_string()
}

async fn write(c: &Chat, question: &str, answer: &str) -> Value {
    ok(
        c,
        post(
            "trainer/questions",
            json!({"question": question, "answer": answer}),
        ),
    )
    .await
}

async fn bank(c: &Chat) -> Value {
    ok(c, get("/api/v1/trainer/questions", Some("k1"))).await
}

async fn start(c: &Chat) -> Value {
    ok(c, post("trainer/quiz", json!({}))).await
}

async fn reply(c: &Chat, quiz: &Value, message: &str) -> (u16, Value) {
    let path = format!(
        "trainer/quiz/{}/answer",
        quiz["session_id"].as_str().unwrap()
    );
    call(&c.s, post(&path, json!({ "message": message }))).await
}

fn verdict(c: &Chat, value: Result<Value, String>) {
    c.model.verdicts.lock().unwrap().push_back(value);
}

/// Jawaban acuan untuk soal yang sedang ditanyakan (urutannya acak).
fn right(question: &str) -> &'static str {
    if question.contains("hari") {
        "7 hari"
    } else {
        "Kasir depan"
    }
}

async fn two_questions(c: &Chat) {
    write(c, "Berapa hari batas retur?", "7 hari").await;
    write(c, "Retur diserahkan ke mana?", "Kasir depan").await;
}

#[tokio::test]
async fn drafted_questions_wait_for_approval_before_a_quiz_uses_them() {
    let c = chat(&[]);
    let document = upload(&c, MATERIAL).await;
    verdict(
        &c,
        Ok(json!({"soal": [
            {"kutipan": MATERIAL, "pertanyaan": "Berapa hari batas retur?", "jawaban": "7 hari"},
            {"kutipan": "Dikarang.", "pertanyaan": "Apa?", "jawaban": "x"},
        ]})),
    );
    let body = ok(
        &c,
        post(
            "trainer/questions/generate",
            json!({"document_id": document}),
        ),
    )
    .await;
    assert_eq!(body["chunks"], 1);
    let drafts = body["questions"].as_array().unwrap();
    assert_eq!(drafts.len(), 1, "{body}");
    assert_eq!(
        keys(&drafts[0]),
        [
            "answer",
            "approved",
            "category",
            "document_id",
            "id",
            "question",
            "quote"
        ]
    );
    assert_eq!(drafts[0]["approved"], false);
    assert_eq!(drafts[0]["category"], "pelatihan");
    assert!(
        c.model.judged.lock().unwrap()[0][1]
            .content
            .contains(MATERIAL)
    );

    let (status, body) = call(&c.s, post("trainer/quiz", json!({}))).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (422, &json!("no_questions"))
    );

    let path = format!("trainer/questions/{}", drafts[0]["id"].as_str().unwrap());
    let changed = ok(
        &c,
        send(
            "PUT",
            &path,
            json!({"approved": true, "answer": "Tujuh hari"}),
        ),
    )
    .await;
    assert_eq!(changed["approved"], true);
    assert_eq!(changed["answer"], "Tujuh hari");
    assert_eq!(start(&c).await["total"], 1);

    assert_eq!(
        ok(&c, send("DELETE", &path, json!({}))).await["deleted"],
        drafts[0]["id"]
    );
    assert_eq!(bank(&c).await["total"], 0);
    assert_eq!(call(&c.s, send("DELETE", &path, json!({}))).await.0, 404);
}

#[tokio::test]
async fn a_quiz_asks_one_question_at_a_time_and_ends_with_a_review() {
    let c = chat(&[]);
    two_questions(&c).await;
    let quiz = start(&c).await;
    assert_eq!((&quiz["number"], &quiz["total"]), (&json!(1), &json!(2)));
    let first = quiz["question"].as_str().unwrap().to_string();
    assert!(quiz["answer"].as_str().unwrap().contains(&first));

    // Tepat sama: benar tanpa bertanya ke model.
    let (status, body) = reply(&c, &quiz, right(&first)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["correct"], true);
    assert_eq!(body["reference_answer"], right(&first));
    assert_eq!((&body["number"], &body["done"]), (&json!(2), &json!(false)));
    assert_eq!(body["score"], json!({"correct": 1, "total": 2}));
    let second = body["question"].as_str().unwrap().to_string();
    assert_ne!(first, second);
    assert!(body.get("review").is_none());

    verdict(&c, Ok(json!({"sama": false})));
    let (_, body) = reply(&c, &quiz, "tidak tahu").await;
    assert_eq!(
        (&body["correct"], &body["done"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(body["question"], Value::Null);
    assert_eq!(body["score"], json!({"correct": 1, "total": 2}));
    assert_eq!(
        body["review"],
        json!([{"question": second, "reference_answer": right(&second), "your_answer": "tidak tahu"}])
    );
    assert_eq!(reply(&c, &quiz, "lagi").await.0, 404);
}

#[tokio::test]
async fn a_broken_model_reply_is_an_error_not_a_wrong_answer() {
    let c = chat(&[]);
    write(&c, "Boleh retur tanpa nota?", "Tidak boleh.").await;
    let quiz = start(&c).await;
    for broken in [Err("bukan JSON".into()), Ok(json!({"sama": "mungkin"}))] {
        verdict(&c, broken);
        let (status, body) = reply(&c, &quiz, "dilarang").await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (502, &json!("generation_failed"))
        );
    }
    verdict(&c, Ok(json!({"sama": true})));
    let (_, body) = reply(&c, &quiz, "dilarang").await;
    assert_eq!(body["score"], json!({"correct": 1, "total": 1}));
}

#[tokio::test]
async fn questions_follow_their_document_and_a_running_quiz_still_finishes() {
    let c = chat(&[]);
    let document = upload(&c, MATERIAL).await;
    ok(
        &c,
        post(
            "trainer/questions",
            json!({"question": "Berapa hari batas retur?", "answer": "7 hari",
                   "document_id": document}),
        ),
    )
    .await;
    // Unggah ulang tanpa perubahan tidak mengusik persetujuan; isi baru mencabutnya.
    upload(&c, MATERIAL).await;
    assert_eq!(bank(&c).await["questions"][0]["approved"], true);
    let quiz = start(&c).await;
    upload(&c, "Barang bisa kembali maksimal 14 hari.").await;
    assert_eq!(bank(&c).await["questions"][0]["approved"], false);
    ok(&c, send("DELETE", &format!("kb/{document}"), json!({}))).await;
    assert_eq!(bank(&c).await["total"], 0);
    let (status, body) = reply(&c, &quiz, "7 hari").await;
    assert_eq!((status, &body["done"]), (200, &json!(true)), "{body}");
}

#[tokio::test]
async fn quiz_requests_that_cannot_be_met_are_refused() {
    let c = chat(&[]);
    two_questions(&c).await;
    for (path, body, status) in [
        (
            "trainer/questions",
            json!({"question": " ", "answer": "a"}),
            422,
        ),
        (
            "trainer/questions",
            json!({"question": "q", "answer": "a", "document_id": "x"}),
            404,
        ),
        (
            "trainer/questions",
            json!({"question": "q", "answer": "a", "lain": 1}),
            422,
        ),
        (
            "trainer/questions/generate",
            json!({"document_id": "x"}),
            404,
        ),
        ("trainer/quiz", json!({"count": 0}), 422),
        ("trainer/quiz", json!({"count": 21}), 422),
        ("trainer/quiz", json!({"category": "rahasia"}), 422),
        ("trainer/quiz", json!({"category": "cs"}), 422),
        (
            "trainer/quiz/tidak-ada/answer",
            json!({"message": "a"}),
            404,
        ),
    ] {
        let (got, answer) = call(&c.s, post(path, body.clone())).await;
        assert_eq!(got, status, "{path} {body} {answer}");
    }
    assert_eq!(
        ok(&c, post("trainer/quiz", json!({"count": 1}))).await["total"],
        1
    );
}

#[tokio::test]
async fn a_quiz_can_be_answered_by_voice() {
    let c = chat(&[]);
    let voice = Arc::new(super::tts::Voice::default());
    c.s.state.set_tts_ready(voice.clone());
    write(&c, "Berapa hari batas retur?", "7 hari").await;
    let quiz = ok(&c, post("trainer/quiz", json!({"speak": true}))).await;
    assert_eq!(quiz["audio"]["mime"], "audio/mpeg", "{quiz}");
    super::voice::hears(&c.s, "7 hari.");
    let path = format!(
        "trainer/quiz/{}/answer",
        quiz["session_id"].as_str().unwrap()
    );
    let body = ok(&c, super::voice::spoken(&path, &[("speak", "true")])).await;
    assert_eq!(body["transcript"], "7 hari.", "{body}");
    assert_eq!(body["correct"], true);
    assert!(voice.seen.lock().unwrap()[1].0.starts_with("Benar."));
}
