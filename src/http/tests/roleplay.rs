//! Uji latihan menjadi petugas CS: bot berperan sebagai pelanggan.

use super::chat::{Chat, chat, post};
use super::*;

async fn ok(c: &Chat, request: Request<Body>) -> Value {
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn write(c: &Chat, category: &str, question: &str, answer: &str) {
    ok(
        c,
        post(
            "trainer/questions",
            json!({"question": question, "answer": answer, "category": category}),
        ),
    )
    .await;
}

fn customer_says(c: &Chat, text: &str) {
    *c.model.reply.lock().unwrap() = vec![text.into()];
}

fn verdicts(c: &Chat, list: &[Value]) {
    let mut queue = c.model.verdicts.lock().unwrap();
    queue.extend(list.iter().cloned().map(Ok));
}

fn path(session: &Value, action: &str) -> String {
    format!(
        "trainer/roleplay/{}/{action}",
        session["session_id"].as_str().unwrap()
    )
}

#[tokio::test]
async fn a_customer_opens_with_an_approved_customer_service_question() {
    let c = chat(&["FSA_API_KEYS"].map(|k| (k, "uji:k1,lain:k2")));
    write(&c, "pelatihan", "Jam istirahat?", "Pukul 12.00").await;
    let (status, body) = call(&c.s, post("trainer/roleplay", json!({}))).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (422, &json!("no_questions"))
    );

    write(&c, "cs", "Berapa lama garansi?", "12 bulan").await;
    customer_says(&c, "Kak, garansinya berapa lama ya?");
    let body = ok(&c, post("trainer/roleplay", json!({}))).await;
    assert_eq!(keys(&body), ["answer", "number", "session_id", "total"]);
    assert_eq!(body["answer"], "Kak, garansinya berapa lama ya?");
    assert_eq!((&body["number"], &body["total"]), (&json!(1), &json!(1)));
    let asked = c.model.seen.lock().unwrap()[0].clone();
    assert_eq!(asked.last().unwrap().content, "Berapa lama garansi?");

    let mut other = post(&path(&body, "reply"), json!({"message": "12 bulan Kak"}));
    other
        .headers_mut()
        .insert("x-api-key", "k2".parse().unwrap());
    assert_eq!(call(&c.s, other).await.0, 404);
}

#[tokio::test]
async fn every_reply_is_scored_and_the_summary_needs_no_model() {
    let c = chat(&[]);
    write(&c, "cs", "Berapa lama garansi?", "12 bulan").await;
    write(&c, "cs", "Berapa lama retur?", "7 hari").await;
    customer_says(&c, "Kak, mau tanya.");
    let session = ok(&c, post("trainer/roleplay", json!({}))).await;

    // Jawaban pertama dinilai model; yang kedua angkanya salah, jadi tanpa model.
    verdicts(&c, &[json!({"sama": true}), json!({"sopan": true})]);
    let first = ok(
        &c,
        post(
            &path(&session, "reply"),
            json!({"message": "Baik Kak, kami cek ya."}),
        ),
    )
    .await;
    assert_eq!(
        (&first["sesuai_sop"], &first["sopan"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(
        (&first["number"], &first["done"]),
        (&json!(2), &json!(false))
    );
    assert_eq!(first["answer"], "Kak, mau tanya.");
    assert!(first["reference_answer"].is_string());

    verdicts(&c, &[json!({"sopan": false})]);
    let second = ok(
        &c,
        post(&path(&session, "reply"), json!({"message": "99 saja lah."})),
    )
    .await;
    assert_eq!(
        (&second["sesuai_sop"], &second["sopan"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(second["done"], true);
    assert_eq!(c.model.judged.lock().unwrap().len(), 3);
    let (status, _) = call(
        &c.s,
        post(&path(&session, "reply"), json!({"message": "lagi"})),
    )
    .await;
    assert_eq!(status, 422);

    let summary = ok(&c, post(&path(&session, "finish"), json!({}))).await;
    assert_eq!(
        (&summary["replies"], &summary["total"]),
        (&json!(2), &json!(2))
    );
    assert_eq!(
        (&summary["sesuai_sop"], &summary["sopan"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(summary["turns"][1]["reply"], "99 saja lah.");
    assert_eq!(summary["turns"][0]["customer"], "Kak, mau tanya.");
    assert_eq!(c.model.judged.lock().unwrap().len(), 3);
    assert_eq!(
        call(&c.s, post(&path(&session, "finish"), json!({})))
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn a_role_play_can_be_spoken_and_finished_with_an_empty_body() {
    let c = chat(&[]);
    let voice = Arc::new(super::tts::Voice::default());
    c.s.state.set_tts_ready(voice.clone());
    write(&c, "cs", "Berapa lama garansi?", "12 bulan").await;
    customer_says(&c, "Kak, garansi berapa lama?");
    let session = ok(&c, post("trainer/roleplay", json!({"speak": true}))).await;
    assert_eq!(session["audio"]["mime"], "audio/mpeg", "{session}");

    super::voice::hears(&c.s, "Garansinya 6 bulan ya Kak.");
    verdicts(&c, &[json!({"sopan": true})]);
    let body = ok(&c, super::voice::spoken(&path(&session, "reply"), &[])).await;
    assert_eq!(body["transcript"], "Garansinya 6 bulan ya Kak.", "{body}");
    assert_eq!(
        (&body["sesuai_sop"], &body["sopan"]),
        (&json!(false), &json!(true))
    );

    let finish = Request::post(format!("/api/v1/{}", path(&session, "finish")))
        .header("X-API-Key", "k1")
        .body(Body::empty())
        .unwrap();
    assert_eq!(ok(&c, finish).await["replies"], 1);
}
