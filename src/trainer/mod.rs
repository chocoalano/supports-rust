//! Pelatih: koreksi chatbot, pertanyaan yang belum terjawab, panduan aplikasi, kuis, dan
//! latihan menjadi petugas CS.

pub mod corrections;
pub mod guide;
pub mod judge;
pub mod live;
pub mod questions;
pub mod quiz;
pub mod roleplay;
pub mod unanswered;

use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Daftar yang disimpan sebagai satu berkas JSON. Berkas rusak disisihkan, bukan ditimpa,
/// supaya isinya masih bisa diselamatkan.
fn load<T: DeserializeOwned>(path: &Path) -> Vec<T> {
    let Ok(raw) = std::fs::read(path) else {
        return Vec::new();
    };
    match serde_json::from_slice(&raw) {
        Ok(list) => list,
        Err(e) => {
            let aside = path.with_extension("rusak");
            tracing::warn!(
                "{} rusak ({e}); dipindah ke {}",
                path.display(),
                aside.display()
            );
            let _ = std::fs::rename(path, aside);
            Vec::new()
        }
    }
}

/// Ditulis lalu diganti nama: berkas setengah jadi tidak pernah terbaca.
fn save<T: Serialize>(path: &Path, list: &[T]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = path.with_extension("part");
    std::fs::write(&part, serde_json::to_vec(list)?)?;
    std::fs::rename(part, path)
}

/// Sapaan dan partikel yang tidak mengubah isi pertanyaan.
const FILLERS: &[&str] = &[
    "apakah", "aku", "dong", "deh", "gan", "hai", "halo", "kah", "kak", "kakak", "kok", "mau",
    "min", "mohon", "nanya", "nih", "permisi", "saya", "sih", "sis", "tanya", "tolong", "ya",
    "yah",
];
/// Di akhir kalimat, kata ini hanya menandai pertanyaan ya/tidak ("bisa gak?").
const TAGS: &[&str] = &["enggak", "ga", "gak", "kan", "nggak", "tidak"];

/// Kunci sebuah pertanyaan: kata-kata pentingnya, tanpa memedulikan urutan. Satu kata isi
/// yang berbeda ("Sabtu" dan "Minggu") menghasilkan kunci yang berbeda.
fn key(question: &str) -> String {
    let lower = question.to_lowercase();
    let all: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut words: Vec<String> = all
        .iter()
        .filter(|w| !FILLERS.contains(w))
        .map(|w| {
            // "garansinya" dan "bisakah" sama dengan kata dasarnya.
            let stem = w.strip_suffix("nya").or_else(|| w.strip_suffix("kah"));
            stem.filter(|s| s.chars().count() >= 3)
                .unwrap_or(w)
                .to_string()
        })
        .collect();
    while words.len() > 1 && words.last().is_some_and(|w| TAGS.contains(&w.as_str())) {
        words.pop();
    }
    // Arah tidak boleh hilang saat diurutkan: "dari Bali ke Jakarta" bukan kebalikannya.
    let mut joined = Vec::new();
    let mut rest = words.into_iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "dari" | "ke" => joined.push(format!("{word} {}", rest.next().unwrap_or_default())),
            _ => joined.push(word),
        }
    }
    joined.sort();
    joined.join(",")
}
