//! Persiapan kemiripan wajah: apa yang masih kurang agar rute wajah menjawab. Yang menilai adalah
//! layanan sendiri (`esas-supports face status --json`), jadi jendela kontrol tidak punya salinan
//! aturannya dan tidak bisa berbeda pendapat dengan layanan.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FaceSetup {
    /// `FSA_FACE_ENABLED`; mati berarti operator memang tidak memakai fitur ini.
    pub enabled: bool,
    pub license_accepted: bool,
    pub models_ready: bool,
    pub ready: bool,
    #[serde(default)]
    pub model_dir: String,
    #[serde(default)]
    pub download_bytes: u64,
}

/// Langkah berikutnya bagi operator, berurutan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Models,
    License,
}

impl FaceSetup {
    /// Jawaban perintah mungkin didahului baris lain (peringatan); yang dibaca baris JSON-nya.
    pub fn parse(output: &str) -> Result<FaceSetup, String> {
        let line = output
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))
            .ok_or_else(|| format!("jawaban status wajah tidak dikenal: {}", output.trim()))?;
        serde_json::from_str(line).map_err(|e| format!("status wajah tidak terbaca: {e}"))
    }

    /// Fitur menyala tetapi belum bisa dipakai.
    pub fn needs_attention(&self) -> bool {
        self.enabled && !self.ready
    }

    pub fn next(&self) -> Option<Next> {
        if !self.models_ready {
            Some(Next::Models)
        } else if !self.license_accepted {
            Some(Next::License)
        } else {
            None
        }
    }

    /// Ukuran unduhan dalam MB, dibulatkan ke atas.
    pub fn megabytes(&self) -> u64 {
        self.download_bytes.div_ceil(1_000_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"enabled":true,"license_accepted":false,"models_ready":true,"ready":false,"model_dir":"/m/face","problems":["license_ack_missing"],"download_bytes":0}"#;

    #[test]
    fn the_services_answer_is_read_even_with_a_warning_before_it() {
        let setup = FaceSetup::parse(&format!("peringatan apa pun\n{JSON}\n")).unwrap();
        assert!(setup.models_ready && !setup.license_accepted && !setup.ready);
        assert_eq!(setup.model_dir, "/m/face");
        assert!(FaceSetup::parse("bukan json").is_err());
        assert!(FaceSetup::parse("{rusak").is_err());
    }

    #[test]
    fn the_next_step_is_the_first_thing_missing_and_a_disabled_feature_never_nags() {
        let mut s = FaceSetup::parse(JSON).unwrap();
        assert_eq!(s.next(), Some(Next::License));
        assert!(s.needs_attention());
        s.models_ready = false;
        s.download_bytes = 38_928_942;
        assert_eq!(s.next(), Some(Next::Models), "model dulu, baru pernyataan");
        assert_eq!(s.megabytes(), 39);
        s.enabled = false;
        assert!(!s.needs_attention());
        s.enabled = true;
        s.models_ready = true;
        s.license_accepted = true;
        s.ready = true;
        assert_eq!(s.next(), None);
        assert!(!s.needs_attention());
    }
}
