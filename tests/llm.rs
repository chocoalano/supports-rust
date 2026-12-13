//! Uji proses model bahasa. Tanpa harness bawaan: biner uji ini sekaligus berperan sebagai
//! `llama-server` tiruan ketika dijalankan dengan argumen server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use esas_supports_rust::rag::assistant::{Generator, Message};
use esas_supports_rust::rag::llm::{LlamaServer, Options};

// ---------------------------------------------------------------------------------------
// Server tiruan. Perilakunya dibaca dari isi berkas "model".

fn value_of(args: &[String], name: &str) -> Option<String> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).cloned()
}

fn read_request(stream: &TcpStream) -> Option<(String, Vec<String>, String)> {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            break;
        }
        headers.push(line.trim().to_lowercase());
    }
    let length = headers
        .iter()
        .find_map(|h| h.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((first, headers, String::from_utf8_lossy(&body).into_owned()))
}

fn respond(mut stream: &TcpStream, status: &str, kind: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn delta(text: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]}}\n\n")
}

fn fake_server(args: &[String]) {
    let model = PathBuf::from(value_of(args, "--model").expect("--model"));
    let mode = std::fs::read_to_string(&model).unwrap();
    std::fs::write(model.with_extension("args"), args.join("\n")).unwrap();
    if mode == "crash" {
        eprintln!("gagal memuat model");
        std::process::exit(3);
    }
    let key = std::env::var("LLAMA_API_KEY").expect("LLAMA_API_KEY");
    std::fs::write(model.with_extension("key"), &key).unwrap();
    let address = format!(
        "{}:{}",
        value_of(args, "--host").unwrap(),
        value_of(args, "--port").unwrap()
    );
    let listener = TcpListener::bind(address).unwrap();
    let mut not_ready = if mode == "slow" { 3 } else { 0 };
    for stream in listener.incoming().flatten() {
        let Some((first, headers, body)) = read_request(&stream) else {
            continue;
        };
        if first.starts_with("GET /health") {
            if not_ready > 0 {
                not_ready -= 1;
                respond(&stream, "503 Service Unavailable", "application/json", "{}");
            } else {
                respond(&stream, "200 OK", "application/json", "{\"status\":\"ok\"}");
            }
            continue;
        }
        let expected = format!("authorization: bearer {}", key.to_lowercase());
        if !headers.contains(&expected) {
            respond(&stream, "401 Unauthorized", "application/json", "{}");
            continue;
        }
        std::fs::write(model.with_extension("body"), body).unwrap();
        if mode == "json" || mode == "garbled" {
            let content = match mode.as_str() {
                "json" => "{\\\"sama\\\":true}",
                _ => "{\\\"sama\\\":",
            };
            let reply = format!("{{\"choices\":[{{\"message\":{{\"content\":\"{content}\"}}}}]}}");
            respond(&stream, "200 OK", "application/json", &reply);
            continue;
        }
        if mode == "error" {
            respond(
                &stream,
                "500 Internal Server Error",
                "application/json",
                "{}",
            );
            continue;
        }
        let mut out = &stream;
        write!(
            out,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let role =
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null}}]}\n\n";
        let _ = out.write_all(role.as_bytes());
        match mode.as_str() {
            "endless" => {
                while out.write_all(delta("lagi ").as_bytes()).is_ok() {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            "cut" => {
                let _ = out.write_all(delta("Setengah").as_bytes());
            }
            _ => {
                let _ = out.write_all(delta("Halo").as_bytes());
                let _ = out.write_all(delta(" pelanggan\\n").as_bytes());
                let _ = out.write_all(
                    b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                );
            }
        }
        if mode == "once" {
            drop(stream);
            std::process::exit(0);
        }
    }
}

// ---------------------------------------------------------------------------------------

struct Setup {
    server: LlamaServer,
    model: PathBuf,
    _dir: tempfile::TempDir,
}

fn options(model: &Path) -> Options {
    Options {
        server: std::env::current_exe().unwrap(),
        model: model.to_path_buf(),
        context: 4096,
        threads: 3,
        gpu: false,
        max_tokens: 123,
        log_file: Some(model.with_extension("log")),
        startup: Duration::from_secs(20),
    }
}

fn setup(mode: &str) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("model.gguf");
    std::fs::write(&model, mode).unwrap();
    Setup {
        server: LlamaServer::new(options(&model)),
        model,
        _dir: dir,
    }
}

fn question() -> Vec<Message> {
    vec![Message {
        role: "user",
        content: "Halo \"kak\"?".into(),
    }]
}

fn ask(server: &LlamaServer) -> Result<String, String> {
    let mut answer = String::new();
    server.generate(&question(), &mut |part| {
        answer.push_str(part);
        true
    })?;
    Ok(answer)
}

fn alive(pid: u32) -> bool {
    let mut system = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    system
        .process(pid)
        .is_some_and(|p| p.status() != sysinfo::ProcessStatus::Zombie)
}

