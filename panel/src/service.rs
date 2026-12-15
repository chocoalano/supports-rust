//! Perintah pengelola layanan: Windows SCM, systemd (user), launchd (user).

use crate::layout::{Layout, Os};

pub const WINDOWS_SERVICE: &str = "ESASSupports";
pub const SYSTEMD_UNIT: &str = "esas-supports.service";
pub const LAUNCHD_LABEL: &str = "com.esas.supports";
/// Nama aturan firewall; installer menghapusnya saat layanan dicopot.
pub const FIREWALL_RULE: &str = "ESAS Supports";
/// Komputer lain hanya boleh menghubungi dari jaringan privat (RFC 1918), apa pun profil
/// jaringannya. Alamat internet tidak termasuk.
const FIREWALL_REMOTE: &str = "10.0.0.0/8,172.16.0.0/12,192.168.0.0/16";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    NotInstalled,
    Stopped,
    Running,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub command: Vec<String>,
    /// Kegagalan wajar (misalnya menghentikan yang memang tidak jalan).
    pub optional: bool,
}

fn command(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

fn must(parts: &[&str]) -> Step {
    Step {
        command: command(parts),
        optional: false,
    }
}

fn may(parts: &[&str]) -> Step {
    Step {
        command: command(parts),
        optional: true,
    }
}

pub fn start_steps(layout: &Layout, uid: u32) -> Vec<Step> {
    match layout.os {
        // "start=" dan nilainya adalah dua argumen terpisah bagi sc.exe.
        Os::Windows => vec![
            must(&["sc.exe", "config", WINDOWS_SERVICE, "start=", "auto"]),
            must(&["sc.exe", "start", WINDOWS_SERVICE]),
        ],
        Os::Linux => vec![
            must(&["systemctl", "--user", "daemon-reload"]),
            may(&["systemctl", "--user", "reset-failed", SYSTEMD_UNIT]),
            must(&["systemctl", "--user", "enable", "--now", SYSTEMD_UNIT]),
        ],
        Os::MacOs => vec![must(&[
            "launchctl",
            "bootstrap",
            &format!("gui/{uid}"),
            &layout.unit_file.to_string_lossy(),
        ])],
    }
}

pub fn stop_steps(layout: &Layout, uid: u32) -> Vec<Step> {
    match layout.os {
        Os::Windows => vec![
            may(&["sc.exe", "stop", WINDOWS_SERVICE]),
            must(&["sc.exe", "config", WINDOWS_SERVICE, "start=", "demand"]),
        ],
        Os::Linux => vec![must(&[
            "systemctl",
            "--user",
            "disable",
            "--now",
            SYSTEMD_UNIT,
        ])],
        Os::MacOs => vec![may(&[
            "launchctl",
            "bootout",
            &format!("gui/{uid}/{LAUNCHD_LABEL}"),
        ])],
    }
}

/// Windows saja: pendaftaran layanan, dipanggil installer.
pub fn install_steps(layout: &Layout) -> Vec<Step> {
    if layout.os != Os::Windows {
        return Vec::new();
    }
    let program = format!("\"{}\" service", layout.service_exe.display());
    let define = |verb: &str, start: &[&str]| {
        let mut parts = vec!["sc.exe", verb, WINDOWS_SERVICE, "binPath=", &program];
        parts.extend_from_slice(start);
        parts.extend([
            "obj=",
            r"NT AUTHORITY\LocalService",
            "DisplayName=",
            "ESAS Supports",
        ]);
        command(&parts)
    };
    vec![
        // Layanan baru terdaftar dalam keadaan berhenti; Start meminta password.
        Step {
            command: define("create", &["start=", "demand"]),
            optional: true,
        },
        // Tanpa `start=`: pembaruan tidak mengubah apakah layanan menyala saat boot.
        Step {
            command: define("config", &[]),
            optional: false,
        },
        may(&[
            "sc.exe",
            "description",
            WINDOWS_SERVICE,
            "Transkripsi suara lokal ESAS",
        ]),
        // Layanan yang mati sendiri (crash, atau tidak mendapat port saat boot) dinyalakan lagi
        // oleh Windows: 5 detik, 5 detik, lalu tiap 30 detik. Penghitungnya di-reset sehari
        // sekali. `failureflag` membuat keluar dengan kode galat juga dihitung kegagalan; Stop
        // dari jendela kontrol keluar dengan kode 0, jadi tidak dinyalakan lagi.
        must(&[
            "sc.exe",
            "failure",
            WINDOWS_SERVICE,
            "reset=",
            "86400",
            "actions=",
            "restart/5000/restart/5000/restart/30000",
        ]),
        must(&["sc.exe", "failureflag", WINDOWS_SERVICE, "1"]),
    ]
}

/// Windows saja: membuka port layanan untuk komputer lain di jaringan privat, pada profil
/// jaringan apa pun. Aturan lama (hanya profil Private dan Domain) tidak berlaku lagi ketika
/// Windows menandai jaringan sebagai Public sesudah restart. Aman dijalankan berulang:
/// aturan dihapus dulu supaya tidak menggandakan.
pub fn firewall_steps(layout: &Layout) -> Vec<Step> {
    if layout.os != Os::Windows {
        return Vec::new();
    }
    let name = format!("name={FIREWALL_RULE}");
    vec![
        may(&[
            "netsh.exe",
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &name,
        ]),
        must(&[
            "netsh.exe",
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &name,
            "dir=in",
            "action=allow",
            "protocol=TCP",
            "profile=any",
            &format!("remoteip={FIREWALL_REMOTE}"),
            &format!("program={}", layout.service_exe.display()),
        ]),
    ]
}

/// Windows: layanan berjalan sebagai LocalService (S-1-5-19), bukan SYSTEM.
pub fn protect_steps(layout: &Layout) -> Vec<Step> {
    if layout.os != Os::Windows {
        return Vec::new();
    }
    let logs = layout.log_file.parent().unwrap_or(&layout.log_file);
    vec![
        // Hanya Administrators, SYSTEM, dan akun layanan.
        must(&[
            "icacls.exe",
            &layout.config_file.to_string_lossy(),
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-32-544:F",
            "*S-1-5-18:F",
            "*S-1-5-19:R",
        ]),
        must(&[
            "icacls.exe",
            &logs.to_string_lossy(),
            "/grant",
            "*S-1-5-19:(OI)(CI)M",
        ]),
        must(&[
            "icacls.exe",
            &layout.kb_dir.to_string_lossy(),
            "/grant",
            "*S-1-5-19:(OI)(CI)M",
        ]),
    ]
}

pub fn query_command(layout: &Layout, uid: u32) -> Vec<String> {
    match layout.os {
        Os::Windows => command(&["sc.exe", "query", WINDOWS_SERVICE]),
        Os::Linux => command(&[
            "systemctl",
            "--user",
            "show",
            SYSTEMD_UNIT,
            "--property=ActiveState,ExecMainStatus",
        ]),
        Os::MacOs => command(&["launchctl", "print", &format!("gui/{uid}/{LAUNCHD_LABEL}")]),
    }
}

fn stopped_with(code: &str) -> State {
    // Kode keluar layanan: lihat `esas-supports`.
    State::Failed(match code {
        "2" => "Konfigurasi esas.env salah (kode 2); lihat log".into(),
        "3" => "Port sudah dipakai program lain (kode 3)".into(),
        other => format!("Layanan berhenti dengan kode {other}; lihat log"),
    })
}

/// Nilai setelah `label` pada baris pertama yang memuatnya.
fn field<'a>(output: &'a str, label: &str, separator: char) -> Option<&'a str> {
    output.lines().find_map(|line| {
        let (name, value) = line.split_once(separator)?;
        (name.trim() == label).then(|| value.trim())
    })
}

