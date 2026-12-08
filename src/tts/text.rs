//! Menyiapkan teks sebelum diucapkan: model suara membaca karakter apa adanya, jadi angka,
//! rupiah, jam, dan tanda markdown diubah dulu menjadi kata-kata Indonesia.

/// Teks seperti yang seharusnya diucapkan.
pub fn spoken(text: &str) -> String {
    text.lines()
        .map(|line| numbers(&plain(line)))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Memindahkan kalimat yang sudah selesai dari jawaban yang masih mengalir. Titik di ujung
/// belum tentu akhir kalimat: potongan berikutnya bisa melanjutkan "14." menjadi "14.00".
pub fn take_complete(buffer: &mut String) -> String {
    let mut end = 0;
    let mut chars = buffer.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let followed = chars.peek().is_some_and(|(_, n)| n.is_whitespace());
        if c == '\n' || (matches!(c, '.' | '!' | '?') && followed) {
            end = at + c.len_utf8();
        }
    }
    let rest = buffer.split_off(end);
    let done = std::mem::replace(buffer, rest.trim_start().to_string());
    done.trim().to_string()
}

/// Potongan per kalimat, masing-masing paling banyak `max_chars` karakter.
pub fn sentences(text: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\n' {
            current.push(c);
        }
        // Titik di dalam angka ("14.00") tidak diikuti spasi, jadi bukan akhir kalimat.
        let ends = c == '\n'
            || (matches!(c, '.' | '!' | '?') && chars.peek().is_none_or(|n| n.is_whitespace()));
        if ends {
            push_wrapped(&mut out, &current, max_chars);
            current.clear();
        }
    }
    push_wrapped(&mut out, &current, max_chars);
    out
}

