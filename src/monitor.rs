//! Mengambil sampel pemakaian CPU dan RAM layanan ini dan komputer, lalu mencatatnya.

use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::usage::{self, Sample};

/// Cukup rapat untuk melihat satu transkripsi, cukup ringan untuk dijalankan terus.
pub const INTERVAL: Duration = Duration::from_secs(2);
/// Dua berkas sebesar ini memuat lebih dari 24 jam sampel.
const MAX_BYTES: u64 = 3 * 1024 * 1024;

/// Berhenti merekam saat dibuang.
pub struct Monitor {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn refresh(system: &mut System) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cpu().with_memory(),
    );
}

/// CPU dan memori sebuah proses beserta proses anaknya.
fn family(system: &System, root: Pid) -> (f32, u64) {
    system
        .processes()
        .values()
        // Di Linux tiap thread juga terdaftar, dengan memori prosesnya sendiri.
        .filter(|p| p.thread_kind().is_none())
        .filter(|p| p.pid() == root || p.parent() == Some(root))
        .fold((0.0, 0), |(cpu, memory), p| {
            (cpu + p.cpu_usage(), memory + p.memory())
        })
}

struct Reader {
    system: System,
    pid: Option<Pid>,
}

impl Reader {
    fn sample(&mut self) -> Sample {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        let service = match self.pid {
            Some(pid) => {
                refresh(&mut self.system);
                family(&self.system, pid)
            }
            None => (0.0, 0),
        };
        // Per proses, 100 berarti satu inti penuh; dibagi jumlah inti agar sebanding.
        let cores = self.system.cpus().len().max(1) as f32;
        let megabytes = |bytes: u64| (bytes / (1024 * 1024)) as u32;
        Sample {
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            service_cpu: (service.0 / cores).clamp(0.0, 100.0),
            service_mb: megabytes(service.1),
            system_cpu: self.system.global_cpu_usage().clamp(0.0, 100.0),
            system_mb: megabytes(self.system.used_memory()),
            total_mb: megabytes(self.system.total_memory()),
        }
    }
}

pub fn start(path: PathBuf, interval: Duration) -> Monitor {
    let (stop, stopped) = channel::<()>();
    let thread = std::thread::spawn(move || {
        let mut reader = Reader {
            system: System::new(),
            pid: sysinfo::get_current_pid().ok(),
        };
        // Pemakaian CPU dihitung dari selisih dua pengambilan.
        reader.sample();
        let mut complained = false;
        while stopped.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
            if let Err(e) = usage::append(&path, &reader.sample(), MAX_BYTES)
                && !complained
            {
                tracing::warn!("log pemakaian {}: {e}", path.display());
                complained = true;
            }
        }
    });
    Monitor {
        stop: Some(stop),
        thread: Some(thread),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage;
    use std::time::Instant;

    #[test]
    fn it_records_this_process_and_the_computer_until_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(usage::FILE_NAME);
        let monitor = start(path.clone(), Duration::from_millis(250));
        // Membakar CPU supaya pemakaian proses ini tidak nol, sekurangnya 1,5 detik dan sampai
        // dua sampel tercatat: di mesin sibuk satu pengambilan bisa lebih dari sedetik.
        let began = Instant::now();
        let mut x = 1u64;
        while began.elapsed() < Duration::from_millis(1_500)
            || (usage::read_since(&path, 0).len() < 2 && began.elapsed() < Duration::from_secs(30))
        {
            for _ in 0..1_000_000 {
                x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(7));
            }
        }
        drop(monitor);
        let samples = usage::read_since(&path, 0);
        assert!(samples.len() >= 2, "{samples:?}");
        for s in &samples {
            assert!(s.service_mb > 0 && s.total_mb > s.system_mb / 2, "{s:?}");
            assert!(s.total_mb > s.service_mb && s.system_mb > 0, "{s:?}");
            assert!((0.0..=100.0).contains(&s.service_cpu), "{s:?}");
            assert!((0.0..=100.0).contains(&s.system_cpu), "{s:?}");
        }
        assert!(samples.iter().any(|s| s.service_cpu > 0.0), "{samples:?}");
        let length = std::fs::metadata(&path).unwrap().len();
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), length);
    }

    /// Model bahasa berjalan sebagai proses anak; pemakaiannya bagian dari layanan.
    #[test]
    fn child_processes_count_toward_the_service_but_threads_are_not_counted_twice() {
        let (stop, stopped) = channel::<()>();
        let stopped = std::sync::Arc::new(std::sync::Mutex::new(stopped));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let stopped = stopped.clone();
                std::thread::spawn(move || {
                    let _ = stopped.lock().map(|r| r.recv());
                })
            })
            .collect();
        let mut command = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        };
        let mut child = command.stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));

        let mut system = System::new();
        let own = sysinfo::get_current_pid().unwrap();
        refresh(&mut system);
        let alone = system.process(own).unwrap().memory();
        let other = system.process(Pid::from_u32(child.id())).unwrap().memory();
        let (_, together) = family(&system, own);
        let _ = child.kill();
        let _ = child.wait();
        drop(stop);
        threads.into_iter().for_each(|t| t.join().unwrap());

        assert!(other > 0);
        assert!(together >= alone + other, "{together} < {alone} + {other}");
        // Anak dari uji lain boleh ikut terhitung, salinan memori per thread tidak.
        assert!(together < 3 * alone + other, "{together} terhitung ganda");
    }
}
