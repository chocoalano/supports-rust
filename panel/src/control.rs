//! Start, Stop, dan status layanan lewat pengelola layanan sistem operasi.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::chart::Range;
use crate::face::FaceSetup;
use crate::knowledge::{self, Category, Document, Failure};
use crate::layout::{Layout, Os};
use crate::service::{self, State, Step};
use crate::settings::{self, Endpoint};
use crate::status::{self, Health, Status};
use crate::usage::{self, Sample};

const STOP_TIMEOUT: Duration = Duration::from_secs(60);
const LOG_TAIL_BYTES: u64 = 64 * 1024;
const LOG_TAIL_LINES: usize = 200;

/// Yang dibutuhkan jendela kontrol; diganti tiruan saat menguji tampilan.
pub trait Control: Send + Sync {
    fn status(&self) -> Status;
    fn start(&self) -> Result<(), String>;
    fn stop(&self) -> Result<(), String>;
    fn restart(&self) -> Result<(), String> {
        self.stop()?;
        self.start()
    }
    fn endpoint(&self) -> Endpoint;
    fn log_tail(&self) -> String;
    /// Sampel pemakaian 24 jam terakhir.
    fn usage(&self) -> Vec<Sample>;
    /// Dokumen di basis pengetahuan chatbot.
    fn documents(&self) -> Result<Vec<Document>, Failure>;
    fn upload(&self, files: &[PathBuf], category: Category) -> Result<usize, Failure>;
    fn delete_document(&self, id: &str) -> Result<(), Failure>;
    /// Apa yang masih kurang agar verifikasi wajah bisa dipakai.
    fn face_setup(&self) -> Result<FaceSetup, String> {
        Err("tidak didukung".into())
    }
    /// Mengunduh model wajah (SHA-256 diperiksa oleh layanan).
    fn face_download(&self) -> Result<(), String> {
        Err("tidak didukung".into())
    }
    /// Mencatat pernyataan lisensi model wajah di konfigurasi; berlaku setelah layanan dimulai ulang.
    fn face_accept(&self) -> Result<(), String> {
        Err("tidak didukung".into())
    }
}

pub trait Runner: Send + Sync {
    /// Kode keluar dan gabungan stdout + stderr.
    fn run(&self, command: &[String]) -> std::io::Result<(i32, String)>;
}

/// Menjalankan perintah sungguhan tanpa memunculkan jendela konsol.
pub struct Commands;

impl Runner for Commands {
    fn run(&self, command: &[String]) -> std::io::Result<(i32, String)> {
        let (program, arguments) = command
            .split_first()
            .ok_or(std::io::ErrorKind::InvalidInput)?;
        let mut process = std::process::Command::new(program);
        process.args(arguments);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            process.creation_flags(CREATE_NO_WINDOW);
        }
        let output = process.output()?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok((output.status.code().unwrap_or(-1), text))
    }
}

pub struct System<R: Runner> {
    layout: Layout,
    uid: u32,
    runner: R,
}

impl<R: Runner> System<R> {
    pub fn new(layout: Layout, uid: u32, runner: R) -> Self {
        Self {
            layout,
            uid,
            runner,
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Dipanggil installer: konfigurasi, folder log, hak akses, dan pendaftaran layanan.
    pub fn init(&self) -> Result<(), String> {
        let layout = &self.layout;
        settings::ensure_config(layout).map_err(|e| format!("konfigurasi: {e}"))?;
        if let Some(parent) = layout.log_file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("folder log: {e}"))?;
        }
        std::fs::create_dir_all(&layout.kb_dir)
            .map_err(|e| format!("folder basis pengetahuan: {e}"))?;
        self.run_steps(&service::protect_steps(layout))?;
        self.run_steps(&service::install_steps(layout))?;
        self.run_steps(&service::firewall_steps(layout))
    }