fn push_wrapped(out: &mut Vec<String>, sentence: &str, max_chars: usize) {
    let mut line = String::new();
    let mut length = 0;
    for word in sentence.split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        for piece in word.chunks(max_chars.max(1)) {
            if length > 0 && length + 1 + piece.len() > max_chars {
                out.push(std::mem::take(&mut line));
                length = 0;
            }
            if length > 0 {
                line.push(' ');
                length += 1;
            }
            line.extend(piece);
            length += piece.len();
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
}

/// Buang tanda markdown dari satu baris.
fn plain(line: &str) -> String {
    let mut line = line.trim().trim_start_matches('#').trim_start();
    for bullet in ["- ", "* ", "• ", "> "] {
        line = line.strip_prefix(bullet).unwrap_or(line);
    }
    // "1. Masuk" dibaca "satu, Masuk", bukan akhir kalimat.
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let mut line = if digits > 0 && line[digits..].starts_with(". ") {
        format!("{}, {}", &line[..digits], &line[digits + 2..])
    } else {
        line.to_string()
    };
    // Tautan: yang diucapkan hanya teksnya.
    while let Some(open) = line.find('[') {
        let Some(middle) = line[open..].find("](").map(|i| open + i) else {
            break;
        };
        let Some(close) = line[middle..].find(')').map(|i| middle + i) else {
            break;
        };
        let label = line[open + 1..middle].to_string();
        line.replace_range(open..=close, &label);
    }
    line.replace("**", "")
        .replace("__", "")
        .replace(['*', '`'], "")
}

/// Ganti semua angka dengan kata-kata.
fn numbers(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if !digit(i) {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // "Rp300.000" dan "Rp 300.000": satuannya diucapkan sesudah angka.
        let before = out.trim_end().trim_end_matches('.').to_string();
        let money =
            before.ends_with("Rp") && !before[..before.len() - 2].ends_with(char::is_alphanumeric);
        if money {
            out.truncate(before.len() - 2);
        } else if out.ends_with(char::is_alphanumeric) {
            out.push(' ');
        }
        let start = i;
        while digit(i) || (matches!(chars.get(i), Some('.' | ',')) && digit(i + 1)) {
            i += 1;
        }
        let token: String = chars[start..i].iter().collect();
        out.push_str(&number(&token, money));
        if money {
            out.push_str(" rupiah");
        }
        if chars.get(i) == Some(&'%') {
            out.push_str(" persen");
            i += 1;
        }
        if matches!(chars.get(i), Some('-' | '–')) && digit(i + 1) {
            out.push_str(" sampai ");
            i += 1;
        } else if chars.get(i).is_some_and(|c| c.is_alphanumeric()) {
            out.push(' ');
        }
    }
    out
}

/// Satu angka beserta pemisahnya: "300.000", "14.00", "0,5", "1.2.3".
fn number(token: &str, money: bool) -> String {
    let (whole, decimal) = match token.split_once(',') {
        Some((whole, decimal)) => (whole, Some(decimal)),
        None => (token, None),
    };
    let groups: Vec<&str> = whole.split('.').collect();
    let thousands =
        groups.len() > 1 && groups[0].len() <= 3 && groups[1..].iter().all(|g| g.len() == 3);
    if let [hour, minute] = groups[..]
        && !money
        && decimal.is_none()
        && hour.len() <= 2
        && minute.len() == 2
        && let (Ok(h), Ok(m)) = (hour.parse::<u64>(), minute.parse::<u64>())
        && h < 24
        && m < 60
    {
        return match m {
            0 => words(h),
            1..10 => format!("{} nol {}", words(h), words(m)),
            _ => format!("{} {}", words(h), words(m)),
        };
    }
    let mut said = if thousands {
        integer(&groups.concat())
    } else {
        groups
            .iter()
            .map(|g| integer(g))
            .collect::<Vec<_>>()
            .join(" titik ")
    };
    // ",00" pada nominal tidak diucapkan.
    if let Some(decimal) = decimal
        && !(money && decimal.bytes().all(|b| b == b'0'))
    {
        said = format!("{said} koma {}", spell(decimal));
    }
    said
}

fn integer(digits: &str) -> String {
    // Nomor telepon dan nomor pesanan dibaca per angka.
    let code = digits.len() > 1 && digits.starts_with('0') || digits.len() > 15;
    match digits.parse::<u64>() {
        Ok(n) if !code => words(n),
        _ => spell(digits),
    }
}

const DIGITS: [&str; 10] = [
    "nol", "satu", "dua", "tiga", "empat", "lima", "enam", "tujuh", "delapan", "sembilan",
];

fn spell(digits: &str) -> String {
    digits
        .chars()
        .filter_map(|c| c.to_digit(10))
        .map(|d| DIGITS[d as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

fn words(n: u64) -> String {
    let join = |head: String, rest: u64| match rest {
        0 => head,
        _ => format!("{head} {}", words(rest)),
    };
    match n {
        0..10 => DIGITS[n as usize].to_string(),
        10 => "sepuluh".into(),
        11 => "sebelas".into(),
        12..20 => format!("{} belas", words(n - 10)),
        20..100 => join(format!("{} puluh", words(n / 10)), n % 10),
        100..200 => join("seratus".into(), n - 100),
        200..1_000 => join(format!("{} ratus", words(n / 100)), n % 100),
        1_000..2_000 => join("seribu".into(), n - 1_000),
        _ => {
            let (size, name) = [
                (1_000_000_000_000, "triliun"),
                (1_000_000_000, "miliar"),
                (1_000_000, "juta"),
                (1_000, "ribu"),
            ]
            .into_iter()
            .find(|(size, _)| n >= *size)
            .unwrap_or((1_000, "ribu"));
            join(format!("{} {name}", words(n / size)), n % size)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_and_thousands_are_read_as_indonesian_words() {
        assert_eq!(
            spoken("Gratis di atas Rp300.000."),
            "Gratis di atas tiga ratus ribu rupiah."
        );
        assert_eq!(
            spoken("Rp 1.250.000"),
            "satu juta dua ratus lima puluh ribu rupiah"
        );
        assert_eq!(spoken("ada 1.000 unit"), "ada seribu unit");
        assert_eq!(
            spoken("11 dan 17 dan 100 dan 2025"),
            "sebelas dan tujuh belas dan seratus dan dua ribu dua puluh lima"
        );
    }

    #[test]
    fn clock_times_decimals_percent_and_ranges_keep_their_meaning() {
        assert_eq!(
            spoken("sebelum pukul 14.00 WIB"),
            "sebelum pukul empat belas WIB"
        );
        assert_eq!(spoken("jam 08.30"), "jam delapan tiga puluh");
        assert_eq!(
            spoken("skor 0,5 atau 10%"),
            "skor nol koma lima atau sepuluh persen"
        );
        assert_eq!(spoken("1-2 hari"), "satu sampai dua hari");
    }

    #[test]
    fn phone_and_order_numbers_are_read_digit_by_digit() {
        assert_eq!(spoken("hubungi 0812"), "hubungi nol delapan satu dua");
        assert_eq!(spoken("kode B12"), "kode B dua belas");
    }

    #[test]
    fn markdown_marks_are_not_spoken() {
        assert_eq!(
            spoken("## Cara\n- **Buka** `aplikasi`\n- [Bantuan](https://contoh.id/x)"),
            "Cara\nBuka aplikasi\nBantuan"
        );
        assert_eq!(spoken("1. Masuk\n2. Pilih"), "satu, Masuk\ndua, Pilih");
    }

    #[test]
    fn sentences_split_at_ends_and_never_inside_a_number() {
        assert_eq!(
            sentences("Dikirim sebelum 14.00 WIB. Gratis!\nBaik?", 300),
            vec!["Dikirim sebelum 14.00 WIB.", "Gratis!", "Baik?"]
        );
    }

    #[test]
    fn only_finished_sentences_are_taken_from_a_growing_answer() {
        let mut growing = String::from("Bisa. Dikirim pukul 14.");
        assert_eq!(take_complete(&mut growing), "Bisa.");
        assert_eq!(growing, "Dikirim pukul 14.");
        growing.push_str("00 besok.\nLalu");
        assert_eq!(take_complete(&mut growing), "Dikirim pukul 14.00 besok.");
        assert_eq!(growing, "Lalu");
        assert_eq!(take_complete(&mut growing), "");
    }

    #[test]
    fn a_long_sentence_is_cut_between_words() {
        let parts = sentences(&"kata ".repeat(100), 60);
        assert!(parts.len() > 1);
        assert!(
            parts
                .iter()
                .all(|p| p.chars().count() <= 60 && !p.is_empty())
        );
        assert_eq!(parts.join(" "), "kata ".repeat(100).trim());
        assert!(sentences("  \n ", 300).is_empty());
    }
}
