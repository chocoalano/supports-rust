//! Bagian terminal yang bisa diuji: perintah mana yang meminta password.

use std::io::IsTerminal;

use crate::password;

/// Menolak perintah yang mengubah keadaan layanan bila password-nya salah.
pub fn authorize(
    command: &str,
    hash: &str,
    ask: impl FnOnce() -> Result<String, String>,
) -> Result<(), String> {
    if !matches!(command, "start" | "stop" | "restart") {
        return Ok(());
    }
    if password::verify(&ask()?, hash) {
        Ok(())
    } else {
        Err("Password salah".into())
    }
}

/// Dari `ESAS_PASSWORD` (untuk skrip), prompt tersembunyi di terminal, atau satu baris masukan.
pub fn read_password() -> Result<String, String> {
    if let Ok(password) = std::env::var("ESAS_PASSWORD") {
        return Ok(password);
    }
    let fail = |e: std::io::Error| format!("password tidak terbaca: {e}");
    if std::io::stdin().is_terminal() {
        return rpassword::prompt_password("Password: ").map_err(fail);
    }
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).map_err(fail)? == 0 {
        return Err("password diperlukan: isi ESAS_PASSWORD atau kirim lewat masukan".into());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::light_hash;

    #[test]
    fn start_stop_and_restart_need_the_password() {
        let hash = light_hash("benar");
        for command in ["start", "stop", "restart"] {
            let ok = authorize(command, &hash, || Ok("benar".into()));
            assert_eq!(ok, Ok(()), "{command}");
            let error = authorize(command, &hash, || Ok("salah".into())).unwrap_err();
            assert_eq!(error, "Password salah", "{command}");
            let error = authorize(command, &hash, || Err("tidak ada masukan".into()));
            assert_eq!(error, Err("tidak ada masukan".into()), "{command}");
        }
    }

    #[test]
    fn looking_and_installing_do_not_ask() {
        let hash = light_hash("benar");
        for command in ["status", "init", "tidak-dikenal"] {
            let ok = authorize(command, &hash, || panic!("{command} tidak boleh bertanya"));
            assert_eq!(ok, Ok(()));
        }
    }
}
