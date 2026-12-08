//! Letak program, konfigurasi, dan log pada tiap sistem operasi.

use std::path::{Path, PathBuf};

use crate::service::{LAUNCHD_LABEL, SYSTEMD_UNIT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub os: Os,
    pub service_exe: PathBuf,
    pub config_file: PathBuf,
    pub log_file: PathBuf,
    /// Dokumen chatbot; di folder data supaya tidak hilang saat aplikasi diperbarui.
    pub kb_dir: PathBuf,
    /// Unit systemd atau plist launchd; tidak dipakai di Windows.
    pub unit_file: PathBuf,
}

impl Layout {
    pub fn resolve(
        os: Os,
        panel_dir: &Path,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Layout, String> {
        let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let need = |name: &str| var(name).ok_or(format!("variabel {name} tidak ada"));
        let mut layout = match os {
            Os::Windows => {
                let data = need("ProgramData")?.join("ESAS Supports");
                Layout {
                    os,
                    service_exe: panel_dir.join("esas-supports.exe"),
                    config_file: panel_dir.join("esas.env"),
                    log_file: data.join("logs").join("layanan.log"),
                    kb_dir: data.join("kb"),
                    unit_file: PathBuf::new(),
                }
            }
            Os::Linux => {
                let home = need("HOME")?;
                let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
                let state = var("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state"));
                let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
                Layout {
                    os,
                    service_exe: panel_dir.join("esas-supports"),
                    config_file: config.join("esas-supports").join("esas.env"),
                    log_file: state.join("esas-supports").join("layanan.log"),
                    kb_dir: data.join("esas-supports").join("kb"),
                    unit_file: config.join("systemd/user").join(SYSTEMD_UNIT),
                }
            }
            Os::MacOs => {
                let library = need("HOME")?.join("Library");
                // Di dalam .app, layanan berada di Contents/Resources/service.
                let service_dir = match panel_dir.parent() {
                    Some(contents) if panel_dir.ends_with("Contents/MacOS") => {
                        contents.join("Resources").join("service")
                    }
                    _ => panel_dir.to_path_buf(),
                };
                Layout {
                    os,
                    service_exe: service_dir.join("esas-supports"),
                    config_file: library.join("Application Support/ESAS Supports/esas.env"),
                    log_file: library.join("Logs/ESAS Supports/layanan.log"),
                    kb_dir: library.join("Application Support/ESAS Supports/kb"),
                    unit_file: library
                        .join("LaunchAgents")
                        .join(format!("{LAUNCHD_LABEL}.plist")),
                }
            }
        };
        if let Some(home) = var("ESAS_HOME") {
            layout.config_file = home.join("esas.env");
            layout.log_file = home.join("logs").join("layanan.log");
            layout.kb_dir = home.join("kb");
            // systemd hanya membaca unit dari foldernya sendiri; launchd menerima path apa pun.
            if os == Os::MacOs {
                layout.unit_file = home.join(format!("{LAUNCHD_LABEL}.plist"));
            }
        }
        Ok(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn windows_keeps_config_beside_the_program_and_logs_in_program_data() {
        let l = Layout::resolve(
            Os::Windows,
            Path::new("/app"),
            &env(&[("ProgramData", "/pd")]),
        )
        .unwrap();
        assert_eq!(l.service_exe, Path::new("/app/esas-supports.exe"));
        assert_eq!(l.config_file, Path::new("/app/esas.env"));
        assert_eq!(l.log_file, Path::new("/pd/ESAS Supports/logs/layanan.log"));
        assert_eq!(l.kb_dir, Path::new("/pd/ESAS Supports/kb"));
    }

    #[test]
    fn linux_uses_the_xdg_folders_of_the_user() {
        let l = Layout::resolve(Os::Linux, Path::new("/opt/e"), &env(&[("HOME", "/h")])).unwrap();
        assert_eq!(l.service_exe, Path::new("/opt/e/esas-supports"));
        assert_eq!(
            l.config_file,
            Path::new("/h/.config/esas-supports/esas.env")
        );
        assert_eq!(
            l.log_file,
            Path::new("/h/.local/state/esas-supports/layanan.log")
        );
        assert_eq!(
            l.unit_file,
            Path::new("/h/.config/systemd/user/esas-supports.service")
        );
        assert_eq!(l.kb_dir, Path::new("/h/.local/share/esas-supports/kb"));
    }

    #[test]
    fn a_mac_app_finds_the_service_in_its_resources() {
        let home = env(&[("HOME", "/h")]);
        let inside = Path::new("/Applications/ESAS Supports.app/Contents/MacOS");
        let l = Layout::resolve(Os::MacOs, inside, &home).unwrap();
        assert_eq!(
            l.service_exe,
            Path::new("/Applications/ESAS Supports.app/Contents/Resources/service/esas-supports")
        );
        assert_eq!(
            l.config_file,
            Path::new("/h/Library/Application Support/ESAS Supports/esas.env")
        );
        assert_eq!(
            l.unit_file,
            Path::new("/h/Library/LaunchAgents/com.esas.supports.plist")
        );
        assert_eq!(
            l.kb_dir,
            Path::new("/h/Library/Application Support/ESAS Supports/kb")
        );
        let loose = Layout::resolve(Os::MacOs, Path::new("/x"), &home).unwrap();
        assert_eq!(loose.service_exe, Path::new("/x/esas-supports"));
    }

    #[test]
    fn esas_home_redirects_the_data_for_testing() {
        let l = Layout::resolve(
            Os::MacOs,
            Path::new("/x"),
            &env(&[("HOME", "/h"), ("ESAS_HOME", "/t")]),
        )
        .unwrap();
        assert_eq!(l.config_file, Path::new("/t/esas.env"));
        assert_eq!(l.log_file, Path::new("/t/logs/layanan.log"));
        assert_eq!(l.unit_file, Path::new("/t/com.esas.supports.plist"));
        assert_eq!(l.kb_dir, Path::new("/t/kb"));
    }

    #[test]
    fn without_a_home_folder_it_says_so() {
        assert!(Layout::resolve(Os::Linux, Path::new("/x"), &env(&[])).is_err());
    }
}
