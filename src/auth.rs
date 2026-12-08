//! Pemeriksaan `X-API-Key` dan rate limit per key + `X-Tenant`, seperti layanan lama.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::ApiKey;
use crate::error::ApiError;

pub struct Authenticator {
    keys: Vec<(String, [u8; 32])>,
    debug: bool,
}

fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

impl Authenticator {
    pub fn new(keys: &[ApiKey], debug: bool) -> Self {
        Self {
            keys: keys
                .iter()
                .map(|k| (k.label.clone(), digest(&k.key)))
                .collect(),
            debug,
        }
    }

    /// Mengembalikan label pemanggil. Semua key dibandingkan (waktu konstan).
    pub fn authenticate(&self, presented: Option<&str>) -> Result<String, ApiError> {
        if self.keys.is_empty() {
            if self.debug {
                return Ok("debug".into());
            }
            return Err(ApiError::new(
                503,
                "api_keys_not_configured",
                "This service has no usable API keys configured and will not serve requests. Set FSA_API_KEYS.",
            ));
        }
        let Some(presented) = presented.filter(|p| !p.is_empty()) else {
            return Err(ApiError::new(
                401,
                "unauthorized",
                "Missing X-API-Key header.",
            ));
        };
        let hash = digest(presented);
        let mut caller = None;
        for (label, key) in &self.keys {
            if bool::from(hash[..].ct_eq(&key[..])) {
                caller = Some(label.clone());
            }
        }
        caller.ok_or_else(|| ApiError::new(401, "unauthorized", "That API key is not recognised."))
    }
}

/// `X-Tenant` sebagaimana dihitung dan dicatat: dipangkas, paling panjang 64 karakter.
pub fn tenant(header: &str) -> String {
    header.trim().chars().take(64).collect()
}

const WINDOW: Duration = Duration::from_secs(60);
/// `X-Tenant` diisi klien, jadi jumlah ember yang dibuatnya dibatasi.
const MAX_BUCKETS: usize = 10_000;

#[derive(Default)]
struct Buckets {
    map: HashMap<(String, String), (Instant, u32)>,
    sweep_at: Option<Instant>,
}

pub struct Limiter {
    limit: u32,
    buckets: Mutex<Buckets>,
}

impl Limiter {
    /// `limit` 0 mematikan pembatasan.
    pub fn new(limit_per_minute: u32) -> Self {
        Self {
            limit: limit_per_minute,
            buckets: Mutex::default(),
        }
    }

    pub fn allow(&self, caller: &str, tenant: &str, now: Instant) -> Result<(), ApiError> {
        if self.limit == 0 {
            return Ok(());
        }
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if buckets.sweep_at.is_none_or(|at| now >= at) {
            buckets
                .map
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < WINDOW);
            buckets.sweep_at = Some(now + WINDOW);
        }
        let mut key = (caller.to_string(), self::tenant(tenant));
        if buckets.map.len() >= MAX_BUCKETS && !buckets.map.contains_key(&key) {
            key.1 = "\0lainnya".into();
        }
        let (start, count) = buckets.map.entry(key).or_insert((now, 0));
        let elapsed = now.saturating_duration_since(*start);
        if elapsed >= WINDOW {
            (*start, *count) = (now, 0);
        } else if *count >= self.limit {
            return Err(ApiError::rate_limited(
                (WINDOW - elapsed).as_secs() + 1,
                self.limit,
            ));
        }
        *count += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn keys() -> Vec<ApiKey> {
        vec![
            ApiKey {
                label: "hrms".into(),
                key: "k1".into(),
            },
            ApiKey {
                label: "uji".into(),
                key: "k2".into(),
            },
        ]
    }

    #[test]
    fn a_known_key_names_its_caller() {
        let auth = Authenticator::new(&keys(), false);
        assert_eq!(auth.authenticate(Some("k2")).unwrap(), "uji");
    }

    #[test]
    fn refusals_use_the_baseline_words() {
        let auth = Authenticator::new(&keys(), false);
        for (presented, message) in [
            (None, "Missing X-API-Key header."),
            (Some(""), "Missing X-API-Key header."),
            (Some("salah"), "That API key is not recognised."),
        ] {
            let e = auth.authenticate(presented).unwrap_err();
            assert_eq!(
                (e.status, e.code, e.message.as_str()),
                (401, "unauthorized", message)
            );
        }
    }

    #[test]
    fn without_keys_only_debug_serves() {
        let e = Authenticator::new(&[], false)
            .authenticate(Some("x"))
            .unwrap_err();
        assert_eq!((e.status, e.code), (503, "api_keys_not_configured"));
        assert_eq!(
            Authenticator::new(&[], true).authenticate(None).unwrap(),
            "debug"
        );
    }

    #[test]
    fn each_tenant_has_its_own_window() {
        let limiter = Limiter::new(2);
        let start = Instant::now();
        for _ in 0..2 {
            limiter.allow("hrms", "a", start).unwrap();
        }
        let e = limiter
            .allow("hrms", "a", start + Duration::from_secs(10))
            .unwrap_err();
        assert_eq!(
            (e.status, e.code, e.retry_after),
            (429, "rate_limited", Some(51))
        );
        assert_eq!(e.details["limit"], 2);
        limiter.allow("hrms", "b", start).unwrap();
        limiter
            .allow("hrms", "a", start + Duration::from_secs(60))
            .unwrap();
    }

    #[test]
    fn zero_means_unlimited_and_tenant_names_are_bounded() {
        let limiter = Limiter::new(0);
        for _ in 0..1000 {
            limiter.allow("x", "", Instant::now()).unwrap();
        }
        assert_eq!(tenant(&format!("  {}  ", "é".repeat(80))), "é".repeat(64));
    }
}
