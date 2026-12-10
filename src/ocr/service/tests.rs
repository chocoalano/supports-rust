//! Layanan baca dengan Tesseract dan PDFium tiruan (`ocr::testutil`): keputusan per halaman,
//! batas, urutan penolakan, dan semua-atau-tidak-sama-sekali.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::config::Settings;
use crate::ocr::testutil::{
    FakeEngine, FakePage, FakePdf, Scratch, digital, png, scanned, waits_for_cancel, word,
};

fn cfg(env: &[(&str, &str)]) -> OcrSettings {
    let mut map: HashMap<String, String> = HashMap::from([
        ("FSA_OCR_ENABLED".to_string(), "true".to_string()),
        ("FSA_OCR_AUTO_ROTATE".to_string(), "false".to_string()),
    ]);
    for (k, v) in env {
        map.insert(k.to_string(), v.to_string());
    }
    Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
        .unwrap()
        .ocr
}

struct Rig {
    ocr: Ocr,
    engine: Arc<FakeEngine>,
    pdf: Arc<FakePdf>,
    dir: Scratch,
}

fn rig_with(env: &[(&str, &str)], engine: FakeEngine, pages: Vec<FakePage>) -> Rig {
    let engine = Arc::new(engine);
    let pdf = Arc::new(FakePdf::new(pages));
    Rig {
        ocr: Ocr::with(cfg(env), engine.clone(), pdf.clone()),
        engine,
        pdf,
        dir: Scratch::new("service"),
    }
}

fn rig(pages: Vec<FakePage>) -> Rig {
    rig_with(&[], FakeEngine::new(), pages)
}

fn params(r: &Rig, mode: &str, from: Option<i128>, to: Option<i128>) -> Params {
    r.ocr.parameters("eng", "word", mode, from, to).unwrap()
}

fn cancel() -> Cancel {
    Cancel::new(Duration::from_secs(60))
}

/// Membaca "dokumen" PDF tiruan (isinya ditentukan `FakePdf`, bukan berkasnya).
fn read_pdf(r: &Rig, p: &Params) -> Result<Document, ApiError> {
    let path = r.dir.file("doc.pdf", b"%PDF-1.7\n");
    r.ocr.read(&path, Kind::Pdf, p, &cancel())
}

fn read_png(r: &Rig, data: &[u8], p: &Params) -> Result<Document, ApiError> {
    let path = r.dir.file("page.png", data);
    r.ocr.read(&path, Kind::Png, p, &cancel())
}

fn reads(r: &Rig) -> usize {
    FakeEngine::count(&r.engine.reads)
}

// --- Parameter --------------------------------------------------------------------------------

#[test]
fn parameters_dedupe_split_on_plus_and_fall_back_to_the_default() {
    let r = rig(vec![]);
    let p = r
        .ocr
        .parameters(" ENG + ind ,eng,, ", "line", "auto", None, None)
        .unwrap();
    assert_eq!(p.languages, ["eng", "ind"]);
    assert_eq!((p.detail, p.mode), (Detail::Line, Mode::Auto));
    // Kosong: bahasa bawaan, urutannya dari konfigurasi.
    let p = r.ocr.parameters("", "page", "ocr", None, None).unwrap();
    assert_eq!(p.languages, ["ind", "eng"]);
    assert_eq!((p.detail, p.mode), (Detail::Page, Mode::Ocr));
    // Pemisah informasi (0x1c-0x1f) dihitung spasi, seperti `str.isspace`.
    let p = r
        .ocr
        .parameters("\u{1c}eng\u{1f}", "word", "native", Some(2), Some(2))
        .unwrap();
    assert_eq!(p.languages, ["eng"]);
    assert_eq!((p.page_from, p.page_to), (Some(2), Some(2)));
}

#[test]
fn page_from_after_page_to_is_invalid_request_naming_both() {
    let r = rig(vec![]);
    let e = r
        .ocr
        .parameters("eng", "line", "auto", Some(5), Some(2))
        .unwrap_err();
    assert_eq!((e.status, e.code), (422, "invalid_request"));
    assert_eq!(e.message, "page_from must not be greater than page_to.");
    assert_eq!(
        serde_json::Value::Object(e.details),
        json!({"field": "page_from", "page_from": 5, "page_to": 2})
    );
}

