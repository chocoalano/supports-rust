//! Pertanyaan pelanggan yang belum bisa dijawab, untuk ditindaklanjuti admin.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

const MAX: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub question: String,
    pub times: u32,
    pub last_asked: u64,
}

pub struct Unanswered {
    path: PathBuf,
    list: Mutex<Vec<Entry>>,
}

impl Unanswered {
    pub fn open(path: PathBuf) -> Self {
        let list = Mutex::new(super::load(&path));
        Self { path, list }
    }

    pub fn record(&self, question: &str, now: u64) -> std::io::Result<()> {
        let key = super::key(question);
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        // Daftar tersimpan dari yang paling lama ke yang paling baru ditanyakan.
        let times = match list.iter().position(|e| super::key(&e.question) == key) {
            Some(at) => list.remove(at).times.saturating_add(1),
            None => 1,
        };
        list.push(Entry {
            question: question.to_string(),
            times,
            last_asked: now,
        });
        let excess = list.len().saturating_sub(MAX);
        list.drain(..excess);
        super::save(&self.path, &list)
    }

    /// Yang paling baru ditanyakan lebih dulu.
    pub fn list(&self) -> Vec<Entry> {
        let list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().rev().cloned().collect()
    }

    pub fn clear(&self) -> std::io::Result<usize> {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        let count = list.len();
        if count > 0 {
            super::save::<Entry>(&self.path, &[])?;
            list.clear();
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &std::path::Path) -> Unanswered {
        Unanswered::open(dir.join("trainer/unanswered.json"))
    }

    #[test]
    fn the_same_question_is_counted_once_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let unanswered = open(dir.path());
        unanswered.record("Bisa bayar di tempat?", 1).unwrap();
        unanswered.record("Ada warna merah?", 2).unwrap();
        unanswered.record("bisa bayar di tempat", 3).unwrap();
        let list = open(dir.path()).list();
        // Yang paling baru ditanyakan di atas.
        let seen: Vec<(&str, u32, u64)> = list
            .iter()
            .map(|e| (e.question.as_str(), e.times, e.last_asked))
            .collect();
        assert_eq!(
            seen,
            [("bisa bayar di tempat", 2, 3), ("Ada warna merah?", 1, 2)]
        );
        assert_eq!(unanswered.clear().unwrap(), 2);
        assert!(open(dir.path()).list().is_empty());
    }

    #[test]
    fn the_oldest_question_makes_room_for_the_501st() {
        let dir = tempfile::tempdir().unwrap();
        let unanswered = open(dir.path());
        for n in 0..=500 {
            unanswered.record(&format!("tanya {n}"), n).unwrap();
        }
        let list = unanswered.list();
        assert_eq!(list.len(), 500);
        assert_eq!(list.last().unwrap().question, "tanya 1");
    }
}