    /// Menjalankan `esas-supports face ...`, yang menilai dan mengubah keadaan wajah.
    fn face_command(&self, tail: &[&str]) -> Result<String, String> {
        let layout = &self.layout;
        // Sebelum Start pertama konfigurasinya belum ada, dan perintahnya butuh berkas itu.
        settings::ensure_config(layout).map_err(|e| format!("konfigurasi: {e}"))?;
        let mut command = vec![
            layout.service_exe.to_string_lossy().into_owned(),
            "--config".into(),
            layout.config_file.to_string_lossy().into_owned(),
            "face".into(),
        ];
        command.extend(tail.iter().map(|part| part.to_string()));
        match self.runner.run(&command) {
            Ok((0, output)) => Ok(output),
            Ok((code, output)) => {
                let said = output.trim();
                Err(if said.is_empty() {
                    format!("perintah wajah gagal ({code})")
                } else {
                    said.lines().last().unwrap_or(said).to_string()
                })
            }
            Err(e) => Err(format!("program layanan tidak bisa dijalankan: {e}")),
        }
    }

    fn state(&self) -> State {
        match self
            .runner
            .run(&service::query_command(&self.layout, self.uid))
        {
            Ok((code, output)) => service::parse_state(self.layout.os, code, &output),
            Err(e) => State::Failed(format!("pengelola layanan tidak bisa dijalankan: {e}")),
        }
    }

    fn run_steps(&self, steps: &[Step]) -> Result<(), String> {
        for step in steps {
            let line = step.command.join(" ");
            let result = self.runner.run(&step.command);
            if step.optional {
                continue;
            }
            match result {
                Ok((0, _)) => {}
                Ok((code, output)) => {
                    return Err(format!("`{line}` gagal ({code}): {}", output.trim()));
                }
                Err(e) => return Err(format!("`{line}` tidak bisa dijalankan: {e}")),
            }
        }
        Ok(())
    }

    /// Pengelola layanan menghentikan secara tidak serempak.
    fn wait_until_stopped(&self) -> Result<(), String> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while self.state() == State::Running {
            if Instant::now() > deadline {
                return Err("layanan belum juga berhenti".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }
}

impl<R: Runner> Control for System<R> {
    fn status(&self) -> Status {
        let state = self.state();
        let health = match state {
            State::Running => status::probe(&self.endpoint(), Duration::from_secs(2)),
            _ => Health::Down,
        };
        status::combine(&state, &health)
    }

    fn start(&self) -> Result<(), String> {
        let layout = &self.layout;
        if !layout.service_exe.is_file() {
            return Err(format!(
                "program layanan tidak ditemukan: {}",
                layout.service_exe.display()
            ));
        }
        match self.state() {
            State::Running => return Ok(()),
            State::NotInstalled => {
                return Err("layanan belum terdaftar; pasang ulang aplikasi".into());
            }
            _ => {}
        }
        let write = |what: &str, e: std::io::Error| format!("{what}: {e}");
        settings::ensure_config(layout).map_err(|e| write("konfigurasi tidak bisa dibuat", e))?;
        if let Some(parent) = layout.log_file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| write("folder log", e))?;
        }
        // launchd menolak memuat ulang yang masih terdaftar (misalnya sesudah gagal).
        if layout.os == Os::MacOs {
            self.run_steps(&service::stop_steps(layout, self.uid))?;
            self.wait_until_stopped()?;
        }
        if let Some(content) = service::unit_content(layout) {
            if let Some(parent) = layout.unit_file.parent() {
                std::fs::create_dir_all(parent).map_err(|e| write("folder unit", e))?;
            }
            std::fs::write(&layout.unit_file, content).map_err(|e| write("berkas unit", e))?;
        }
        // Start dijalankan dengan hak administrator, jadi sekalian memulihkan aturan firewall yang
        // hilang atau berubah. Gagal membukanya tidak menahan layanan menyala.
        let _ = self.run_steps(&service::firewall_steps(layout));
        self.run_steps(&service::start_steps(layout, self.uid))
    }

    fn stop(&self) -> Result<(), String> {
        self.run_steps(&service::stop_steps(&self.layout, self.uid))?;
        self.wait_until_stopped()?;
        if self.layout.os == Os::MacOs {
            // Tanpa plist, launchd tidak menyalakannya lagi saat login berikutnya.
            let _ = std::fs::remove_file(&self.layout.unit_file);
        }
        Ok(())
    }

