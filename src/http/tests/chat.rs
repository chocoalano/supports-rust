//! Uji kontrak chatbot dengan embedding dan model bahasa tiruan.

use super::*;
use crate::rag::assistant::tests::{FALLBACK, assistant};
use crate::rag::assistant::{ASK_DETAIL, clarification};
use crate::rag::assistant::{Completion, CompletionOptions, Generator, Message};

#[derive(Default)]
pub(super) struct Model {
    /// Potongan jawaban yang dikirim berurutan.
    pub reply: Mutex<Vec<String>>,
    pub seen: Mutex<Vec<Vec<Message>>>,
    /// Jawaban terstruktur berikutnya; kosong berarti permintaannya tidak diharapkan.
    pub verdicts: Mutex<std::collections::VecDeque<Result<Value, String>>>,
    pub judged: Mutex<Vec<Vec<Message>>>,
    fail: AtomicBool,
    /// Terus mengirim kata sampai pendengarnya pergi.
    endless: AtomicBool,
    abandoned: AtomicUsize,
}

impl Generator for Model {
    fn model(&self) -> String {
        "model-uji".into()
    }

    fn complete(
        &self,
        messages: &[Message],
        _options: &CompletionOptions,
        _alive: &mut dyn FnMut() -> bool,
    ) -> Result<Completion, String> {
        self.seen.lock().unwrap().push(messages.to_vec());
        if self.fail.load(Ordering::SeqCst) {
            return Err("model rusak".into());
        }
        Ok(Completion {
            text: self.reply.lock().unwrap().concat(),
            prompt_tokens: 7,
            completion_tokens: 2,
        })
    }