fn first(value: Option<&str>) -> &str {
    value
        .and_then(|v| v.split_whitespace().next())
        .unwrap_or("")
}

pub fn parse_state(os: Os, code: i32, output: &str) -> State {
    match os {
        Os::Windows => {
            if code == 1060 {
                return State::NotInstalled;
            }
            match first(field(output, "STATE", ':')) {
                "1" => match first(field(output, "WIN32_EXIT_CODE", ':')) {
                    // 1077: belum pernah dijalankan sejak boot.
                    "0" | "1077" => State::Stopped,
                    "1066" => stopped_with(first(field(output, "SERVICE_EXIT_CODE", ':'))),
                    other => stopped_with(other),
                },
                "" => State::Failed(format!("status layanan tidak terbaca (sc {code})")),
                _ => State::Running,
            }
        }
        Os::Linux => match field(output, "ActiveState", '=') {
            Some("active" | "activating" | "reloading" | "deactivating") => State::Running,
            Some("inactive") => State::Stopped,
            Some("failed") => stopped_with(field(output, "ExecMainStatus", '=').unwrap_or("?")),
            _ => State::Failed(format!("systemd tidak bisa dihubungi: {}", output.trim())),
        },
        Os::MacOs => {
            if code != 0 {
                return State::Stopped;
            }
            let exit = field(output, "last exit code", '=').filter(|v| !v.starts_with('('));
            match (field(output, "state", '='), exit) {
                (Some("not running"), Some(exit)) => stopped_with(exit),
                (Some("not running"), None) => State::Stopped,
                _ => State::Running,
            }
        }
    }
}

