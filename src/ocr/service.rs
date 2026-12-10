//! Layanan baca OCR: satu permintaan masuk, satu larik halaman keluar. Port
//! `GO/internal/ocr/service.go` (`Parameters`, `Accepts`, `Identify`, `Read`, `readPDFPage`,
//! `renderAndRead`, `readPicturesOnTextPage`, `readPicture`, `readUpright`, `renderPixels`,
//! `renderDPI`). Bagian `Session`/`Reread`/`Glyphs` milik `extract-fields` (tahap 3) tidak diport.
//!
//! Cara halaman PDF dibaca pada `mode=auto`:
//!
//! - lapisan teksnya punya paling sedikit `FSA_OCR_NATIVE_MIN_CHARS` karakter tampak: teks itulah
//!   jawabannya (`native`); nomor halaman pada pindaian juga lapisan teks, dan halamannya tetap
//!   gambar;
//! - ...dan gambar menutup bagian halaman yang berarti: kata-kata lapisan teks dicat putih pada
//!   render dan sisanya dibaca mesin (`hybrid`), hanya kata yang terbaca yakin yang dipakai;
//! - selain itu halaman dibaca sebagai gambar (`ocr`).
//!
//! `mode=native` tidak pernah membaca gambar dan `mode=ocr` tidak pernah memercayai lapisan teks.
//!
//! Semua-atau-tidak-sama-sekali: halaman yang gagal atau tenggat yang habis adalah galat, tidak
//! pernah daftar halaman yang lebih pendek. Semua metode di sini memblokir (proses anak Tesseract,
//! PDFium, deskew): pemanggil async menjalankannya di `spawn_blocking`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::OcrSettings;
use crate::error::ApiError;
use crate::face::errors::client_disconnected;
use crate::ocr::errors::{
    invalid_request, language_data_missing, processing_timeout, too_large, unsupported_media,
};
use crate::ocr::imaging::{GrayImage, Kind, decode_png, prepare, rotate_clockwise, sniff};
use crate::ocr::layout::{
    BoxOut, Document, LineOut, PageOut, Word, alnum_count, lines_from_raw, new_page,
    reading_quality, renumber,
};
use crate::ocr::pdf::{self, PageInfo, PdfSource};
use crate::ocr::skew::{deskew, map_back};
use crate::ocr::tesseract::{Readiness, Tesseract};

/// Gambar yang menutup sebanyak ini dari halaman diperiksa isinya.
const HYBRID_IMAGE_COVERAGE: f64 = 0.15;
/// Kata dari gambar di halaman berteks harus seyakin ini.
const HYBRID_MIN_CONFIDENCE: f64 = 0.60;
const MAX_LANGUAGES: usize = 4;
/// Halaman yang diputar dan terbaca sebaik ini tidak ditebak ulang.
const TURN_TRUSTED: f64 = 0.80;
/// Bila tidak, halaman apa adanya harus terbaca sebanyak ini lebih baik untuk menang.
const TURN_MARGIN: f64 = 0.03;
/// Mode segmentasi Tesseract untuk halaman utuh.
const PAGE_SEGMENTATION: u8 = 3;
/// Bagian awal unggahan yang dibaca `identify`.
pub const HEAD_BYTES: usize = 1024;

/// Content-Type yang diklaim dan tidak langsung ditolak. Bukan batas (tanda tangan dan dekoder
/// yang menjadi batas), tetapi pemanggil yang mengaku `image/jpeg` diberi tahu seketika.
const ACCEPTED_TYPES: [&str; 4] = [
    "image/png",
    "application/pdf",
    "application/x-pdf",
    "application/octet-stream",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Page,
    Line,
    Word,
}