#[test]
fn more_than_four_languages_is_invalid_request() {
    let r = rig_with(
        &[("FSA_OCR_ALLOWED_LANGUAGES", "eng,ind,fra,deu,spa")],
        FakeEngine::new(),
        vec![],
    );
    let e = r
        .ocr
        .parameters("eng,ind,fra,deu,spa", "line", "auto", None, None)
        .unwrap_err();
    assert_eq!((e.status, e.code), (422, "invalid_request"));
    assert_eq!(e.message, "languages must name between 1 and 4 languages.");
    assert_eq!(e.details["field"], "languages");
}

#[test]
fn language_not_allowed_is_422_language_not_supported() {
    let r = rig(vec![]);
    let e = r
        .ocr
        .parameters(
            "eng,fra,abcdefghijklmnopqrstuvwxyz",
            "line",
            "auto",
            None,
            None,
        )
        .unwrap_err();
    assert_eq!((e.status, e.code), (422, "language_not_supported"));
    assert_eq!(e.message, "That language is not supported by this service.");
    // Kode panjang dipotong 16 karakter sebelum diulang.
    assert_eq!(e.details["languages"], json!(["fra", "abcdefghijklmnop"]));
    assert_eq!(e.details["allowed"], json!(["ind", "eng"]));
}

#[test]
fn accepts_refuses_a_declared_type_that_is_not_png_or_pdf() {
    let r = rig(vec![]);
    let p = params(&r, "auto", None, None);
    for ok in [
        "",
        "image/png",
        "Image/PNG; charset=binary",
        "application/pdf",
        "application/x-pdf",
        "application/octet-stream",
        "  application/PDF  ",
    ] {
        assert!(r.ocr.accepts(ok, &p).is_ok(), "{ok}");
    }
    for bad in ["image/jpeg", "text/plain", "image/png2"] {
        let e = r.ocr.accepts(bad, &p).unwrap_err();
        assert_eq!((e.status, e.code), (415, "unsupported_media_type"), "{bad}");
        assert_eq!(e.details["supported"], json!(["png", "pdf"]));
    }
    // Jenis ditolak sebelum mesin ditanya bahasanya.
    assert_eq!(FakeEngine::count(&r.engine.asked_installed), 7);
}

#[test]
fn language_data_missing_is_503() {
    let r = rig_with(
        &[],
        FakeEngine::new().with_languages(&["eng", "osd"]),
        vec![],
    );
    let p = r
        .ocr
        .parameters("ind,eng", "line", "auto", None, None)
        .unwrap();
    let e = r.ocr.accepts("image/png", &p).unwrap_err();
    assert_eq!((e.status, e.code), (503, "ocr_language_data_missing"));
    assert_eq!(e.details["reason"], "language_data_missing");
    assert_eq!(e.details["languages"], json!(["ind"]));
}

#[test]
fn native_mode_on_png_is_invalid_request() {
    let r = rig(vec![]);
    let head = png(8, 8);
    let e = r
        .ocr
        .identify(&head, &params(&r, "native", None, None))
        .unwrap_err();
    assert_eq!((e.status, e.code), (422, "invalid_request"));
    assert_eq!(
        e.message,
        "mode=native applies to PDF only; a PNG has no text layer."
    );
    assert_eq!(e.details["field"], "mode");
    // Halaman PNG hanya 1.
    let e = r
        .ocr
        .identify(&head, &params(&r, "auto", None, Some(2)))
        .unwrap_err();
    assert_eq!(
        e.message,
        "A PNG is one page; page_from and page_to may only be 1."
    );
    assert_eq!(e.details["field"], "page_from");
    let ok = params(&r, "ocr", Some(1), Some(1));
    assert_eq!(r.ocr.identify(&head, &ok).unwrap(), Kind::Png);
    // PDF menerima semua mode; tanda tangan, bukan nama, yang menentukan.
    let pdf = params(&r, "native", Some(3), None);
    assert_eq!(r.ocr.identify(b"%PDF-1.7\n", &pdf).unwrap(), Kind::Pdf);
    let e = r.ocr.identify(b"\xff\xd8\xff\xe0", &ok).unwrap_err();
    assert_eq!(e.status, 415);
    let e = r.ocr.identify(b"hello", &ok).unwrap_err();
    assert_eq!((e.status, e.code), (422, "invalid_upload"));
}

