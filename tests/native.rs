//! Inferensi sungguhan: whisper.cpp + Silero VAD dengan model rilis.
//!
//! Butuh `scripts/fetch_assets.py runtime` dan `models`. Jalankan:
//! `cargo test --release --test native -- --ignored`

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use esas_supports_rust::audio::{SAMPLE_RATE, read_wav};
use esas_supports_rust::config::Settings;
use esas_supports_rust::engine::{Engine, EngineError, Recognition};
use esas_supports_rust::whisper::WhisperEngine;

const ID_WORDS: &str =
    "walau ada tiga orang di dalam rumah yang ditabrak mobil tak satu pun yang cedera";
const EN_WORDS: &str =
    "when you call someone who is thousands of miles away you are using a satellite";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn runtime_library() -> PathBuf {
    if let Ok(path) = std::env::var("FSA_ORT_LIBRARY") {
        return path.into();
    }
    let name = if cfg!(windows) {
        "onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "lib/libonnxruntime.dylib"
    } else {
        "lib/libonnxruntime.so"
    };
    let triple = if cfg!(windows) {
        "x86_64-pc-windows-msvc"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(target_os = "macos") {
        "x86_64-apple-darwin"
    } else {
        "x86_64-unknown-linux-gnu"
    };
    root().join("vendor/onnxruntime").join(triple).join(name)
}

fn engine() -> &'static WhisperEngine {
    static ENGINE: OnceLock<WhisperEngine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let library = runtime_library().to_string_lossy().into_owned();
        let settings = Settings::load(
            &|name| match name {
                "FSA_ORT_LIBRARY" => Some(library.clone()),
                "FSA_MODEL_DIR" => std::env::var("FSA_MODEL_DIR").ok(),
                _ => None,
            },
            root(),
        )
        .unwrap();
        WhisperEngine::load(&settings)
            .expect("model dan runtime harus tersedia")
            .0
    })
}

fn fixture(name: &str) -> Vec<f32> {
    read_wav(&root().join("tests/fixtures").join(name), 600.0).unwrap()
}

fn recognize(samples: &[f32], language: Option<&str>) -> Recognition {
    engine()
        .recognize(samples, language, &Arc::new(AtomicBool::new(false)))
        .unwrap()
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Porsi kata rujukan yang muncul di hasil.
fn recall(got: &Recognition, reference: &str) -> f64 {
    let text = got
        .segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let heard = words(&text);
    let wanted = words(reference);
    wanted.iter().filter(|w| heard.contains(w)).count() as f64 / wanted.len() as f64
}

fn assert_ordered_within(got: &Recognition, samples: &[f32]) {
    let duration = samples.len() as f64 / SAMPLE_RATE as f64;
    let mut previous = 0.0;
    for s in &got.segments {
        assert!(s.start >= previous && s.end >= s.start, "{got:?}");
        assert!(s.end <= duration + 0.001, "{got:?} > {duration}");
        previous = s.start;
    }
}

#[test]
#[ignore = "butuh model rilis"]
fn indonesian_from_16k_mono_and_44k_stereo() {
    for name in ["id-16k.wav", "id-44k-stereo.wav"] {
        let samples = fixture(name);
        let got = recognize(&samples, Some("id"));
        assert!(recall(&got, ID_WORDS) >= 0.8, "{name}: {got:?}");
        assert_eq!(got.language.as_deref(), Some("id"));
        assert_eq!(got.language_probability, None);
        assert_ordered_within(&got, &samples);
    }
}

#[test]
#[ignore = "butuh model rilis"]
fn english_from_16k_and_48k() {
    for name in ["en-16k.wav", "en-48k.wav"] {
        let samples = fixture(name);
        let got = recognize(&samples, Some("en"));
        assert!(recall(&got, EN_WORDS) >= 0.8, "{name}: {got:?}");
        assert_ordered_within(&got, &samples);
    }
}

#[test]
#[ignore = "butuh model rilis"]
fn the_language_is_detected_when_not_given() {
    let got = recognize(&fixture("id-16k.wav"), None);
    assert_eq!(got.language.as_deref(), Some("id"), "{got:?}");
    assert!(got.language_probability.unwrap() > 0.5);
}

#[test]
#[ignore = "butuh model rilis"]
fn silence_yields_no_speech() {
    let silence = vec![0.0; 10 * SAMPLE_RATE as usize];
    let got = recognize(&silence, None);
    assert!(got.segments.is_empty() && got.language.is_none(), "{got:?}");
    let got = recognize(&silence, Some("id"));
    assert!(got.segments.is_empty(), "{got:?}");
}

#[test]
#[ignore = "butuh model rilis"]
fn timestamps_stay_on_the_original_timeline_across_a_long_pause() {
    let speech = fixture("id-16k.wav");
    let pause = 20.0;
    let mut samples = speech.clone();
    samples.extend(vec![0.0; (pause * SAMPLE_RATE as f64) as usize]);
    samples.extend(&speech);
    let first = speech.len() as f64 / SAMPLE_RATE as f64;

    let got = recognize(&samples, Some("id"));
    assert_ordered_within(&got, &samples);
    let later: Vec<_> = got
        .segments
        .iter()
        .filter(|s| s.start > first + 1.0)
        .collect();
    assert!(!later.is_empty(), "{got:?}");
    // Ucapan kedua dimulai setelah jeda (dikurangi bantalan VAD 400 ms).
    assert!(later[0].start >= first + pause - 0.5, "{got:?}");
}

#[test]
#[ignore = "butuh model rilis"]
fn a_cancelled_job_stops_early() {
    let speech = fixture("id-16k.wav");
    let samples: Vec<f32> = std::iter::repeat_n(speech, 40).flatten().collect();
    engine();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let started = Instant::now();
    let killer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        flag.store(true, Ordering::Relaxed);
    });
    let got = engine().recognize(&samples, Some("id"), &cancel);
    killer.join().unwrap();
    assert!(matches!(got, Err(EngineError::Cancelled)), "{got:?}");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

