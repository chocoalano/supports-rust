//! Binary sungguhan tanpa model rilis: versi, diagnosa, dan kegagalan start.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn command(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_esas-supports"));
    for (name, _) in std::env::vars().filter(|(n, _)| n.starts_with("FSA_")) {
        c.env_remove(name);
    }
    c.current_dir(dir)
        .env("FSA_MODEL_DIR", dir.join("models"))
        .env(
            "FSA_ORT_LIBRARY",
            dir.join("tidak-ada").join("libonnxruntime"),
        );
    c
}

fn run(c: &mut Command) -> (i32, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = c.output().unwrap();
    (
        status.code().unwrap_or(-1),
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )
}

fn workdir() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("folder dengan spasi dan ünïcode");
    std::fs::create_dir_all(dir.join("models")).unwrap();
    (temp, dir)
}

/// Model tiruan yang lolos pemeriksaan manifest.
fn fake_models(dir: &Path) {
    let mut whisper = 0x6767_6d6c_u32.to_le_bytes().to_vec();
    whisper.extend_from_slice(&51_865i32.to_le_bytes());
    let vad = b"bukan onnx".to_vec();
    let entry = |role: &str, format: &str, file: &str, bytes: &[u8]| {
        std::fs::write(dir.join("models").join(file), bytes).unwrap();
        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        serde_json::json!({"role": role, "name": role, "version": "uji", "format": format,
            "file": file, "size": bytes.len(), "sha256": digest, "source": "uji", "license": "MIT"})
    };
    let manifest = serde_json::json!({
        "schema": 1,
        "compatible_service": format!("{}.{}", env!("CARGO_PKG_VERSION_MAJOR"), env!("CARGO_PKG_VERSION_MINOR")),
        "models": [entry("whisper", "ggml", "w.bin", &whisper), entry("vad", "onnx", "v.onnx", &vad)],
    });
    std::fs::write(dir.join("models/manifest.json"), manifest.to_string()).unwrap();
}

fn doctor(dir: &Path) -> (i32, Value) {
    let (code, stdout, stderr) = run(command(dir).args(["doctor", "--json"]));
    let report = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}{stderr}"));
    (code, report)
}

#[test]
fn version_names_the_commit_and_target() {
    let (_t, dir) = workdir();
    let (code, stdout, _) = run(command(&dir).arg("--version"));
    assert_eq!(code, 0);
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")), "{stdout}");
    assert!(
        stdout.contains("commit ") && stdout.contains(std::env::consts::ARCH),
        "{stdout}"
    );
}

#[test]
fn doctor_tells_missing_and_corrupt_models_apart() {
    let (_t, dir) = workdir();
    let (code, report) = doctor(&dir);
    assert_eq!(code, 1);
    assert_eq!(report["ok"], false);
    assert_eq!(report["models"]["reason"], "model_not_provisioned");
    assert!(
        report["target"]
            .as_str()
            .unwrap()
            .contains(std::env::consts::ARCH)
    );

    fake_models(&dir);
    std::fs::write(dir.join("models/w.bin"), b"rusak").unwrap();
    assert_eq!(doctor(&dir).1["models"]["reason"], "model_not_verified");
}

#[test]
fn doctor_tells_a_library_that_will_not_load_apart_from_models() {
    let (_t, dir) = workdir();
    fake_models(&dir);
    let (code, report) = doctor(&dir);
    assert_eq!(code, 1);
    assert_eq!(report["models"]["ok"], true, "{report}");
    assert_eq!(report["runtime"]["ok"], false);
    assert_eq!(report["runtime"]["reason"], "engine_not_installed");
    assert!(
        report["runtime"]["library"]
            .as_str()
            .unwrap()
            .contains("tidak-ada")
    );

    let (code, stdout, _) = run(command(&dir).arg("doctor"));
    assert_eq!(code, 1);
    assert!(
        stdout.contains("engine_not_installed") && stdout.contains("TIDAK SIAP"),
        "{stdout}"
    );
}

#[test]
fn bad_configuration_exits_2_naming_the_variable() {
    let (_t, dir) = workdir();
    for sub in ["serve", "doctor"] {
        let (code, _, stderr) = run(command(&dir)
            .arg(sub)
            .env("FSA_STT_MAX_CONCURRENT", "banyak"));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("FSA_STT_MAX_CONCURRENT"), "{stderr}");
    }
    let (code, _, stderr) = run(command(&dir).args(["--config", "tidak-ada.env", "doctor"]));
    assert_eq!(code, 2);
    assert!(stderr.contains("tidak-ada.env"), "{stderr}");
}

#[test]
fn a_config_file_is_read_and_the_environment_wins() {
    let (_t, dir) = workdir();
    let file = dir.join("pengaturan ku.env");
    std::fs::write(&file, "FSA_LISTEN_ADDR=127.0.0.1:1111\nFSA_API_KEYS=a:b\n").unwrap();
    let report = |c: &mut Command| -> Value { serde_json::from_str(&run(c).1).unwrap() };
    let got = report(
        command(&dir)
            .arg("--config")
            .arg(&file)
            .args(["doctor", "--json"]),
    );
    assert_eq!(
        (got["listen"].as_str(), got["api_keys"].as_u64()),
        (Some("127.0.0.1:1111"), Some(1))
    );
    let got = report(
        command(&dir)
            .env("FSA_LISTEN_ADDR", "127.0.0.1:2222")
            .arg("--config")
            .arg(&file)
            .args(["doctor", "--json"]),
    );
    assert_eq!(got["listen"], "127.0.0.1:2222");
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn get(address: &str, path: &str) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect(address).ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).ok()?;
    let mut rest = String::new();
    reader.read_to_string(&mut rest).ok()?;
    Some((status.split_whitespace().nth(1)?.parse().ok()?, rest))
}