// --- PNG --------------------------------------------------------------------------------------

#[test]
fn png_page_is_one_ocr_page() {
    let r = rig(vec![]);
    let doc = read_png(&r, &png(120, 40), &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.file_type, "png");
    assert_eq!((doc.total_pages, doc.page_from, doc.page_to), (1, 1, 1));
    assert_eq!(doc.engine, "tesseract");
    assert_eq!(doc.engine_version, crate::ocr::testutil::FAKE_VERSION);
    assert_eq!(doc.pages.len(), 1);
    let page = &doc.pages[0];
    assert_eq!((page.page, page.method.as_str()), (1, "ocr"));
    assert_eq!(page.status, "completed");
    assert_eq!(page.text, "HELLO WORLD");
    assert_eq!(page.rotation_applied, 0);
    assert_eq!(page.lines[0].words.len(), 2);
    assert_eq!(reads(&r), 1);
    // Tanpa FSA_OCR_AUTO_ROTATE mesin tidak ditanya arahnya.
    assert_eq!(FakeEngine::count(&r.engine.turns), 0);
}

#[test]
fn a_truncated_png_is_document_decode_failed() {
    let r = rig(vec![]);
    let mut data = png(120, 40);
    data.truncate(data.len() / 2);
    let e = read_png(&r, &data, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (422, "document_decode_failed"));
    assert_eq!(reads(&r), 0);
}

#[test]
fn a_png_over_the_pixel_limit_is_refused_before_reading() {
    let r = rig_with(
        &[("FSA_OCR_MAX_IMAGE_PIXELS", "1000")],
        FakeEngine::new(),
        vec![],
    );
    let e = read_png(&r, &png(100, 20), &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (413, "payload_too_large"));
    assert_eq!(reads(&r), 0);
}

#[test]
fn a_trusted_turn_is_kept() {
    // Arah yang ditebak terbaca baik (>= 0.80): tidak ditebak ulang.
    let engine = FakeEngine::new().turning(|g| if g.w > g.h { 90 } else { 0 });
    let r = rig_with(&[("FSA_OCR_AUTO_ROTATE", "true")], engine, vec![]);
    let doc = read_png(&r, &png(120, 40), &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[0].rotation_applied, 90);
    assert_eq!(reads(&r), 1);
    // Gambar yang dibaca adalah yang sudah diputar: lebar dan tinggi bertukar.
    assert_eq!(*r.engine.widths.lock().unwrap(), [40]);
}

