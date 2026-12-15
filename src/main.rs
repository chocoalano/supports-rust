use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use esas_supports_rust::config::{Settings, parse_env_file};
use esas_supports_rust::doctor;
use esas_supports_rust::face::fetch::MODEL_FILES;
use esas_supports_rust::face::setup as face_setup;
use esas_supports_rust::server::{self, EXIT_CONFIG, EXIT_FAILED};

const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (commit ",
    env!("BUILD_COMMIT"),
    ", ",
    env!("BUILD_TARGET"),
    ")"
);

#[derive(Parser)]
#[command(name = "esas-supports", version = VERSION, about = "Layanan transkripsi lokal ESAS")]
struct Cli {
    /// File KEY=VALUE (default: esas.env di folder program, bila ada)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Jalankan API HTTP
    Serve,
    /// Dipanggil oleh Windows Service Control Manager, bukan oleh pengguna
    #[cfg(windows)]
    Service,
    /// Periksa runtime, model, dan konfigurasi
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Menyiapkan kemiripan wajah: model dan pernyataan lisensi
    Face {
        #[command(subcommand)]
        action: FaceAction,
    },
}

#[derive(Subcommand)]
enum FaceAction {
    /// Apa yang masih kurang agar verifikasi wajah bisa dipakai
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Mengunduh model wajah (SHA-256 diperiksa); yang sudah sah dilewati
    Download,
    /// Mencatat pernyataan lisensi di esas.env (lihat BACA-DULU.md, "Kemiripan wajah")
    Accept,
}

/// Folder tempat executable berada, bukan direktori kerja.
fn package_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("lokasi program tidak diketahui: {e}"))?;
    let dir = exe.parent().ok_or("lokasi program tidak diketahui")?;
    // canonicalize di Windows memberi awalan `\\?\` yang tidak dipahami semua pustaka.
    let text = dir.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => dir.to_path_buf(),
    })
}

fn settings(explicit: Option<PathBuf>, base: &Path) -> Result<(Settings, Option<PathBuf>), String> {
    let explicit = explicit.or_else(|| std::env::var_os("FSA_CONFIG_FILE").map(PathBuf::from));
    let file = explicit
        .clone()
        .or_else(|| Some(base.join("esas.env")).filter(|p| p.is_file()));
    let values = match &file {
        Some(path) => parse_env_file(
            &std::fs::read_to_string(path)
                .map_err(|e| format!("file konfigurasi {}: {e}", path.display()))?,
        ),
        None => Default::default(),
    };
    let lookup = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| values.get(name).cloned())
    };
    let settings = Settings::load(&lookup, base).map_err(|e| e.to_string())?;
    Ok((settings, file))
}

fn face(action: FaceAction, settings: &Settings, config_file: Option<&Path>) -> ExitCode {
    match action {
        FaceAction::Status { json } => {
            let setup = face_setup::status(&settings.face);
            match json {
                true => match serde_json::to_string(&setup) {
                    Ok(text) => println!("{text}"),
                    Err(e) => {
                        eprintln!("status tidak bisa ditulis: {e}");
                        return ExitCode::from(EXIT_FAILED);
                    }
                },
                false => println!("{setup}"),
            }
            ExitCode::SUCCESS
        }
        FaceAction::Download => {
            let Some(dir) = settings.face.model_dir.as_deref() else {
                eprintln!("FSA_FACE_MODEL_DIR tidak diketahui");
                return ExitCode::from(EXIT_CONFIG);
            };
            match face_setup::download(dir, &MODEL_FILES, "curl", |line| println!("{line}")) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    eprintln!("{message}");
                    ExitCode::from(EXIT_FAILED)
                }
            }
        }
        FaceAction::Accept => {
            let Some(config) = config_file else {
                eprintln!("esas.env belum ada; jalankan aplikasi sekali atau isi --config");
                return ExitCode::from(EXIT_CONFIG);
            };
            match face_setup::accept(config) {
                Ok(()) => {
                    println!(
                        "Pernyataan lisensi tercatat di {}. Mulai ulang layanan.",
                        config.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("{message}");
                    ExitCode::from(EXIT_FAILED)
                }
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let base = match package_dir() {
        Ok(base) => base,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(EXIT_FAILED);
        }
    };
    let (settings, config_file) = match settings(cli.config, &base) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    match cli.command {
        Command::Doctor { json } => {
            let report = doctor::run(&settings, &base, config_file.as_deref());
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(e) => eprintln!("laporan tidak bisa ditulis: {e}"),
                }
            } else {
                print!("{report}");
            }
            ExitCode::from(if report.ok { 0 } else { EXIT_FAILED })
        }
        Command::Face { action } => face(action, &settings, config_file.as_deref()),
        Command::Serve => ExitCode::from(server::run(settings, VERSION, server::interrupted())),
        #[cfg(windows)]
        Command::Service => {
            let runner = Box::new(move |stop: tokio::sync::oneshot::Receiver<()>| {
                server::run(settings, VERSION, async move {
                    let _ = stop.await;
                })
            });
            match esas_supports_rust::winservice::dispatch(runner) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    eprintln!("{message}");
                    ExitCode::from(EXIT_FAILED)
                }
            }
        }
    }
}