    fn endpoint(&self) -> Endpoint {
        settings::read_endpoint(&self.layout.config_file)
    }

    fn documents(&self) -> Result<Vec<Document>, Failure> {
        knowledge::list(&self.endpoint())
    }

    fn face_setup(&self) -> Result<FaceSetup, String> {
        FaceSetup::parse(&self.face_command(&["status", "--json"])?)
    }

    fn face_download(&self) -> Result<(), String> {
        self.face_command(&["download"]).map(|_| ())
    }

    fn face_accept(&self) -> Result<(), String> {
        self.face_command(&["accept"]).map(|_| ())
    }

    fn upload(&self, files: &[PathBuf], category: Category) -> Result<usize, Failure> {
        knowledge::upload(&self.endpoint(), files, category)
    }

    fn delete_document(&self, id: &str) -> Result<(), Failure> {
        knowledge::delete(&self.endpoint(), id)
    }

    fn usage(&self) -> Vec<Sample> {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs().saturating_sub(Range::Day.seconds()));
        usage::read_since(&usage::path_beside(&self.layout.log_file), since)
    }

    fn log_tail(&self) -> String {
        let read = || -> std::io::Result<String> {
            let mut file = std::fs::File::open(&self.layout.log_file)?;
            let length = file.metadata()?.len();
            let from = length.saturating_sub(LOG_TAIL_BYTES);
            file.seek(SeekFrom::Start(from))?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes);
            let mut lines: Vec<&str> = text.lines().collect();
            if from > 0 && !lines.is_empty() {
                lines.remove(0);
            }
            let skip = lines.len().saturating_sub(LOG_TAIL_LINES);
            Ok(lines[skip..].iter().map(|l| format!("{l}\n")).collect())
        };
        read().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Pengelola layanan tiruan: mencatat perintah, status mengikuti start/stop.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<FakeState>>);

    #[derive(Default)]
    struct FakeState {
        commands: Vec<String>,
        running: bool,
        refuse: Option<&'static str>,
    }

    impl Runner for Fake {
        fn run(&self, command: &[String]) -> std::io::Result<(i32, String)> {
            let mut s = self.0.lock().unwrap();
            let line = command.join(" ");
            if line.starts_with("launchctl print") {
                return Ok(if s.running {
                    (0, "state = running".into())
                } else {
                    (113, "Could not find service".into())
                });
            }
            s.commands.push(line.clone());
            if line.contains(" face status --json") {
                return Ok((0, "{\"enabled\":true,\"license_accepted\":false,\"models_ready\":true,\"ready\":false,\"model_dir\":\"/m\",\"problems\":[],\"download_bytes\":0}\n".into()));
            }
            if s.refuse.is_some_and(|what| line.contains(what)) {
                return Ok((5, "Input/output error".into()));
            }
            if line.contains("bootstrap") {
                s.running = true;
            }
            if line.contains("bootout") {
                s.running = false;
            }
            Ok((0, String::new()))
        }
    }

    fn setup() -> (tempfile::TempDir, Layout, Fake) {
        let temp = tempfile::tempdir().unwrap();
        let d = temp.path();
        std::fs::write(d.join("esas-supports"), "program").unwrap();
        let layout = Layout {
            os: Os::MacOs,
            service_exe: d.join("esas-supports"),
            config_file: d.join("cfg").join("esas.env"),
            log_file: d.join("logs").join("layanan.log"),
            kb_dir: d.join("kb"),
            unit_file: d.join("agents").join("com.esas.supports.plist"),
        };
        (temp, layout, Fake::default())
    }

    fn commands(fake: &Fake) -> Vec<String> {
        fake.0.lock().unwrap().commands.clone()
    }

    #[test]
    fn start_prepares_config_and_unit_before_asking_the_service_manager() {
        let (_t, layout, fake) = setup();
        let system = System::new(layout.clone(), 501, fake.clone());
        system.start().unwrap();
        assert!(layout.config_file.is_file());
        assert!(
            std::fs::read_to_string(&layout.unit_file)
                .unwrap()
                .contains("serve")
        );
        assert!(
            commands(&fake)
                .last()
                .unwrap()
                .starts_with("launchctl bootstrap gui/501 ")
        );
        assert!(layout.log_file.parent().unwrap().is_dir());
    }

    #[test]
    fn the_face_setup_is_asked_of_the_service_with_the_panels_own_config() {
        let (_t, layout, fake) = setup();
        let system = System::new(layout.clone(), 501, fake.clone());
        let setup = system.face_setup().unwrap();
        assert!(setup.models_ready && !setup.license_accepted);
        system.face_download().unwrap();
        system.face_accept().unwrap();
        let said = commands(&fake);
        let exe = layout.service_exe.display().to_string();
        let config = layout.config_file.display().to_string();
        assert_eq!(
            said,
            [
                format!("{exe} --config {config} face status --json"),
                format!("{exe} --config {config} face download"),
                format!("{exe} --config {config} face accept"),
            ]
        );
        // Konfigurasi dibuat bila belum ada, supaya perintahnya tidak gagal sebelum Start pertama.
        assert!(layout.config_file.is_file());
    }

    #[test]
    fn a_failing_face_command_reports_its_last_line() {
        let (_t, layout, fake) = setup();
        fake.0.lock().unwrap().refuse = Some("face download");
        let error = System::new(layout, 501, fake).face_download().unwrap_err();
        assert!(error.contains("Input/output error"), "{error}");
    }

    #[test]
    fn starting_what_already_runs_changes_nothing() {
        let (_t, layout, fake) = setup();
        fake.0.lock().unwrap().running = true;
        System::new(layout, 501, fake.clone()).start().unwrap();
        assert!(commands(&fake).is_empty());
    }

    #[test]
    fn stop_unloads_and_keeps_it_from_returning_at_the_next_login() {
        let (_t, layout, fake) = setup();
        let system = System::new(layout.clone(), 501, fake.clone());
        system.start().unwrap();
        system.stop().unwrap();
        assert!(!layout.unit_file.exists());
        assert_eq!(system.status(), Status::Stopped);
        assert!(layout.config_file.is_file());
    }

    #[test]
    fn a_refused_command_is_reported_with_what_it_said() {
        let (_t, layout, fake) = setup();
        fake.0.lock().unwrap().refuse = Some("bootstrap");
        let error = System::new(layout, 501, fake).start().unwrap_err();
        assert!(error.contains("Input/output error"), "{error}");
    }

    #[test]
    fn a_missing_service_program_is_explained() {
        let (_t, layout, fake) = setup();
        std::fs::remove_file(&layout.service_exe).unwrap();
        let error = System::new(layout, 501, fake.clone()).start().unwrap_err();
        assert!(error.contains("esas-supports"), "{error}");
        assert!(commands(&fake).is_empty());
    }

    #[test]
    fn usage_is_read_from_beside_the_log_for_the_last_day() {
        let (_t, layout, fake) = setup();
        let system = System::new(layout.clone(), 501, fake);
        assert!(system.usage().is_empty());
        let path = usage::path_beside(&layout.log_file);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for time in [now - 90_000, now - 5] {
            let sample = Sample {
                time,
                service_cpu: 1.0,
                service_mb: 2,
                system_cpu: 3.0,
                system_mb: 4,
                total_mb: 5,
            };
            usage::append(&path, &sample, 1 << 20).unwrap();
        }
        let seen: Vec<u64> = system.usage().iter().map(|s| s.time).collect();
        assert_eq!(seen, [now - 5]);
    }

    #[test]
    fn the_log_view_shows_the_latest_lines_only() {
        let (_t, layout, fake) = setup();
        let system = System::new(layout.clone(), 501, fake);
        assert_eq!(system.log_tail(), "");
        std::fs::create_dir_all(layout.log_file.parent().unwrap()).unwrap();
        let text: String = (1..=5000).map(|i| format!("baris {i} ü\n")).collect();
        std::fs::write(&layout.log_file, text).unwrap();
        let tail = system.log_tail();
        assert!(tail.trim_end().ends_with("baris 5000 ü"));
        assert!(tail.lines().count() <= 200);
        assert!(tail.starts_with("baris "), "potongan baris pertama dibuang");
    }
}
