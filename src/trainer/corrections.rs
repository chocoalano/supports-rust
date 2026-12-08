//! Jawaban yang ditetapkan admin. Pertanyaan yang kata-kata pentingnya sama dijawab persis
//! dengan teks ini, tanpa model bahasa.
//!
//! Sengaja bukan kemiripan embedding: modelnya memberi nilai 0,95 untuk "buka hari Minggu"
//! dan "buka hari Sabtu", sehingga jawaban yang salah akan terkirim apa adanya.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::rag::store::id_for;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub id: String,
    pub question: String,
    pub answer: String,
    pub created_at: u64,
}

pub struct Corrections {
    path: PathBuf,
    list: Mutex<Vec<Correction>>,
}

impl Corrections {
    pub fn open(path: PathBuf) -> Self {
        let list = Mutex::new(super::load(&path));
        Self { path, list }
    }

    /// Mengoreksi pertanyaan yang sama menggantikan koreksi lamanya.
    pub fn add(&self, question: &str, answer: &str, now: u64) -> std::io::Result<Correction> {
        let correction = Correction {
            id: id_for(&super::key(question)),
            question: question.to_string(),
            answer: answer.to_string(),
            created_at: now,
        };
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = list.clone();
        changed.retain(|c| c.id != correction.id);
        changed.push(correction.clone());
        super::save(&self.path, &changed)?;
        *list = changed;
        Ok(correction)
    }

    pub fn list(&self) -> Vec<Correction> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn delete(&self, id: &str) -> std::io::Result<bool> {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = list.clone();
        changed.retain(|c| c.id != id);
        if changed.len() == list.len() {
            return Ok(false);
        }
        super::save(&self.path, &changed)?;
        *list = changed;
        Ok(true)
    }

    pub fn matching(&self, question: &str) -> Option<Correction> {
        let id = id_for(&super::key(question));
        let list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().find(|c| c.id == id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &std::path::Path) -> Corrections {
        Corrections::open(dir.join("trainer/corrections.json"))
    }

    fn answered(corrections: &Corrections, question: &str) -> Option<String> {
        corrections.matching(question).map(|c| c.answer)
    }

    #[test]
    fn word_order_greetings_and_suffixes_do_not_matter() {
        let dir = tempfile::tempdir().unwrap();
        let corrections = open(dir.path());
        corrections
            .add("Berapa lama garansi laptop?", "Satu tahun.", 1)
            .unwrap();
        corrections
            .add("Bisa bayar di tempat?", "Bisa.", 1)
            .unwrap();
        for question in [
            "berapa lama garansi laptop",
            "Garansi laptop berapa lama?",
            "Kak, saya mau tanya, garansi laptopnya berapa lama ya?",
        ] {
            assert_eq!(
                answered(&corrections, question).as_deref(),
                Some("Satu tahun."),
                "{question}"
            );
        }
        assert_eq!(
            answered(&corrections, "bisa bayar di tempat ga kak").as_deref(),
            Some("Bisa.")
        );
    }

    /// Pasangan-pasangan ini dianggap hampir sama oleh model embedding (0,90 sampai 0,96).
    #[test]
    fn a_question_with_one_different_word_is_not_the_corrected_one() {
        let dir = tempfile::tempdir().unwrap();
        let corrections = open(dir.path());
        for question in [
            "Toko buka hari Minggu?",
            "Bisa bayar di tempat?",
            "Berapa lama garansi laptop?",
            "Berapa ongkir dari Bali ke Jakarta?",
        ] {
            corrections.add(question, "jawaban", 1).unwrap();
        }
        for question in [
            "Toko buka hari Sabtu?",
            "Tidak bisa bayar di tempat?",
            "Bisa ambil di tempat?",
            "Berapa lama garansi HP?",
            "Berapa lama garansi?",
            "Berapa ongkir dari Jakarta ke Bali?",
            "halo kak",
        ] {
            assert_eq!(answered(&corrections, question), None, "{question}");
        }
    }

    #[test]
    fn correcting_the_same_question_again_replaces_it_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let corrections = open(dir.path());
        corrections
            .add("Garansi berapa lama?", "Enam bulan.", 1)
            .unwrap();
        corrections
            .add("  berapa LAMA garansinya ", "Satu tahun.", 2)
            .unwrap();
        let reopened = open(dir.path());
        let list = reopened.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].answer, "Satu tahun.");
        assert!(reopened.delete(&list[0].id).unwrap());
        assert!(!reopened.delete(&list[0].id).unwrap());
        assert!(open(dir.path()).list().is_empty());
    }

    #[test]
    fn a_damaged_file_is_set_aside_instead_of_being_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("trainer")).unwrap();
        std::fs::write(dir.path().join("trainer/corrections.json"), "[{rusak").unwrap();
        let corrections = open(dir.path());
        assert!(corrections.list().is_empty());
        corrections.add("a", "b", 1).unwrap();
        let kept = std::fs::read_to_string(dir.path().join("trainer/corrections.rusak")).unwrap();
        assert_eq!(kept, "[{rusak");
    }
}
