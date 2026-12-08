//! Penyimpanan vektor lokal: satu berkas JSON per dokumen, dicari dengan cosine similarity.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub text: String,
    /// Satu potongan bisa punya beberapa vektor: model embedding hanya membaca teks pendek.
    pub vectors: Vec<Vec<f32>>,
}

/// Untuk siapa sebuah dokumen. Pencarian hanya melihat satu kategori, sehingga materi
/// internal tidak pernah muncul di chatbot pelanggan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    /// Jawaban untuk pelanggan.
    #[default]
    Cs,
    /// Materi belajar karyawan.
    Pelatihan,
    /// Cara mengoperasikan aplikasi.
    Panduan,
}

impl Category {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "cs" => Some(Self::Cs),
            "pelatihan" => Some(Self::Pelatihan),
            "panduan" => Some(Self::Panduan),
            _ => None,
        }
    }

    /// Nama sumber yang sama boleh ada sekali di tiap kategori. Pemisahnya karakter
    /// kendali, yang ditolak pada nama sumber, jadi id antar kategori tidak bertabrakan.
    pub fn id_for(self, source: &str) -> String {
        match self {
            // Sama seperti sebelum ada kategori, supaya unggah ulang tetap menggantikan.
            Self::Cs => id_for(source),
            Self::Pelatihan => id_for(&format!("pelatihan\n{source}")),
            Self::Panduan => id_for(&format!("panduan\n{source}")),
        }
    }
}

/// Daftar langkah bernomor dari dokumen panduan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Procedure {
    pub title: String,
    pub steps: Vec<String>,
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub title: String,
    /// Nama berkas atau penanda asal; mengunggah sumber yang sama menggantikan yang lama.
    pub source: String,
    #[serde(default)]
    pub category: Category,
    pub words: usize,
    pub created_at: u64,
    /// Model embedding yang membuat vektornya.
    pub model: String,
    pub chunks: Vec<Chunk>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub procedures: Vec<Procedure>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub document_id: String,
    pub title: String,
    pub source: String,
    pub chunk: usize,
    pub text: String,
    pub score: f32,
}

