//! Tata letak: kata menjadi baris, baris menjadi halaman, sama untuk keluaran mesin maupun
//! lapisan teks. Port `GO/internal/ocr/layout.go` (JSON persis sama).

use std::cmp::Ordering;

use serde::Serialize;

/// Persegi sebagai pecahan halaman, titik asal di kiri atas, 0.0 sampai 1.0.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoxOut {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WordOut {
    pub index: usize,
    pub text: String,
    pub confidence: Option<f64>,
    pub bounding_box: Option<BoxOut>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LineOut {
    pub index: usize,
    pub text: String,
    pub confidence: Option<f64>,
    pub bounding_box: Option<BoxOut>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<WordOut>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageOut {
    pub page: u32,
    /// `native`, `ocr`, atau `hybrid`.
    pub method: String,
    /// `completed` atau `no_text`.
    pub status: String,
    pub text: String,
    pub confidence: Option<f64>,
    pub lines: Vec<LineOut>,
    pub warnings: Vec<String>,
    pub rotation_applied: i32,
}

/// Satu kata keluaran mesin (kotak dalam piksel halaman yang dibaca), urutan baca mesin.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Word {
    pub text: String,
    /// 0..1.
    pub confidence: Option<f64>,
    pub left: i32,
    pub top: i32,
    pub w: i32,
    pub h: i32,
    pub block: i32,
    pub para: i32,
    pub line: i32,
}

/// Hasil satu permintaan: setiap baris membawa katanya, serinci apa pun yang diminta.
#[derive(Debug, Clone, Default)]
pub struct Document {
    pub pages: Vec<PageOut>,
    pub file_type: String,
    pub total_pages: u32,
    pub page_from: u32,
    pub page_to: u32,
    pub engine: String,
    pub engine_version: String,
    /// Yang dipakai membacanya dari anggaran render permintaan.
    pub rendered_pixels: i64,
}

/// `round(v, places)` Python: pembulatan benar atas nilai biner persisnya.
pub(crate) fn round(v: f64, places: usize) -> f64 {
    format!("{v:.places$}").parse().unwrap_or(v)
}

/// Kotak di dalam halaman dan dibulatkan; `None` bila bukan persegi sama sekali.
pub(crate) fn clamped_box(x: f64, y: f64, width: f64, height: f64) -> Option<BoxOut> {
    if ![x, y, width, height].iter().all(|v| v.is_finite()) {
        return None;
    }
    let clamp = |v: f64| v.clamp(0.0, 1.0);
    let (x0, y0) = (clamp(x), clamp(y));
    let (x1, y1) = (clamp(x + width), clamp(y + height));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(BoxOut {
        x: round(x0, 6),
        y: round(y0, 6),
        width: round(x1 - x0, 6),
        height: round(y1 - y0, 6),
    })
}

/// Gabungan kotak yang ada; `None` bila tidak ada.
pub(crate) fn merge<'a>(boxes: impl Iterator<Item = Option<&'a BoxOut>>) -> Option<BoxOut> {
    let mut out: Option<BoxOut> = None;
    for b in boxes.flatten() {
        out = Some(match out {
            None => b.clone(),
            Some(o) => {
                let (x0, y0) = (o.x.min(b.x), o.y.min(b.y));
                let (x1, y1) = (
                    (o.x + o.width).max(b.x + b.width),
                    (o.y + o.height).max(b.y + b.height),
                );
                BoxOut {
                    x: round(x0, 6),
                    y: round(y0, 6),
                    width: round(x1 - x0, 6),
                    height: round(y1 - y0, 6),
                }
            }
        });
    }
    out
}

/// Rerata biasa angka yang ada; tak satu pun berarti `None`. Jumlahnya terkompensasi (Neumaier),
/// seperti `sum` float Python sejak 3.12.
fn mean_confidence(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let (mut total, mut lost, mut n) = (0.0f64, 0.0f64, 0usize);
    for v in values.flatten().filter(|v| v.is_finite()) {
        let t = total + v;
        if total.abs() >= v.abs() {
            lost += (total - t) + v;
        } else {
            lost += (v - t) + total;
        }
        total = t;
        n += 1;
    }
    (n > 0).then(|| round((total + lost) / n as f64, 4))
}

