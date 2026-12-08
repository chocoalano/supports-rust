//! Binary sungguhan: Start, Stop, dan Restart ditolak tanpa password yang benar.
//! Hanya Unix: di Windows binary ini meminta hak administrator, dan diuji lewat installer.
#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn panel(argument: &str, home: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_esas-panel"));
    c.arg(argument)
        .env("ESAS_HOME", home)
        // Tanpa `launchctl`/`systemctl`: layanan sungguhan tidak tersentuh walau penjaganya rusak.
        .env("PATH", home)
        .env_remove("ESAS_PASSWORD")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn typed(mut c: Command, input: &str) -> Output {
    let mut child = c.stdin(Stdio::piped()).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_wrong_password_changes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    for command in ["start", "stop", "restart"] {
        let from_env = panel(command, temp.path())
            .env("ESAS_PASSWORD", "salah")
            .output()
            .unwrap();
        let from_input = typed(panel(command, temp.path()), "salah\n");
        let nothing = panel(command, temp.path()).output().unwrap();
        for output in [from_env, from_input] {
            assert!(!output.status.success(), "{command}");
            assert!(
                said(&output).contains("Password salah"),
                "{}",
                said(&output)
            );
        }
        assert!(!nothing.status.success(), "{command}");
    }
    // Ditolak sebelum konfigurasi, unit, atau layanan disentuh.
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn there_is_no_unlocked_way_to_remove_the_service() {
    let temp = tempfile::tempdir().unwrap();
    let output = panel("remove", temp.path()).output().unwrap();
    assert!(!output.status.success());
    assert!(said(&output).contains("pemakaian:"), "{}", said(&output));
}

#[test]
fn a_new_hash_can_be_made_for_changing_the_password() {
    let temp = tempfile::tempdir().unwrap();
    let output = typed(panel("hash", temp.path()), "sandi baru\n");
    assert!(output.status.success(), "{}", said(&output));
    let hash = String::from_utf8(output.stdout).unwrap();
    assert!(esas_panel::password::verify("sandi baru", hash.trim()));
}