    fn structured(
        &self,
        messages: &[Message],
        _schema: &Value,
        _temperature: f32,
        _max_tokens: u32,
    ) -> Result<Value, String> {
        self.judged.lock().unwrap().push(messages.to_vec());
        self.verdicts
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("tidak diharapkan".into()))
    }

    fn generate(
        &self,
        messages: &[Message],
        emit: &mut dyn FnMut(&str) -> bool,
    ) -> Result<(), String> {
        self.seen.lock().unwrap().push(messages.to_vec());
        if self.fail.load(Ordering::SeqCst) {
            return Err("model rusak".into());
        }
        while self.endless.load(Ordering::SeqCst) {
            if !emit("kata ") {
                self.abandoned.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        for part in self.reply.lock().unwrap().iter() {
            if !emit(part) {
                break;
            }
        }
        Ok(())
    }
}

pub(super) struct Chat {
    pub s: Service,
    pub model: Arc<Model>,
    pub kb: tempfile::TempDir,
}

pub(super) fn chat(env: &[(&str, &str)]) -> Chat {
    let s = service(env);
    let kb = tempfile::tempdir().unwrap();
    let model = Arc::new(Model::default());
    *model.reply.lock().unwrap() = vec!["Bisa, ".into(), "3 hari.".into()];
    s.state
        .set_chat_ready(assistant(kb.path()).0, model.clone());
    Chat { s, model, kb }
}

pub(super) fn post(path: &str, body: Value) -> Request<Body> {
    Request::post(format!("/api/v1/{path}"))
        .header("X-API-Key", "k1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn files(parts: &[Part]) -> Request<Body> {
    let mut request = upload(parts);
    *request.uri_mut() = "/api/v1/kb/ingest".parse().unwrap();
    request
}

fn delete(id: &str) -> Request<Body> {
    Request::delete(format!("/api/v1/kb/{id}"))
        .header("X-API-Key", "k1")
        .body(Body::empty())
        .unwrap()
}

fn ask(message: &str) -> Request<Body> {
    post("chat", json!({ "message": message }))
}

const SHIPPING: &str = "# Pengiriman\n\nKami kirim ke Bali dalam 3 hari.";

pub(super) async fn with_documents(c: &Chat) {
    let (status, body) = call(
        &c.s,
        files(&[Part::File(
            "files",
            "kirim.md",
            "text/markdown",
            SHIPPING.as_bytes(),
        )]),
    )
    .await;
    assert_eq!(status, 200, "{body}");
}

async fn listed(c: &Chat) -> Value {
    let (status, body) = call(&c.s, get("/api/v1/kb/list", Some("k1"))).await;
    assert_eq!(status, 200, "{body}");
    body
}

#[tokio::test]
async fn several_markdown_files_are_ingested_listed_and_deleted() {
    let c = chat(&[]);
    let (status, body) = call(
        &c.s,
        files(&[
            Part::File("files", "kirim.md", "text/markdown", SHIPPING.as_bytes()),
            Part::File(
                "files",
                "folder\\Retur Barang.MD",
                "application/octet-stream",
                "\u{feff}Barang bisa kembali 7 hari.".as_bytes(),
            ),
        ]),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let documents = body["documents"].as_array().unwrap();
    assert_eq!(documents.len(), 2);
    assert_eq!(
        keys(&documents[0]),
        [
            "category",
            "chunks",
            "created_at",
            "id",
            "source",
            "title",
            "words"
        ]
    );
    assert_eq!(documents[0]["title"], "Pengiriman");
    assert_eq!(documents[0]["source"], "kirim.md");
    assert_eq!(documents[0]["chunks"], 1);
    assert_eq!(documents[1]["title"], "Retur Barang");
    assert_eq!(documents[1]["source"], "Retur Barang.MD");

    assert_eq!(listed(&c).await["total"], 2);
    let id = documents[0]["id"].as_str().unwrap();
    let (status, body) = call(&c.s, delete(id)).await;
    assert_eq!((status, &body["deleted"]), (200, &json!(id)));
    assert_eq!(listed(&c).await["total"], 1);
    let (status, body) = call(&c.s, delete(id)).await;
    assert_eq!((status, &body["error"]["code"]), (404, &json!("not_found")));
}

#[tokio::test]
async fn text_can_be_ingested_as_json_and_the_same_source_replaces_it() {
    let c = chat(&[]);
    for text in ["Kami kirim 3 hari.", "Kami kirim 5 hari ke semua kota."] {
        let (status, body) = call(
            &c.s,
            post("kb/ingest", json!({"title": "Ongkir", "text": text})),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["documents"][0]["source"], "Ongkir");
    }
    let list = listed(&c).await;
    assert_eq!(list["total"], 1);
    assert_eq!(list["documents"][0]["words"], 7);
}

#[tokio::test]
async fn the_same_name_may_be_filed_once_in_every_category() {
    let c = chat(&[]);
    let (status, body) = call(
        &c.s,
        post(
            "kb/ingest",
            json!({"title": "Kasir", "source": "Kasir.md", "text": "Isi.",
                   "category": "pelatihan"}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["documents"][0]["category"], "pelatihan");
    // Bidang `category` pada multipart berlaku untuk semua berkas, di mana pun letaknya.
    let (status, body) = call(
        &c.s,
        files(&[
            Part::File("files", "Kasir.md", "text/markdown", b"Isi."),
            Part::File("files", "Retur.md", "text/markdown", b"Isi."),
            Part::Text("category", "panduan"),
        ]),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["documents"][0]["category"], "panduan");
    assert_eq!(body["documents"][1]["category"], "panduan");
    for _ in 0..2 {
        let (status, body) = call(
            &c.s,
            files(&[Part::File("files", "Kasir.md", "text/markdown", b"Isi.")]),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["documents"][0]["category"], "cs");
    }
    assert_eq!(listed(&c).await["total"], 4);
}

#[tokio::test]
async fn an_unknown_category_stores_nothing() {
    let c = chat(&[]);
    let first = || Part::File("files", "a.md", "text/markdown", b"Isi.");
    let (status, body) = call(
        &c.s,
        post(
            "kb/ingest",
            json!({"title": "T", "text": "isi", "category": "rahasia"}),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    for parts in [
        vec![first(), Part::Text("category", "rahasia")],
        vec![
            first(),
            Part::Text("category", "cs"),
            Part::Text("category", "panduan"),
        ],
    ] {
        let (status, body) = call(&c.s, files(&parts)).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (422, &json!("invalid_request"))
        );
    }
    assert_eq!(listed(&c).await["total"], 0);
}

#[tokio::test]
async fn internal_material_never_answers_a_customer() {
    let c = chat(&[]);
    for category in ["pelatihan", "panduan"] {
        let (status, body) = call(
            &c.s,
            post(
                "kb/ingest",
                json!({"title": "Pengiriman", "text": "Kami kirim ke Bali dalam 3 hari.",
                       "category": category}),
            ),
        )
        .await;
        assert_eq!(status, 200, "{body}");
    }
    let (status, body) = call(&c.s, ask("Bisa kirim ke Bali?")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["found"], false);
    assert_eq!(body["sources"], json!([]));
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn one_bad_file_stores_nothing() {
    let c = chat(&[]);
    let big = vec![b'a'; (1 << 20) + 1];
    for (bad, status, code) in [
        (
            Part::File("files", "b.pdf", "application/pdf", b"%PDF"),
            415,
            "unsupported_media_type",
        ),
        (
            Part::File("files", "b.md", "text/markdown", b"\xff\xfe"),
            422,
            "invalid_request",
        ),
        (
            Part::File("files", "b.md", "text/markdown", b"  \n"),
            422,
            "invalid_request",
        ),
        (
            Part::File("files", "x/a.md", "text/markdown", b"lain"),
            422,
            "invalid_request",
        ),
        (Part::Text("note", "halo"), 422, "invalid_request"),
        (
            Part::File("files", "b.md", "text/markdown", &big),
            413,
            "payload_too_large",
        ),
    ] {
        let first = Part::File("files", "a.md", "text/markdown", b"Kami kirim.");
        let (got, body) = call(&c.s, files(&[first, bad])).await;
        assert_eq!((got, &body["error"]["code"]), (status, &json!(code)));
    }
    let (status, _) = call(&c.s, files(&[])).await;
    assert_eq!(status, 422);
    for body in [
        json!({"title": "", "text": "isi"}),
        json!({"title": "T", "text": "  "}),
        json!({"title": "T"}),
        json!({"title": "T", "text": "isi", "lain": 1}),
    ] {
        let (status, answer) = call(&c.s, post("kb/ingest", body.clone())).await;
        assert_eq!(status, 422, "{body} {answer}");
    }
    assert_eq!(listed(&c).await["total"], 0);
}

#[tokio::test]
async fn a_question_covered_by_the_knowledge_base_is_answered_with_its_sources() {
    let c = chat(&[]);
    with_documents(&c).await;
    let (status, headers, body) = send(&c.s.app, ask("Bisa kirim ke Bali?")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(keys(&body), ["answer", "found", "session_id", "sources"]);
    assert_eq!(body["answer"], "Bisa, 3 hari.");
    assert_eq!(body["found"], true);
    assert_eq!(body["session_id"].as_str().unwrap().len(), 32);
    assert_eq!(
        keys(&body["sources"][0]),
        ["chunk", "id", "score", "source", "title"]
    );
    assert_eq!(body["sources"][0]["source"], "kirim.md");
}

#[tokio::test]
async fn an_uncovered_question_is_asked_back_without_calling_the_model() {
    let c = chat(&[]);
    with_documents(&c).await;
    let (status, body) = call(&c.s, ask("Siapa presiden Prancis?")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["answer"], ASK_DETAIL);
    assert_eq!(body["found"], false);
    assert_eq!(body["sources"], json!([]));
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_model_that_does_not_know_or_says_nothing_counts_as_not_found() {
    let c = chat(&[]);
    with_documents(&c).await;
    for reply in [
        vec!["Maaf, informasinya belum tersedia.".to_string()],
        vec!["TIDAK".to_string(), "_ADA".to_string()],
        vec!["Berdasarkan itu, TIDAK_ADA".to_string()],
        vec![],
    ] {
        *c.model.reply.lock().unwrap() = reply;
        let (status, body) = call(&c.s, ask("Bisa kirim ke Mars?")).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["answer"], clarification(&["Pengiriman"]));
        assert_eq!(
            (&body["found"], &body["sources"]),
            (&json!(false), &json!([]))
        );
    }
}

/// Dua panduan yang sama-sama mirip dengan pertanyaan tentang kirim.
async fn with_two_guides(c: &Chat) {
    with_documents(c).await;
    let (status, body) = call(
        &c.s,
        files(&[Part::File(
            "files",
            "ongkir.md",
            "text/markdown",
            "# Ongkos kirim\n\nOngkos kirim Rp10.000.".as_bytes(),
        )]),
    )
    .await;
    assert_eq!(status, 200, "{body}");
}

async fn say(c: &Chat, message: &str, reply: &str) -> Value {
    *c.model.reply.lock().unwrap() = vec![reply.to_string()];
    let request = post("chat", json!({"message": message, "session_id": "s-1"}));
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 200, "{body}");
    body
}

/// Judul pilihan menurut urutan yang ditawarkan.
fn offered(body: &Value) -> Vec<String> {
    let answer = body["answer"].as_str().unwrap();
    let titles: Vec<&str> = answer
        .lines()
        .filter_map(|l| l.split_once(". "))
        .filter(|(letter, _)| letter.len() == 1)
        .map(|(_, title)| title)
        .collect();
    let titles = &titles[..titles.len() - 1];
    assert_eq!(body["answer"], clarification(titles));
    titles.iter().map(|t| t.to_string()).collect()
}

#[tokio::test]
async fn a_chosen_option_is_answered_from_that_guide() {
    let c = chat(&[]);
    with_two_guides(&c).await;
    let asked = say(&c, "Kirim ke Mars?", "TIDAK_ADA").await;
    assert_eq!(
        (&asked["found"], &asked["sources"]),
        (&json!(false), &json!([]))
    );
    let titles = offered(&asked);
    assert_eq!(titles.len(), 2, "{titles:?}");

    let body = say(&c, "b.", "Ini jawabannya.").await;
    assert_eq!(body["answer"], "Ini jawabannya.");
    assert_eq!(body["found"], true);
    assert_eq!(body["sources"].as_array().unwrap().len(), 1);
    assert_eq!(body["sources"][0]["title"], titles[1]);
    let seen = c.model.seen.lock().unwrap();
    let last = &seen.last().unwrap().last().unwrap().content;
    assert!(
        last.ends_with(&format!("Kirim ke Mars? ({})", titles[1])),
        "{last}"
    );
}

#[tokio::test]
async fn none_of_the_options_ends_with_the_fallback() {
    let c = chat(&[]);
    with_two_guides(&c).await;
    say(&c, "Kirim ke Mars?", "TIDAK_ADA").await;
    let body = say(&c, "C", "tidak dipakai").await;
    assert_eq!(body["answer"], FALLBACK);
    assert_eq!(body["found"], false);
    assert_eq!(c.model.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn it_asks_only_once() {
    let c = chat(&[]);
    with_two_guides(&c).await;
    say(&c, "Kirim ke Mars?", "TIDAK_ADA").await;
    let body = say(&c, "1", "TIDAK_ADA").await;
    assert_eq!(body["answer"], FALLBACK);

    // Tidak ada panduan yang mirip: diminta menjelaskan, sekali saja.
    let body = say(&c, "Siapa presiden Prancis sekarang?", "").await;
    assert_eq!(body["answer"], ASK_DETAIL);
    let body = say(&c, "yang di Eropa", "").await;
    assert_eq!(body["answer"], FALLBACK);

    // Yang dicatat untuk admin hanya pertanyaan asalnya.
    let request = Request::get("/api/v1/trainer/unanswered")
        .header("X-API-Key", "k1")
        .body(Body::empty())
        .unwrap();
    let (_, missed) = call(&c.s, request).await;
    assert_eq!(missed["total"], 2, "{missed}");
}

#[tokio::test]
async fn an_explanation_after_being_asked_back_is_answered() {
    let c = chat(&[]);
    with_documents(&c).await;
    assert_eq!(say(&c, "Gimana ini?", "").await["answer"], ASK_DETAIL);
    let body = say(&c, "kirim ke Bali", "Bisa, 3 hari.").await;
    assert_eq!(
        (&body["answer"], &body["found"]),
        (&json!("Bisa, 3 hari."), &json!(true))
    );
}

#[tokio::test]
async fn a_session_remembers_answered_turns_per_api_key() {
    let c = chat(&[("FSA_API_KEYS", "uji:k1,lain:k2")]);
    with_documents(&c).await;
    let turn = |key: &str, message: &str| {
        let mut request = post(
            "chat",
            json!({"message": message, "session_id": "pelanggan-1"}),
        );
        request
            .headers_mut()
            .insert("x-api-key", key.parse().unwrap());
        request
    };
    for message in ["Bisa kirim ke Bali?", "Siapa presiden?", "Berapa hari?"] {
        let (status, body) = call(&c.s, turn("k1", message)).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["session_id"], "pelanggan-1");
    }
    call(&c.s, turn("k2", "Bisa kirim ke Bali?")).await;
    let seen = c.model.seen.lock().unwrap();
    // Pertanyaan tak terjawab tidak sampai ke model dan tidak diingat.
    assert_eq!(seen.len(), 3);
    let history: Vec<&str> = seen[1][1..seen[1].len() - 1]
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(history, ["Bisa kirim ke Bali?", "Bisa, 3 hari."]);
    assert_eq!(seen[2].len(), 2, "sesi milik key lain tidak ikut terbaca");
}

async fn events(c: &Chat, request: Request<Body>) -> (String, Vec<(String, Value)>) {
    let response = c.s.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let kind = response.headers()["content-type"].to_str().unwrap().into();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let events = String::from_utf8(bytes.to_vec())
        .unwrap()
        .split("\n\n")
        .filter(|block| !block.is_empty())
        .map(|block| {
            let line = |prefix: &str| {
                block
                    .lines()
                    .find_map(|l| l.strip_prefix(prefix))
                    .unwrap_or_else(|| panic!("{block}"))
                    .to_string()
            };
            (
                line("event: "),
                serde_json::from_str(&line("data: ")).unwrap(),
            )
        })
        .collect();
    (kind, events)
}

fn names(events: &[(String, Value)]) -> Vec<&str> {
    events.iter().map(|(name, _)| name.as_str()).collect()
}

#[tokio::test]
async fn an_answer_can_be_streamed() {
    let c = chat(&[]);
    with_documents(&c).await;
    let by_field = post(
        "chat",
        json!({"message": "Bisa kirim ke Bali?", "stream": true}),
    );
    let mut by_header = ask("Bisa kirim ke Bali?");
    by_header
        .headers_mut()
        .insert("accept", "text/event-stream".parse().unwrap());
    for request in [by_field, by_header] {
        let (kind, events) = events(&c, request).await;
        assert!(kind.starts_with("text/event-stream"), "{kind}");
        assert_eq!(names(&events), ["meta", "token", "token", "done"]);
        assert_eq!(events[0].1["found"], true);
        assert_eq!(events[0].1["sources"][0]["source"], "kirim.md");
        assert_eq!(events[1].1["text"], "Bisa, ");
        assert_eq!(
            events[3].1,
            json!({"answer": "Bisa, 3 hari.", "found": true})
        );
    }
    let (_, events) = events(
        &c,
        post(
            "chat",
            json!({"message": "Siapa presiden?", "stream": true}),
        ),
    )
    .await;
    assert_eq!(names(&events), ["meta", "token", "done"]);
    assert_eq!(events[2].1, json!({"answer": ASK_DETAIL, "found": false}));
}

#[tokio::test]
async fn the_marker_for_an_unknown_answer_never_reaches_a_streaming_client() {
    let c = chat(&[]);
    with_documents(&c).await;
    let ask_streamed = |reply: &[&str]| {
        *c.model.reply.lock().unwrap() = reply.iter().map(|p| p.to_string()).collect();
        post(
            "chat",
            json!({"message": "Bisa kirim ke Bali?", "stream": true}),
        )
    };
    let shown = |events: &[(String, Value)]| -> String {
        events
            .iter()
            .filter_map(|(_, data)| data["text"].as_str())
            .collect()
    };
    let asked_back = clarification(&["Pengiriman"]);
    let missed = json!({"answer": asked_back, "found": false});

    let request = ask_streamed(&["TIDAK", "_", "ADA"]);
    let (_, reply) = events(&c, request).await;
    assert_eq!(shown(&reply), asked_back);
    assert_eq!(reply.last().unwrap().1, missed);

    let request = ask_streamed(&["Berdasarkan itu, ", "TIDAK_ADA"]);
    let (_, reply) = events(&c, request).await;
    assert_eq!(shown(&reply), "Berdasarkan itu, ");
    assert_eq!(reply.last().unwrap().1, missed);

    // Awal yang mirip penanda hanya ditahan sebentar, tidak hilang.
    let request = ask_streamed(&["Stok TID", "AK habis, kirim t", "idak"]);
    let (_, reply) = events(&c, request).await;
    assert_eq!(shown(&reply), "Stok TIDAK habis, kirim tidak");
    assert_eq!(reply.last().unwrap().1["found"], true);
}

#[tokio::test]
async fn a_failing_model_is_reported_in_both_response_styles() {
    let c = chat(&[]);
    with_documents(&c).await;
    c.model.fail.store(true, Ordering::SeqCst);
    let (status, body) = call(&c.s, ask("Bisa kirim ke Bali?")).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (502, &json!("generation_failed"))
    );
    assert!(!body.to_string().contains("model rusak"), "{body}");
    let (_, events) = events(
        &c,
        post(
            "chat",
            json!({"message": "Bisa kirim ke Bali?", "stream": true}),
        ),
    )
    .await;
    assert_eq!(names(&events), ["meta", "error"]);
    assert_eq!(events[1].1["code"], "generation_failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_customer_who_leaves_stops_the_model_and_frees_the_slot() {
    let c = chat(&[]);
    with_documents(&c).await;
    c.model.endless.store(true, Ordering::SeqCst);

    let streaming = post(
        "chat",
        json!({"message": "Bisa kirim ke Bali?", "stream": true}),
    );
    drop(c.s.app.clone().oneshot(streaming).await.unwrap());
    until("aliran ditinggalkan", || {
        c.model.abandoned.load(Ordering::SeqCst) == 1
    })
    .await;

    let app = c.s.app.clone();
    let waiting = tokio::spawn(app.oneshot(ask("Bisa kirim ke Bali?")));
    until("model dipanggil", || {
        c.model.seen.lock().unwrap().len() == 2
    })
    .await;
    waiting.abort();
    until("permintaan ditinggalkan", || {
        c.model.abandoned.load(Ordering::SeqCst) == 2
    })
    .await;

    c.model.endless.store(false, Ordering::SeqCst);
    assert_eq!(call(&c.s, ask("Bisa kirim ke Bali?")).await.0, 200);
}

#[tokio::test]
async fn bad_chat_requests_are_refused() {
    let c = chat(&[]);
    let long = "a".repeat(2001);
    for body in [
        json!({}),
        json!({"message": "   "}),
        json!({"message": long}),
        json!({"message": "halo", "session_id": "ada spasi"}),
        json!({"message": "halo", "session_id": "a".repeat(65)}),
        json!({"message": "halo", "lain": true}),
    ] {
        let (status, answer) = call(&c.s, post("chat", body.clone())).await;
        assert_eq!(status, 422, "{body} {answer}");
        assert_eq!(answer["error"]["code"], "invalid_request");
    }
}

#[tokio::test]
async fn chatbot_endpoints_need_a_key() {
    let c = chat(&[]);
    let mut question = ask("halo");
    question.headers_mut().remove("x-api-key");
    let mut ingest = post("kb/ingest", json!({"title": "a", "text": "b"}));
    ingest.headers_mut().remove("x-api-key");
    let mut remove = delete("abc");
    remove.headers_mut().remove("x-api-key");
    for request in [question, ingest, remove, get("/api/v1/kb/list", None)] {
        let uri = request.uri().clone();
        assert_eq!(call(&c.s, request).await.0, 401, "{uri}");
    }
}

#[tokio::test]
async fn a_chatbot_that_is_off_or_not_ready_says_so_without_touching_speech() {
    let off = chat(&[("FSA_CHAT_ENABLED", "false")]);
    let (status, body) = call(&off.s, ask("halo")).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (503, &json!("chat_disabled"))
    );

    let s = service(&[]);
    for reason in ["loading", "model_missing"] {
        if reason != "loading" {
            s.state.set_chat_failed("model_missing");
        }
        for request in [ask("halo"), get("/api/v1/kb/list", Some("k1"))] {
            let (status, body) = call(&s, request).await;
            assert_eq!(
                (status, &body["error"]["code"]),
                (503, &json!("chat_unavailable"))
            );
            assert_eq!(body["error"]["details"]["reason"], reason);
        }
    }
    assert_eq!(call(&s, get("/api/v1/speech/ready", None)).await.0, 200);
}

#[tokio::test]
async fn many_files_together_may_exceed_the_default_body_limit() {
    let c = chat(&[]);
    let text = "kirim ".repeat(150_000);
    let names = ["a.md", "b.md", "c.md"];
    let parts: Vec<Part> = names
        .iter()
        .map(|n| Part::File("files", n, "text/markdown", text.as_bytes()))
        .collect();
    let (status, body) = call(&c.s, files(&parts)).await;
    assert_eq!(status, 200, "{}", body["error"]);
}

#[tokio::test]
async fn swagger_describes_the_chatbot_with_the_shapes_it_really_answers() {
    let c = chat(&[]);
    with_documents(&c).await;
    let (_, spec) = call(&c.s, get("/openapi.json", None)).await;
    for (path, method) in [
        ("/api/v1/chat", "post"),
        ("/api/v1/kb/ingest", "post"),
        ("/api/v1/kb/list", "get"),
        ("/api/v1/kb/{id}", "delete"),
    ] {
        let operation = &spec["paths"][path][method];
        assert!(operation.is_object(), "{method} {path}");
        assert_eq!(operation["security"], json!([{"ApiKey": []}]), "{path}");
    }
    let content = &spec["paths"]["/api/v1/kb/ingest"]["post"]["requestBody"]["content"];
    assert!(content["application/json"].is_object());
    assert_eq!(
        content["multipart/form-data"]["schema"]["properties"]["files"]["type"],
        "array"
    );
    let answers = &spec["paths"]["/api/v1/chat"]["post"]["responses"]["200"]["content"];
    assert!(answers["text/event-stream"].is_object());

    let schema = |name: &str| keys(&spec["components"]["schemas"][name]["properties"]);
    let (_, answer) = call(&c.s, ask("Bisa kirim ke Bali?")).await;
    // Tiga kunci tambahan hanya muncul pada percakapan bersuara.
    let mut shape = keys(&answer);
    shape.extend(["audio", "audio_error", "transcript"].map(String::from));
    shape.sort();
    assert_eq!(schema("ChatAnswer"), shape);
    assert_eq!(schema("ChatSource"), keys(&answer["sources"][0]));
    let list = listed(&c).await;
    assert_eq!(schema("Documents"), keys(&list));
    assert_eq!(schema("Document"), keys(&list["documents"][0]));
}
