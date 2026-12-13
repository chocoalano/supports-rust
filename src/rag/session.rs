//! Riwayat percakapan singkat per sesi, hanya di memori.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Giliran yang diingat per sesi.
pub const KEEP: usize = 4;
const IDLE: Duration = Duration::from_secs(30 * 60);
/// `session_id` diisi klien, jadi jumlah sesinya dibatasi.
const MAX_SESSIONS: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub document_id: String,
    pub title: String,
}

/// Pertanyaan yang sedang ditanyakan balik kepada penanya.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub question: String,
    /// Kosong bila penanya diminta menjelaskan, bukan memilih.
    pub choices: Vec<Choice>,
}

struct Session {
    turns: VecDeque<Turn>,
    pending: Option<Pending>,
    used: Instant,
}

#[derive(Default)]
pub struct Sessions {
    map: Mutex<HashMap<(String, String), Session>>,
}

impl Sessions {
    /// `caller` memisahkan sesi antar pemilik API key.
    pub fn history(&self, caller: &str, session: &str, now: Instant) -> Vec<Turn> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&(caller.to_string(), session.to_string()))
            .filter(|s| now.saturating_duration_since(s.used) <= IDLE)
            .map(|s| s.turns.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn remember(&self, caller: &str, session: &str, turn: Turn, now: Instant) {
        self.update(caller, session, now, |s| {
            s.turns.push_back(turn);
            while s.turns.len() > KEEP {
                s.turns.pop_front();
            }
        });
    }

    pub fn ask(&self, caller: &str, session: &str, pending: Pending, now: Instant) {
        self.update(caller, session, now, |s| s.pending = Some(pending));
    }

    /// Pertanyaan balik hanya berlaku untuk satu balasan.
    pub fn take_pending(&self, caller: &str, session: &str, now: Instant) -> Option<Pending> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.get_mut(&(caller.to_string(), session.to_string()))
            .filter(|s| now.saturating_duration_since(s.used) <= IDLE)
            .and_then(|s| s.pending.take())
    }

    fn update(&self, caller: &str, session: &str, now: Instant, change: impl FnOnce(&mut Session)) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let key = (caller.to_string(), session.to_string());
        map.retain(|_, s| now.saturating_duration_since(s.used) <= IDLE);
        if map.len() >= MAX_SESSIONS
            && !map.contains_key(&key)
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        let session = map.entry(key).or_insert_with(|| Session {
            turns: VecDeque::new(),
            pending: None,
            used: now,
        });
        session.used = now;
        change(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(n: usize) -> Turn {
        Turn {
            question: format!("t{n}"),
            answer: format!("j{n}"),
        }
    }

    fn questions(turns: &[Turn]) -> Vec<&str> {
        turns.iter().map(|t| t.question.as_str()).collect()
    }

    #[test]
    fn only_the_last_few_turns_are_kept_oldest_first() {
        let sessions = Sessions::default();
        let now = Instant::now();
        for n in 1..=6 {
            sessions.remember("web", "s1", turn(n), now);
        }
        assert_eq!(
            questions(&sessions.history("web", "s1", now)),
            ["t3", "t4", "t5", "t6"]
        );
    }

    #[test]
    fn sessions_of_different_callers_do_not_mix() {
        let sessions = Sessions::default();
        let now = Instant::now();
        sessions.remember("web", "s1", turn(1), now);
        assert!(sessions.history("lain", "s1", now).is_empty());
        assert!(sessions.history("web", "s2", now).is_empty());
    }

    #[test]
    fn an_idle_session_is_forgotten() {
        let sessions = Sessions::default();
        let start = Instant::now();
        sessions.remember("web", "s1", turn(1), start);
        let later = start + IDLE - Duration::from_secs(1);
        assert_eq!(sessions.history("web", "s1", later).len(), 1);
        let too_late = start + IDLE + Duration::from_secs(1);
        assert!(sessions.history("web", "s1", too_late).is_empty());
    }

    #[test]
    fn the_longest_idle_session_gives_way_when_there_are_too_many() {
        let sessions = Sessions::default();
        let start = Instant::now();
        for n in 0..=MAX_SESSIONS {
            let at = start + Duration::from_millis(n as u64);
            sessions.remember("web", &format!("s{n}"), turn(n), at);
        }
        let now = start + Duration::from_secs(5);
        assert!(sessions.history("web", "s0", now).is_empty());
        assert_eq!(sessions.history("web", "s1", now).len(), 1);
    }
}
