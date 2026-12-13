//! Model bahasa tertanam: `llama-server` bawaan paket, dijalankan sebagai proses anak yang
//! hanya mendengarkan di loopback. Baru dinyalakan saat pertanyaan pertama datang.

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::assistant::{Completion, CompletionOptions, Generator, Message};

/// Batas satu jawaban penuh, termasuk membaca prompt di CPU lambat.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct Options {
    pub server: PathBuf,
    pub model: PathBuf,
    pub context: u32,
    pub threads: usize,
    /// `false`: CPU saja. `true`: llama-server menaruh lapisan model di GPU yang ada.
    pub gpu: bool,
    pub max_tokens: u32,
    /// Keluaran `llama-server`; ditimpa tiap kali dinyalakan.
    pub log_file: Option<PathBuf>,
    /// Batas waktu memuat model.
    pub startup: Duration,
}

struct Running {
    child: Child,
    port: u16,
    key: String,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    stopped: bool,
}

pub struct LlamaServer {
    options: Options,
    state: Mutex<State>,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        // Proxy dari environment tidak boleh ikut campur untuk loopback.
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn random_key() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl LlamaServer {
    pub fn new(options: Options) -> Self {
        Self {
            options,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn pid(&self) -> Option<u32> {
        self.state().running.as_ref().map(|r| r.child.id())
    }

    /// Mematikan proses untuk seterusnya; dipanggil saat layanan berhenti.
    pub fn stop(&self) {
        let mut state = self.state();
        state.stopped = true;
        if let Some(mut running) = state.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }

    fn spawn(&self) -> Result<Running, String> {
        let o = &self.options;
        // Port dipilih sistem; dilepas tepat sebelum dipakai llama-server.
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map_err(|e| format!("tidak ada port loopback: {e}"))?
            .port();
        let key = random_key()?;
        let (out, err) = match &o.log_file {
            Some(path) => {
                let file =
                    std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
                let copy = file.try_clone().map_err(|e| e.to_string())?;
                (Stdio::from(file), Stdio::from(copy))
            }
            None => (Stdio::null(), Stdio::null()),
        };
        let mut command = Command::new(&o.server);
        command
            .arg("--model")
            .arg(&o.model)
            .args(["--host", "127.0.0.1"])
            .args(["--port", &port.to_string()])
            .args(["--ctx-size", &o.context.to_string()])
            .args(["--threads", &o.threads.to_string()])
            .args(["--parallel", "1"])
            // Jawaban CS tidak perlu "berpikir" panjang.
            .args(["--reasoning", "off"])
            .args(["--cache-ram", "0"])
            .arg("--offline")
            .arg("--no-ui")
            .env("LLAMA_API_KEY", &key)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        if !o.gpu {
            command.args(["--device", "none"]);
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let child = command
            .spawn()
            .map_err(|e| format!("{}: {e}", o.server.display()))?;
        Ok(Running { child, port, key })
    }

    /// Alamat dan key server yang sudah siap menjawab.
    fn ensure(&self) -> Result<(u16, String), String> {
        loop {
            let (port, key, fresh) = {
                let mut state = self.state();
                if state.stopped {
                    return Err("layanan sedang berhenti".into());
                }
                let fresh = state
                    .running
                    .as_mut()
                    .is_none_or(|r| !matches!(r.child.try_wait(), Ok(None)));
                if fresh {
                    state.running = Some(self.spawn()?);
                }
                let running = state.running.as_ref().ok_or("llama-server tidak ada")?;
                (running.port, running.key.clone(), fresh)
            };
            match self.wait_ready(port) {
                Ok(()) => return Ok((port, key)),
                // Server lama ternyata sudah mati: dinyalakan sekali lagi.
                Err(_) if !fresh => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Menunggu model selesai dimuat; proses yang gagal dibuang.
    fn wait_ready(&self, port: u16) -> Result<(), String> {
        let health = format!("http://127.0.0.1:{port}/health");
        let probe = agent(Duration::from_secs(5));
        let started = Instant::now();
        while probe.get(&health).call().is_err() {
            let mut state = self.state();
            let Some(running) = state.running.as_mut() else {
                return Err("layanan sedang berhenti".into());
            };
            if let Ok(Some(status)) = running.child.try_wait() {
                state.running = None;
                let log = self
                    .options
                    .log_file
                    .as_ref()
                    .map_or_else(String::new, |p| format!("; lihat {}", p.display()));
                return Err(format!(
                    "llama-server berhenti saat memulai ({status}){log}"
                ));
            }
            if started.elapsed() > self.options.startup {
                let _ = running.child.kill();
                let _ = running.child.wait();
                state.running = None;
                return Err("model bahasa terlalu lama dimuat".into());
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

impl LlamaServer {
    fn post(&self, body: &Value) -> Result<ureq::http::Response<ureq::Body>, String> {
        let (port, key) = self.ensure()?;
        agent(ANSWER_TIMEOUT)
            .post(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .header("Authorization", &format!("Bearer {key}"))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|e| format!("llama-server: {e}"))
    }
}

impl Generator for LlamaServer {
    fn model(&self) -> String {
        self.options
            .model
            .file_stem()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    }

    fn complete(
        &self,
        messages: &[Message],
        options: &CompletionOptions,
        alive: &mut dyn FnMut() -> bool,
    ) -> Result<Completion, String> {
        let mut body = json!({
            "messages": messages,
            // Dialirkan supaya pemanggil yang pergi menghentikan model.
            "stream": true,
            "stream_options": {"include_usage": true},
            "max_tokens": options.max_tokens,
            "temperature": options.temperature,
            "chat_template_kwargs": {"enable_thinking": false},
        });
        if let Some(schema) = &options.schema {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": "jawaban", "schema": schema},
            });
        }
        let mut response = self.post(&body)?;
        let mut done = Completion {
            text: String::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
        };
        for line in BufReader::new(response.body_mut().as_reader()).lines() {
            let line = line.map_err(|e| format!("jawaban model terputus: {e}"))?;
            let Some(data) = line.strip_prefix("data: ") else {
                continue;
            };
            if data == "[DONE]" {
                return Ok(done);
            }
            let event: Value =
                serde_json::from_str(data).map_err(|e| format!("jawaban model: {e}"))?;
            if let Some(error) = event.get("error") {
                return Err(format!("llama-server: {error}"));
            }
            let count = |name: &str| event["usage"][name].as_u64().map(|n| n as u32);
            if let Some(tokens) = count("prompt_tokens") {
                done.prompt_tokens = tokens;
            }
            if let Some(tokens) = count("completion_tokens") {
                done.completion_tokens = tokens;
            }
            if let Some(text) = event["choices"][0]["delta"]["content"].as_str() {
                done.text.push_str(text);
            }
            if !alive() {
                return Err("pemanggil sudah pergi".into());
            }
        }
        Err("jawaban model terputus".into())
    }

    fn structured(
        &self,
        messages: &[Message],
        schema: &Value,
        temperature: f32,
        max_tokens: u32,
    ) -> Result<Value, String> {
        let body = json!({
            "messages": messages,
            "stream": false,
            "max_tokens": max_tokens,
            "temperature": temperature,
            "chat_template_kwargs": {"enable_thinking": false},
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": "jawaban", "schema": schema},
            },
        });
        let text = self
            .post(&body)?
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("jawaban model terputus: {e}"))?;
        let reply: Value =
            serde_json::from_str(&text).map_err(|e| format!("jawaban model: {e}"))?;
        let content = reply["choices"][0]["message"]["content"]
            .as_str()
            .ok_or("jawaban model kosong")?;
        // Terpotong di `max_tokens` menghasilkan JSON setengah jadi.
        serde_json::from_str(content).map_err(|e| format!("jawaban model bukan JSON: {e}"))
    }

    fn generate(
        &self,
        messages: &[Message],
        emit: &mut dyn FnMut(&str) -> bool,
    ) -> Result<(), String> {
        let body = json!({
            "messages": messages,
            "stream": true,
            "max_tokens": self.options.max_tokens,
            "temperature": 0.2,
            "chat_template_kwargs": {"enable_thinking": false},
        });
        let mut response = self.post(&body)?;
        for line in BufReader::new(response.body_mut().as_reader()).lines() {
            let line = line.map_err(|e| format!("jawaban model terputus: {e}"))?;
            let Some(data) = line.strip_prefix("data: ") else {
                continue;
            };
            if data == "[DONE]" {
                return Ok(());
            }
            let event: Value =
                serde_json::from_str(data).map_err(|e| format!("jawaban model: {e}"))?;
            if let Some(error) = event.get("error") {
                return Err(format!("llama-server: {error}"));
            }
            let text = event["choices"][0]["delta"]["content"].as_str();
            if let Some(text) = text.filter(|t| !t.is_empty())
                && !emit(text)
            {
                // Menutup koneksi membuat llama-server berhenti menghasilkan.
                return Ok(());
            }
        }
        Err("jawaban model terputus".into())
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        self.stop();
    }
}
