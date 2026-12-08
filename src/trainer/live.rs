//! Sesi latihan (panduan, kuis, peran) yang hanya hidup di memori.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_secs(30 * 60);
const MAX: usize = 1_000;

type Key = (String, String);

pub struct Live<T> {
    map: Mutex<HashMap<Key, (Instant, T)>>,
}

impl<T> Default for Live<T> {
    fn default() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
        }
    }
}

fn key(caller: &str, session: &str) -> Key {
    (caller.to_string(), session.to_string())
}

impl<T: Clone> Live<T> {
    /// `caller` memisahkan sesi antar pemilik API key.
    pub fn get(&self, caller: &str, session: &str, now: Instant) -> Option<T> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&key(caller, session))
            .filter(|(used, _)| now.saturating_duration_since(*used) <= IDLE)
            .map(|(_, value)| value.clone())
    }

    pub fn put(&self, caller: &str, session: &str, value: T, now: Instant) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let key = key(caller, session);
        map.retain(|_, (used, _)| now.saturating_duration_since(*used) <= IDLE);
        if map.len() >= MAX
            && !map.contains_key(&key)
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(key, (now, value));
    }

    pub fn remove(&self, caller: &str, session: &str) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&key(caller, session));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_belongs_to_its_owner_and_expires_when_idle() {
        let live: Live<u32> = Live::default();
        let start = Instant::now();
        live.put("a", "s1", 7, start);
        assert_eq!(live.get("a", "s1", start), Some(7));
        assert_eq!(live.get("b", "s1", start), None);
        assert_eq!(live.get("a", "s2", start), None);
        // Dipakai lagi berarti umurnya dihitung ulang.
        let later = start + Duration::from_secs(29 * 60);
        live.put("a", "s1", 8, later);
        assert_eq!(
            live.get("a", "s1", later + Duration::from_secs(29 * 60)),
            Some(8)
        );
        assert_eq!(
            live.get("a", "s1", later + Duration::from_secs(31 * 60)),
            None
        );
        live.remove("a", "s1");
        assert_eq!(live.get("a", "s1", later), None);
    }

    #[test]
    fn the_longest_idle_session_makes_room_when_full() {
        let live: Live<usize> = Live::default();
        let start = Instant::now();
        for n in 0..=1000 {
            live.put(
                "a",
                &n.to_string(),
                n,
                start + Duration::from_millis(n as u64),
            );
        }
        let now = start + Duration::from_secs(2);
        assert_eq!(live.get("a", "0", now), None);
        assert_eq!(live.get("a", "1", now), Some(1));
        assert_eq!(live.get("a", "1000", now), Some(1000));
    }
}
