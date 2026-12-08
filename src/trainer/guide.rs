//! Panduan aplikasi: daftar bernomor di dokumen dibacakan satu langkah per giliran,
//! tanpa model bahasa sehingga tidak ada langkah yang dikarang.

/// (nomor, isi) bila baris ini butir daftar bernomor.
fn item(line: &str) -> Option<(usize, &str)> {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = line[..digits].parse().ok()?;
    let rest = line[digits..].strip_prefix(['.', ')'])?;
    rest.starts_with(char::is_whitespace)
        .then(|| (number, rest.trim()))
}

/// Semua daftar bernomor berisi dua butir atau lebih, masing-masing diberi nama judul bagian
/// terdekat di atasnya (atau judul dokumen).
pub fn parse(title: &str, text: &str) -> Vec<(String, Vec<String>)> {
    let mut found = Vec::new();
    let mut heading = title.to_string();
    let mut steps: Vec<String> = Vec::new();
    let mut flush = |heading: &str, steps: &mut Vec<String>| {
        if steps.len() >= 2 {
            found.push((heading.to_string(), std::mem::take(steps)));
        }
        steps.clear();
    };
    let mut blank = false;
    for line in text.lines() {
        let trimmed = line.trim();
        // Yang menjorok adalah isi butir di atasnya.
        let top = line.len() - line.trim_start().len() < 2;
        if trimmed.is_empty() {
            blank = true;
            continue;
        }
        match item(trimmed).filter(|_| top) {
            _ if top && trimmed.starts_with('#') => {
                flush(&heading, &mut steps);
                heading = trimmed.trim_start_matches('#').trim().to_string();
            }
            Some((1, first)) => {
                flush(&heading, &mut steps);
                steps.push(first.to_string());
            }
            Some((number, next)) if number == steps.len() + 1 && number > 1 => {
                steps.push(next.to_string());
            }
            // Paragraf biasa sesudah baris kosong menutup daftarnya.
            _ if blank && top => flush(&heading, &mut steps),
            _ => {
                if let Some(last) = steps.last_mut() {
                    last.push(' ');
                    last.push_str(trimmed);
                }
            }
        }
        blank = false;
    }
    flush(&heading, &mut steps);
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Next,
    Repeat,
    Back,
}

const NEXT: &[&str] = &[
    "berikutnya",
    "lanjut",
    "lanjutkan",
    "next",
    "ok",
    "oke",
    "selanjutnya",
    "sudah",
    "terus",
];
const REPEAT: &[&str] = &["ulang", "ulangi"];
const BACK: &[&str] = &["kembali", "mundur", "sebelumnya"];
const AROUND: &[&str] = &[
    "bisa", "deh", "dong", "kak", "lagi", "lalu", "langkah", "min", "saya", "tolong", "ya",
];

impl Command {
    /// Hanya balasan pendek yang seluruhnya kata perintah; selain itu pertanyaan baru.
    pub fn of(message: &str) -> Option<Self> {
        let lower = message.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let known = |w: &&str| [NEXT, REPEAT, BACK, AROUND].iter().any(|l| l.contains(w));
        if words.len() > 4 || !words.iter().all(known) {
            return None;
        }
        let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
        if has(REPEAT) {
            Some(Self::Repeat)
        } else if has(BACK) {
            Some(Self::Back)
        } else {
            has(NEXT).then_some(Self::Next)
        }
    }
}

/// Posisi pengguna di dalam satu prosedur.
#[derive(Debug, Clone)]
pub struct Walk {
    pub title: String,
    pub steps: Vec<String>,
    pub at: usize,
    pub done: bool,
}

impl Walk {
    pub fn new(title: String, steps: Vec<String>) -> Self {
        Self {
            title,
            steps,
            at: 0,
            done: false,
        }
    }

    pub fn apply(&mut self, command: Command) {
        match command {
            Command::Next if self.at + 1 < self.steps.len() => self.at += 1,
            Command::Next => self.done = true,
            Command::Back if !self.done => self.at = self.at.saturating_sub(1),
            Command::Repeat | Command::Back => self.done = false,
        }
    }

    pub fn say(&self) -> String {
        if self.done {
            return "Semua langkah sudah selesai.".into();
        }
        let step = format!(
            "Langkah {} dari {}: {}",
            self.at + 1,
            self.steps.len(),
            self.steps.get(self.at).map_or("", String::as_str)
        );
        match self.at {
            0 => format!("{}.\n{step}", self.title),
            _ => step,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_lists_become_procedures_under_their_heading() {
        let text = "# Aplikasi Kasir\n\nBerlaku sejak tahun\n2024. Baca dulu.\n\n\
            ## Buka kasir\n\n1. Klik Masuk.\n2. Isi modal awal,\n   lalu Simpan.\n\n\
            3. Klik Mulai:\n   - pilih shift\n   - pilih laci\n\nKasir siap.\n\n\
            ## Tutup kasir\n\n1) Hitung uang.\n2) Klik Tutup.\n\n## Catatan\n\n1. Hanya satu.\n";
        let found = parse("Kasir", text);
        let seen: Vec<(&str, Vec<&str>)> = found
            .iter()
            .map(|(title, steps)| (title.as_str(), steps.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(
            seen,
            [
                (
                    "Buka kasir",
                    vec![
                        "Klik Masuk.",
                        "Isi modal awal, lalu Simpan.",
                        "Klik Mulai: - pilih shift - pilih laci",
                    ]
                ),
                ("Tutup kasir", vec!["Hitung uang.", "Klik Tutup."]),
            ]
        );
    }

    #[test]
    fn a_list_without_a_heading_is_named_after_the_document() {
        let found = parse("Cetak struk", "1. Klik Cetak.\n2. Pilih printer.");
        assert_eq!(found[0].0, "Cetak struk");
        assert_eq!(found[0].1.len(), 2);
    }

    #[test]
    fn only_short_replies_made_of_command_words_move_through_the_steps() {
        for (text, command) in [
            ("lanjut", Command::Next),
            ("Lanjut ya kak.", Command::Next),
            ("sudah", Command::Next),
            ("oke, langkah berikutnya", Command::Next),
            ("Ulangi", Command::Repeat),
            ("tolong ulangi lagi", Command::Repeat),
            ("langkah sebelumnya", Command::Back),
        ] {
            assert_eq!(Command::of(text), Some(command), "{text}");
        }
        for text in [
            "bagaimana cara kirim struk?",
            "sudah saya klik tapi error",
            "cara kembali barang",
            "ya",
            "",
        ] {
            assert_eq!(Command::of(text), None, "{text}");
        }
    }
}
