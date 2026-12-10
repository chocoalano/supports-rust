//! Proses anak yang bisa dihentikan. Port perilaku `GO/internal/process`.
//!
//! Mengapa proses dan bukan pustaka: proses bisa dibunuh. Saat klien pergi atau tenggat lewat,
//! seluruh kelompok proses anak dibunuh dan anak dipanen sebelum `run` kembali, sehingga tidak ada
//! yatim maupun zombi, dan kecelakaan di kode asli tidak menjatuhkan API.
//!
//! Baris perintah selalu daftar argumen, tidak pernah string shell. Anak menerima lingkungan kecil
//! yang eksplisit, bukan lingkungan proses ini (yang memuat kunci API). Isi stderr/stdout anak
//! tidak pernah masuk ke pesan galat di sini.

use std::fmt;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Berapa lama anak yang sudah dibunuh ditunggu sebelum penantian dilepas.
pub const KILL_WAIT: Duration = Duration::from_secs(5);

const DEFAULT_MAX_OUTPUT: usize = 8 << 20;

#[derive(Debug, Clone, Default)]
pub struct ProcessSpec {
    /// Nama dicari di PATH milik `env` (atau milik proses ini bila `env` kosong).
    pub path: String,
    pub args: Vec<String>,
    /// Seluruh lingkungan anak. Kosong berarti hanya PATH, tidak pernah lingkungan proses ini.
    pub env: Vec<(String, String)>,
    pub dir: Option<PathBuf>,
    /// Masukan opsional; kosong berarti anak membaca /dev/null.
    pub stdin: Vec<u8>,
    /// Batas stdout dan stderr masing-masing, dalam bita. Nol berarti 8 MiB.
    pub max_output: usize,
    /// Batas waktu dinding. Nol berarti tanpa batas.
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct Output {
    /// -1 bila anak mati karena sinyal.
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Pesan galat sengaja tidak memuat keluaran anak, jalur, maupun argumen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessError {
    NotFound,
    Start,
    Cancelled,
    TimedOut,
    OutputLimit,
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ProcessError::NotFound => "process: executable not found",
            ProcessError::Start => "process: could not start",
            ProcessError::Cancelled => "process: cancelled",
            ProcessError::TimedOut => "process: timed out",
            ProcessError::OutputLimit => "process: output limit exceeded",
        })
    }
}

impl std::error::Error for ProcessError {}

/// Lingkungan anak minimal: PATH dari induk ditambah tambahan yang diberikan.
pub fn safe_env(extra: &[(&str, String)]) -> Vec<(String, String)> {
    let mut env = vec![(
        "PATH".to_string(),
        std::env::var("PATH").unwrap_or_default(),
    )];
    env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
    env
}

/// Jalankan anak, tunggu, dan pastikan ia hilang dan terpanen pada setiap jalan keluar. Keluar
/// bukan-nol bukan galat (lihat `Output::exit_code`); gagal start, dibatalkan, waktu habis, atau
/// keluaran melebihi batas adalah galat.
pub fn run(spec: ProcessSpec, cancel: &AtomicBool) -> Result<Output, ProcessError> {
    run_observed(spec, cancel, &mut |_| {})
}

