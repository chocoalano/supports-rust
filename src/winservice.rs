//! Integrasi Windows Service Control Manager untuk `esas-supports service`.

use std::ffi::OsString;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

/// Sama dengan nama yang didaftarkan installer dan dipakai jendela kontrol.
pub const NAME: &str = "ESASSupports";

/// Menjalankan server sampai future selesai; mengembalikan kode keluar.
pub type Runner = Box<dyn FnOnce(tokio::sync::oneshot::Receiver<()>) -> u8 + Send>;

static RUNNER: OnceLock<Mutex<Option<Runner>>> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
const ES_CONTINUOUS: u32 = 0x8000_0000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

/// Selama layanan hidup, Windows tidak masuk sleep atau hibernate karena komputer diam. Batasnya
/// berlaku untuk thread yang memintanya, jadi thread khusus ini tetap hidup sampai proses keluar.
fn keep_awake() {
    let spawned = std::thread::Builder::new()
        .name("keep-awake".into())
        .spawn(|| {
            // SAFETY: fungsi Win32 tanpa pointer; hanya mengubah keadaan thread ini.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            loop {
                std::thread::park();
            }
        });
    if let Err(e) = spawned {
        // Layanan tetap jalan; hanya komputernya yang boleh tidur.
        eprintln!("pencegah sleep tidak bisa dipasang: {e}");
    }
}

/// Hanya berhasil bila proses dinyalakan oleh Service Control Manager.
pub fn dispatch(runner: Runner) -> Result<(), String> {
    let _ = RUNNER.set(Mutex::new(Some(runner)));
    service_dispatcher::start(NAME, ffi_service_main)
        .map_err(|e| format!("bukan dijalankan sebagai Windows Service: {e}"))
}

fn status(state: ServiceState, code: u8) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: match code {
            0 => ServiceExitCode::Win32(0),
            code => ServiceExitCode::ServiceSpecific(code.into()),
        },
        checkpoint: 0,
        wait_hint: Duration::from_secs(if state == ServiceState::StopPending {
            30
        } else {
            0
        }),
        process_id: None,
    }
}

fn service_main(_arguments: Vec<OsString>) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let stop = Mutex::new(Some(stop));
    let handle: std::sync::Arc<OnceLock<service_control_handler::ServiceStatusHandle>> =
        Default::default();
    let reporting = handle.clone();
    let registered = service_control_handler::register(NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            if let Some(handle) = reporting.get() {
                let _ = handle.set_service_status(status(ServiceState::StopPending, 0));
            }
            if let Some(stop) = stop.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = stop.send(());
            }
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    });
    let Ok(registered) = registered else {
        return;
    };
    let _ = handle.set(registered);
    keep_awake();
    let _ = registered.set_service_status(status(ServiceState::Running, 0));
    let runner = RUNNER
        .get()
        .and_then(|r| r.lock().unwrap_or_else(|e| e.into_inner()).take());
    let code = runner.map_or(1, |run| run(stopped));
    let _ = registered.set_service_status(status(ServiceState::Stopped, code));
}
