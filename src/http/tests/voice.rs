//! Suara pada percakapan: bicara lewat `audio`, dijawab dengan MP3.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::chat::{Chat, chat, post, with_documents};
use super::tts::{Voice, is_mp3};
use super::*;

fn voiced(env: &[(&str, &str)]) -> (Chat, Arc<Voice>) {
    let c = chat(env);
    let voice = Arc::new(Voice::default());
    c.s.state.set_tts_ready(voice.clone());
    (c, voice)
}

pub(super) fn hears(s: &Service, text: &str) {
    *s.engine.answer.lock().unwrap() = Recognition {
        segments: (!text.is_empty())
            .then(|| Segment {
                start: 0.0,
                end: 1.0,
                text: text.into(),
            })
            .into_iter()
            .collect(),
        ..Recognition::default()
    };
}

/// Permintaan multipart berisi rekaman satu detik ke `path`.
pub(super) fn spoken(path: &str, extra: &[(&str, &str)]) -> Request<Body> {
    let mut request = audio_request(extra);
    *request.uri_mut() = format!("/api/v1/{path}").parse().unwrap();
    request
}

fn mp3_of(value: &Value) -> bool {
    value["mime"] == "audio/mpeg"
        && STANDARD
            .decode(value["base64"].as_str().unwrap_or_default())
            .is_ok_and(|bytes| is_mp3(&bytes))
}

#[tokio::test]
async fn a_spoken_question_is_transcribed_answered_and_read_aloud() {
    let (c, voice) = voiced(&[]);
    with_documents(&c).await;
    hears(&c.s, "kirim ke Bali berapa lama");
    let request = spoken("chat", &[("speak", "true"), ("voice", "id_female")]);
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["transcript"], "kirim ke Bali berapa lama");
    assert_eq!(body["answer"], "Bisa, 3 hari.");
    assert!(mp3_of(&body["audio"]), "{body}");
    let seen = voice.seen.lock().unwrap().clone();
    assert_eq!(seen, [("Bisa, 3 hari.".into(), "id_female".into(), 1.0)]);
}

#[tokio::test]
async fn a_written_question_is_spoken_only_when_asked() {
    let (c, voice) = voiced(&[]);
    with_documents(&c).await;
    let (_, body) = call(&c.s, post("chat", json!({"message": "kirim?"}))).await;
    assert!(body.get("audio").is_none() && body.get("transcript").is_none());
    assert!(voice.seen.lock().unwrap().is_empty());
    let request = post("chat", json!({"message": "kirim?", "speak": true}));
    let (_, body) = call(&c.s, request).await;
    assert!(mp3_of(&body["audio"]), "{body}");

    // Jawaban tidak dibuang hanya karena suaranya gagal.
    voice.fail.store(true, Ordering::SeqCst);
    let request = post("chat", json!({"message": "kirim?", "speak": true}));
    let (status, body) = call(&c.s, request).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["answer"], "Bisa, 3 hari.");
    assert_eq!(body["audio_error"], "speech_provider_failed");
    assert!(body.get("audio").is_none());
}

#[tokio::test]
async fn silence_and_confused_input_never_reach_the_model() {
    let (c, _) = voiced(&[]);
    with_documents(&c).await;
    hears(&c.s, "");
    let (status, body) = call(&c.s, spoken("chat", &[])).await;
    assert_eq!((status, &body["error"]["code"]), (422, &json!("no_speech")));
    hears(&c.s, "kirim");
    for request in [
        spoken("chat", &[("message", "kirim")]),
        spoken("chat", &[("lain", "x")]),
        post("chat", json!({"message": "kirim", "lain": 1})),
        post("chat", json!({"message": "kirim", "speak": "mungkin"})),
        post("chat", json!({})),
    ] {
        let (status, body) = call(&c.s, request).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (422, &json!("invalid_request")),
            "{body}"
        );
    }
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn asking_for_a_voice_that_is_not_there_is_refused_before_answering() {
    let c = chat(&[]);
    with_documents(&c).await;
    let request = post("chat", json!({"message": "kirim?", "speak": true}));
    let (status, body) = call(&c.s, request).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (503, &json!("speech_engine_unavailable"))
    );
    assert!(c.model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_streamed_answer_is_spoken_one_sentence_at_a_time() {
    let (c, voice) = voiced(&[]);
    with_documents(&c).await;
    *c.model.reply.lock().unwrap() = vec![
        "Bisa. Dikirim ".into(),
        "pukul 14.".into(),
        "00 besok".into(),
    ];
    let request = post(
        "chat",
        json!({"message": "kirim?", "stream": true, "speak": true}),
    );
    let response = c.s.app.clone().oneshot(request).await.unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let events: Vec<(&str, Value)> = text
        .split("\n\n")
        .filter_map(|block| {
            let name = block.lines().find_map(|l| l.strip_prefix("event: "))?;
            let data = block.lines().find_map(|l| l.strip_prefix("data: "))?;
            Some((name, serde_json::from_str(data).unwrap()))
        })
        .collect();
    let audio: Vec<&Value> = events
        .iter()
        .filter(|(name, _)| *name == "audio")
        .map(|(_, data)| data)
        .collect();
    assert_eq!(audio.len(), 2, "{text}");
    assert_eq!(audio[0]["index"], 0);
    assert!(mp3_of(audio[1]));
    assert_eq!(events.last().unwrap().0, "done");
    let said: Vec<String> = voice
        .seen
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.0.clone())
        .collect();
    assert_eq!(said, ["Bisa.", "Dikirim pukul 14.00 besok"]);
}
