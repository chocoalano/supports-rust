use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use esas_supports_rust::config::{Settings, parse_env_file};
use esas_supports_rust::doctor;
use esas_supports_rust::engine::Engine;
use esas_supports_rust::http::{AppState, router};
use esas_supports_rust::whisper::WhisperEngine;
use tracing_subscriber::EnvFilter;

const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (commit ",
    env!("BUILD_COMMIT"),
    ", ",
    env!("BUILD_TARGET"),
    ")"
);

/// Kode keluar: 1 pemeriksaan/jalannya gagal, 2 konfigurasi salah, 3 alamat tidak bisa dipakai.
const EXIT_FAILED: u8 = 1;
const EXIT_CONFIG: u8 = 2;
const EXIT_BIND: u8 = 3;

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
    /// Periksa runtime, model, dan konfigurasi
    Doctor {
        #[arg(long)]
        json: bool,
    },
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
        Command::Serve => serve(settings),
    }
}

fn init_logging(settings: &Settings) {
    // Pustaka native dibatasi ke peringatan: log tidak boleh memuat hasil dekode.
    let filter = EnvFilter::try_new(format!("{},whisper_rs=warn,ort=warn", settings.log_level))
        .unwrap_or_else(|_| EnvFilter::new("info,whisper_rs=warn,ort=warn"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false);
    if settings.log_json {
        builder.json().init();
    } else {
        builder.init();
    }
}

async fn shutdown_requested() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = interrupt => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => interrupt.await,
        }
    }
    #[cfg(not(unix))]
    interrupt.await;
}

fn serve(settings: Settings) -> ExitCode {
    init_logging(&settings);
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("runtime tidak bisa dibuat: {e}");
            return ExitCode::from(EXIT_FAILED);
        }
    };
    runtime.block_on(async move {
        let address = settings.listen_addr;
        let listener = match tokio::net::TcpListener::bind(address).await {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("tidak bisa memakai alamat {address}: {e}");
                return ExitCode::from(EXIT_BIND);
            }
        };
        if settings.api_keys.is_empty() && !settings.debug {
            tracing::warn!("FSA_API_KEYS is empty: every request will be refused");
        }
        let state = AppState::new(settings.clone());
        tracing::info!(%address, version = VERSION, "listening");

        // Liveness sudah menjawab selagi model dimuat; readiness menunggu hasilnya.
        let loading = state.clone();
        let engine_settings = settings.clone();
        tokio::task::spawn_blocking(move || match WhisperEngine::load(&engine_settings) {
            Ok((engine, models)) => {
                let model = format!("{} ({})", models.whisper.name, models.whisper.version);
                tracing::info!(%model, vad = %models.vad.version, "engine ready");
                loading.set_ready(Arc::new(engine) as Arc<dyn Engine>, &models.whisper.name);
            }
            Err(e) => {
                tracing::error!(reason = e.reason, detail = %e.detail, "engine not available; run `doctor`");
                loading.set_failed(e.reason);
            }
        });

        let grace = settings.shutdown_timeout;
        let served = axum::serve(listener, router(state))
            .with_graceful_shutdown(async move {
                shutdown_requested().await;
                tracing::info!("shutting down");
                tokio::spawn(async move {
                    tokio::time::sleep(grace).await;
                    tracing::warn!("shutdown timeout reached");
                    std::process::exit(0);
                });
            })
            .await;
        match served {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                tracing::error!(error = %e, "server failed");
                ExitCode::from(EXIT_FAILED)
            }
        }
    })
}