#[test]
fn wrong_turn_falls_back_to_upright_reading() {
    // Diputar: keyakinan 0.5. Apa adanya: 0.9. Yang apa adanya menang, putaran 0.
    let engine = FakeEngine::new()
        .turning(|g| if g.w > g.h { 90 } else { 0 })
        .reading(|g, _| {
            let c = if g.w > g.h { 0.9 } else { 0.5 };
            Ok(vec![word("Kwitansi", Some(c), 5, 5, 1)])
        });
    let r = rig_with(&[("FSA_OCR_AUTO_ROTATE", "true")], engine, vec![]);
    let doc = read_png(&r, &png(120, 40), &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[0].rotation_applied, 0);
    assert_eq!(doc.pages[0].confidence, Some(0.9));
    assert_eq!(*r.engine.widths.lock().unwrap(), [40, 120]);

    // Apa adanya hanya sedikit lebih baik (kurang dari 0.03): putaran dipertahankan.
    let engine = FakeEngine::new()
        .turning(|g| if g.w > g.h { 270 } else { 0 })
        .reading(|g, _| {
            let c = if g.w > g.h { 0.72 } else { 0.70 };
            Ok(vec![word("Kwitansi", Some(c), 5, 5, 1)])
        });
    let r = rig_with(&[("FSA_OCR_AUTO_ROTATE", "true")], engine, vec![]);
    let doc = read_png(&r, &png(120, 40), &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[0].rotation_applied, 270);
    assert_eq!(doc.pages[0].confidence, Some(0.7));
    assert_eq!(reads(&r), 2);

    // Tepat pada selisih 0.03: yang apa adanya menang. 180 derajat tidak menukar sisi, jadi
    // pembacaan dibedakan dari urutannya: yang pertama adalah yang diputar.
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let engine = FakeEngine::new()
        .turning(|g| if g.w > g.h { 180 } else { 0 })
        .reading(move |_, _| {
            let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
            let c = if first { 0.5 } else { 0.53 };
            Ok(vec![word("Kwitansi", Some(c), 5, 5, 1)])
        });
    let r = rig_with(&[("FSA_OCR_AUTO_ROTATE", "true")], engine, vec![]);
    let doc = read_png(&r, &png(120, 40), &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[0].rotation_applied, 0);
    assert_eq!(doc.pages[0].confidence, Some(0.53));
}

// --- PDF --------------------------------------------------------------------------------------

#[test]
fn digital_pdf_page_is_native_without_calling_tesseract() {
    let r = rig(vec![digital(
        1,
        &["Faktur nomor 0042", "Jumlah Rp 150.000"],
        true,
    )]);
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.file_type, "pdf");
    assert_eq!((doc.total_pages, doc.page_from, doc.page_to), (1, 1, 1));
    let page = &doc.pages[0];
    assert_eq!(page.method, "native");
    assert_eq!(page.text, "Faktur nomor 0042\nJumlah Rp 150.000");
    assert!(page.warnings.is_empty(), "{:?}", page.warnings);
    assert_eq!(reads(&r), 0);
    assert!(r.pdf.renders().is_empty());
    assert_eq!(doc.rendered_pixels, 0);
}

#[test]
fn scanned_pdf_page_is_read_as_picture_with_warning() {
    // Nomor halaman di pindaian: 5 karakter tampak, di bawah ambang 20.
    let mut page = scanned(1);
    page.native = crate::ocr::testutil::native(&["Hal 3"], true);
    let r = rig(vec![page, scanned(2)]);
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages.len(), 2);
    assert_eq!(doc.pages[0].method, "ocr");
    assert_eq!(
        doc.pages[0].warnings,
        ["The text layer has only 4 visible characters; the page was read as a picture."]
    );
    // Tanpa lapisan teks sama sekali: dibaca sebagai gambar tanpa peringatan.
    assert_eq!(doc.pages[1].method, "ocr");
    assert!(doc.pages[1].warnings.is_empty());
    assert_eq!(reads(&r), 2);
    // Dirender pada DPI penuh, tanpa penutup.
    assert_eq!(r.pdf.renders(), [(0, 300, 0), (1, 300, 0)]);
    // 792 pt * (300 / 72.0) = 3300.0000000000005 dalam float64, seperti di Go: 3301 baris.
    assert_eq!(doc.rendered_pixels, 2 * 2550 * 3301);
}

#[test]
fn hybrid_page_keeps_only_confident_words() {
    let mut page = digital(1, &["Surat keterangan domisili"], true);
    page.info.image_coverage = 0.4;
    let engine = FakeEngine::new().reading(|_, _| {
        Ok(vec![
            word("Stempel", Some(0.91), 10, 30, 2),
            word("x", Some(0.99), 40, 30, 2),
            word("Lunas", Some(0.59), 60, 30, 2),
            word("OK", Some(0.60), 10, 45, 3),
            word("..", Some(0.99), 40, 45, 3),
            word("Tanpa", None, 60, 45, 3),
        ])
    });
    let r = rig_with(&[], engine, vec![page]);
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    let page = &doc.pages[0];
    assert_eq!(page.method, "hybrid");
    assert_eq!(page.text, "Surat keterangan domisili\nStempel\nOK");
    let indexes: Vec<usize> = page.lines.iter().map(|l| l.index).collect();
    assert_eq!(indexes, [0, 1, 2]);
    // Kata lapisan teks dicat putih sebelum gambar dibaca.
    assert_eq!(r.pdf.renders(), [(0, 300, 3)]);
    assert_eq!(reads(&r), 1);
}

