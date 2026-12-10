//! OCR: tata letak halaman (kata menjadi baris menjadi halaman), pencitraan PNG ke abu-abu 8-bit,
//! perataan kemiringan (deskew), Tesseract lewat proses anak, PDF lewat PDFium, dan layanan baca
//! yang menyatukannya. Port `GO/internal/ocr`, sepenuhnya Rust (tanpa OpenCV).

pub mod errors;
pub mod imaging;
pub mod layout;
pub mod pdf;
pub mod process;
pub mod service;
pub mod skew;
pub mod tesseract;
/// Tesseract dan PDFium tiruan; skrip tiruannya berkas eksekusi Unix.
#[cfg(all(test, unix))]
pub mod testutil;

/// Fixture pencitraan Go (`GO/internal/ocr/testdata/imaging`) yang disalin ke repo.
#[cfg(test)]
pub(crate) fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/ocr/imaging")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