/// Isi unit systemd atau plist launchd; `None` di Windows (didaftarkan installer).
pub fn unit_content(layout: &Layout) -> Option<String> {
    let exe = layout.service_exe.to_string_lossy();
    let config = layout.config_file.to_string_lossy();
    match layout.os {
        Os::Windows => None,
        Os::Linux => {
            let quote = |text: &str| {
                format!(
                    "\"{}\"",
                    text.replace('\\', "\\\\")
                        .replace('"', "\\\"")
                        .replace('%', "%%")
                )
            };
            Some(format!(
                "[Unit]\nDescription=ESAS Supports (transkripsi lokal)\n\n\
                 [Service]\nExecStart={} --config {} serve\nRestart=on-failure\nRestartSec=5\n\
                 RestartPreventExitStatus=2 3\n\n\
                 [Install]\nWantedBy=default.target\n",
                quote(&exe),
                quote(&config)
            ))
        }
        Os::MacOs => {
            let text = |value: &str| {
                value
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            };
            Some(format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 <key>Label</key><string>{LAUNCHD_LABEL}</string>\n\
                 <key>ProgramArguments</key>\n<array>\n\
                 <string>{}</string>\n<string>--config</string>\n<string>{}</string>\n<string>serve</string>\n\
                 </array>\n\
                 <key>RunAtLoad</key><true/>\n\
                 </dict>\n</plist>\n",
                text(&exe),
                text(&config)
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn layout(os: Os) -> Layout {
        Layout {
            os,
            service_exe: PathBuf::from("/opt/a & b/esas-supports"),
            config_file: PathBuf::from("/h/100% saya/esas.env"),
            log_file: PathBuf::from("/h/log"),
            kb_dir: PathBuf::from("/h/kb"),
            unit_file: PathBuf::from("/h/unit file"),
        }
    }

    fn lines(steps: &[Step]) -> Vec<String> {
        steps.iter().map(|s| s.command.join(" ")).collect()
    }

    #[test]
    fn windows_start_also_makes_the_service_automatic_and_stop_undoes_it() {
        let l = layout(Os::Windows);
        assert_eq!(
            lines(&start_steps(&l, 0)),
            [
                "sc.exe config ESASSupports start= auto",
                "sc.exe start ESASSupports"
            ]
        );
        assert_eq!(
            lines(&stop_steps(&l, 0)),
            [
                "sc.exe stop ESASSupports",
                "sc.exe config ESASSupports start= demand"
            ]
        );
        assert_eq!(query_command(&l, 0).join(" "), "sc.exe query ESASSupports");
        assert_eq!(unit_content(&l), None);
    }

    #[test]
    fn windows_states_are_read_from_sc_output() {
        let out = |state: &str, exit: u32| {
            format!(
                "SERVICE_NAME: ESASSupports\n        TYPE               : 10  WIN32_OWN_PROCESS\n        STATE              : {state}\n        WIN32_EXIT_CODE    : {exit}  (0x0)\n        SERVICE_EXIT_CODE  : 3  (0x3)\n"
            )
        };
        let parse = |code, text: &str| parse_state(Os::Windows, code, text);
        assert_eq!(parse(0, &out("4  RUNNING", 0)), State::Running);
        assert_eq!(parse(0, &out("2  START_PENDING", 0)), State::Running);
        assert_eq!(parse(0, &out("1  STOPPED", 0)), State::Stopped);
        assert_eq!(parse(0, &out("1  STOPPED", 1077)), State::Stopped);
        assert!(matches!(parse(0, &out("1  STOPPED", 1066)), State::Failed(m) if m.contains('3')));
        assert_eq!(parse(1060, "FAILED 1060"), State::NotInstalled);
    }

    #[test]
    fn windows_lets_only_admins_and_the_service_read_the_api_key() {
        let steps = lines(&protect_steps(&layout(Os::Windows)));
        assert_eq!(
            steps,
            [
                "icacls.exe /h/100% saya/esas.env /inheritance:r /grant:r *S-1-5-32-544:F *S-1-5-18:F *S-1-5-19:R",
                "icacls.exe /h /grant *S-1-5-19:(OI)(CI)M",
                "icacls.exe /h/kb /grant *S-1-5-19:(OI)(CI)M"
            ]
        );
        assert!(protect_steps(&layout(Os::Linux)).is_empty());
    }

    #[test]
    fn known_exit_codes_are_said_in_words() {
        let failed = |code: &str| match parse_state(
            Os::Linux,
            0,
            &format!("ActiveState=failed\nExecMainStatus={code}\n"),
        ) {
            State::Failed(message) => message,
            other => panic!("{other:?}"),
        };
        assert!(failed("3").contains("Port"), "{}", failed("3"));
        assert!(failed("2").contains("Konfigurasi"), "{}", failed("2"));
        assert!(failed("9").contains('9'));
    }

    #[test]
    fn windows_registers_the_service_stopped_as_a_low_privilege_account() {
        let install = install_steps(&layout(Os::Windows));
        // Membuat gagal bila sudah ada; `config` yang menentukan hasil akhir.
        assert!(install[0].optional && !install[1].optional);
        for step in &install[..2] {
            assert_eq!(step.command[0], "sc.exe");
            assert!(
                step.command
                    .contains(&"\"/opt/a & b/esas-supports\" service".to_string())
            );
            assert!(
                step.command
                    .contains(&"NT AUTHORITY\\LocalService".to_string())
            );
        }
        // Pemasangan tidak menyalakan apa pun (Start butuh password), dan pembaruan
        // mempertahankan jenis start yang sudah dipilih pengguna.
        assert!(install[0].command.join(" ").contains("start= demand"));
        assert!(!install[1].command.contains(&"start=".to_string()));
        assert!(install_steps(&layout(Os::MacOs)).is_empty());
    }

    #[test]
    fn windows_restarts_a_service_that_dies_but_not_one_that_was_stopped() {
        let install = lines(&install_steps(&layout(Os::Windows)));
        assert!(
            install.contains(
                &"sc.exe failure ESASSupports reset= 86400 actions= restart/5000/restart/5000/restart/30000"
                    .to_string()
            ),
            "{install:?}"
        );
        // Tanpa flag ini, keluar dengan kode galat (port belum siap saat boot) tidak dinyalakan lagi.
        assert!(install.contains(&"sc.exe failureflag ESASSupports 1".to_string()));
        assert!(
            !install
                .iter()
                .any(|l| l.contains("failure") && l.contains("demand"))
        );
    }

    #[test]
    fn windows_opens_the_port_on_every_network_profile_but_only_to_private_ranges() {
        let l = layout(Os::Windows);
        let steps = firewall_steps(&l);
        assert_eq!(steps.len(), 2);
        // Aturan lama dihapus dulu; kegagalannya (belum ada) wajar.
        assert!(steps[0].optional && steps[0].command.contains(&"delete".to_string()));
        let add = &steps[1];
        assert!(!add.optional);
        for want in [
            "name=ESAS Supports",
            "dir=in",
            "action=allow",
            "protocol=TCP",
            "profile=any",
            "remoteip=10.0.0.0/8,172.16.0.0/12,192.168.0.0/16",
            "program=/opt/a & b/esas-supports",
        ] {
            assert!(
                add.command.contains(&want.to_string()),
                "{want}: {:?}",
                add.command
            );
        }
        // Profil Public tidak boleh dikecualikan, dan alamat internet tidak boleh masuk.
        assert!(!add.command.join(" ").contains("profile=private"));
        assert!(!add.command.join(" ").contains("remoteip=any"));
        assert!(firewall_steps(&layout(Os::Linux)).is_empty());
        assert!(firewall_steps(&layout(Os::MacOs)).is_empty());
    }

    #[test]
    fn linux_runs_a_user_unit_without_root() {
        let l = layout(Os::Linux);
        assert_eq!(
            lines(&start_steps(&l, 0)),
            [
                "systemctl --user daemon-reload",
                "systemctl --user reset-failed esas-supports.service",
                "systemctl --user enable --now esas-supports.service"
            ]
        );
        assert!(start_steps(&l, 0)[1].optional);
        assert_eq!(
            lines(&stop_steps(&l, 0)),
            ["systemctl --user disable --now esas-supports.service"]
        );
        let unit = unit_content(&l).unwrap();
        assert!(
            unit.contains(
                r#"ExecStart="/opt/a & b/esas-supports" --config "/h/100%% saya/esas.env" serve"#
            ),
            "{unit}"
        );
        // Konfigurasi salah (2) atau port terpakai (3) tidak diulang terus-menerus.
        assert!(unit.contains("RestartPreventExitStatus=2 3"));
        assert!(unit.contains("WantedBy=default.target"));
    }

    #[test]
    fn linux_states_are_read_from_systemctl_show() {
        let parse = |text: &str| parse_state(Os::Linux, 0, text);
        assert_eq!(
            parse("ActiveState=active\nExecMainStatus=0\n"),
            State::Running
        );
        assert_eq!(parse("ActiveState=activating\n"), State::Running);
        assert_eq!(parse("ActiveState=inactive\n"), State::Stopped);
        assert!(matches!(
            parse("ActiveState=failed\nExecMainStatus=3\n"),
            State::Failed(m) if m.contains('3')
        ));
        assert!(matches!(
            parse_state(Os::Linux, 1, "Failed to connect to bus"),
            State::Failed(_)
        ));
    }

    #[test]
    fn mac_loads_a_launch_agent_for_the_user() {
        let l = layout(Os::MacOs);
        assert_eq!(
            lines(&start_steps(&l, 501)),
            ["launchctl bootstrap gui/501 /h/unit file"]
        );
        assert_eq!(
            lines(&stop_steps(&l, 501)),
            ["launchctl bootout gui/501/com.esas.supports"]
        );
        assert!(stop_steps(&l, 501)[0].optional);
        assert_eq!(
            query_command(&l, 501).join(" "),
            "launchctl print gui/501/com.esas.supports"
        );
        let plist = unit_content(&l).unwrap();
        assert!(
            plist.contains("<string>/opt/a &amp; b/esas-supports</string>"),
            "{plist}"
        );
        assert!(plist.contains("<string>serve</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
    }

    #[test]
    fn mac_states_are_read_from_launchctl_print() {
        let parse = |code, text: &str| parse_state(Os::MacOs, code, text);
        assert_eq!(parse(113, "Could not find service"), State::Stopped);
        assert_eq!(
            parse(0, "x = {\n\tstate = running\n\tpid = 1\n}"),
            State::Running
        );
        assert!(matches!(
            parse(0, "x = {\n\tstate = not running\n\tlast exit code = 3\n}"),
            State::Failed(m) if m.contains('3')
        ));
        assert_eq!(
            parse(
                0,
                "state = spawn scheduled\n\tlast exit code = (never exited)"
            ),
            State::Running
        );
    }
}