#[test]
fn hybrid_page_without_readable_pictures_stays_native() {
    let mut page = digital(1, &["Surat keterangan domisili"], true);
    page.info.image_coverage = 0.4;
    let engine = FakeEngine::new().reading(|_, _| Ok(vec![word("x", Some(0.99), 1, 1, 1)]));
    let r = rig_with(&[], engine, vec![page]);
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[0].method, "native");
    assert!(doc.pages[0].warnings.is_empty());
    assert_eq!(reads(&r), 1);
}

#[test]
fn pictures_on_a_page_without_positions_are_not_read_twice() {
    let mut page = digital(1, &["Surat keterangan domisili"], false);
    page.info.image_coverage = 0.4;
    let r = rig(vec![page]);
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[0].method, "native");
    assert_eq!(
        doc.pages[0].warnings,
        [
            "Positions are unavailable for this page's text layer.",
            "Pictures on this page were not read: its text layer has no positions, so the text \
             could not be kept out of the picture and would be read twice."
        ]
    );
    assert_eq!(reads(&r), 0);
}

#[test]
fn pictures_beyond_the_engine_budget_are_skipped_with_a_warning() {
    let mut pages = vec![scanned(1)];
    let mut hybrid = digital(2, &["Surat keterangan domisili"], true);
    hybrid.info.image_coverage = 0.4;
    pages.push(hybrid);
    let r = rig_with(&[("FSA_OCR_MAX_OCR_PAGES", "1")], FakeEngine::new(), pages);
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    assert_eq!(doc.pages[1].method, "native");
    assert_eq!(
        doc.pages[1].warnings,
        [
            "Pictures on this page were not read: rendering it would exceed a size limit, or this \
          request has already used its pages for the OCR engine."
        ]
    );
    assert_eq!(reads(&r), 1);
}

#[test]
fn native_mode_never_reads_pictures() {
    let r = rig(vec![
        scanned(1),
        digital(2, &["Faktur nomor 0042 tanggal 1"], true),
    ]);
    let doc = read_pdf(&r, &params(&r, "native", None, None)).unwrap();
    assert_eq!(doc.pages[0].method, "native");
    assert_eq!(doc.pages[0].status, "no_text");
    assert_eq!(
        doc.pages[0].warnings,
        [
            "The page has no text layer; mode=native does not read pictures. Use mode=auto or mode=ocr."
        ]
    );
    assert_eq!(doc.pages[1].method, "native");
    assert_eq!(reads(&r), 0);
    assert!(r.pdf.renders().is_empty());
}

#[test]
fn ocr_mode_never_trusts_a_text_layer() {
    let r = rig(vec![digital(1, &["Faktur nomor 0042 tanggal 1"], true)]);
    let doc = read_pdf(&r, &params(&r, "ocr", None, None)).unwrap();
    assert_eq!(doc.pages[0].method, "ocr");
    assert_eq!(doc.pages[0].text, "HELLO WORLD");
    // Lapisan teks tidak dibuka sama sekali.
    assert_eq!(r.pdf.natives(), 0);
}

#[test]
fn page_range_is_the_scope_of_the_request() {
    let pages = (1..=5)
        .map(|n| digital(n, &[&format!("Halaman nomor {n} dari lima")], true))
        .collect();
    let r = rig(pages);
    let doc = read_pdf(&r, &params(&r, "auto", Some(2), Some(4))).unwrap();
    assert_eq!((doc.total_pages, doc.page_from, doc.page_to), (5, 2, 4));
    let numbers: Vec<u32> = doc.pages.iter().map(|p| p.page).collect();
    assert_eq!(numbers, [2, 3, 4]);
    assert_eq!(doc.pages[0].text, "Halaman nomor 2 dari lima");
    // Hanya salah satu ujung: yang lain dari dokumen.
    let doc = read_pdf(&r, &params(&r, "auto", Some(4), None)).unwrap();
    assert_eq!((doc.page_from, doc.page_to), (4, 5));
    let doc = read_pdf(&r, &params(&r, "auto", None, Some(2))).unwrap();
    assert_eq!((doc.page_from, doc.page_to), (1, 2));
}