/// Kata mesin menjadi baris menurut urutan baca mesin; kotak sebagai pecahan halaman yang dibaca.
pub fn lines_from_raw(raw: &[Word], page_w: i32, page_h: i32) -> Vec<LineOut> {
    let mut lines: Vec<LineOut> = Vec::new();
    let mut first = 0;
    while first < raw.len() {
        let head = &raw[first];
        let mut last = first + 1;
        while last < raw.len()
            && raw[last].block == head.block
            && raw[last].para == head.para
            && raw[last].line == head.line
        {
            last += 1;
        }
        let words = raw[first..last]
            .iter()
            .enumerate()
            .map(|(index, w)| WordOut {
                index,
                text: w.text.clone(),
                confidence: w.confidence,
                bounding_box: (page_w > 0 && page_h > 0)
                    .then(|| {
                        let (pw, ph) = (f64::from(page_w), f64::from(page_h));
                        clamped_box(
                            f64::from(w.left) / pw,
                            f64::from(w.top) / ph,
                            f64::from(w.w) / pw,
                            f64::from(w.h) / ph,
                        )
                    })
                    .flatten(),
            })
            .collect();
        lines.push(line_of(lines.len(), words));
        first = last;
    }
    lines
}

pub(crate) fn line_of(index: usize, words: Vec<WordOut>) -> LineOut {
    let text = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    LineOut {
        index,
        text,
        confidence: mean_confidence(words.iter().map(|w| w.confidence)),
        bounding_box: merge(words.iter().map(|w| w.bounding_box.as_ref())),
        words,
    }
}

/// Baris diurut dari atas ke bawah, lalu kiri ke kanan; yang tanpa kotak paling akhir.
pub fn renumber(mut lines: Vec<LineOut>) -> Vec<LineOut> {
    let key = |l: &LineOut| match &l.bounding_box {
        None => (f64::INFINITY, 0.0),
        Some(b) => (b.y, b.x),
    };
    lines.sort_by(|a, b| {
        let ((ya, xa), (yb, xb)) = (key(a), key(b));
        ya.partial_cmp(&yb)
            .unwrap_or(Ordering::Equal)
            .then(xa.partial_cmp(&xb).unwrap_or(Ordering::Equal))
    });
    for (i, l) in lines.iter_mut().enumerate() {
        l.index = i;
    }
    lines
}

/// Jumlah huruf dan angka (`str.isalnum`). `char::is_alphabetic` sedikit lebih luas dari
/// kategori Unicode L (memuat juga beberapa tanda gabung); selisih ini hanya berlaku bagi aksara
/// langka dan dicatat di laporan.
pub fn alnum_count(s: &str) -> usize {
    s.chars()
        .filter(|c| c.is_alphabetic() || c.is_numeric())
        .count()
}

/// Keyakinan mesin atas kata-katanya, ditimbang panjang kata. Kata kurang dari dua huruf atau
/// angka tidak berbobot; halaman kosong bernilai 0.
pub fn reading_quality(lines: &[LineOut]) -> f64 {
    let (mut weight, mut total) = (0.0f64, 0.0f64);
    for w in lines.iter().flat_map(|l| &l.words) {
        let size = alnum_count(&w.text);
        if let (true, Some(c)) = (size >= 2, w.confidence) {
            weight += size as f64;
            total += size as f64 * c;
        }
    }
    if weight == 0.0 { 0.0 } else { total / weight }
}

