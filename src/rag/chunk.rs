//! Pemecah teks rekursif: dipotong di batas terbesar yang tersedia (judul, paragraf,
//! baris, kalimat, lalu kata), dengan tumpang tindih antar potongan.

/// Posisi byte tiap kata.
fn words(text: &str) -> Vec<(usize, usize)> {
    text.split_whitespace()
        .map(|word| {
            // `split_whitespace` mengembalikan irisan dari `text` itu sendiri.
            let start = word.as_ptr() as usize - text.as_ptr() as usize;
            (start, start + word.len())
        })
        .collect()
}

/// Seberapa baik memotong sesudah kata `i`: judul > paragraf > baris > kalimat > kata.
fn strength(text: &str, words: &[(usize, usize)], i: usize) -> u8 {
    let (start, end) = words[i];
    let Some(&(next, _)) = words.get(i + 1) else {
        return 4;
    };
    let line = &text[text[..start].rfind('\n').map_or(0, |n| n + 1)..];
    // Judul tidak dipisahkan dari isinya.
    if line.trim_start().starts_with('#') {
        return 0;
    }
    match text[end..next].matches('\n').count() {
        0 => {
            let word = text[start..end].trim_end_matches(['"', '\'', ')', ']']);
            u8::from(word.ends_with(['.', '!', '?']))
        }
        _ if text[next..].starts_with('#') => 4,
        1 => 2,
        _ => 3,
    }
}

/// Potongan berisi `min` sampai `max` kata (kecuali yang terakhir); potongan berikutnya
/// mengulang `overlap` kata terakhir. Isinya irisan teks asli, jadi formatnya utuh.
pub fn split(text: &str, min: usize, max: usize, overlap: usize) -> Vec<&str> {
    let words = words(text);
    let mut chunks = Vec::new();
    let mut from = 0;
    while from < words.len() {
        let to = if words.len() - from <= max {
            words.len()
        } else {
            // Batas terkuat; bila sama kuat, yang paling jauh.
            let (best, end) = (from + min.max(1)..=from + max)
                .map(|end| (strength(text, &words, end - 1), end))
                .max()
                .unwrap_or((0, from + max));
            if best == 0 { from + max } else { end }
        };
        chunks.push(&text[words[from].0..words[to - 1].1]);
        if to == words.len() {
            break;
        }
        from = if to - from > overlap {
            to - overlap
        } else {
            to
        };
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(range: std::ops::Range<usize>) -> String {
        range.map(|i| format!("k{i}")).collect::<Vec<_>>().join(" ")
    }

    fn list(chunk: &str) -> Vec<&str> {
        chunk.split_whitespace().collect()
    }

    #[test]
    fn short_text_stays_whole_and_empty_text_gives_nothing() {
        assert_eq!(
            split("  Halo dunia.\nBaris dua.  ", 300, 400, 50),
            ["Halo dunia.\nBaris dua."]
        );
        assert!(split("", 300, 400, 50).is_empty());
        assert!(split(" \n\t ", 300, 400, 50).is_empty());
    }

    #[test]
    fn long_text_is_cut_into_overlapping_chunks_that_cover_everything() {
        let text = words(0..1_000);
        let chunks = split(&text, 300, 400, 50);
        let counts: Vec<usize> = chunks.iter().map(|c| list(c).len()).collect();
        assert!(counts.len() >= 3, "{counts:?}");
        for count in &counts[..counts.len() - 1] {
            assert!((300..=400).contains(count), "{counts:?}");
        }
        for pair in chunks.windows(2) {
            let (before, after) = (list(pair[0]), list(pair[1]));
            assert_eq!(before[before.len() - 50..], after[..50]);
        }
        let mut seen: Vec<&str> = chunks.iter().flat_map(|c| list(c)).collect();
        seen.dedup();
        let unique: std::collections::BTreeSet<&str> = seen.into_iter().collect();
        assert_eq!(unique.len(), 1_000);
    }

    #[test]
    fn it_cuts_at_the_strongest_boundary_in_reach() {
        // Kalimat selesai di kata ke-310, paragraf di kata ke-330, kalimat lagi di 390.
        let text = format!(
            "{}. {}\n\n{}. {}",
            words(0..310),
            words(310..330),
            words(330..390),
            words(390..600)
        );
        let chunks = split(&text, 300, 400, 50);
        assert!(chunks[0].ends_with("k329"), "paragraf menang atas kalimat");

        let text = format!("{}. {}", words(0..360), words(360..600));
        assert!(split(&text, 300, 400, 50)[0].ends_with("k359."));

        // Judul markdown lebih kuat daripada paragraf biasa.
        let text = format!(
            "{}\n\n# Pengembalian\n\n{}\n\n{}",
            words(0..320),
            words(320..370),
            words(370..600)
        );
        assert!(split(&text, 300, 400, 50)[0].ends_with("k319"));
    }

    #[test]
    fn a_chunk_is_a_slice_of_the_original_so_lists_stay_lists() {
        let text = "Syarat:\n- struk asli\n- maksimal 7 hari — ünïkode";
        assert_eq!(split(text, 300, 400, 50), [text]);
    }

    #[test]
    fn small_settings_work_too() {
        let text = words(0..25);
        let chunks = split(&text, 8, 10, 2);
        assert!(chunks.iter().all(|c| list(c).len() <= 10), "{chunks:?}");
        assert_eq!(*list(chunks.last().unwrap()).last().unwrap(), "k24");
    }
}