/// Seperti `run`, tetapi memberi tahu PID anak begitu ia hidup (untuk uji dan pencatatan).
pub fn run_observed(
    spec: ProcessSpec,
    cancel: &AtomicBool,
    on_start: &mut dyn FnMut(u32),
) -> Result<Output, ProcessError> {
    let path = resolve(&spec).ok_or(ProcessError::NotFound)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(ProcessError::Cancelled);
    }
    let limit = if spec.max_output == 0 {
        DEFAULT_MAX_OUTPUT
    } else {
        spec.max_output
    };

    let mut cmd = Command::new(&path);
    cmd.args(&spec.args).env_clear();
    if spec.env.is_empty() {
        cmd.env("PATH", std::env::var("PATH").unwrap_or_default());
    } else {
        cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
    }
    if let Some(dir) = &spec.dir {
        cmd.current_dir(dir);
    }
    // Kelompok proses sendiri: seluruhnya bisa dibunuh walau yang dipasang pembungkus. Di Windows
    // anak dibunuh sendiri; Tesseract tidak menurunkan proses lain.
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.stdin(if spec.stdin.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|_| ProcessError::Start)?;
    let pid = child.id();
    on_start(pid);

    let over = std::sync::Arc::new(AtomicBool::new(false));
    let writer = child.stdin.take().map(|mut stdin| {
        let data = spec.stdin.clone();
        // Anak yang menutup stdin lebih awal bukan galat kita.
        thread::spawn(move || {
            let _ = stdin.write_all(&data);
        })
    });
    let out = capped_reader(child.stdout.take(), limit, over.clone());
    let err = capped_reader(child.stderr.take(), limit, over.clone());

    let started = Instant::now();
    let mut nap = Duration::from_millis(1);
    let mut verdict: Option<ProcessError> = None;
    let mut status = None;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                status = Some(s);
                break;
            }
            Ok(None) => {}
            Err(_) => {
                verdict = Some(ProcessError::Start);
                break;
            }
        }
        if over.load(Ordering::Relaxed) {
            verdict = Some(ProcessError::OutputLimit);
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            verdict = Some(ProcessError::Cancelled);
            break;
        }
        if !spec.timeout.is_zero() && started.elapsed() >= spec.timeout {
            verdict = Some(ProcessError::TimedOut);
            break;
        }
        thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(10));
    }

    // Apa pun yang ditinggalkan anak di kelompoknya ikut pergi; lalu anak dipanen.
    kill_group(pid);
    if status.is_none() {
        let _ = child.kill();
        status = reap(&mut child);
    }
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if let Some(w) = writer {
        let _ = w.join();
    }

    if let Some(v) = verdict {
        return Err(v);
    }
    if over.load(Ordering::Relaxed) {
        return Err(ProcessError::OutputLimit);
    }
    let status = status.ok_or(ProcessError::Start)?;
    Ok(Output {
        exit_code: status.code().unwrap_or(-1),
        stdout,
        stderr,
    })
}

#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

#[cfg(unix)]
fn kill_group(pid: u32) {
    // SAFETY: kill(2) dengan PID kelompok yang baru kita buat dan belum kita panen (atau sudah
    // dipanen sesaat lalu: PID tak bisa dipakai ulang sebelum dipanen); tanpa memori terlibat.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

fn reap(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + KILL_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => return None,
        }
    }
}

/// Membaca sampai `limit` bita; yang lebih membuat `over` terpasang dan pembacaan berhenti
/// (pipa ditutup, anak mendapat EPIPE dan dibunuh oleh penunggu).
fn capped_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    limit: usize,
    over: std::sync::Arc<AtomicBool>,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let Some(mut pipe) = pipe else { return buf };
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = limit.saturating_sub(buf.len());
                    if n > room {
                        buf.extend_from_slice(&chunk[..room]);
                        over.store(true, Ordering::Relaxed);
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
        buf
    })
}

