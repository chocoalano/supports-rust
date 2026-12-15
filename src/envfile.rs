//! Pembaca berkas `esas.env`, dipakai layanan dan jendela kontrol.

use std::collections::HashMap;
use std::path::Path;

/// Isi berkas dengan `key` bernilai `value`: baris yang sudah ada diganti di tempatnya, bila belum
/// ada ditambahkan di akhir. Baris lain, komentar, dan urutannya tidak berubah; baris yang
/// dikomentari (`# KEY=...`) bukan baris yang sudah ada.
pub fn with_value(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut out = String::with_capacity(text.len() + key.len() + value.len() + 2);
    for line in text.split_inclusive('\n') {
        let body = line.trim();
        let body = body.strip_prefix("export ").unwrap_or(body);
        let is_key = !body.starts_with('#')
            && body
                .split_once('=')
                .is_some_and(|(name, _)| name.trim() == key);
        if is_key && !found {
            found = true;
            let ending = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
            out.push_str(&format!("{key}={value}{ending}"));
        } else if !is_key {
            out.push_str(line);
        }
        // Baris kembar berikutnya dibuang: layanan memakai yang terakhir, jadi satu saja cukup.
    }
    if !found {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("{key}={value}\n"));
    }
    out
}

/// Mengubah satu nilai di berkas konfigurasi. Ditulis di tempat (bukan berkas baru yang
/// menggantikannya) supaya izin akses yang membatasi pembacaan API key tetap berlaku.
pub fn set_value(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    std::fs::write(path, with_value(&text, key, value))
}

/// Baris `KEY=VALUE`; `#` komentar; tanda kutip pembungkus dibuang.
pub fn parse_env_file(text: &str) -> HashMap<String, String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with('#') {
                return None;
            }
            let line = line.strip_prefix("export ").unwrap_or(line);
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q).and_then(|v| v.strip_suffix(*q)));
            Some((
                key.trim().to_string(),
                unquoted.unwrap_or(value).to_string(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_replaced_in_place_and_everything_else_is_kept() {
        let text = "# catatan\nFSA_API_KEYS=a:b\nFSA_X=lama\nFSA_Y=1\n";
        assert_eq!(
            with_value(text, "FSA_X", "baru"),
            "# catatan\nFSA_API_KEYS=a:b\nFSA_X=baru\nFSA_Y=1\n"
        );
    }

    #[test]
    fn a_missing_value_is_appended_even_without_a_final_newline() {
        assert_eq!(with_value("A=1", "B", "2"), "A=1\nB=2\n");
        assert_eq!(with_value("A=1\n", "B", "2"), "A=1\nB=2\n");
        assert_eq!(with_value("", "B", "2"), "B=2\n");
    }

    #[test]
    fn a_commented_out_line_is_not_the_setting() {
        assert_eq!(
            with_value("# FSA_X=contoh\n", "FSA_X", "1"),
            "# FSA_X=contoh\nFSA_X=1\n"
        );
    }

    #[test]
    fn exported_duplicate_and_windows_lines_become_one_clean_line() {
        assert_eq!(
            with_value("export FSA_X=1\r\nA=2\r\nFSA_X=3\r\n", "FSA_X", "9"),
            "FSA_X=9\r\nA=2\r\n"
        );
        // Kunci yang hanya sama awalannya tidak ikut diganti.
        assert_eq!(
            with_value("FSA_XY=1\n", "FSA_X", "2"),
            "FSA_XY=1\nFSA_X=2\n"
        );
        assert_eq!(
            parse_env_file(&with_value("FSA_X=1\n", "FSA_X", "a b"))["FSA_X"],
            "a b"
        );
    }

    #[cfg(unix)]
    #[test]
    fn changing_a_value_keeps_the_file_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("esas.env");
        std::fs::write(&file, "FSA_API_KEYS=a:rahasia\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        set_value(&file, "FSA_X", "1").unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(std::fs::read_to_string(&file).unwrap().contains("FSA_X=1"));
    }
}
