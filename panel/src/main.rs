//! `esas-panel` tanpa argumen membuka jendela; dengan argumen bekerja di terminal.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use esas_panel::app::{Panel, SIZE};
use esas_panel::control::{Commands, Control, Runner, System};
use esas_panel::layout::{Layout, Os};
use esas_panel::status::Status;
use esas_panel::{cli, password, theme};

const USAGE: &str = "pemakaian: esas-panel [start|stop|restart|status|init|hash|--version]";

fn program_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("lokasi program tidak diketahui: {e}"))?;
    let dir = exe.parent().ok_or("lokasi program tidak diketahui")?;
    // canonicalize di Windows memberi awalan `\\?\` yang ditolak sc.exe dan icacls.
    let text = dir.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => dir.to_path_buf(),
    })
}

fn system() -> Result<System<Commands>, String> {
    let layout = Layout::resolve(Os::current(), &program_dir()?, &|name| {
        std::env::var(name).ok()
    })?;
    // launchd menamai domain pengguna dengan uid.
    let uid = if layout.os == Os::MacOs {
        Commands
            .run(&["id".into(), "-u".into()])
            .ok()
            .and_then(|(_, out)| out.trim().parse().ok())
            .ok_or("id pengguna tidak diketahui")?
    } else {
        0
    };
    Ok(System::new(layout, uid, Commands))
}

fn describe(status: &Status) -> String {
    match status {
        Status::NotInstalled => "belum terpasang".into(),
        Status::Stopped => "berhenti".into(),
        Status::Starting => "sedang menyala".into(),
        Status::Ready => "berjalan".into(),
        Status::Problem(message) => format!("bermasalah: {message}"),
    }
}

/// Menunggu sampai siap atau jelas bermasalah.
fn wait_ready(control: &dyn Control) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        match control.status() {
            Status::Ready => return Ok(()),
            Status::Starting | Status::Stopped if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(500));
            }
            status => return Err(describe(&status)),
        }
    }
}

fn command(name: &str) -> Result<(), String> {
    if name == "hash" {
        println!("{}", password::hash(&cli::read_password()?)?);
        return Ok(());
    }
    if !matches!(name, "start" | "stop" | "restart" | "status" | "init") {
        return Err(USAGE.into());
    }
    // Sebelum apa pun disentuh.
    cli::authorize(name, password::HASH, cli::read_password)?;
    let system = system()?;
    match name {
        "init" => system.init(),
        "start" => system.start().and_then(|()| wait_ready(&system)),
        "restart" => system.restart().and_then(|()| wait_ready(&system)),
        "stop" => system.stop(),
        "status" => {
            let status = system.status();
            println!("{} ({})", describe(&status), system.endpoint().docs_url());
            match status {
                Status::Ready => Ok(()),
                _ => Err(String::new()),
            }
        }
        _ => Err(USAGE.into()),
    }
}

fn window() -> Result<(), String> {
    let control = Arc::new(system()?);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ESAS Supports")
            .with_inner_size(SIZE)
            .with_min_inner_size([780.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ESAS Supports",
        options,
        Box::new(move |context| {
            theme::apply(&context.egui_ctx);
            let mut panel = Panel::new(control, password::HASH);
            panel.watch(context.egui_ctx.clone());
            Ok(Box::new(Window(panel)))
        }),
    )
    .map_err(|e| format!("jendela tidak bisa dibuka: {e}"))
}

struct Window(Panel);

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.show(ui);
    }
}

fn main() -> ExitCode {
    let argument = std::env::args().nth(1);
    let result = match argument.as_deref() {
        None => window(),
        Some("--version") => {
            println!("esas-panel {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(name) => command(name),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("{message}");
            }
            ExitCode::FAILURE
        }
    }
}