struct Server(std::process::Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn post(address: &str, wav: &[u8]) -> std::net::TcpStream {
    use std::io::Write;
    let mut body = b"--B\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n".to_vec();
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n--B--\r\n");
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    write!(
        stream,
        "POST /api/v1/speech/transcribe HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-API-Key: k\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(&body).unwrap();
    stream
}

fn answer(mut stream: std::net::TcpStream) -> String {
    use std::io::Read;
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

/// 16 kHz mono PCM 16-bit.
fn wav(samples: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut out =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data"
            .to_vec();
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

#[test]
#[ignore = "butuh model rilis"]
fn a_disconnected_client_frees_the_only_slot() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let elsewhere = tempfile::tempdir().unwrap();
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_esas-supports"))
        .arg("serve")
        .current_dir(elsewhere.path())
        .env("FSA_LISTEN_ADDR", &address)
        .env("FSA_API_KEYS", "uji:k")
        .env("FSA_STT_MAX_CONCURRENT", "1")
        .env("FSA_STT_MAX_QUEUED", "0")
        .env("FSA_STT_DEFAULT_LANGUAGE", "id")
        .env("FSA_ORT_LIBRARY", runtime_library())
        .env("FSA_MODEL_DIR", root().join("models"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let _server = Server(child);
    let log = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = log.clone();
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            let mut log = sink.lock().unwrap();
            log.push_str(&line);
            log.push('\n');
        }
    });
    let wait_for = |needle: &str| {
        let started = Instant::now();
        while !log.lock().unwrap().contains(needle) {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "tidak ada '{needle}':\n{}",
                log.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_for("engine ready");

    let speech = fixture("id-16k.wav");
    let long: Vec<f32> = std::iter::repeat_n(speech.clone(), 40).flatten().collect();
    let first = post(&address, &wav(&long));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(answer(post(&address, &wav(&speech))).contains("\"code\":\"busy\""));
    drop(first);
    wait_for("request abandoned");

    // Kerja native berhenti di titik batalnya, lalu slot bebas lagi.
    let started = Instant::now();
    let text = loop {
        let text = answer(post(&address, &wav(&speech)));
        if !text.contains("\"code\":\"busy\"") {
            break text;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "slot tidak pernah bebas"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.to_lowercase().contains("rumah"), "{text}");
    assert!(
        !log.lock().unwrap().to_lowercase().contains("rumah"),
        "log memuat transkrip"
    );
}