/// Seperti `exec.LookPath` dengan PATH milik `env`; jalur relatif diubah mutlak bila `dir` diisi
/// (jika tidak ia akan dicari di bawah `dir`).
fn resolve(spec: &ProcessSpec) -> Option<PathBuf> {
    let name = spec.path.as_str();
    if name.is_empty() {
        return None;
    }
    let found = if name.contains(['/', '\\']) {
        executable(Path::new(name)).then(|| PathBuf::from(name))
    } else {
        let search = spec
            .env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| {
                if spec.env.is_empty() {
                    std::env::var("PATH").ok()
                } else {
                    None
                }
            })?;
        std::env::split_paths(&search)
            .map(|d| {
                if d.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    d
                }
            })
            .map(|d| d.join(name))
            .find(|p| executable(p))
    }?;
    if spec.dir.is_some() && found.is_relative() {
        return std::path::absolute(&found).ok();
    }
    Some(found)
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Windows tidak punya bit eksekusi: berkas dengan akhiran `.exe` yang menentukan, dan nama polos
/// ("tesseract") dicoba dengan akhiran itu.
#[cfg(not(unix))]
fn executable(path: &Path) -> bool {
    let is_exe =
        |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && p.is_file();
    is_exe(path) || is_exe(&path.with_extension("exe"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn spec(path: &str, args: &[&str]) -> ProcessSpec {
        ProcessSpec {
            path: path.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn gone(pid: u32) -> bool {
        // SAFETY: sinyal 0 hanya memeriksa keberadaan.
        let r = unsafe { libc::kill(pid as i32, 0) };
        r == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    #[test]
    fn process_is_killed_on_timeout() {
        let mut s = spec("sleep", &["30"]);
        s.timeout = Duration::from_millis(200);
        let mut pid = 0;
        let t = Instant::now();
        let r = run_observed(s, &AtomicBool::new(false), &mut |p| pid = p);
        assert_eq!(r.unwrap_err(), ProcessError::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(pid != 0 && gone(pid), "anak harus sudah hilang dan dipanen");
    }

    #[test]
    fn process_is_killed_on_cancel() {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            flag.store(true, Ordering::Relaxed);
        });
        let mut pid = 0;
        let t = Instant::now();
        let r = run_observed(spec("sleep", &["30"]), &cancel, &mut |p| pid = p);
        assert_eq!(r.unwrap_err(), ProcessError::Cancelled);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(pid != 0 && gone(pid));
    }

    #[test]
    fn already_cancelled_never_starts_the_child() {
        let mut started = false;
        let r = run_observed(spec("sleep", &["30"]), &AtomicBool::new(true), &mut |_| {
            started = true
        });
        assert_eq!(r.unwrap_err(), ProcessError::Cancelled);
        assert!(!started);
    }

    #[test]
    fn missing_executable_is_not_found() {
        let r = run(spec("/definitely/not/here", &[]), &AtomicBool::new(false));
        assert_eq!(r.unwrap_err(), ProcessError::NotFound);
        let r = run(
            spec("definitely-not-a-program", &[]),
            &AtomicBool::new(false),
        );
        assert_eq!(r.unwrap_err(), ProcessError::NotFound);
    }

    #[test]
    fn nonzero_exit_is_a_result_not_an_error() {
        let r = run(spec("false", &[]), &AtomicBool::new(false)).unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[test]
    fn stderr_is_captured_but_never_in_the_error_text() {
        // `ls` pada jalur yang tidak ada: keluar bukan-nol, stderr memuat jalurnya.
        let r = run(
            spec("ls", &["/nonexistent-secret-path-xyz"]),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&r.stderr).contains("nonexistent-secret-path-xyz"));
        for e in [
            ProcessError::NotFound,
            ProcessError::Start,
            ProcessError::Cancelled,
            ProcessError::TimedOut,
            ProcessError::OutputLimit,
        ] {
            assert!(!e.to_string().contains("secret"));
        }
    }

    #[test]
    fn stdin_reaches_the_child_and_stdout_comes_back() {
        let mut s = spec("cat", &[]);
        s.stdin = (0..200_000u32).flat_map(|i| i.to_le_bytes()).collect();
        let want = s.stdin.clone();
        let r = run(s, &AtomicBool::new(false)).unwrap();
        assert_eq!((r.exit_code, r.stdout), (0, want));
    }

    #[test]
    fn child_gets_only_the_given_environment() {
        // SAFETY: uji ini satu-satunya yang menulis variabel ini.
        unsafe { std::env::set_var("FSA_PROCESS_TEST_SECRET", "rahasia") };
        let mut s = spec("env", &[]);
        s.env = safe_env(&[("FSA_PROCESS_TEST_VISIBLE", "1".into())]);
        let r = run(s, &AtomicBool::new(false)).unwrap();
        let text = String::from_utf8_lossy(&r.stdout).into_owned();
        assert!(text.contains("FSA_PROCESS_TEST_VISIBLE=1"), "{text}");
        assert!(!text.contains("rahasia"), "{text}");
    }

    #[test]
    fn output_over_the_cap_kills_the_child() {
        let mut s = spec("yes", &[]);
        s.max_output = 1000;
        let mut pid = 0;
        let t = Instant::now();
        let r = run_observed(s, &AtomicBool::new(false), &mut |p| pid = p);
        assert_eq!(r.unwrap_err(), ProcessError::OutputLimit);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(gone(pid));
    }

    #[test]
    fn working_directory_is_honoured() {
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let mut s = spec("pwd", &[]);
        s.dir = Some(dir.clone());
        let r = run(s, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&r.stdout).trim(),
            dir.to_string_lossy()
        );
    }
}
