//! Menjalankan API sampai diminta berhenti. Dipakai oleh `serve` dan oleh Windows Service.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tracing_subscriber::EnvFilter;

use crate::config::Settings;
use crate::engine::Engine;
use crate::http::{AppState, router};
use crate::manifest::ChatModels;
use crate::rag;
use crate::rag::llm::{self, LlamaServer};
use crate::tts;
use crate::whisper::WhisperEngine;
use crate::{monitor, usage};

/// Kode keluar: 1 pemeriksaan/jalannya gagal, 2 konfigurasi salah, 3 alamat tidak bisa dipakai.
pub const EXIT_FAILED: u8 = 1;
pub const EXIT_CONFIG: u8 = 2;
pub const EXIT_BIND: u8 = 3;

/// Log yang lebih besar dari ini disisihkan menjadi `<nama>.1` saat layanan dinyalakan.
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let mut previous = path.as_os_str().to_owned();
        previous.push(".1");
        // Gagal menyisihkan (misalnya sedang dibuka program lain) tidak boleh menahan start.
        let _ = std::fs::rename(path, PathBuf::from(previous));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn init_logging(settings: &Settings) -> Result<(), String> {
    // Pustaka native dibatasi ke peringatan: log tidak boleh memuat hasil dekode.
    let filter = EnvFilter::try_new(format!("{},whisper_rs=warn,ort=warn", settings.log_level))
        .unwrap_or_else(|_| EnvFilter::new("info,whisper_rs=warn,ort=warn"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false);
    match &settings.log_file {
        Some(path) => {
            let file = open_log(path).map_err(|e| format!("file log {}: {e}", path.display()))?;
            let builder = builder.with_writer(Mutex::new(file));
            if settings.log_json {
                builder.json().init();
            } else {
                builder.init();
            }
        }
        None => {
            let builder = builder.with_writer(std::io::stderr);
            if settings.log_json {
                builder.json().init();
            } else {
                builder.init();
            }
        }
    }
    Ok(())
}

pub fn run(
    settings: Settings,
    version: &'static str,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> u8 {
    if let Err(message) = init_logging(&settings) {
        eprintln!("{message}");
        return EXIT_CONFIG;
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            tracing::error!("runtime tidak bisa dibuat: {e}");
            return EXIT_FAILED;
        }
    };
    let code = runtime.block_on(serve(settings, version, shutdown));
    // Inferensi yang masih jalan setelah tenggat tidak ditunggu.
    runtime.shutdown_background();
    code
}

async fn serve(
    settings: Settings,
    version: &'static str,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> u8 {
    let address = settings.listen_addr;
    let listener = match tokio::net::TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(e) => {
            tracing::error!("tidak bisa memakai alamat {address}: {e}");
            return EXIT_BIND;
        }
    };
    // Hanya bila ada log berkas, dan sesudah alamat didapat: satu layanan, satu perekam.
    let _monitor = settings
        .log_file
        .as_deref()
        .map(|log| monitor::start(usage::path_beside(log), monitor::INTERVAL));
    if settings.api_keys.is_empty() && !settings.debug {
        tracing::warn!("FSA_API_KEYS is empty: every request will be refused");
    }
    let state = AppState::new(settings.clone());
    // Dengan port 0, OS yang memilih; yang dicatat adalah port yang benar-benar didapat.
    let address = listener.local_addr().unwrap_or(address);
    tracing::info!(%address, version, "listening");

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

    if settings.tts_enabled {
        let loading = state.clone();
        let tts_settings = settings.clone();
        tokio::task::spawn_blocking(move || match tts::load(&tts_settings) {
            Ok(voice) => {
                tracing::info!("voice ready");
                loading.set_tts_ready(Arc::new(voice));
            }
            Err((reason, detail)) => {
                tracing::error!(reason, detail = %detail, "voice not available; run `doctor`");
                loading.set_tts_failed(reason);
            }
        });
    }

    // Prosesnya baru ada saat pertanyaan pertama; dimatikan sebelum layanan keluar.
    let llm: Arc<OnceLock<Arc<LlamaServer>>> = Arc::default();
    if settings.chat_enabled {
        let loading = state.clone();
        let chat_settings = settings.clone();
        let llm = llm.clone();
        tokio::task::spawn_blocking(move || match rag::load(&chat_settings) {
            Ok((assistant, models)) => {
                let server = llm.get_or_init(|| {
                    Arc::new(LlamaServer::new(llm_options(&chat_settings, &models)))
                });
                tracing::info!(model = %models.llm.name, "chatbot ready");
                loading.set_chat_ready(assistant, server.clone());
            }
            Err(e) => {
                tracing::warn!(reason = e.reason, detail = %e.detail, "chatbot not available");
                loading.set_chat_failed(e.reason);
            }
        });
    }

    let (stopping, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, router(state)).with_graceful_shutdown(async move {
        shutdown.await;
        tracing::info!("shutting down");
        let _ = stopping.send(());
    });
    let grace = settings.shutdown_timeout;
    let overdue = async move {
        if stopped.await.is_err() {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(grace).await;
    };
    let code = tokio::select! {
        served = std::future::IntoFuture::into_future(server) => match served {
            Ok(()) => 0,
            Err(e) => {
                tracing::error!(error = %e, "server failed");
                EXIT_FAILED
            }
        },
        () = overdue => {
            tracing::warn!("shutdown timeout reached");
            0
        }
    };
    if let Some(llm) = llm.get() {
        llm.stop();
    }
    code
}

fn llm_options(settings: &Settings, models: &ChatModels) -> llm::Options {
    llm::Options {
        server: settings.llm_server.clone(),
        model: models.llm_path.clone(),
        context: settings.chat_context_tokens,
        threads: settings.chat_threads,
        gpu: settings.chat_gpu,
        max_tokens: settings.chat_max_tokens,
        log_file: settings
            .log_file
            .as_ref()
            .map(|log| log.with_file_name("llama-server.log")),
        startup: Duration::from_secs(180),
    }
}

/// Ctrl+C, dan SIGTERM di Unix.
pub async fn interrupted() {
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
