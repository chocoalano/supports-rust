//! Pustaka PDFium yang ada tetapi tidak bisa dimuat. Berdiri sendiri (proses uji sendiri) karena
//! pustaka PDFium yang berhasil dimuat tetap dipakai seumur proses, sehingga uji di dalam crate
//! yang memuat PDFium asli bisa menutupi kasus ini.

use std::collections::HashMap;
use std::path::Path;

use esas_supports_rust::config::Settings;
use esas_supports_rust::ocr::pdf;

fn settings(library: &Path) -> esas_supports_rust::config::OcrSettings {
    let map: HashMap<String, String> = [
        ("FSA_OCR_ENABLED", "true".to_string()),
        (
            "FSA_OCR_PDFIUM_LIBRARY",
            library.to_string_lossy().into_owned(),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
        .unwrap()
        .ocr
}

#[test]
fn a_file_that_is_not_pdfium_is_engine_unavailable_without_its_path() {
    let dir = std::env::temp_dir().join(format!("esas-pdf-bogus-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bogus = dir.join("libpdfium.dylib");
    std::fs::write(&bogus, b"bukan pustaka").unwrap();
    let digital = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/digital.pdf");

    let Err(e) = pdf::open(&digital, &settings(&bogus)) else {
        panic!("berkas palsu dimuat sebagai PDFium");
    };
    assert_eq!((e.status, e.code), (503, "ocr_engine_unavailable"));
    assert_eq!(e.details["reason"], "pdf_library_not_installed");
    assert!(
        !e.message.contains(bogus.to_str().unwrap()),
        "{}",
        e.message
    );
    assert!(!e.body().to_string().contains("esas-pdf-bogus"));
    let e = pdf::check_library(&bogus).unwrap_err();
    assert_eq!(e.details["reason"], "pdf_library_not_installed");
    let _ = std::fs::remove_dir_all(dir);
}
