//! Fitur CPU minimum yang dipakai saat membangun whisper.cpp (lihat .cargo/config.toml).

/// Fitur yang dibutuhkan tetapi tidak ada di CPU ini.
pub fn missing_features() -> Vec<&'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        let checks = [
            ("sse4.2", std::arch::is_x86_feature_detected!("sse4.2")),
            ("avx", std::arch::is_x86_feature_detected!("avx")),
            ("avx2", std::arch::is_x86_feature_detected!("avx2")),
            ("fma", std::arch::is_x86_feature_detected!("fma")),
            ("f16c", std::arch::is_x86_feature_detected!("f16c")),
            ("bmi2", std::arch::is_x86_feature_detected!("bmi2")),
        ];
        checks
            .iter()
            .filter(|(_, ok)| !ok)
            .map(|(n, _)| *n)
            .collect()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        Vec::new()
    }
}

pub fn required_features() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "sse4.2, avx, avx2, fma, f16c, bmi2"
    } else {
        "baseline arm64"
    }
}
