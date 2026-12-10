//! Tesseract sungguhan di balik `ocr::tesseract`. Tanpa Tesseract (atau data bahasa `eng`) tiap uji
//! melapor DILEWATI dan lulus. Berkas `tests/fixtures/ocr/hello.png` dibangkitkan oleh
//! `examples/make_ocr_hello.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use esas_supports_rust::config::{OcrSettings, Settings};
use esas_supports_rust::ocr::imaging::{GrayImage, decode_png, rotate_clockwise};
use esas_supports_rust::ocr::tesseract::{REASON_LANG_MISSING, Tesseract};

fn find_tesseract() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    dirs.into_iter()
        .map(|d| d.join("tesseract"))
        .find(|p| p.is_file())
}

struct Rig {
    engine: Tesseract,
    tmp: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Tiap panggilan sudah menghapus direktori kerjanya sendiri.
        let left = std::fs::read_dir(&self.tmp)
            .map(|d| d.filter_map(Result::ok).count())
            .unwrap_or(0);
        let _ = std::fs::remove_dir_all(&self.tmp);
        if !std::thread::panicking() {
            assert_eq!(left, 0, "direktori kerja bocor");
        }
    }
}

fn rig(test: &str, langs: &str, need_eng: bool) -> Option<Rig> {
    let Some(binary) = find_tesseract() else {
        eprintln!("DILEWATI {test}: tesseract tidak ada");
        return None;
    };
    let tmp = std::env::temp_dir().join(format!("esas-ocr-it-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let map: HashMap<&str, String> = HashMap::from([
        ("FSA_OCR_ENABLED", "true".to_string()),
        ("FSA_OCR_DEFAULT_LANGUAGES", langs.to_string()),
        ("FSA_OCR_ALLOWED_LANGUAGES", "eng,ind".to_string()),
        ("FSA_OCR_TESSERACT_BINARY", binary.to_string_lossy().into()),
        ("FSA_OCR_TEMP_DIR", tmp.to_string_lossy().into()),
    ]);
    let cfg: OcrSettings = Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
        .unwrap()
        .ocr;
    let engine = Tesseract::new(cfg);
    if need_eng
        && !engine
            .installed_languages()
            .is_ok_and(|l| l.contains("eng"))
    {
        eprintln!("DILEWATI {test}: data bahasa eng tidak terpasang");
        let _ = std::fs::remove_dir_all(&tmp);
        return None;
    }
    Some(Rig { engine, tmp })
}

fn hello() -> GrayImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/hello.png");
    decode_png(&std::fs::read(path).unwrap(), 40_000_000).unwrap()
}

#[test]
fn reads_known_png_text() {
    let Some(r) = rig("reads", "eng", true) else {
        return;
    };
    assert_ne!(r.engine.version(), "unknown");
    let gray = hello();
    let words = r
        .engine
        .recognize(&gray, &["eng".into()], 6, &AtomicBool::new(false))
        .unwrap();
    let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    assert!(text.join(" ").contains("HELLO"), "{text:?}");
    for w in &words {
        assert!(w.left >= 0 && w.top >= 0);
        assert!(w.left + w.w <= gray.w as i32 && w.top + w.h <= gray.h as i32);
        assert!(w.w > 0 && w.h > 0);
        assert!(w.confidence.is_some_and(|c| (0.0..=1.0).contains(&c)));
    }
}

#[test]
fn blank_page_has_no_words() {
    let Some(r) = rig("blank", "eng", true) else {
        return;
    };
    let mut blank = GrayImage::new(64, 32);
    blank.pix.fill(255);
    let words = r
        .engine
        .recognize(&blank, &["eng".into()], 6, &AtomicBool::new(false))
        .unwrap();
    assert!(words.is_empty(), "{words:?}");
}

#[test]
fn ready_proves_the_default_languages_load() {
    let Some(r) = rig("ready", "eng", true) else {
        return;
    };
    let ready = r.engine.ready();
    if ready.reason.as_deref() == Some("orientation_data_missing") {
        eprintln!("osd tidak terpasang: siap tetapi terdegradasi");
        assert!(ready.ready);
        return;
    }
    assert!(ready.ready && ready.reason.is_none(), "{ready:?}");
    // Panggilan kedua memakai bukti yang tersimpan.
    assert_eq!(r.engine.ready(), ready);
}

#[test]
fn missing_language_is_reported_as_language_data_missing() {
    let Some(r) = rig("missing", "ind", false) else {
        return;
    };
    if r.engine
        .installed_languages()
        .is_ok_and(|l| l.contains("ind"))
    {
        eprintln!("DILEWATI missing_language: ind terpasang di host ini");
        return;
    }
    let ready = r.engine.ready();
    assert!(!ready.ready);
    assert_eq!(ready.reason.as_deref(), Some(REASON_LANG_MISSING));

    let e = r
        .engine
        .recognize(&hello(), &["ind".into()], 6, &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!((e.status, e.code), (503, "ocr_language_data_missing"));
    assert_eq!(e.details["reason"], REASON_LANG_MISSING);
    // Pesan galat tidak membawa jalur atau stderr mentah.
    let shown = format!("{} {:?}", e.message, e.details);
    for leak in ["traineddata", "tessdata", "/"] {
        assert!(!shown.contains(leak), "{leak}: {shown}");
    }
}

#[test]
fn rotation_detection_answers_without_error() {
    let Some(r) = rig("rotation", "eng", true) else {
        return;
    };
    if !r
        .engine
        .installed_languages()
        .is_ok_and(|l| l.contains("osd"))
    {
        eprintln!("DILEWATI rotation: osd tidak terpasang");
        return;
    }
    let cancel = AtomicBool::new(false);
    let upright = r.engine.detect_rotation(&hello(), &cancel).unwrap();
    assert_eq!(upright, 0);
    let turned = rotate_clockwise(&hello(), 90);
    let degrees = r.engine.detect_rotation(&turned, &cancel).unwrap();
    assert!([0, 90, 180, 270].contains(&degrees), "{degrees}");
}

#[test]
fn cancelled_reading_is_client_disconnected() {
    let Some(r) = rig("cancel", "eng", true) else {
        return;
    };
    let e = r
        .engine
        .recognize(&hello(), &["eng".into()], 6, &AtomicBool::new(true))
        .unwrap_err();
    assert_eq!((e.status, e.code), (499, "client_disconnected"));
}