#[test]
fn page_range_above_total_is_invalid_request_with_total_pages() {
    let r = rig(vec![scanned(1), scanned(2), scanned(3)]);
    for (from, to) in [(None, Some(5)), (Some(4), None), (Some(2), Some(i128::MAX))] {
        let e = read_pdf(&r, &params(&r, "auto", from, to)).unwrap_err();
        assert_eq!((e.status, e.code), (422, "invalid_request"));
        assert_eq!(e.message, "The document has 3 pages.");
        assert_eq!(e.details["field"], "page_to");
        assert_eq!(e.details["total_pages"], 3);
    }
    assert_eq!(reads(&r), 0);
}

#[test]
fn too_many_pages_is_413_pdf_pages() {
    let pages = (1..=3).map(scanned).collect();
    let r = rig_with(&[("FSA_OCR_MAX_PDF_PAGES", "2")], FakeEngine::new(), pages);
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (413, "payload_too_large"));
    assert_eq!(
        e.message,
        "Reading 3 pages at once exceeds the maximum of 2; use page_from and page_to."
    );
    assert_eq!(e.details["limit"], "pdf_pages");
    assert_eq!(e.details["max"], 2);
    assert_eq!(reads(&r), 0);
    // Dua halaman dari tiga boleh.
    let doc = read_pdf(&r, &params(&r, "auto", Some(2), None)).unwrap();
    assert_eq!(doc.pages.len(), 2);
}

#[test]
fn mode_ocr_over_ocr_page_budget_is_refused_before_work() {
    let pages = (1..=3).map(scanned).collect();
    let r = rig_with(&[("FSA_OCR_MAX_OCR_PAGES", "2")], FakeEngine::new(), pages);
    let e = read_pdf(&r, &params(&r, "ocr", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (413, "payload_too_large"));
    assert_eq!(
        e.message,
        "More than 2 pages of this document would need the OCR engine; read fewer pages at a \
         time with page_from and page_to."
    );
    assert_eq!(e.details["limit"], "ocr_pages");
    assert_eq!(e.details["max"], 2);
    assert_eq!(reads(&r), 0);
    assert!(r.pdf.renders().is_empty());
    // mode=auto hanya tahu di halaman ketiga, dan tetap tidak menjawab sebagian.
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!(e.details["limit"], "ocr_pages");
    assert_eq!(reads(&r), 2);
}

#[test]
fn a_page_too_large_for_full_resolution_is_rendered_lower_with_a_warning() {
    // 20 juta piksel pada 300 dpi butuh halaman 1490 x 1490 pt; 2000 x 2000 pt melampauinya.
    let mut page = scanned(1);
    page.info.width_pt = 2000.0;
    page.info.height_pt = 2000.0;
    let r = rig_with(
        &[("FSA_OCR_MIN_RENDER_DPI", "150")],
        FakeEngine::new(),
        vec![page],
    );
    let doc = read_pdf(&r, &params(&r, "auto", None, None)).unwrap();
    let (_, dpi, _) = r.pdf.renders()[0];
    assert!((150..300).contains(&dpi), "{dpi}");
    let side = (2000.0 * f64::from(dpi) / 72.0).ceil() as u64;
    assert!(side * side <= 20_000_000);
    let bigger = (2000.0 * f64::from(dpi + 1) / 72.0).ceil() as u64;
    assert!(
        bigger * bigger > 20_000_000,
        "dpi {dpi} bukan yang tertinggi"
    );
    assert_eq!(
        doc.pages[0].warnings,
        [format!(
            "Page 1 was rendered at {dpi} dpi instead of 300: at the full resolution it would exceed 20000000 pixels."
        )]
    );
    assert_eq!(doc.rendered_pixels, (side * side) as i64);
}

#[test]
fn a_page_too_large_even_at_the_floor_is_413_rendered_pixels() {
    let mut page = scanned(1);
    page.info.width_pt = 2000.0;
    page.info.height_pt = 2000.0;
    let r = rig(vec![page]);
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (413, "payload_too_large"));
    assert_eq!(
        e.message,
        "Page 1 would render at 69455556 pixels at 300 dpi, and at 300 dpi, the lowest it is read at, still more than 20000000."
    );
    assert_eq!(e.details["limit"], "rendered_pixels");
    assert_eq!(
        (e.details["page"].clone(), e.details["max"].clone()),
        (json!(1), json!(20_000_000))
    );
    // Ukuran yang tak masuk akal tidak membuat hitungannya meluap.
    let mut page = scanned(1);
    page.info.width_pt = 1e300;
    page.info.height_pt = 1e300;
    let r = rig(vec![page]);
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!(e.details["limit"], "rendered_pixels");
    assert!(r.pdf.renders().is_empty());
}

