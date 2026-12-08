//! Kunci Start, Stop, dan Restart. Yang tertanam hanya hash Argon2id, bukan password-nya.

use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};

/// Dibuat dengan `esas-panel hash`. CI menggantinya lewat variabel build `ESAS_PASSWORD_HASH`.
pub const HASH: &str = match option_env!("ESAS_PASSWORD_HASH") {
    Some(hash) => hash,
    None => {
        "$argon2id$v=19$m=65536,t=3,p=1$fJreTZnyR2TxTkem43jGGg$aobSXZOsJY/6z4mu4FqKM3cD6gQEyfScsLfYb58c2r0"
    }
};

fn hash_with(password: &str, memory_kib: u32, passes: u32) -> Result<String, String> {
    let fail = |e: &dyn std::fmt::Display| format!("hash gagal dibuat: {e}");
    let params = Params::new(memory_kib, passes, 1, None).map_err(|e| fail(&e))?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|e| fail(&e))
}

/// Hash Argon2id dalam format PHC. Sengaja mahal (64 MB) untuk memperlambat tebakan.
pub fn hash(password: &str) -> Result<String, String> {
    if password.is_empty() {
        return Err("password kosong".into());
    }
    hash_with(password, 64 * 1024, 3)
}

pub fn verify(password: &str, hash: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash)
        .is_ok()
}

/// Hash ringan supaya pengujian cepat; parameternya terbaca dari hash itu sendiri.
#[cfg(test)]
pub(crate) fn light_hash(password: &str) -> String {
    hash_with(password, 8, 1).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_password_is_accepted() {
        let stored = light_hash("sandi uji: aman..!!");
        assert!(verify("sandi uji: aman..!!", &stored));
        for wrong in ["sandi uji: aman..!", "Sandi uji: aman..!!", "", "x"] {
            assert!(!verify(wrong, &stored), "{wrong:?}");
        }
        assert!(!verify("sandi uji: aman..!!", "bukan hash"));
        assert!(!verify("", ""));
    }

    #[test]
    fn a_new_hash_is_costly_salted_and_never_holds_the_password() {
        let first = hash("sandi uji").unwrap();
        assert!(
            first.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"),
            "{first}"
        );
        assert!(!first.contains("sandi"));
        assert_ne!(first, hash("sandi uji").unwrap());
        assert!(verify("sandi uji", &first));
        assert!(hash("").is_err());
    }

    #[test]
    fn the_built_in_lock_is_a_strong_hash() {
        assert!(
            HASH.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"),
            "{HASH}"
        );
        assert!(!verify("", HASH));
        assert!(!verify("password", HASH));
    }
}