impl Detail {
    pub fn as_str(self) -> &'static str {
        match self {
            Detail::Page => "page",
            Detail::Line => "line",
            Detail::Word => "word",
        }
    }

    fn parse(s: &str) -> Option<Detail> {
        [Detail::Page, Detail::Line, Detail::Word]
            .into_iter()
            .find(|d| d.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Native,
    Ocr,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Native => "native",
            Mode::Ocr => "ocr",
        }
    }

    fn parse(s: &str) -> Option<Mode> {
        [Mode::Auto, Mode::Native, Mode::Ocr]
            .into_iter()
            .find(|m| m.as_str() == s)
    }
}

/// Parameter sebuah permintaan, sudah diperiksa. `page_from`/`page_to` `None` bila tidak dikirim;
/// bilangan di atas `i128` (tidak ada dokumen sepanjang itu) dijenuhkan oleh pembaca formulir.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    pub languages: Vec<String>,
    pub detail: Detail,
    pub mode: Mode,
    pub page_from: Option<i128>,
    pub page_to: Option<i128>,
}

// ---------------------------------------------------------------------------------------------
// Pembatalan

const RUNNING: u8 = 0;
const LEFT: u8 = 1;
const EXPIRED: u8 = 2;

/// Tenggat dan kepergian klien untuk satu pembacaan (pengganti `context` Go).
///
/// Satu bendera (`flag`) menghentikan semuanya: dibaca di setiap titik periksa dan diteruskan ke
/// Tesseract, yang membunuh proses anaknya begitu bendera terpasang. Bendera tidak tahu siapa yang
/// memasangnya, jadi alasannya dicatat terpisah: yang pertama menang. Penolakan yang lahir dari
/// bendera (`client_disconnected` dari proses yang dibunuh) dipetakan lewat [`Cancel::settle`]
/// menjadi `processing_timeout` 504 bila tenggatlah yang memasangnya.
pub struct Cancel {
    stop: AtomicBool,
    why: AtomicU8,
    deadline: Duration,
    ends: Option<Instant>,
}

/// Memberi tahu penjaga tenggat bahwa pekerjaan selesai, juga saat pekerjaan panik.
struct Finished<'a> {
    done: &'a Mutex<bool>,
    wake: &'a Condvar,
}

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.wake.notify_all();
    }
}

impl Cancel {
    /// Tenggat dihitung dari sekarang.
    pub fn new(deadline: Duration) -> Cancel {
        Cancel {
            stop: AtomicBool::new(false),
            why: AtomicU8::new(RUNNING),
            deadline,
            ends: Instant::now().checked_add(deadline),
        }
    }

    /// Bendera yang diteruskan ke Tesseract.
    pub fn flag(&self) -> &AtomicBool {
        &self.stop
    }

    /// Saat tenggat habis; `None` bila terlalu jauh untuk dihitung.
    pub fn ends(&self) -> Option<Instant> {
        self.ends
    }

    pub fn deadline(&self) -> Duration {
        self.deadline
    }