#[test]
fn the_request_has_a_cumulative_pixel_budget() {
    let pages = (1..=3).map(scanned).collect();
    let r = rig_with(
        &[("FSA_OCR_MAX_CUMULATIVE_RENDERED_PIXELS", "20000000")],
        FakeEngine::new(),
        pages,
    );
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (413, "payload_too_large"));
    assert_eq!(
        e.message,
        "The pages of this request would render more pixels than one request may."
    );
    assert_eq!(e.details["limit"], "cumulative_rendered_pixels");
    assert_eq!(e.details["max"], 20_000_000);
    assert_eq!(r.pdf.renders().len(), 2);
}

#[test]
fn one_failing_page_fails_the_request() {
    let engine = FakeEngine::new().reading(|g, _| {
        if g.w == 102 {
            Err(crate::ocr::errors::engine_failed(
                "The OCR engine could not read this document.",
            ))
        } else {
            Ok(vec![word("Baik", Some(0.9), 1, 1, 1)])
        }
    });
    let r = rig_with(&[], engine, (1..=3).map(scanned).collect());
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (500, "ocr_engine_failed"));
    // Halaman ketiga tidak dicoba: tidak ada jawaban sebagian.
    assert_eq!(reads(&r), 2);

    // Halaman yang tidak bisa diurai juga menggagalkan seluruhnya.
    let mut broken = scanned(2);
    broken.broken = true;
    let r = rig(vec![scanned(1), broken, scanned(3)]);
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (422, "document_decode_failed"));
}

#[test]
fn an_unopenable_pdf_is_its_own_refusal() {
    let r = rig(vec![scanned(1)]);
    *r.pdf.open_error.lock().unwrap() = Some(crate::ocr::errors::password_protected());
    let e = read_pdf(&r, &params(&r, "auto", None, None)).unwrap_err();
    assert_eq!((e.status, e.code), (422, "pdf_password_protected"));
}

// --- Tenggat dan klien yang pergi ------------------------------------------------------------

#[test]
fn deadline_returns_504_processing_timeout_with_deadline_seconds() {
    let r = rig_with(&[], waits_for_cancel(Duration::from_secs(10)), vec![]);
    let path = r.dir.file("page.png", &png(120, 40));
    let started = Instant::now();
    let e = r
        .ocr
        .read(
            &path,
            Kind::Png,
            &params(&r, "auto", None, None),
            &Cancel::new(Duration::from_millis(50)),
        )
        .unwrap_err();
    // Bendera dipasang tenggat (bukan klien), sehingga "dibunuh" menjadi 504.
    assert_eq!((e.status, e.code), (504, "processing_timeout"));
    assert_eq!(
        e.message,
        "The document took longer to read than this service allows."
    );
    assert_eq!(e.details["deadline_seconds"], 0.05);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );

    // Tenggat yang lewat di antara halaman ditangkap di titik periksa berikutnya.
    let engine = FakeEngine::new().reading(|_, _| {
        std::thread::sleep(Duration::from_millis(80));
        Ok(vec![word("Lambat", Some(0.9), 1, 1, 1)])
    });
    let r = rig_with(&[], engine, (1..=3).map(scanned).collect());
    let path = r.dir.file("doc.pdf", b"%PDF-1.7\n");
    let e = r
        .ocr
        .read(
            &path,
            Kind::Pdf,
            &params(&r, "auto", None, None),
            &Cancel::new(Duration::from_millis(40)),
        )
        .unwrap_err();
    assert_eq!((e.status, e.code), (504, "processing_timeout"));
    assert_eq!(e.details["deadline_seconds"], 0.04);
    assert_eq!(reads(&r), 1);
}