fn gone(pid: u32) -> bool {
    let started = Instant::now();
    while alive(pid) {
        if started.elapsed() > Duration::from_secs(5) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

fn it_starts_on_the_first_question_and_is_reused() {
    let s = setup("ok");
    assert_eq!(s.server.pid(), None);
    assert_eq!(ask(&s.server).unwrap(), "Halo pelanggan\n");
    let first = s.server.pid().unwrap();
    assert_eq!(ask(&s.server).unwrap(), "Halo pelanggan\n");
    assert_eq!(s.server.pid(), Some(first));

    let args = std::fs::read_to_string(s.model.with_extension("args")).unwrap();
    let args: Vec<String> = args.lines().map(String::from).collect();
    for (name, value) in [
        ("--host", "127.0.0.1"),
        ("--ctx-size", "4096"),
        ("--threads", "3"),
        ("--parallel", "1"),
        ("--reasoning", "off"),
        ("--device", "none"),
    ] {
        assert_eq!(value_of(&args, name).as_deref(), Some(value), "{name}");
    }
    assert!(args.iter().any(|a| a == "--offline"), "{args:?}");
    assert!(args.iter().any(|a| a == "--no-ui"), "{args:?}");
    // Argumen proses terbaca pengguna lain, jadi key tidak boleh ada di sana.
    let key = std::fs::read_to_string(s.model.with_extension("key")).unwrap();
    assert!(key.len() >= 32);
    assert!(!args.iter().any(|a| a.contains(&key)), "{args:?}");

    let body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(s.model.with_extension("body")).unwrap()).unwrap();
    assert_eq!(body["messages"][0]["content"], "Halo \"kak\"?");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 123);
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
}

fn with_the_gpu_on_the_device_is_left_to_llama_server() {
    let s = setup("ok");
    let server = LlamaServer::new(Options {
        gpu: true,
        ..options(&s.model)
    });
    ask(&server).unwrap();
    let args = std::fs::read_to_string(s.model.with_extension("args")).unwrap();
    assert!(!args.lines().any(|a| a == "--device"), "{args}");
}

fn it_waits_until_the_model_has_loaded() {
    let s = setup("slow");
    assert_eq!(ask(&s.server).unwrap(), "Halo pelanggan\n");
}

fn stopping_or_dropping_ends_the_process() {
    let s = setup("ok");
    ask(&s.server).unwrap();
    let pid = s.server.pid().unwrap();
    assert!(alive(pid));
    s.server.stop();
    assert!(gone(pid), "masih hidup sesudah stop");
    assert_eq!(s.server.pid(), None);
    // Sesudah dihentikan, tidak dijalankan lagi: layanan sedang berhenti.
    assert!(ask(&s.server).is_err());
    assert_eq!(s.server.pid(), None);

    let s = setup("ok");
    ask(&s.server).unwrap();
    let pid = s.server.pid().unwrap();
    drop(s);
    assert!(gone(pid), "masih hidup sesudah dijatuhkan");
}

fn a_process_that_died_is_started_again() {
    let s = setup("once");
    ask(&s.server).unwrap();
    let first = s.server.pid().unwrap();
    assert!(gone(first));
    assert_eq!(ask(&s.server).unwrap(), "Halo pelanggan\n");
    assert_ne!(s.server.pid(), Some(first));
}

fn a_listener_that_leaves_ends_the_answer() {
    let s = setup("endless");
    let mut seen = 0;
    s.server
        .generate(&question(), &mut |_| {
            seen += 1;
            seen < 3
        })
        .unwrap();
    assert_eq!(seen, 3);
}

fn failures_are_errors_not_short_answers() {
    for mode in ["error", "cut", "crash"] {
        let s = setup(mode);
        let started = Instant::now();
        let error = ask(&s.server).unwrap_err();
        assert!(!error.is_empty(), "{mode}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{mode}: {error}"
        );
    }
    let s = setup("crash");
    ask(&s.server).unwrap_err();
    let log = std::fs::read_to_string(s.model.with_extension("log")).unwrap();
    assert!(log.contains("gagal memuat model"), "{log}");

    let mut missing = options(&s.model);
    missing.server = s.model.with_file_name("tidak-ada");
    let error = ask(&LlamaServer::new(missing)).unwrap_err();
    assert!(error.contains("tidak-ada"), "{error}");
}

fn a_structured_answer_is_asked_with_its_schema_and_parsed() {
    let schema = serde_json::json!({"type": "object"});
    let s = setup("json");
    let value = s.server.structured(&question(), &schema, 0.0, 200).unwrap();
    assert_eq!(value["sama"], true);
    let body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(s.model.with_extension("body")).unwrap()).unwrap();
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(body["response_format"]["json_schema"]["schema"], schema);
    assert_eq!(body["stream"], false);
    assert_eq!(
        (&body["max_tokens"], &body["temperature"]),
        (&200.into(), &0.0.into())
    );
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);

    for mode in ["garbled", "error"] {
        let s = setup(mode);
        assert!(
            s.server.structured(&question(), &schema, 0.0, 200).is_err(),
            "{mode}"
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--port") {
        fake_server(&args);
        return;
    }
    let tests: [(&str, fn()); 8] = [
        (
            "a_structured_answer_is_asked_with_its_schema_and_parsed",
            a_structured_answer_is_asked_with_its_schema_and_parsed,
        ),
        (
            "it_starts_on_the_first_question_and_is_reused",
            it_starts_on_the_first_question_and_is_reused,
        ),
        (
            "with_the_gpu_on_the_device_is_left_to_llama_server",
            with_the_gpu_on_the_device_is_left_to_llama_server,
        ),
        (
            "it_waits_until_the_model_has_loaded",
            it_waits_until_the_model_has_loaded,
        ),
        (
            "stopping_or_dropping_ends_the_process",
            stopping_or_dropping_ends_the_process,
        ),
        (
            "a_process_that_died_is_started_again",
            a_process_that_died_is_started_again,
        ),
        (
            "a_listener_that_leaves_ends_the_answer",
            a_listener_that_leaves_ends_the_answer,
        ),
        (
            "failures_are_errors_not_short_answers",
            failures_are_errors_not_short_answers,
        ),
    ];
    for (name, test) in tests {
        test();
        println!("test {name} ... ok");
    }
    println!("test result: ok. {} passed", tests.len());
}