    fn stop_for(&self, why: u8) {
        let _ = self
            .why
            .compare_exchange(RUNNING, why, Ordering::SeqCst, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Klien pergi sebelum jawaban siap.
    pub fn client_left(&self) {
        self.stop_for(LEFT);
    }

    /// Tenggat habis.
    pub fn expire(&self) {
        self.stop_for(EXPIRED);
    }

    /// Apakah tenggat (bukan klien) yang menghentikan pekerjaan.
    pub fn expired(&self) -> bool {
        self.why.load(Ordering::SeqCst) == EXPIRED
    }

    /// Penolakan untuk pekerjaan yang dihentikan.
    pub fn refusal(&self) -> ApiError {
        if self.expired() {
            processing_timeout(self.deadline)
        } else {
            client_disconnected()
        }
    }

    /// Titik periksa: galat bila klien sudah pergi atau waktunya habis (`checkpoint` Go).
    pub fn checkpoint(&self) -> Result<(), ApiError> {
        if self.ends.is_some_and(|ends| Instant::now() >= ends) {
            self.expire();
        }
        if self.stop.load(Ordering::SeqCst) {
            return Err(self.refusal());
        }
        Ok(())
    }

    /// `client_disconnected` dari pekerjaan yang dihentikan tenggat adalah `processing_timeout`.
    pub fn settle(&self, e: ApiError) -> ApiError {
        if e.code == "client_disconnected" && self.expired() {
            self.refusal()
        } else {
            e
        }
    }

    /// Menjalankan `work` sementara sebuah utas penjaga memasang bendera begitu tenggat habis,
    /// sehingga proses Tesseract yang sedang berjalan pun dibunuh tepat waktu.
    pub fn enforce<T>(&self, work: impl FnOnce() -> T) -> T {
        let Some(ends) = self.ends else {
            return work();
        };
        let done = Mutex::new(false);
        let wake = Condvar::new();
        std::thread::scope(|s| {
            let watchdog = std::thread::Builder::new()
                .name("ocr-deadline".into())
                .spawn_scoped(s, || {
                    let mut finished = done.lock().unwrap_or_else(PoisonError::into_inner);
                    while !*finished {
                        let now = Instant::now();
                        if now >= ends {
                            self.expire();
                            return;
                        }
                        finished = wake
                            .wait_timeout(finished, ends - now)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0;
                    }
                });
            if watchdog.is_err() {
                // Tanpa penjaga tenggat tetap berlaku di setiap titik periksa.
                tracing::warn!("utas penjaga tenggat OCR tidak bisa dibuat");
            }
            let _finished = Finished {
                done: &done,
                wake: &wake,
            };
            work()
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Mesin dan pembaca PDF

/// Yang dibutuhkan layanan dari mesin OCR (`Tesseract`); uji memakai tiruan.
pub trait Recognizer: Send + Sync {
    fn name(&self) -> &'static str;
    /// Versi mesin, atau "unknown".
    fn version(&self) -> String;
    fn ready(&self) -> Readiness;
    fn installed_languages(&self) -> Result<HashSet<String>, ApiError>;
    fn recognize(
        &self,
        gray: &GrayImage,
        langs: &[String],
        psm: u8,
        cancel: &AtomicBool,
    ) -> Result<Vec<Word>, ApiError>;
    fn detect_rotation(&self, gray: &GrayImage, cancel: &AtomicBool) -> Result<i32, ApiError>;
}

impl Recognizer for Tesseract {
    fn name(&self) -> &'static str {
        Tesseract::name(self)
    }

    fn version(&self) -> String {
        Tesseract::version(self)
    }

    fn ready(&self) -> Readiness {
        Tesseract::ready(self)
    }

    fn installed_languages(&self) -> Result<HashSet<String>, ApiError> {
        Tesseract::installed_languages(self)
    }

    fn recognize(
        &self,
        gray: &GrayImage,
        langs: &[String],
        psm: u8,
        cancel: &AtomicBool,
    ) -> Result<Vec<Word>, ApiError> {
        Tesseract::recognize(self, gray, langs, psm, cancel)
    }

    fn detect_rotation(&self, gray: &GrayImage, cancel: &AtomicBool) -> Result<i32, ApiError> {
        Tesseract::detect_rotation(self, gray, cancel)
    }
}

/// Yang dibutuhkan layanan untuk membuka PDF (PDFium); uji memakai tiruan.
pub trait PdfReader: Send + Sync {
    fn open(&self, path: &Path) -> Result<Box<dyn PdfSource>, ApiError>;
    /// Kode alasan stabil bila PDF tidak bisa dibaca di server ini, tanpa jalur atau pesan pustaka.
    fn problem(&self) -> Option<&'static str>;
}

/// PDFium dari `FSA_OCR_PDFIUM_LIBRARY`.
pub struct Pdfium {
    cfg: OcrSettings,
}

impl PdfReader for Pdfium {
    fn open(&self, path: &Path) -> Result<Box<dyn PdfSource>, ApiError> {
        pdf::open(path, &self.cfg)
    }

    fn problem(&self) -> Option<&'static str> {
        pdf::check_library(&self.cfg.pdfium_library)
            .err()
            .map(|_| pdf::REASON_LIB_MISSING)
    }
}

// ---------------------------------------------------------------------------------------------
// Layanan

/// Apa yang masih boleh dirender dan dikirim ke mesin oleh satu permintaan.
struct Spent {
    pixels: u64,
    used: u64,
    ocr_pages: usize,
    ocr_used: usize,
}

impl Spent {
    fn allows(&self, pixels: u128) -> bool {
        pixels <= u128::from(self.pixels.saturating_sub(self.used))
    }

    fn spend(&mut self, pixels: u128) {
        self.used = self
            .used
            .saturating_add(u64::try_from(pixels).unwrap_or(u64::MAX));
        self.ocr_used += 1;
    }
}

pub struct Ocr {
    cfg: OcrSettings,
    engine: Arc<dyn Recognizer>,
    pdf: Arc<dyn PdfReader>,
}

/// Bilangan bulat besar sebagai JSON: angka bila muat, selain itu pendekatan float.
fn int_value(n: i128) -> Value {
    if let Ok(v) = i64::try_from(n) {
        Value::from(v)
    } else if let Ok(v) = u64::try_from(n) {
        Value::from(v)
    } else {
        Value::from(n as f64)
    }
}

fn to_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn side(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// `str.isspace`: spasi Unicode dan empat pemisah informasi.
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Piksel halaman pada `dpi`, dihitung dengan bilangan bulat lebar: halaman bisa mengaku
/// berukuran apa pun. Tepat selama tiap sisi muat di `u64`; di atas itu jenuh.
fn render_pixels(info: &PageInfo, dpi: u32) -> u128 {
    let scale = f64::from(dpi) / 72.0;
    // `as` menjenuhkan (dan NaN menjadi 0); sisi negatif tidak mungkin dari PDFium.
    let side = |points: f64| (points * scale).ceil() as u128;
    side(info.width_pt).saturating_mul(side(info.height_pt))
}

impl Ocr {
    /// Produksi: Tesseract dan PDFium sesuai `cfg`.
    pub fn new(cfg: OcrSettings) -> Ocr {
        let engine = Arc::new(Tesseract::new(cfg.clone()));
        let pdf = Arc::new(Pdfium { cfg: cfg.clone() });
        Ocr::with(cfg, engine, pdf)
    }

    pub fn with(cfg: OcrSettings, engine: Arc<dyn Recognizer>, pdf: Arc<dyn PdfReader>) -> Ocr {
        Ocr { cfg, engine, pdf }
    }

    pub fn settings(&self) -> &OcrSettings {
        &self.cfg
    }

    pub fn name(&self) -> &'static str {
        self.engine.name()
    }

    pub fn version(&self) -> String {
        self.engine.version()
    }

    /// Apakah dokumen bisa dibaca sekarang. Gambar didekode kode Rust sendiri (tanpa pustaka citra
    /// yang bisa hilang), jadi yang diperiksa adalah pembaca PDF lalu mesin (`Ready` Go).
    pub fn ready(&self) -> Readiness {
        if let Some(reason) = self.pdf.problem() {
            return Readiness {
                ready: false,
                reason: Some(reason.to_string()),
            };
        }
        self.engine.ready()
    }

    /// Memeriksa semua yang bisa diperiksa tanpa dokumen. `languages` adalah field formulir apa
    /// adanya ("" bila tidak dikirim); `detail` dan `mode` sudah lolos pemeriksaan formulir.
    pub fn parameters(
        &self,
        languages: &str,
        detail: &str,
        mode: &str,
        from: Option<i128>,
        to: Option<i128>,
    ) -> Result<Params, ApiError> {
        if let (Some(f), Some(t)) = (from, to)
            && f > t
        {
            return Err(
                invalid_request("page_from must not be greater than page_to.")
                    .with("field", "page_from")
                    .with("page_from", int_value(f))
                    .with("page_to", int_value(t)),
            );
        }
        if from.is_some_and(|p| p < 1) || to.is_some_and(|p| p < 1) {
            // Formulir sudah menolaknya; ini untuk pemanggil lain.
            return Err(invalid_request("Pages are counted from 1.").with("field", "page_from"));
        }
        let mut requested: Vec<String> = languages
            .replace('+', ",")
            .split(',')
            .map(|item| item.trim_matches(py_space).to_lowercase())
            .filter(|c| !c.is_empty())
            .collect();
        if requested.is_empty() {
            requested = self.cfg.default_langs.clone();
        }
        let mut codes: Vec<String> = Vec::new();
        for c in requested {
            if !codes.contains(&c) {
                codes.push(c);
            }
        }
        if codes.is_empty() || codes.len() > MAX_LANGUAGES {
            return Err(invalid_request(format!(
                "languages must name between 1 and {MAX_LANGUAGES} languages."
            ))
            .with("field", "languages"));
        }
        let outside: Vec<String> = codes
            .iter()
            .filter(|c| !self.cfg.allowed_langs.contains(c))
            .map(|c| c.chars().take(16).collect())
            .collect();
        if !outside.is_empty() {
            return Err(ApiError::new(
                422,
                "language_not_supported",
                "That language is not supported by this service.",
            )
            .with("languages", outside)
            .with("allowed", self.cfg.allowed_langs.clone()));
        }
        let detail = Detail::parse(detail).ok_or_else(|| {
            invalid_request("detail must be page, line or word.").with("field", "detail")
        })?;
        let mode = Mode::parse(mode).ok_or_else(|| {
            invalid_request("mode must be auto, native or ocr.").with("field", "mode")
        })?;
        Ok(Params {
            languages: codes,
            detail,
            mode,
            page_from: from,
            page_to: to,
        })
    }

    /// Menolak, sebelum unggahan dilihat, jenis yang diklaim atau bahasa yang datanya tidak
    /// terpasang. Bisa menjalankan `tesseract --list-langs` (disimpan 30 detik): memblokir.
    pub fn accepts(&self, content_type: &str, params: &Params) -> Result<(), ApiError> {
        let declared = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if !declared.is_empty() && !ACCEPTED_TYPES.contains(&declared.as_str()) {
            return Err(unsupported_media());
        }
        let installed = self.engine.installed_languages()?;
        let missing: Vec<String> = params
            .languages
            .iter()
            .filter(|c| !installed.contains(*c))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(language_data_missing().with("languages", missing));
        }
        Ok(())
    }

    /// Jenis dokumen dari byte pertamanya, dan penolakan parameter yang tidak berlaku untuknya.
    pub fn identify(&self, head: &[u8], params: &Params) -> Result<Kind, ApiError> {
        let kind = sniff(head)?;
        if kind == Kind::Png {
            if params.mode == Mode::Native {
                return Err(invalid_request(
                    "mode=native applies to PDF only; a PNG has no text layer.",
                )
                .with("field", "mode"));
            }
            if params.page_from.is_some_and(|p| p != 1) || params.page_to.is_some_and(|p| p != 1) {
                return Err(invalid_request(
                    "A PNG is one page; page_from and page_to may only be 1.",
                )
                .with("field", "page_from"));
            }
        }
        Ok(kind)
    }

    /// Membaca dokumen di `path` (berjenis seperti kata `identify`). `cancel` membawa tenggat dan
    /// kepergian klien; setiap penolakan adalah `ApiError` dan tidak ada hasil sebagian.
    pub fn read(
        &self,
        path: &Path,
        kind: Kind,
        params: &Params,
        cancel: &Cancel,
    ) -> Result<Document, ApiError> {
        cancel
            .enforce(|| self.read_document(path, kind, params, cancel))
            .map_err(|e| cancel.settle(e))
    }

    fn read_document(
        &self,
        path: &Path,
        kind: Kind,
        params: &Params,
        cancel: &Cancel,
    ) -> Result<Document, ApiError> {
        let mut doc = Document {
            file_type: match kind {
                Kind::Png => "png",
                Kind::Pdf => "pdf",
            }
            .to_string(),
            engine: self.engine.name().to_string(),
            engine_version: self.engine.version(),
            ..Document::default()
        };
        if kind == Kind::Png {
            let data = std::fs::read(path).map_err(|_| ApiError::internal())?;
            let gray = decode_png(&data, to_i64(self.cfg.max_image_pixels))?;
            drop(data);
            cancel.checkpoint()?;
            let page = self.read_picture(1, gray, params, Vec::new(), cancel)?;
            doc.pages = vec![page];
            (doc.total_pages, doc.page_from, doc.page_to) = (1, 1, 1);
            return Ok(doc);
        }

        let pdf = self.pdf.open(path)?;
        let total = pdf.page_count();
        let total_wide = total as i128;
        let first = params.page_from.unwrap_or(1);
        let last = params.page_to.unwrap_or(total_wide);
        if first > total_wide || last > total_wide {
            return Err(invalid_request(format!("The document has {total} pages."))
                .with("field", "page_to")
                .with("total_pages", total));
        }
        // Keduanya dalam 1..=total: `parameters` menolak yang kurang dari 1.
        let (from, to) = (first as usize, last as usize);
        let count = to + 1 - from;
        if count > self.cfg.max_pdf_pages {
            return Err(too_large(
                format!(
                    "Reading {count} pages at once exceeds the maximum of {}; use page_from and page_to.",
                    self.cfg.max_pdf_pages
                ),
                "pdf_pages",
            )
            .with("max", self.cfg.max_pdf_pages));
        }
        let mut spent = Spent {
            pixels: self.cfg.max_cum_pixels,
            used: 0,
            ocr_pages: self.cfg.max_ocr_pages,
            ocr_used: 0,
        };
        if params.mode == Mode::Ocr && count > spent.ocr_pages {
            // Setiap halaman ke mesin, jadi ini diketahui dari jumlahnya: ditolak sebelum satu
            // detik pun dipakai untuk permintaan yang tidak bisa dilayani.
            return Err(self.too_many_for_the_engine());
        }

        (doc.total_pages, doc.page_from, doc.page_to) = (total as u32, from as u32, to as u32);
        for number in from..=to {
            cancel.checkpoint()?;
            let page = self.read_pdf_page(pdf.as_ref(), number, params, &mut spent, cancel)?;
            doc.pages.push(page);
        }
        doc.rendered_pixels = to_i64(spent.used);
        Ok(doc)
    }

    fn too_many_for_the_engine(&self) -> ApiError {
        too_large(
            format!(
                "More than {} pages of this document would need the OCR engine; read fewer pages at a time with page_from and page_to.",
                self.cfg.max_ocr_pages
            ),
            "ocr_pages",
        )
        .with("max", self.cfg.max_ocr_pages)
    }

    fn read_pdf_page(
        &self,
        pdf: &dyn PdfSource,
        number: usize,
        params: &Params,
        spent: &mut Spent,
        cancel: &Cancel,
    ) -> Result<PageOut, ApiError> {
        let index = number - 1;
        let page_no = number as u32;
        let info = pdf.info(index)?;
        if params.mode == Mode::Ocr {
            return self.render_and_read(pdf, number, &info, params, spent, Vec::new(), cancel);
        }
        let native = pdf.native(index)?;
        let mut warnings = Vec::new();
        if !native.lines.is_empty() && !native.boxed {
            warnings.push("Positions are unavailable for this page's text layer.".to_string());
        }

        if params.mode == Mode::Native {
            if native.visible == 0 {
                warnings.push(
                    "The page has no text layer; mode=native does not read pictures. Use mode=auto or mode=ocr."
                        .to_string(),
                );
            }
            return Ok(new_page(page_no, "native", native.lines, warnings, 0));
        }
        if native.visible < self.cfg.native_min_chars {
            if native.visible > 0 {
                warnings.push(format!(
                    "The text layer has only {} visible characters; the page was read as a picture.",
                    native.visible
                ));
            }
            return self.render_and_read(pdf, number, &info, params, spent, warnings, cancel);
        }
        if info.image_coverage >= HYBRID_IMAGE_COVERAGE {
            if !native.boxed {
                // Tidak ada yang bisa dicat putih, jadi mesin akan membaca setiap baris lagi.
                warnings.push(
                    "Pictures on this page were not read: its text layer has no positions, so the text \
                     could not be kept out of the picture and would be read twice."
                        .to_string(),
                );
                return Ok(new_page(page_no, "native", native.lines, warnings, 0));
            }
            match self.read_pictures_on_text_page(
                pdf,
                index,
                &info,
                &native.lines,
                params,
                spent,
                cancel,
            )? {
                None => warnings.push(
                    "Pictures on this page were not read: rendering it would exceed a size limit, or this \
                     request has already used its pages for the OCR engine."
                        .to_string(),
                ),
                Some(extra) if !extra.is_empty() => {
                    let mut lines = native.lines;
                    lines.extend(extra);
                    return Ok(new_page(page_no, "hybrid", renumber(lines), warnings, 0));
                }
                Some(_) => {}
            }
        }
        Ok(new_page(page_no, "native", native.lines, warnings, 0))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_and_read(
        &self,
        pdf: &dyn PdfSource,
        number: usize,
        info: &PageInfo,
        params: &Params,
        spent: &mut Spent,
        mut warnings: Vec<String>,
        cancel: &Cancel,
    ) -> Result<PageOut, ApiError> {
        let limit = self.cfg.max_page_pixels;
        let Some(dpi) = self.render_dpi(info) else {
            return Err(too_large(
                format!(
                    "Page {number} would render at {} pixels at {} dpi, and at {} dpi, the lowest it is read at, still more than {limit}.",
                    render_pixels(info, self.cfg.render_dpi),
                    self.cfg.render_dpi,
                    self.cfg.effective_min_render_dpi(),
                ),
                "rendered_pixels",
            )
            .with("page", number)
            .with("max", limit));
        };
        let pixels = render_pixels(info, dpi);
        if dpi < self.cfg.render_dpi {
            warnings.push(format!(
                "Page {number} was rendered at {dpi} dpi instead of {}: at the full resolution it would exceed {limit} pixels.",
                self.cfg.render_dpi
            ));
        }
        if !spent.allows(pixels) {
            return Err(too_large(
                "The pages of this request would render more pixels than one request may.",
                "cumulative_rendered_pixels",
            )
            .with("max", self.cfg.max_cum_pixels));
        }
        if spent.ocr_used >= spent.ocr_pages {
            return Err(self.too_many_for_the_engine());
        }
        cancel.checkpoint()?;
        spent.spend(pixels);
        let gray = pdf.render(number - 1, dpi, &[], to_i64(limit))?;
        self.read_picture(number as u32, gray, params, warnings, cancel)
    }

    /// Baris yang ditemukan di bagian halaman yang tidak ditutup lapisan teks; `None` bila sebuah
    /// batas tidak mengizinkan melihatnya.
    #[allow(clippy::too_many_arguments)]
    fn read_pictures_on_text_page(
        &self,
        pdf: &dyn PdfSource,
        index: usize,
        info: &PageInfo,
        native: &[LineOut],
        params: &Params,
        spent: &mut Spent,
        cancel: &Cancel,
    ) -> Result<Option<Vec<LineOut>>, ApiError> {
        let Some(dpi) = self.render_dpi(info) else {
            return Ok(None);
        };
        let pixels = render_pixels(info, dpi);
        if !spent.allows(pixels) || spent.ocr_used >= spent.ocr_pages {
            return Ok(None);
        }
        let covered: Vec<BoxOut> = native
            .iter()
            .flat_map(|line| &line.words)
            .filter_map(|w| w.bounding_box.clone())
            .collect();
        cancel.checkpoint()?;
        spent.spend(pixels);
        let rendered = pdf.render(index, dpi, &covered, to_i64(self.cfg.max_page_pixels))?;
        let gray = prepare(rendered);
        let raw =
            self.engine
                .recognize(&gray, &params.languages, PAGE_SEGMENTATION, cancel.flag())?;
        let kept: Vec<Word> = raw
            .into_iter()
            .filter(|w| {
                w.confidence.is_some_and(|c| c >= HYBRID_MIN_CONFIDENCE)
                    && alnum_count(&w.text) >= 2
            })
            .collect();
        Ok(Some(lines_from_raw(&kept, side(gray.w), side(gray.h))))
    }

    fn read_picture(
        &self,
        number: u32,
        gray: GrayImage,
        params: &Params,
        warnings: Vec<String>,
        cancel: &Cancel,
    ) -> Result<PageOut, ApiError> {
        let gray = prepare(gray);
        let degrees = if self.cfg.auto_rotate {
            self.engine.detect_rotation(&gray, cancel.flag())?
        } else {
            0
        };
        let turned_owned;
        let turned = if degrees == 0 {
            &gray
        } else {
            turned_owned = rotate_clockwise(&gray, degrees);
            &turned_owned
        };
        let mut lines = self.read_upright(turned, params, cancel)?;
        let mut rotation = degrees;
        // Tebakan arah paling lemah di halaman yang paling sedikit menunjukkannya, dan putaran yang
        // salah dibaca sebagai omong kosong dengan tekun: putaran yang terbaca kurang baik
        // dibandingkan dengan halaman apa adanya.
        if degrees != 0 && reading_quality(&lines) < TURN_TRUSTED {
            let as_uploaded = self.read_upright(&gray, params, cancel)?;
            if reading_quality(&as_uploaded) >= reading_quality(&lines) + TURN_MARGIN {
                lines = as_uploaded;
                rotation = 0;
            }
        }
        Ok(new_page(number, "ocr", lines, warnings, rotation))
    }

    fn read_upright(
        &self,
        gray: &GrayImage,
        params: &Params,
        cancel: &Cancel,
    ) -> Result<Vec<LineOut>, ApiError> {
        cancel.checkpoint()?;
        let (level, inverse) = deskew(gray)?;
        let raw =
            self.engine
                .recognize(&level, &params.languages, PAGE_SEGMENTATION, cancel.flag())?;
        let (w, h) = (side(gray.w), side(gray.h));
        // Dibaca pada halaman yang diluruskan, dijawab pada halaman apa adanya.
        let raw = match inverse {
            Some(inverse) => map_back(raw, &inverse, w, h),
            None => raw,
        };
        Ok(lines_from_raw(&raw, w, h))
    }

    /// DPI yang diatur, atau yang tertinggi di bawahnya yang masih menjaga halaman di bawah batas
    /// piksel; `None` bila itu di bawah lantai. Halaman yang dibaca terlalu kasar dibaca salah.
    fn render_dpi(&self, info: &PageInfo) -> Option<u32> {
        let wanted = self.cfg.render_dpi;
        let limit = u128::from(self.cfg.max_page_pixels);
        if render_pixels(info, wanted) <= limit {
            return Some(wanted);
        }
        let area = (info.width_pt * info.height_pt).max(1.0);
        let floor = i64::from(self.cfg.effective_min_render_dpi());
        let estimate = ((self.cfg.max_page_pixels as f64 / area).sqrt() * 72.0).floor() as i64;
        let mut dpi = (i64::from(wanted) - 1).min(estimate);
        while dpi >= floor && render_pixels(info, dpi as u32) > limit {
            dpi -= 1;
        }
        (dpi >= floor).then_some(dpi as u32)
    }
}

#[cfg(all(test, unix))]
mod tests;