pub fn id_for(source: &str) -> String {
    Sha256::digest(source.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Panjang satu, sehingga cosine similarity cukup perkalian titik.
fn normalise(vector: &mut [f32]) {
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length > 0.0 {
        vector.iter_mut().for_each(|v| *v /= length);
    }
}

pub struct Store {
    dir: PathBuf,
    documents: RwLock<HashMap<String, Arc<Document>>>,
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Store> {
        std::fs::create_dir_all(dir)?;
        let mut documents = HashMap::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let read = std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|raw| {
                    serde_json::from_slice::<Document>(&raw).map_err(|e| e.to_string())
                });
            match read {
                Ok(document) => {
                    documents.insert(document.id.clone(), Arc::new(document));
                }
                Err(e) => tracing::warn!("dokumen {} dilewati: {e}", path.display()),
            }
        }
        Ok(Store {
            dir: dir.to_path_buf(),
            documents: RwLock::new(documents),
        })
    }

    pub fn get(&self, id: &str) -> Option<Arc<Document>> {
        let documents = self.documents.read().unwrap_or_else(|e| e.into_inner());
        documents.get(id).cloned()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn put(&self, mut document: Document) -> std::io::Result<()> {
        for chunk in &mut document.chunks {
            chunk.vectors.iter_mut().for_each(|v| normalise(v));
        }
        for procedure in &mut document.procedures {
            normalise(&mut procedure.vector);
        }
        let mut documents = self.documents.write().unwrap_or_else(|e| e.into_inner());
        // Ditulis lalu diganti nama: berkas setengah jadi tidak pernah terbaca.
        let part = self.dir.join(format!("{}.part", document.id));
        std::fs::write(&part, serde_json::to_vec(&document)?)?;
        std::fs::rename(&part, self.file(&document.id))?;
        documents.insert(document.id.clone(), Arc::new(document));
        Ok(())
    }

    pub fn remove(&self, id: &str) -> std::io::Result<bool> {
        let mut documents = self.documents.write().unwrap_or_else(|e| e.into_inner());
        // Hanya id yang dikenal, jadi path dari pemanggil tidak pernah dipakai.
        if !documents.contains_key(id) {
            return Ok(false);
        }
        std::fs::remove_file(self.file(id))?;
        documents.remove(id);
        Ok(true)
    }

    /// Urut waktu masuk.
    pub fn list(&self) -> Vec<Arc<Document>> {
        let documents = self.documents.read().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<_> = documents.values().cloned().collect();
        list.sort_by(|a, b| (a.created_at, &a.source).cmp(&(b.created_at, &b.source)));
        list
    }

    /// `k` potongan paling mirip di satu kategori, dari vektor yang dibuat `model`.
    pub fn search(&self, query: &[f32], model: &str, category: Category, k: usize) -> Vec<Hit> {
        let mut query = query.to_vec();
        normalise(&mut query);
        let dot = |v: &[f32]| v.iter().zip(&query).map(|(a, b)| a * b).sum::<f32>();
        let mut hits = Vec::new();
        let documents = self.list();
        let wanted = documents
            .iter()
            .filter(|d| d.model == model && d.category == category);
        for document in wanted {
            for (index, chunk) in document.chunks.iter().enumerate() {
                if let Some(score) = chunk.vectors.iter().map(|v| dot(v)).reduce(f32::max) {
                    hits.push(Hit {
                        document_id: document.id.clone(),
                        title: document.title.clone(),
                        source: document.source.clone(),
                        chunk: index,
                        text: chunk.text.clone(),
                        score,
                    });
                }
            }
        }
        // Urutan stabil: yang masuk lebih dulu menang bila sama mirip.
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(k);
        hits
    }
    /// Prosedur panduan yang paling mirip, beserta nilainya.
    pub fn procedure(&self, query: &[f32], model: &str) -> Option<(f32, Procedure)> {
        let mut query = query.to_vec();
        normalise(&mut query);
        let dot = |v: &[f32]| v.iter().zip(&query).map(|(a, b)| a * b).sum::<f32>();
        self.list()
            .iter()
            .filter(|d| d.model == model && d.category == Category::Panduan)
            .flat_map(|d| d.procedures.iter().map(|p| (dot(&p.vector), p.clone())))
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(source: &str, created_at: u64, chunks: &[(&str, &[[f32; 2]])]) -> Document {
        Document {
            id: id_for(source),
            category: Category::Cs,
            title: source.trim_end_matches(".md").into(),
            source: source.into(),
            words: 10,
            created_at,
            model: "uji".into(),
            procedures: Vec::new(),
            chunks: chunks
                .iter()
                .map(|(text, vectors)| Chunk {
                    text: text.to_string(),
                    vectors: vectors.iter().map(|v| v.to_vec()).collect(),
                })
                .collect(),
        }
    }

    fn texts(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.text.as_str()).collect()
    }

    #[test]
    fn search_ranks_by_cosine_similarity_using_the_best_vector_of_each_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        // Panjang vektor tidak boleh berpengaruh, hanya arahnya.
        store
            .put(document(
                "a.md",
                1,
                &[
                    ("miring", &[[50.0, 50.0]]),
                    ("dua jendela", &[[0.0, 9.0], [3.0, 0.1]]),
                ],
            ))
            .unwrap();
        store
            .put(document(
                "b.md",
                2,
                &[
                    ("tegak lurus", &[[0.0, 1.0]]),
                    ("berlawanan", &[[-1.0, 0.0]]),
                ],
            ))
            .unwrap();
        let hits = store.search(&[2.0, 0.0], "uji", Category::Cs, 3);
        assert_eq!(texts(&hits), ["dua jendela", "miring", "tegak lurus"]);
        assert!(hits[0].score > 0.99 && hits[0].score <= 1.0001);
        assert!((hits[1].score - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.001);
        assert_eq!(hits[2].score, 0.0);
        assert_eq!((hits[0].source.as_str(), hits[0].chunk), ("a.md", 1));
        assert!(
            store
                .search(&[1.0, 0.0], "model-lain", Category::Cs, 3)
                .is_empty()
        );
        assert!(
            store
                .search(&[0.0, 0.0], "uji", Category::Cs, 3)
                .iter()
                .all(|h| h.score == 0.0)
        );
    }

    #[test]
    fn documents_survive_a_restart_and_the_same_source_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb baru");
        let store = Store::open(&path).unwrap();
        assert!(store.list().is_empty());
        store
            .put(document("b.md", 2, &[("lama", &[[1.0, 0.0]])]))
            .unwrap();
        store
            .put(document("a.md", 1, &[("a", &[[0.0, 1.0]])]))
            .unwrap();
        store
            .put(document("b.md", 3, &[("baru", &[[1.0, 0.0]])]))
            .unwrap();

        let reopened = Store::open(&path).unwrap();
        let sources: Vec<String> = reopened.list().iter().map(|d| d.source.clone()).collect();
        assert_eq!(sources, ["a.md", "b.md"]);
        assert_eq!(
            texts(&reopened.search(&[1.0, 0.0], "uji", Category::Cs, 1)),
            ["baru"]
        );
    }

    #[test]
    fn removing_deletes_the_file_and_nothing_outside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("jangan-hapus.json");
        std::fs::write(&outside, "{}").unwrap();
        let store = Store::open(&dir.path().join("kb")).unwrap();
        store
            .put(document("a.md", 1, &[("a", &[[1.0, 0.0]])]))
            .unwrap();
        assert!(!store.remove("../jangan-hapus").unwrap());
        assert!(!store.remove("0000000000000000").unwrap());
        assert!(outside.is_file());
        assert!(store.remove(&id_for("a.md")).unwrap());
        assert!(store.list().is_empty());
        assert_eq!(std::fs::read_dir(dir.path().join("kb")).unwrap().count(), 0);
    }

    #[test]
    fn a_damaged_file_does_not_take_the_others_down() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .put(document("a.md", 1, &[("a", &[[1.0, 0.0]])]))
            .unwrap();
        std::fs::write(dir.path().join("rusak.json"), "{").unwrap();
        assert_eq!(Store::open(dir.path()).unwrap().list().len(), 1);
    }

    #[test]
    fn an_id_is_stable_safe_for_a_file_name_and_differs_per_source() {
        let id = id_for("FAQ Pengiriman ../ü.md");
        assert_eq!(id, id_for("FAQ Pengiriman ../ü.md"));
        assert_ne!(id, id_for("faq.md"));
        assert!(
            id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "{id}"
        );
    }

    #[test]
    fn a_search_sees_only_the_category_it_asks_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for (category, text) in [
            (Category::Cs, "untuk pelanggan"),
            (Category::Pelatihan, "untuk karyawan"),
            (Category::Panduan, "untuk operator"),
        ] {
            let mut filed = document("a.md", 1, &[(text, &[[1.0, 0.0]])]);
            filed.id = category.id_for("a.md");
            filed.category = category;
            store.put(filed).unwrap();
        }
        assert_eq!(store.list().len(), 3);
        for (category, text) in [
            (Category::Cs, "untuk pelanggan"),
            (Category::Pelatihan, "untuk karyawan"),
            (Category::Panduan, "untuk operator"),
        ] {
            let hits = store.search(&[1.0, 0.0], "uji", category, 3);
            assert_eq!(texts(&hits), [text]);
        }
    }

    #[test]
    fn a_document_saved_before_categories_existed_belongs_to_customer_service() {
        let dir = tempfile::tempdir().unwrap();
        let old = r#"{"id":"abc","title":"Lama","source":"lama.md","words":1,"created_at":1,
            "model":"uji","chunks":[{"text":"isi","vectors":[[1.0,0.0]]}]}"#;
        std::fs::write(dir.path().join("abc.json"), old).unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.list()[0].category, Category::Cs);
        assert_eq!(
            texts(&store.search(&[1.0, 0.0], "uji", Category::Cs, 3)),
            ["isi"]
        );
    }
}
