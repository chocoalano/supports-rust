//! Kuis: satu soal per giliran, dengan nilai benar atau salah.

/// Satuan waktu: "12 bulan" dan "1 tahun" sama walau angkanya beda.
const DURATIONS: &[&str] = &[
    "bulan", "detik", "hari", "menit", "minggu", "pekan", "tahun",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Angka di dalam teks: "300 ribu" dan "300.000" sama, "1,5 juta" menjadi 1500000.
fn numbers(text: &str) -> Vec<f64> {
    let lower = text.to_lowercase();
    let bytes = lower.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !digit(at) {
            at += 1;
            continue;
        }
        let mut number = String::new();
        while digit(at) {
            number.push(bytes[at] as char);
            at += 1;
            // Titik sebelum tepat tiga angka adalah pemisah ribuan.
            if bytes.get(at) == Some(&b'.') && (1..=3).all(|i| digit(at + i)) && !digit(at + 4) {
                at += 1;
            }
        }
        if bytes.get(at) == Some(&b',') && digit(at + 1) {
            number.push('.');
            at += 1;
            while digit(at) {
                number.push(bytes[at] as char);
                at += 1;
            }
        }
        let after = lower[at..].trim_start();
        let word: String = after.chars().take_while(|c| c.is_alphabetic()).collect();
        let times = match word.as_str() {
            "ribu" | "rb" => 1e3,
            "juta" | "jt" => 1e6,
            _ => 1.0,
        };
        found.push(number.parse::<f64>().unwrap_or_default() * times);
    }
    // Nol pada "16.00" tidak berarti apa-apa.
    found.retain(|n| *n != 0.0);
    found
}

/// Nilai yang pasti tanpa model: jawaban sama persis, atau angkanya jelas berbeda.
/// `None` berarti harus ditanyakan ke model.
pub fn obviously(reference: &str, given: &str) -> Option<bool> {
    let (expected, answered) = (words(reference), words(given));
    if !answered.is_empty() && expected == answered {
        return Some(true);
    }
    let other_unit = answered
        .iter()
        .any(|w| DURATIONS.contains(&w.as_str()) && !expected.contains(w));
    let (expected, answered) = (numbers(reference), numbers(given));
    if other_unit || expected.is_empty() || answered.is_empty() {
        return None;
    }
    // "jam 4 sore" sama dengan "16.00".
    let same = |a: f64, b: f64| a == b || (a <= 12.0 && a + 12.0 == b);
    let shared = answered
        .iter()
        .any(|a| expected.iter().any(|e| same(*a, *e) || same(*e, *a)));
    (!shared).then_some(false)
}

#[derive(Debug, Clone)]
pub struct Marked {
    pub given: String,
    pub correct: bool,
}

/// Satu sesi kuis. Soalnya disalin, jadi perubahan bank soal tidak mengganggunya.
#[derive(Debug, Clone)]
pub struct Quiz {
    /// (pertanyaan, jawaban acuan)
    pub questions: Vec<(String, String)>,
    pub marked: Vec<Marked>,
}

impl Quiz {
    pub fn current(&self) -> Option<&(String, String)> {
        self.questions.get(self.marked.len())
    }

    pub fn correct(&self) -> usize {
        self.marked.iter().filter(|m| m.correct).count()
    }
}

/// Fisher-Yates dengan acak dari sistem.
pub fn shuffle<T>(items: &mut [T]) {
    for last in (1..items.len()).rev() {
        let mut bytes = [0u8; 8];
        if getrandom::fill(&mut bytes).is_err() {
            return;
        }
        let pick = u64::from_le_bytes(bytes) % (last as u64 + 1);
        items.swap(last, pick as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_cases_are_graded_without_the_model() {
        for (reference, given) in [
            ("Pukul 16.00.", "pukul 16.00"),
            ("Senin sampai Sabtu", "senin sampai sabtu."),
        ] {
            assert_eq!(obviously(reference, given), Some(true), "{given}");
        }
        for (reference, given) in [
            ("7 hari", "5 hari"),
            ("Pukul 16.00.", "jam 3 sore"),
            ("Rp300.000", "200 ribu"),
            ("3 buku", "kayaknya 5 buku"),
        ] {
            assert_eq!(obviously(reference, given), Some(false), "{given}");
        }
    }

    #[test]
    fn answers_that_may_be_right_in_other_words_go_to_the_model() {
        for (reference, given) in [
            ("Pukul 16.00.", "jam 4 sore"),
            ("Rp300.000", "300 ribu rupiah"),
            ("Rp1.500.000", "1,5 juta"),
            ("12 bulan", "1 tahun"),
            ("7 hari", "satu minggu"),
            ("7 hari", "paling lama 7 hari ya"),
            ("Tidak boleh.", "dilarang"),
        ] {
            assert_eq!(obviously(reference, given), None, "{given}");
        }
    }
}