#[test]
fn a_client_that_left_is_499_not_a_timeout() {
    let r = rig_with(&[], waits_for_cancel(Duration::from_secs(10)), vec![]);
    let path = r.dir.file("page.png", &png(120, 40));
    let cancel = Arc::new(Cancel::new(Duration::from_secs(60)));
    let leaving = cancel.clone();
    let gone = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        leaving.client_left();
    });
    let started = Instant::now();
    let e = r
        .ocr
        .read(&path, Kind::Png, &params(&r, "auto", None, None), &cancel)
        .unwrap_err();
    gone.join().unwrap();
    assert_eq!((e.status, e.code), (499, "client_disconnected"));
    assert!(started.elapsed() < Duration::from_secs(3));
    // Yang datang kemudian tidak mengubah alasannya.
    std::thread::sleep(Duration::from_millis(5));
    assert!(!cancel.expired());
}

#[test]
fn a_finished_reading_does_not_wait_for_its_deadline() {
    let r = rig(vec![]);
    let started = Instant::now();
    let path = r.dir.file("page.png", &png(120, 40));
    let doc = r
        .ocr
        .read(
            &path,
            Kind::Png,
            &params(&r, "auto", None, None),
            &Cancel::new(Duration::from_secs(30)),
        )
        .unwrap();
    assert_eq!(doc.pages.len(), 1);
    assert!(started.elapsed() < Duration::from_secs(2));
}

// --- Kesiapan ---------------------------------------------------------------------------------

#[test]
fn ready_needs_the_pdf_reader_and_then_the_engine() {
    let r = rig(vec![]);
    assert_eq!(
        r.ocr.ready(),
        Readiness {
            ready: true,
            reason: None
        }
    );
    *r.pdf.problem.lock().unwrap() = Some(crate::ocr::pdf::REASON_LIB_MISSING);
    assert_eq!(
        r.ocr.ready(),
        Readiness {
            ready: false,
            reason: Some("pdf_library_not_installed".into())
        }
    );
    // Mesin tidak ditanya bila PDF sudah tidak bisa dibaca.
    assert_eq!(FakeEngine::count(&r.engine.asked_ready), 1);
    *r.pdf.problem.lock().unwrap() = None;
    *r.engine.readiness.lock().unwrap() = Readiness {
        ready: false,
        reason: Some("engine_not_installed".into()),
    };
    assert_eq!(
        r.ocr.ready().reason.as_deref(),
        Some("engine_not_installed")
    );
    assert_eq!(r.ocr.name(), "tesseract");
    assert_eq!(r.ocr.version(), crate::ocr::testutil::FAKE_VERSION);
    assert_eq!(r.pdf.asked_problem.load(Ordering::SeqCst), 3);
}

#[test]
fn render_pixels_is_exact_and_saturates_instead_of_overflowing() {
    let letter = crate::ocr::pdf::PageInfo {
        width_pt: 612.0,
        height_pt: 792.0,
        image_coverage: 0.0,
    };
    // Aritmetika float64 yang sama dengan Go: 792 * (300 / 72.0) sedikit di atas 3300.
    assert_eq!(render_pixels(&letter, 300), 2550 * 3301);
    assert_eq!(render_pixels(&letter, 72), 612 * 792);
    let absurd = crate::ocr::pdf::PageInfo {
        width_pt: 1e300,
        height_pt: 1e300,
        image_coverage: 0.0,
    };
    assert_eq!(render_pixels(&absurd, 300), u128::MAX);
}
