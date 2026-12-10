//! `esas.env`: dibuat sekali dengan API key acak, tidak pernah ditimpa.

use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;

use crate::envfile::parse_env_file;
use crate::layout::Layout;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Endpoint {
    /// Alamat yang dihubungi dari komputer ini.
    pub address: String,
    pub api_prefix: String,
    pub api_key: Option<String>,
}

impl Endpoint {
    pub fn docs_url(&self) -> String {
        format!("http://{}/docs/", self.address)
    }
}

pub fn new_api_key() -> String {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).expect("sumber acak sistem operasi tersedia");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `true` bila berkas baru dibuat.
pub fn ensure_config(layout: &Layout) -> std::io::Result<bool> {
    if layout.config_file.is_file() {
        add_knowledge_folder(layout)?;
        return Ok(false);
    }
    if let Some(parent) = layout.config_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = format!(
        "# Dibuat oleh ESAS Supports. Restart layanan setelah mengubah berkas ini.\n\
         FSA_API_KEYS=panel:{key}\n\
         FSA_LISTEN_ADDR=0.0.0.0:8002\n\
         FSA_STT_DEFAULT_LANGUAGE=id\n\
         FSA_STT_ALLOWED_LANGUAGES=id,en\n\
         FSA_LOG_FILE={log}\n\
         FSA_KB_DIR={kb}\n",
        key = new_api_key(),
        log = layout.log_file.display(),
        kb = layout.kb_dir.display(),
    );
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&layout.config_file)?
        .write_all(text.as_bytes())?;
    Ok(true)
}

/// Konfigurasi dari versi tanpa chatbot belum menyebut folder dokumennya; bawaan layanan
/// ada di folder program, yang tidak bisa ditulis. Baris lain tidak disentuh.
fn add_knowledge_folder(layout: &Layout) -> std::io::Result<()> {
    let text = std::fs::read_to_string(&layout.config_file)?;
    if parse_env_file(&text).contains_key("FSA_KB_DIR") {
        return Ok(());
    }
    let newline = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let line = format!("{newline}FSA_KB_DIR={}\n", layout.kb_dir.display());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&layout.config_file)?
        .write_all(line.as_bytes())
}

pub fn read_endpoint(config: &Path) -> Endpoint {
    let values = parse_env_file(&std::fs::read_to_string(config).unwrap_or_default());
    let value = |name: &str| values.get(name).map(|v| v.trim()).filter(|v| !v.is_empty());
    let listen = value("FSA_LISTEN_ADDR").unwrap_or("0.0.0.0:8002");
    let address = match listen.parse::<SocketAddr>() {
        // Alamat "semua antarmuka" dihubungi lewat loopback.
        Ok(a) if a.ip().is_unspecified() => format!("127.0.0.1:{}", a.port()),
        _ => listen.to_string(),
    };
    let api_key = value("FSA_API_KEYS")
        .and_then(|keys| keys.split(',').next())
        .map(|entry| entry.split_once(':').map_or(entry, |(_, key)| key))
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty());
    Endpoint {
        address,
        api_prefix: value("FSA_API_PREFIX")
            .unwrap_or("/api/v1")
            .trim_end_matches('/')
            .to_string(),
        api_key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Os;

    fn layout(dir: &Path) -> Layout {
        Layout {
            os: Os::current(),
            service_exe: dir.join("esas-supports"),
            config_file: dir.join("baru").join("esas.env"),
            log_file: dir.join("log ü").join("layanan.log"),
            kb_dir: dir.join("kb ü"),
            unit_file: dir.join("unit"),
        }
    }

    #[test]
    fn a_first_start_writes_a_config_that_works_without_editing() {
        let temp = tempfile::tempdir().unwrap();
        let l = layout(temp.path());
        assert!(ensure_config(&l).unwrap());
        let text = std::fs::read_to_string(&l.config_file).unwrap();
        let values = crate::envfile::parse_env_file(&text);
        assert_eq!(values["FSA_LOG_FILE"], l.log_file.to_str().unwrap());
        assert_eq!(values["FSA_KB_DIR"], l.kb_dir.to_str().unwrap());
        // Layanan bisa diakses komputer lain; panel sendiri menghubunginya lewat loopback.
        assert_eq!(values["FSA_LISTEN_ADDR"], "0.0.0.0:8002");
        let endpoint = read_endpoint(&l.config_file);
        assert_eq!(endpoint.address, "127.0.0.1:8002");
        assert_eq!(endpoint.api_prefix, "/api/v1");
        assert!(endpoint.api_key.unwrap().len() >= 32);
        assert_eq!(endpoint_url(&l), "http://127.0.0.1:8002/docs/");
    }

    fn endpoint_url(l: &Layout) -> String {
        read_endpoint(&l.config_file).docs_url()
    }

    #[cfg(unix)]
    #[test]
    fn the_config_holding_the_key_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let l = layout(temp.path());
        ensure_config(&l).unwrap();
        let mode = std::fs::metadata(&l.config_file)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn an_existing_config_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let l = layout(temp.path());
        std::fs::create_dir_all(l.config_file.parent().unwrap()).unwrap();
        std::fs::write(
            &l.config_file,
            "FSA_API_KEYS=a:rahasia,b:lain\nFSA_LISTEN_ADDR=0.0.0.0:9000\nFSA_API_PREFIX=/v2/\n",
        )
        .unwrap();
        assert!(!ensure_config(&l).unwrap());
        // Konfigurasi dari versi sebelumnya hanya ditambah folder basis pengetahuan, sekali.
        assert!(!ensure_config(&l).unwrap());
        let text = std::fs::read_to_string(&l.config_file).unwrap();
        assert!(
            text.starts_with("FSA_API_KEYS=a:rahasia,b:lain\n"),
            "{text}"
        );
        assert_eq!(text.matches("FSA_KB_DIR=").count(), 1, "{text}");
        let endpoint = read_endpoint(&l.config_file);
        assert_eq!(endpoint.address, "127.0.0.1:9000");
        assert_eq!(endpoint.api_prefix, "/v2");
        assert_eq!(endpoint.api_key.as_deref(), Some("rahasia"));
    }

    #[test]
    fn a_chosen_knowledge_folder_is_respected() {
        let temp = tempfile::tempdir().unwrap();
        let l = layout(temp.path());
        std::fs::create_dir_all(l.config_file.parent().unwrap()).unwrap();
        std::fs::write(&l.config_file, "FSA_KB_DIR=/pilihan").unwrap();
        ensure_config(&l).unwrap();
        let text = std::fs::read_to_string(&l.config_file).unwrap();
        assert_eq!(text, "FSA_KB_DIR=/pilihan");
    }

    #[test]
    fn keys_differ_every_time() {
        assert_ne!(new_api_key(), new_api_key());
    }
}
