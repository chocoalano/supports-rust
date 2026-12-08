//! Latihan menjadi petugas CS: bot bertanya sebagai pelanggan, tiap balasan dinilai.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Turn {
    /// Pesan pelanggan.
    pub customer: String,
    /// Balasan petugas yang berlatih.
    pub reply: String,
    pub sesuai_sop: bool,
    pub sopan: bool,
    pub reference_answer: String,
}

/// Satu sesi latihan; soalnya disalin saat sesi dimulai.
#[derive(Debug, Clone)]
pub struct RolePlay {
    /// (pertanyaan, jawaban acuan)
    pub questions: Vec<(String, String)>,
    pub turns: Vec<Turn>,
    /// Pesan pelanggan yang sedang menunggu balasan; `None` bila sudah habis.
    pub waiting: Option<String>,
}

impl RolePlay {
    pub fn summary(&self) -> String {
        let count = |good: fn(&Turn) -> bool| self.turns.iter().filter(|t| good(t)).count();
        format!(
            "Anda membalas {} pelanggan: {} sesuai SOP, {} sopan.",
            self.turns.len(),
            count(|t| t.sesuai_sop),
            count(|t| t.sopan)
        )
    }
}
