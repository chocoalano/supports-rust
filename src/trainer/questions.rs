//! Bank soal. Draf buatan model belum dipakai sampai admin menyetujuinya, karena sebagian
//! draf keliru.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::rag::store::{Category, id_for};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub document_id: Option<String>,
    pub category: Category,
    pub question: String,
    pub answer: String,
    /// Kalimat materi asal draf, untuk diperiksa admin.
    pub quote: Option<String>,
    pub approved: bool,
}

impl Question {
    pub fn new(
        document_id: Option<String>,
        category: Category,
        question: &str,
        answer: &str,
        quote: Option<String>,
        approved: bool,
    ) -> Self {
        let same = format!(
            "{}\n{category:?}\n{}",
            document_id.as_deref().unwrap_or_default(),
            super::key(question)
        );
        Self {
            id: id_for(&same),
            document_id,
            category,
            question: question.to_string(),
            answer: answer.to_string(),
            quote,
            approved,
        }
    }
}

pub struct Bank {
    path: PathBuf,
    list: Mutex<Vec<Question>>,
}

impl Bank {
    pub fn open(path: PathBuf) -> Self {
        let list = Mutex::new(super::load(&path));
        Self { path, list }
    }

    pub fn list(&self) -> Vec<Question> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Perubahan baru berlaku setelah tersimpan.
    fn change<T>(&self, apply: impl FnOnce(&mut Vec<Question>) -> T) -> std::io::Result<T> {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = list.clone();
        let result = apply(&mut changed);
        if changed != *list {
            super::save(&self.path, &changed)?;
            *list = changed;
        }
        Ok(result)
    }

    /// Soal yang sama menggantikan yang lama.
    pub fn put(&self, question: Question) -> std::io::Result<()> {
        self.change(|list| match list.iter_mut().find(|q| q.id == question.id) {
            Some(old) => *old = question,
            None => list.push(question),
        })
    }

    /// Menyimpan draf; soal yang sudah disetujui tidak ditimpa.
    pub fn draft(&self, drafts: Vec<Question>) -> std::io::Result<Vec<Question>> {
        self.change(|list| {
            drafts
                .into_iter()
                .map(|draft| match list.iter_mut().find(|q| q.id == draft.id) {
                    Some(old) if old.approved => old.clone(),
                    Some(old) => {
                        *old = draft;
                        old.clone()
                    }
                    None => {
                        list.push(draft.clone());
                        draft
                    }
                })
                .collect()
        })
    }

    pub fn update(
        &self,
        id: &str,
        question: Option<String>,
        answer: Option<String>,
        approved: Option<bool>,
    ) -> std::io::Result<Option<Question>> {
        self.change(|list| {
            let found = list.iter_mut().find(|q| q.id == id)?;
            found.question = question.unwrap_or_else(|| found.question.clone());
            found.answer = answer.unwrap_or_else(|| found.answer.clone());
            found.approved = approved.unwrap_or(found.approved);
            Some(found.clone())
        })
    }

    pub fn delete(&self, id: &str) -> std::io::Result<bool> {
        self.change(|list| {
            let before = list.len();
            list.retain(|q| q.id != id);
            list.len() < before
        })
    }

    pub fn remove_document(&self, document_id: &str) -> std::io::Result<()> {
        self.change(|list| list.retain(|q| q.document_id.as_deref() != Some(document_id)))
    }

    /// Materinya berubah: soalnya harus diperiksa ulang.
    pub fn unapprove_document(&self, document_id: &str) -> std::io::Result<()> {
        self.change(|list| {
            list.iter_mut()
                .filter(|q| q.document_id.as_deref() == Some(document_id))
                .for_each(|q| q.approved = false);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rag::store::Category;

    fn open(dir: &std::path::Path) -> Bank {
        Bank::open(dir.join("trainer/questions.json"))
    }

    fn question(text: &str, document: &str, approved: bool) -> Question {
        Question::new(
            Some(document.into()),
            Category::Pelatihan,
            text,
            "jawaban",
            None,
            approved,
        )
    }

    #[test]
    fn a_new_draft_never_takes_back_an_approval() {
        let dir = tempfile::tempdir().unwrap();
        let bank = open(dir.path());
        bank.put(question("Kapan toko buka?", "d1", true)).unwrap();
        let kept = bank
            .draft(vec![question("kapan toko buka", "d1", false)])
            .unwrap();
        assert!(kept[0].approved);
        assert_eq!(open(dir.path()).list().len(), 1);
    }

    #[test]
    fn questions_follow_their_document() {
        let dir = tempfile::tempdir().unwrap();
        let bank = open(dir.path());
        bank.put(question("a?", "d1", true)).unwrap();
        bank.put(question("b?", "d2", true)).unwrap();
        bank.unapprove_document("d1").unwrap();
        let approved: Vec<bool> = open(dir.path()).list().iter().map(|q| q.approved).collect();
        assert_eq!(approved, [false, true]);
        bank.remove_document("d1").unwrap();
        assert_eq!(open(dir.path()).list().len(), 1);
    }
}