#[test]
fn a_taken_port_exits_3_with_the_address() {
    let (_t, dir) = workdir();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let (code, _, stderr) = run(command(&dir).arg("serve").env("FSA_LISTEN_ADDR", &address));
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains(&address), "{stderr}");
}

#[test]
fn without_models_the_service_is_live_but_not_ready() {
    let (_t, dir) = workdir();
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let _server = Server(
        command(&dir)
            .arg("serve")
            .env("FSA_LISTEN_ADDR", &address)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let started = Instant::now();
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "tidak pernah menjawab"
        );
        if let Some((503, body)) = get(&address, "/api/v1/speech/ready")
            && body.contains("model_not_provisioned")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(get(&address, "/api/v1/health").unwrap().0, 200);
}

fn free_address() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

fn wait_in_file(path: &Path, needle: &str) -> String {
    let started = Instant::now();
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.contains(needle) {
            return text;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "tidak ada '{needle}' di log: {text}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_log_file_keeps_what_a_background_service_would_lose() {
    let (_temp, dir) = workdir();
    let log = dir.join("log baru").join("layanan.log");
    let address = free_address();
    let serve = |address: &str| {
        let mut c = command(&dir);
        c.arg("serve")
            .env("FSA_LISTEN_ADDR", address)
            .env("FSA_LOG_FILE", &log)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    };
    let _first = Server(serve(&address).spawn().unwrap());
    wait_in_file(&log, "listening");

    // Port sudah dipakai: sebabnya harus tercatat, dan log lama tidak ditimpa.
    let (code, _, _) = run(&mut serve(&address));
    assert_eq!(code, 3);
    let text = wait_in_file(&log, &address);
    assert!(text.contains("tidak bisa memakai alamat"), "{text}");
    assert!(text.contains("listening"), "{text}");
}

#[test]
fn an_oversized_log_file_is_set_aside_at_start() {
    let (_temp, dir) = workdir();
    let log = dir.join("layanan.log");
    std::fs::write(&log, vec![b'x'; 11 * 1024 * 1024]).unwrap();
    let server = Server(
        command(&dir)
            .arg("serve")
            .env("FSA_LISTEN_ADDR", free_address())
            .env("FSA_LOG_FILE", &log)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let text = wait_in_file(&log, "listening");
    drop(server);
    assert!(text.len() < 100_000);
    assert!(std::fs::metadata(dir.join("layanan.log.1")).unwrap().len() > 10 * 1024 * 1024);
}

#[test]
fn a_service_with_a_log_file_records_its_cpu_and_ram_beside_it() {
    let (_temp, dir) = workdir();
    let log = dir.join("log").join("layanan.log");
    let server = Server(
        command(&dir)
            .arg("serve")
            .env("FSA_LISTEN_ADDR", free_address())
            .env("FSA_LOG_FILE", &log)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    // Baris judul lalu sampel pertama, yang diambil beberapa detik setelah start.
    let usage = dir.join("log").join("penggunaan.csv");
    let text = wait_in_file(&usage, "Z,");
    drop(server);
    let samples = esas_supports_rust::usage::read_since(&usage, 0);
    assert!(!samples.is_empty(), "{text}");
    assert!(samples[0].service_mb > 0 && samples[0].total_mb > samples[0].service_mb);
}

#[test]
fn a_chatbot_without_its_models_says_why_and_leaves_speech_alone() {
    let (_t, dir) = workdir();
    fake_models(&dir);
    let (_, report) = doctor(&dir);
    assert_eq!(report["models"]["ok"], true, "{report}");
    assert_eq!(report["chat"]["ok"], false, "{report}");
    assert_eq!(report["chat"]["reason"], "model_incompatible");
    let (_, stdout, _) = run(command(&dir)
        .args(["doctor", "--json"])
        .env("FSA_CHAT_ENABLED", "false"));
    let off: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(off["chat"]["ok"], true, "{off}");

    let address = free_address();
    let _server = Server(
        command(&dir)
            .arg("serve")
            .env("FSA_LISTEN_ADDR", &address)
            .env("FSA_DEBUG", "true")
            .env("FSA_KB_DIR", dir.join("kb"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let started = Instant::now();
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "alasan chatbot tidak pernah muncul"
        );
        if let Some((503, body)) = get(&address, "/api/v1/kb/list")
            && body.contains("model_incompatible")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_voice_without_its_models_says_why_and_leaves_recognition_alone() {
    let (_t, dir) = workdir();
    fake_models(&dir);
    let (_, report) = doctor(&dir);
    assert_eq!(report["models"]["ok"], true, "{report}");
    assert_eq!(report["tts"]["ok"], false, "{report}");
    assert_eq!(report["tts"]["reason"], "model_incompatible");
    let (_, stdout, _) = run(command(&dir)
        .args(["doctor", "--json"])
        .env("FSA_TTS_ENABLED", "false"));
    let off: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(off["tts"]["ok"], true, "{off}");

    let address = free_address();
    let _server = Server(
        command(&dir)
            .arg("serve")
            .env("FSA_LISTEN_ADDR", &address)
            .env("FSA_CHAT_ENABLED", "false")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let started = Instant::now();
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "alasan suara tidak pernah muncul"
        );
        if let Some((_, body)) = get(&address, "/api/v1/speech/ready")
            && body.contains(r#""reason":"model_incompatible""#)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