pub fn new_page(
    number: u32,
    method: &str,
    lines: Vec<LineOut>,
    warnings: Vec<String>,
    rotation: i32,
) -> PageOut {
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let status = if text.trim().is_empty() {
        "no_text"
    } else {
        "completed"
    };
    PageOut {
        page: number,
        method: method.to_string(),
        status: status.to_string(),
        confidence: mean_confidence(
            lines
                .iter()
                .flat_map(|l| l.words.iter().map(|w| w.confidence)),
        ),
        text,
        lines,
        warnings,
        rotation_applied: rotation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(
        text: &str,
        conf: Option<f64>,
        rect: (i32, i32, i32, i32),
        at: (i32, i32, i32),
    ) -> Word {
        Word {
            text: text.into(),
            confidence: conf,
            left: rect.0,
            top: rect.1,
            w: rect.2,
            h: rect.3,
            block: at.0,
            para: at.1,
            line: at.2,
        }
    }

    #[test]
    fn words_group_into_lines_top_to_bottom() {
        // Tiga baris diberikan mesin dalam urutan acak (bawah, atas, tengah); tiap baris dua kata.
        let raw = vec![
            word("tiga", Some(0.9), (100, 300, 80, 20), (1, 1, 3)),
            word("baris", Some(0.9), (200, 300, 80, 20), (1, 1, 3)),
            word("satu", Some(0.9), (100, 100, 80, 20), (1, 1, 1)),
            word("baris", Some(0.9), (200, 100, 80, 20), (1, 1, 1)),
            word("dua", Some(0.9), (100, 200, 80, 20), (1, 1, 2)),
            word("baris", Some(0.9), (200, 200, 80, 20), (1, 1, 2)),
        ];
        let lines = lines_from_raw(&raw, 1000, 1000);
        assert_eq!(lines.len(), 3, "kata satu baris tergabung");
        let ordered = renumber(lines);
        let texts: Vec<_> = ordered.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["satu baris", "dua baris", "tiga baris"]);
        let indexes: Vec<_> = ordered.iter().map(|l| l.index).collect();
        assert_eq!(indexes, [0, 1, 2]);
        let positions: Vec<_> = ordered[0].words.iter().map(|w| w.index).collect();
        assert_eq!(positions, [0, 1]);
    }

    #[test]
    fn renumber_is_stable_and_puts_unboxed_lines_last() {
        let boxed = |y: f64, x: f64, text: &str| LineOut {
            index: 9,
            text: text.into(),
            confidence: None,
            bounding_box: Some(BoxOut {
                x,
                y,
                width: 0.1,
                height: 0.1,
            }),
            words: vec![],
        };
        let unboxed = LineOut {
            index: 9,
            text: "tanpa kotak".into(),
            confidence: None,
            bounding_box: None,
            words: vec![],
        };
        let out = renumber(vec![
            unboxed,
            boxed(0.5, 0.6, "kanan"),
            boxed(0.5, 0.1, "kiri"),
            boxed(0.1, 0.9, "atas"),
        ]);
        let texts: Vec<_> = out.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["atas", "kiri", "kanan", "tanpa kotak"]);
        assert_eq!(
            out.iter().map(|l| l.index).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn page_without_words_is_no_text() {
        let page = new_page(3, "ocr", vec![], vec![], 0);
        assert_eq!(page.status, "no_text");
        assert_eq!(page.text, "");
        assert_eq!(page.confidence, None);
        assert!(page.lines.is_empty() && page.warnings.is_empty());
        assert_eq!((page.page, page.method.as_str()), (3, "ocr"));

        // Hanya spasi juga bukan teks.
        let blank = lines_from_raw(
            &[word("  ", Some(0.5), (0, 0, 10, 10), (1, 1, 1))],
            100,
            100,
        );
        assert_eq!(new_page(1, "ocr", blank, vec![], 0).status, "no_text");

        let some = lines_from_raw(
            &[word("ada", Some(0.5), (0, 0, 10, 10), (1, 1, 1))],
            100,
            100,
        );
        let page = new_page(1, "native", some, vec!["w".into()], 90);
        assert_eq!(page.status, "completed");
        assert_eq!((page.rotation_applied, page.warnings.len()), (90, 1));
    }

    #[test]
    fn confidence_is_mean_of_present_values() {
        let raw = vec![
            word("a", Some(0.9), (0, 0, 10, 10), (1, 1, 1)),
            word("b", None, (10, 0, 10, 10), (1, 1, 1)),
            word("c", Some(0.5), (20, 0, 10, 10), (1, 1, 1)),
            word("d", Some(f64::NAN), (30, 0, 10, 10), (1, 1, 1)),
        ];
        let lines = lines_from_raw(&raw, 100, 100);
        assert_eq!(lines[0].confidence, Some(0.7), "None dan NaN diabaikan");
        let page = new_page(1, "ocr", lines, vec![], 0);
        assert_eq!(page.confidence, Some(0.7));

        let none = lines_from_raw(&[word("x", None, (0, 0, 10, 10), (1, 1, 1))], 100, 100);
        assert_eq!(none[0].confidence, None);

        // Dibulatkan ke empat desimal, seperti Python round(v, 4).
        let thirds = lines_from_raw(
            &[
                word("a", Some(0.1), (0, 0, 1, 1), (1, 1, 1)),
                word("b", Some(0.2), (0, 0, 1, 1), (1, 1, 1)),
                word("c", Some(0.2), (0, 0, 1, 1), (1, 1, 1)),
            ],
            10,
            10,
        );
        assert_eq!(thirds[0].confidence, Some(0.1667));
    }

    #[test]
    fn bounding_boxes_are_fractions_clamped_to_unit_square() {
        let raw = vec![
            word("dalam", Some(0.9), (100, 50, 200, 25), (1, 1, 1)),
            word("keluar", Some(0.9), (900, 90, 400, 50), (1, 1, 2)),
            word("nol", Some(0.9), (10, 10, 0, 10), (1, 1, 3)),
            word("luar", Some(0.9), (2000, 10, 50, 10), (1, 1, 4)),
        ];
        let lines = lines_from_raw(&raw, 1000, 100);
        assert_eq!(
            lines[0].bounding_box,
            Some(BoxOut {
                x: 0.1,
                y: 0.5,
                width: 0.2,
                height: 0.25
            })
        );
        // Melewati tepi kanan dan bawah: dipotong ke persegi satuan.
        assert_eq!(
            lines[1].words[0].bounding_box,
            Some(BoxOut {
                x: 0.9,
                y: 0.9,
                width: 0.1,
                height: 0.1
            })
        );
        assert_eq!(lines[2].bounding_box, None, "lebar nol bukan persegi");
        assert_eq!(lines[3].bounding_box, None, "seluruhnya di luar halaman");
        for l in &lines {
            for w in &l.words {
                if let Some(b) = &w.bounding_box {
                    assert!(
                        b.x >= 0.0
                            && b.y >= 0.0
                            && b.x + b.width <= 1.0 + 1e-9
                            && b.y + b.height <= 1.0 + 1e-9
                    );
                }
            }
        }
        // Halaman berukuran nol: tidak ada kotak.
        let none = lines_from_raw(&[word("a", None, (0, 0, 10, 10), (1, 1, 1))], 0, 0);
        assert_eq!(none[0].bounding_box, None);
    }

    #[test]
    fn line_box_is_the_union_of_its_word_boxes() {
        let raw = vec![
            word("a", None, (100, 100, 100, 20), (1, 1, 1)),
            word("b", None, (300, 110, 100, 30), (1, 1, 1)),
        ];
        let lines = lines_from_raw(&raw, 1000, 1000);
        assert_eq!(
            lines[0].bounding_box,
            Some(BoxOut {
                x: 0.1,
                y: 0.1,
                width: 0.3,
                height: 0.04
            })
        );
    }

    #[test]
    fn reading_quality_weighs_words_by_length() {
        let raw = vec![
            word("ab", Some(1.0), (0, 0, 1, 1), (1, 1, 1)),
            word("abcd", Some(0.5), (0, 0, 1, 1), (1, 1, 1)),
            word("-", Some(0.0), (0, 0, 1, 1), (1, 1, 1)),
            word("x", Some(0.0), (0, 0, 1, 1), (1, 1, 1)),
            word("tanpa", None, (0, 0, 1, 1), (1, 1, 1)),
        ];
        let lines = lines_from_raw(&raw, 10, 10);
        // (2*1.0 + 4*0.5) / 6
        assert!((reading_quality(&lines) - 4.0 / 6.0).abs() < 1e-12);
        assert_eq!(reading_quality(&[]), 0.0);
        assert_eq!(alnum_count("a1 b-é9!"), 5);
        assert_eq!(alnum_count(""), 0);
    }

    #[test]
    fn page_json_has_the_baseline_shape() {
        let lines = lines_from_raw(
            &[word("hai", Some(0.5), (0, 0, 50, 50), (1, 1, 1))],
            100,
            100,
        );
        let page = new_page(2, "hybrid", lines, vec![], 0);
        let json = serde_json::to_value(&page).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "page": 2, "method": "hybrid", "status": "completed", "text": "hai",
                "confidence": 0.5,
                "lines": [{
                    "index": 0, "text": "hai", "confidence": 0.5,
                    "bounding_box": {"x": 0.0, "y": 0.0, "width": 0.5, "height": 0.5},
                    "words": [{"index": 0, "text": "hai", "confidence": 0.5,
                               "bounding_box": {"x": 0.0, "y": 0.0, "width": 0.5, "height": 0.5}}]
                }],
                "warnings": [], "rotation_applied": 0
            })
        );
        // Tanpa kata: `words` dihilangkan, tetapi confidence dan bounding_box tetap null.
        let bare = LineOut {
            index: 0,
            text: String::new(),
            confidence: None,
            bounding_box: None,
            words: vec![],
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            serde_json::json!({"index": 0, "text": "", "confidence": null, "bounding_box": null})
        );
    }
}
