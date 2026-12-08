//! Uji kontrak text-to-speech dengan mesin suara tiruan.

use super::*;
use crate::tts::{Pcm, Synthesizer};

#[derive(Default)]
pub(super) struct Voice {
    /// (teks, suara, kecepatan) tiap panggilan.
    pub seen: Mutex<Vec<(String, String, f32)>>,
    pub fail: AtomicBool,
}

impl Synthesizer for Voice {
    fn synthesize(
        &self,
        text: &str,
        voice: &str,
        speed: f32,
        _cancel: &AtomicBool,
    ) -> Result<Pcm, String> {
        self.seen
            .lock()
            .unwrap()
            .push((text.to_string(), voice.to_string(), speed));
        if self.fail.load(Ordering::SeqCst) {
            return Err("suara rusak".into());
        }
        Ok(Pcm {
            samples: sine(440.0, 44_100, 0.1)
                .into_iter()
                .map(|s| f32::from(s) / 32_768.0)
                .collect(),
            rate: 44_100,
        })
    }
}

pub(super) fn is_mp3(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3") || (bytes.len() > 2 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0)
}

fn speaking(env: &[(&str, &str)]) -> (Service, Arc<Voice>) {
    let s = service(env);
    let voice = Arc::new(Voice::default());
    s.state.set_tts_ready(voice.clone());
    (s, voice)
}

fn say(body: Value) -> Request<Body> {
    Request::post("/api/v1/speech/synthesize")
        .header("X-API-Key", "k1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn audio(s: &Service, request: Request<Body>) -> (u16, String, Vec<u8>) {
    let response = s.app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let kind = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, kind, bytes.to_vec())
}

async fn refused(s: &Service, request: Request<Body>) -> (u16, String) {
    let (status, body) = call(s, request).await;
    let code = body["error"]["code"].as_str().unwrap_or_default().into();
    (status, code)
}

#[tokio::test]
async fn a_text_comes_back_as_mp3_in_the_chosen_voice_and_rate() {
    let (s, voice) = speaking(&[]);
    let (status, kind, bytes) = audio(
        &s,
        say(json!({"text": "  Halo  ", "voice": "id_female", "rate": "+50%", "volume": "-10%"})),
    )
    .await;
    assert_eq!((status, kind.as_str()), (200, "audio/mpeg"));
    assert!(is_mp3(&bytes));
    assert_eq!(
        audio(&s, say(json!({"text": "Hai", "voice": " "}))).await.0,
        200
    );
    let seen = voice.seen.lock().unwrap().clone();
    assert_eq!(seen[0], ("Halo".into(), "id_female".into(), 1.5));
    assert_eq!(seen[1], ("Hai".into(), "default".into(), 1.0));
}

#[tokio::test]
async fn bad_requests_never_reach_the_voice() {
    let (s, voice) = speaking(&[]);
    for body in [
        json!({"text": "   "}),
        json!({"text": "a", "rate": "10"}),
        json!({"text": "a", "volume": "+101%"}),
        json!({"text": "a", "format": "wav"}),
    ] {
        assert_eq!(
            refused(&s, say(body.clone())).await,
            (422, "invalid_request".into()),
            "{body}"
        );
    }
    assert_eq!(
        refused(&s, say(json!({"text": "a", "voice": "bob"}))).await,
        (422, "voice_not_available".into())
    );
    assert_eq!(
        refused(&s, say(json!({"text": "a".repeat(3001)}))).await,
        (413, "payload_too_large".into())
    );
    assert!(voice.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_voice_may_be_loading_broken_or_switched_off() {
    let s = service(&[]);
    let (status, body) = call(&s, say(json!({"text": "a"}))).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (503, Some("speech_engine_unavailable"))
    );
    assert_eq!(body["error"]["details"]["reason"], "loading");
    s.state.set_tts_failed("model_not_provisioned");
    let (_, body) = call(&s, say(json!({"text": "a"}))).await;
    assert_eq!(body["error"]["details"]["reason"], "model_not_provisioned");

    let (s, voice) = speaking(&[]);
    voice.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        refused(&s, say(json!({"text": "a"}))).await,
        (502, "speech_provider_failed".into())
    );

    let (s, _) = speaking(&[("FSA_TTS_ENABLED", "false")]);
    assert_eq!(
        refused(&s, say(json!({"text": "a"}))).await,
        (503, "tts_disabled".into())
    );
}

#[tokio::test]
async fn voices_capabilities_and_readiness_describe_the_voice() {
    let (s, _) = speaking(&[("FSA_TTS_DEFAULT_VOICE", "id_female")]);
    let (status, body) = call(&s, get("/api/v1/speech/voices", Some("k1"))).await;
    assert_eq!(status, 200);
    assert_eq!(body["default_voice"], "id_female");
    let ids: Vec<_> = body["voices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["default", "id_male", "id_female"]);

    let (_, body) = call(&s, get("/api/v1/speech/capabilities", Some("k1"))).await;
    assert_eq!(body["tts"]["enabled"], true);
    assert_eq!(body["tts"]["provider"], "supertonic");
    assert_eq!(body["tts"]["max_text_chars"], 3000);
    assert_eq!(body["tts"]["rate"], json!({"min": -100, "max": 100}));

    let (_, body) = call(&s, get("/api/v1/speech/ready", None)).await;
    assert_eq!(
        body["tts"],
        json!({"enabled": true, "ready": true, "reason": null})
    );
}
