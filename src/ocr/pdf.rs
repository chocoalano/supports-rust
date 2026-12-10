//! PDF lewat PDFium. Port `GO/internal/ocr/pdf.go` (sisi induk: `info`, `native`, `assemble`,
//! `displayed`, `render`) dan `GO/native/pdfium/main.cpp` (sisi pekerja: pemanggilan PDFium itu
//! sendiri), dengan satu perbedaan yang disengaja: Go menjalankan PDFium di proses anak yang bisa
//! dibunuh, di sini PDFium dimuat ke dalam proses ini lewat `pdfium-render` (pustaka dinamis dari
//! `FSA_OCR_PDFIUM_LIBRARY`).
//!
//! Risiko yang tersisa, tanpa dihaluskan: PDFium mengurai berkas dari orang asing. Panik Rust
//! ditangkap di batas (`guard`), tetapi galat memori di dalam PDFium (segfault, `abort`) tidak bisa
//! ditangkap dan menjatuhkan seluruh layanan, dan PDFium yang macet tidak bisa dibunuh dari luar
//! (pemanggil hanya bisa berhenti menunggu). Semua pemanggilan PDFium diserialkan oleh satu kunci
//! global di `pdfium-render` (fitur `thread_safe`), jadi dokumen yang tepat dan berukuran besar
//! menahan semua pembaca PDF lain. Pemanggil harus menjalankan metode di sini di
//! `spawn_blocking`, bukan di pelaksana async.

use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use pdfium_render::prelude::{
    FPDF_BITMAP, FPDF_DOCUMENT, FPDF_PAGE, FPDF_PAGEOBJ_FORM, FPDF_PAGEOBJ_IMAGE, FPDF_PAGEOBJECT,
    FPDF_TEXTPAGE, FS_RECTF, Pdfium, PdfiumLibraryBindings, PdfiumLibraryBindingsAccessor,
};

use crate::config::OcrSettings;
use crate::error::ApiError;
use crate::ocr::errors::{
    decode_failed, engine_failed, password_protected, too_large, unavailable,
};
use crate::ocr::imaging::GrayImage;
use crate::ocr::layout::{BoxOut, LineOut, WordOut, clamped_box, line_of, merge};

/// Alasan di `details.reason` bila pustaka PDFium tidak ada atau tidak bisa dimuat.
pub const REASON_LIB_MISSING: &str = "pdf_library_not_installed";

const MAX_FORM_DEPTH: i32 = 15; // pypdfium2 get_objects(max_depth=15)
const MAX_TEXT_CHARS: i32 = 4_000_000; // halaman lebih dari ini bukan teks yang dibaca orang
const MAX_PAGE_OBJECTS: i64 = 2_000_000; // form bisa saling menyebut: dijelajah sejumlah terbatas
const MAX_DPI: u32 = 2400;

const FPDF_ERR_PASSWORD: std::os::raw::c_ulong = 4;
const FPDF_ANNOT: i32 = 1;
const FPDF_BITMAP_BGR: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInfo {
    /// Halaman sebagaimana ditampilkan (sudah diputar), dalam titik PDF.
    pub width_pt: f64,
    pub height_pt: f64,
    /// Bagian halaman yang tertutup gambar: jumlah luas, jadi tidak pernah terlalu rendah.
    pub image_coverage: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativePage {
    pub lines: Vec<LineOut>,
    /// Karakter yang bukan spasi maupun kode kendali.
    pub visible: usize,
    /// Apakah lapisan teks membawa posisi tiap karakter.
    pub boxed: bool,
}

/// Dokumen PDF yang terbuka. Semua metode memanggil PDFium dan memblokir: jalankan di
/// `spawn_blocking`. Indeks halaman mulai dari 0.
pub trait PdfSource: Send {
    fn page_count(&self) -> usize;
    fn info(&self, index: usize) -> Result<PageInfo, ApiError>;
    fn native(&self, index: usize) -> Result<NativePage, ApiError>;
    /// Halaman tampilan sebagai abu-abu 8-bit pada `dpi`, dengan `white_out` (pecahan halaman)
    /// dicat putih. `max_pixels` diperiksa sebelum bitmap apa pun dialokasikan.
    fn render(
        &self,
        index: usize,
        dpi: u32,
        white_out: &[BoxOut],
        max_pixels: i64,
    ) -> Result<GrayImage, ApiError>;
}

fn not_installed() -> ApiError {
    unavailable(
        "The PDF reader is not installed on this server.",
        REASON_LIB_MISSING,
    )
}

fn parser_failed() -> ApiError {
    decode_failed("The PDF could not be read.").with("reason", "pdf_parser_failed")
}

/// Menjalankan `f` dan mengubah panik menjadi PDF yang tidak bisa dibaca. Pesan panik (yang bisa
/// memuat isi dokumen) tidak pernah dicatat atau dikirim.
pub(crate) fn guard<T>(f: impl FnOnce() -> Result<T, ApiError>) -> Result<T, ApiError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => {
            tracing::error!("pembaca PDF panik; panik ditangkap di batas dan dokumen ditolak");
            Err(parser_failed())
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pustaka

type Bindings = &'static dyn PdfiumLibraryBindings;

/// Pustaka pertama yang berhasil dimuat tetap dipakai sepanjang proses: PDFium diinisialisasi
/// sekali dan tidak pernah dihancurkan. Kegagalan tidak disimpan, jadi pustaka yang dipasang
/// kemudian bisa dipakai tanpa memulai ulang.
static LIBRARY: Mutex<Option<Bindings>> = Mutex::new(None);

fn load(library: &Path) -> Result<Bindings, ApiError> {
    // Diperiksa sebelum pustaka yang sudah dimuat dipakai ulang: path yang salah tetap ditolak.
    if !library.is_file() {
        tracing::warn!(library = %library.display(), "PDFium tidak ditemukan (FSA_OCR_PDFIUM_LIBRARY)");
        return Err(not_installed());
    }
    let mut slot = LIBRARY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(bindings) = *slot {
        return Ok(bindings);
    }
    let path = std::path::absolute(library).map_err(|_| not_installed())?;
    let bound = catch_unwind(AssertUnwindSafe(|| {
        let bindings = Pdfium::bind_to_library(&path)?;
        // FPDF_InitLibrary; instansnya dibocorkan supaya FPDF_DestroyLibrary tidak pernah jalan.
        let pdfium: &'static Pdfium = Box::leak(Box::new(Pdfium::new(bindings)));
        Ok::<Bindings, pdfium_render::prelude::PdfiumError>(
            PdfiumLibraryBindingsAccessor::<'static>::bindings(pdfium),
        )
    }));
    let bindings = match bound {
        Ok(Ok(bindings)) => bindings,
        Ok(Err(e)) => {
            tracing::warn!(library = %path.display(), error = %e, "PDFium tidak bisa dimuat");
            return Err(not_installed());
        }
        Err(_) => {
            tracing::warn!(library = %path.display(), "PDFium tidak bisa dimuat (panik)");
            return Err(not_installed());
        }
    };
    *slot = Some(bindings);
    Ok(bindings)
}

/// Memuat pustaka bila belum (untuk `doctor`): apakah PDF akan bisa dibaca.
pub fn check_library(library: &Path) -> Result<(), ApiError> {
    load(library).map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// Pembungkus RAII di atas pegangan PDFium

struct Doc {
    b: Bindings,
    raw: FPDF_DOCUMENT,
}

// Pegangan PDFium tidak terikat ke utas, dan semua pemanggilannya diserialkan oleh pustaka.
unsafe impl Send for Doc {}

impl Drop for Doc {
    fn drop(&mut self) {
        // SAFETY: `raw` berasal dari FPDF_LoadDocument dan ditutup tepat sekali.
        unsafe { self.b.FPDF_CloseDocument(self.raw) };
    }
}

struct Page<'d> {
    b: Bindings,
    raw: FPDF_PAGE,
    _doc: PhantomData<&'d Doc>,
}

impl<'d> Page<'d> {
    fn load(doc: &'d Doc, index: usize) -> Result<Self, ApiError> {
        let index = i32::try_from(index).map_err(|_| parser_failed())?;
        // SAFETY: dokumen terbuka; PDFium mengembalikan null bila halaman tak ada.
        let raw = unsafe { doc.b.FPDF_LoadPage(doc.raw, index) };
        if raw.is_null() {
            return Err(parser_failed());
        }
        Ok(Self {
            b: doc.b,
            raw,
            _doc: PhantomData,
        })
    }
}

impl Drop for Page<'_> {
    fn drop(&mut self) {
        // SAFETY: `raw` berasal dari FPDF_LoadPage.
        unsafe { self.b.FPDF_ClosePage(self.raw) };
    }
}

struct TextPage<'p> {
    b: Bindings,
    raw: FPDF_TEXTPAGE,
    _page: PhantomData<&'p Page<'p>>,
}

impl<'p> TextPage<'p> {
    fn load(page: &'p Page<'_>) -> Result<Self, ApiError> {
        // SAFETY: halaman terbuka.
        let raw = unsafe { page.b.FPDFText_LoadPage(page.raw) };
        if raw.is_null() {
            return Err(parser_failed());
        }
        Ok(Self {
            b: page.b,
            raw,
            _page: PhantomData,
        })
    }
}

impl Drop for TextPage<'_> {
    fn drop(&mut self) {
        // SAFETY: `raw` berasal dari FPDFText_LoadPage.
        unsafe { self.b.FPDFText_ClosePage(self.raw) };
    }
}

struct Bitmap {
    b: Bindings,
    raw: FPDF_BITMAP,
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: `raw` berasal dari FPDFBitmap_CreateEx.
        unsafe { self.b.FPDFBitmap_Destroy(self.raw) };
    }
}

// ---------------------------------------------------------------------------------------------
// Dokumen

struct PdfiumDocument {
    doc: Doc,
    pages: usize,
}

/// Membuka `path`. Pustaka yang tidak ada atau tidak bisa dimuat: `ocr_engine_unavailable` dengan
/// `details.reason = "pdf_library_not_installed"` (PNG tetap terbaca). Berkas yang dilindungi
/// kata sandi: `pdf_password_protected`; yang tak terbaca atau tanpa halaman:
/// `document_decode_failed`.
pub fn open(path: &Path, cfg: &OcrSettings) -> Result<Box<dyn PdfSource>, ApiError> {
    let bindings = load(&cfg.pdfium_library)?;
    guard(|| {
        let path = path.to_str().filter(|p| !p.contains('\0')).ok_or_else(|| {
            engine_failed("The document path cannot be passed to the PDF reader.")
        })?;
        // SAFETY: argumen valid; null berarti gagal dan alasannya ada di FPDF_GetLastError.
        let raw = unsafe { bindings.FPDF_LoadDocument(path, None) };
        let (doc, pages) = if raw.is_null() {
            (None, 0)
        } else {
            let doc = Doc { b: bindings, raw };
            // SAFETY: dokumen terbuka.
            let pages = unsafe { bindings.FPDF_GetPageCount(doc.raw) };
            (Some(doc), pages)
        };
        match doc {
            Some(doc) if pages >= 1 => Ok(Box::new(PdfiumDocument {
                doc,
                pages: pages as usize,
            }) as Box<dyn PdfSource>),
            _ => {
                // SAFETY: tanpa argumen.
                let why = unsafe { bindings.FPDF_GetLastError() };
                Err(if why == FPDF_ERR_PASSWORD {
                    password_protected()
                } else {
                    decode_failed("The PDF could not be read.")
                })
            }
        }
    })
}

impl PdfSource for PdfiumDocument {
    fn page_count(&self) -> usize {
        self.pages
    }

    fn info(&self, index: usize) -> Result<PageInfo, ApiError> {
        guard(|| {
            let page = Page::load(&self.doc, index)?;
            // SAFETY: halaman terbuka.
            let (width, height) = unsafe {
                (
                    f64::from(page.b.FPDF_GetPageWidthF(page.raw)),
                    f64::from(page.b.FPDF_GetPageHeightF(page.raw)),
                )
            };
            let area = (width * height).max(1e-9);
            let mut covered = 0.0;
            let mut budget = MAX_PAGE_OBJECTS;
            // Yang gagal didaftar menyisakan jumlah sejauh itu, seperti pekerja Go.
            let _ = cover(&page, None, 0, &mut covered, &mut budget);
            let coverage = (covered / area).min(1.0);
            // Go menolak yang tak masuk akal sebagai jawaban pekerja yang tidak dipercaya.
            if !(width.is_finite() && height.is_finite() && width >= 0.0 && height >= 0.0)
                || !(0.0..=1.0).contains(&coverage)
            {
                return Err(parser_failed());
            }
            Ok(PageInfo {
                width_pt: width,
                height_pt: height,
                image_coverage: coverage,
            })
        })
    }

    fn native(&self, index: usize) -> Result<NativePage, ApiError> {
        guard(|| {
            let layer = self.text_layer(index)?;
            assemble(&layer).map_err(|()| parser_failed())
        })
    }

    fn render(
        &self,
        index: usize,
        dpi: u32,
        white_out: &[BoxOut],
        max_pixels: i64,
    ) -> Result<GrayImage, ApiError> {
        guard(|| self.render_page(index, dpi, white_out, max_pixels))
    }
}

/// Luas yang ditutup gambar, dijumlah atas objek halaman dan, seperti pypdfium2, atas objek di
/// dalam form. `false`: PDFium tidak bisa mendaftar; yang sudah dijumlah tetap berlaku.
fn cover(
    page: &Page<'_>,
    form: Option<FPDF_PAGEOBJECT>,
    level: i32,
    covered: &mut f64,
    budget: &mut i64,
) -> bool {
    let b = page.b;
    // SAFETY: halaman (dan form, bila ada) terbuka selama pemanggilan ini.
    let count = unsafe {
        match form {
            Some(form) => b.FPDFFormObj_CountObjects(form),
            None => b.FPDFPage_CountObjects(page.raw),
        }
    };
    if count < 0 {
        return false;
    }
    for i in 0..count {
        *budget -= 1;
        if *budget < 0 {
            return false;
        }
        // SAFETY: 0 <= i < count.
        let object = unsafe {
            match form {
                Some(form) => b.FPDFFormObj_GetObject(form, i as std::os::raw::c_ulong),
                None => b.FPDFPage_GetObject(page.raw, i),
            }
        };
        if object.is_null() {
            return false;
        }
        // SAFETY: objek valid selama halamannya terbuka.
        let kind = unsafe { b.FPDFPageObj_GetType(object) };
        if kind == FPDF_PAGEOBJ_IMAGE as i32 {
            let (mut left, mut bottom, mut right, mut top) = (0f32, 0f32, 0f32, 0f32);
            // SAFETY: penunjuk ke variabel lokal.
            let ok = unsafe {
                b.FPDFPageObj_GetBounds(object, &mut left, &mut bottom, &mut right, &mut top)
            };
            if !b.is_true(ok) {
                return false;
            }
            *covered += (f64::from(right) - f64::from(left)).max(0.0)
                * (f64::from(top) - f64::from(bottom)).max(0.0);
        }
        if kind == FPDF_PAGEOBJ_FORM as i32
            && level < MAX_FORM_DEPTH - 1
            && !cover(page, Some(object), level + 1, covered, budget)
        {
            return false;
        }
    }
    true
}

impl PdfiumDocument {
    fn text_layer(&self, index: usize) -> Result<TextLayer, ApiError> {
        let page = Page::load(&self.doc, index)?;
        let text = TextPage::load(&page)?;
        let b = page.b;
        // SAFETY: halaman teks terbuka.
        let count = unsafe { b.FPDFText_CountChars(text.raw) };
        if !(0..=MAX_TEXT_CHARS).contains(&count) {
            return Err(parser_failed());
        }
        let units = if count > 0 {
            text_units(&text, count)?
        } else {
            Vec::new()
        };

        let mut rect = FS_RECTF {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        // SAFETY: penunjuk ke variabel lokal.
        if !b.is_true(unsafe { b.FPDF_GetPageBoundingBox(page.raw, &mut rect) }) {
            return Err(parser_failed());
        }
        // SAFETY: halaman terbuka.
        let turn = unsafe { b.FPDFPage_GetRotation(page.raw) };
        if !(0..=3).contains(&turn) {
            return Err(parser_failed());
        }

        let at = places(&text, units.len(), count);
        let boxes = (!at.is_empty()).then(|| {
            at.iter()
                .map(|&character| {
                    let (mut left, mut right, mut bottom, mut top) = (0f64, 0f64, 0f64, 0f64);
                    // SAFETY: penunjuk ke variabel lokal; `character` ada dalam 0..count.
                    let ok = unsafe {
                        b.FPDFText_GetCharBox(
                            text.raw,
                            character,
                            &mut left,
                            &mut right,
                            &mut bottom,
                            &mut top,
                        )
                    };
                    // Tak terhingga atau NaN sama dengan tak ada: itu yang dikatakan JSON pekerja Go.
                    (b.is_true(ok) && [left, bottom, right, top].iter().all(|v| v.is_finite()))
                        .then_some([left, bottom, right, top])
                })
                .collect()
        });
        Ok(TextLayer {
            units,
            boxes,
            bbox: [
                f64::from(rect.left),
                f64::from(rect.bottom),
                f64::from(rect.right),
                f64::from(rect.top),
            ],
            rotation: turn * 90,
        })
    }

    fn render_page(
        &self,
        index: usize,
        dpi: u32,
        white_out: &[BoxOut],
        max_pixels: i64,
    ) -> Result<GrayImage, ApiError> {
        if !(1..=MAX_DPI).contains(&dpi) {
            return Err(engine_failed("The render resolution is out of range."));
        }
        let page = Page::load(&self.doc, index)?;
        let b = page.b;
        let scale = f64::from(dpi) / 72.0;
        // SAFETY: halaman terbuka.
        let (w, h) = unsafe {
            (
                (f64::from(b.FPDF_GetPageWidthF(page.raw)) * scale).ceil(),
                (f64::from(b.FPDF_GetPageHeightF(page.raw)) * scale).ceil(),
            )
        };
        // Dalam double, sebelum konversi apa pun dan sebelum alokasi apa pun: halaman boleh
        // mengaku tak terhingga besar, atau NaN.
        if !(w >= 1.0 && h >= 1.0) {
            return Err(parser_failed());
        }
        let limit = max_pixels.max(0) as f64;
        if !(w <= 1e8 && h <= 1e8 && w * h <= limit && w * 3.0 <= 2e9) {
            return Err(too_large(
                "A page of this PDF would render more pixels than allowed.",
                "rendered_pixels",
            )
            .with("max", max_pixels.max(0)));
        }
        let (width, height) = (w as usize, h as usize);
        let stride = width * 3;
        let mut bgr: Vec<u8> = Vec::new();
        bgr.try_reserve_exact(stride * height)
            .map_err(|_| engine_failed("Not enough memory to render the page."))?;
        bgr.resize(stride * height, 0);
        let mut gray: Vec<u8> = Vec::new();
        gray.try_reserve_exact(width * height)
            .map_err(|_| engine_failed("Not enough memory to render the page."))?;

        // SAFETY: `bgr` hidup lebih lama dari bitmap (bitmap dihancurkan sebelum `bgr` dibaca
        // atau dilepas) dan berukuran stride * height; PDFium hanya menulis di dalamnya.
        let raw = unsafe {
            b.FPDFBitmap_CreateEx(
                width as i32,
                height as i32,
                FPDF_BITMAP_BGR,
                bgr.as_mut_ptr().cast(),
                stride as i32,
            )
        };
        if raw.is_null() {
            return Err(parser_failed());
        }
        {
            let bitmap = Bitmap { b, raw };
            // SAFETY: bitmap dan halaman terbuka; 0xFFFFFFFF = putih.
            unsafe {
                b.FPDFBitmap_FillRect(bitmap.raw, 0, 0, width as i32, height as i32, 0xFFFF_FFFF);
                b.FPDF_RenderPageBitmap(
                    bitmap.raw,
                    page.raw,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    0,
                    FPDF_ANNOT,
                );
            }
        }

        // COLOR_BGR2GRAY OpenCV: bobot titik tetap 15 bit.
        for row in bgr.chunks_exact(stride) {
            gray.extend(row.as_chunks::<3>().0.iter().map(|px| {
                ((u32::from(px[0]) * 3735
                    + u32::from(px[1]) * 19235
                    + u32::from(px[2]) * 9798
                    + (1 << 14))
                    >> 15) as u8
            }));
        }
        drop(bgr);

        for r in white_out {
            // Sedikit margin: sepiksel tepi huruf yang tertinggal terbaca sebagai karakter.
            let within = |v: f64, limit: usize| v.trunc().clamp(-10.0, limit as f64 + 10.0) as i64;
            let x0 = (within(r.x * width as f64, width) - 2).max(0) as usize;
            let y0 = (within(r.y * height as f64, height) - 2).max(0) as usize;
            let x1 =
                ((within((r.x + r.width) * width as f64, width) + 3).max(0) as usize).min(width);
            let y1 = ((within((r.y + r.height) * height as f64, height) + 3).max(0) as usize)
                .min(height);
            if x0 >= x1 {
                continue;
            }
            for y in y0..y1 {
                gray[y * width + x0..y * width + x1].fill(255);
            }
        }
        Ok(GrayImage {
            w: width,
            h: height,
            pix: gray,
        })
    }
}

/// Teks halaman sebagai unit UTF-16, seperti `get_text_range` pypdfium2: karakter yang
/// ditinggalkan PDFium di kedua ujung dilewati sebelum sisanya diminta.
fn text_units(text: &TextPage<'_>, count: i32) -> Result<Vec<u16>, ApiError> {
    let b = text.b;
    let (mut first, mut last) = (0, count - 1);
    let (mut start, mut end) = (-1, -1);
    // SAFETY: indeks dalam 0..count.
    while first <= last {
        start = unsafe { b.FPDFText_GetTextIndexFromCharIndex(text.raw, first) };
        if start != -1 {
            break;
        }
        first += 1;
    }
    while first <= last {
        end = unsafe { b.FPDFText_GetTextIndexFromCharIndex(text.raw, last) };
        if end != -1 {
            break;
        }
        last -= 1;
    }
    if first > last || end < start {
        return Ok(Vec::new());
    }
    let capacity = (end + 2 - start) as usize; // termasuk terminator
    let mut buffer = vec![0u16; capacity + 1];
    // SAFETY: `buffer` memuat capacity + 1 unit, lebih dari yang boleh ditulis PDFium.
    let written =
        unsafe { b.FPDFText_GetText(text.raw, first, last - first + 1, buffer.as_mut_ptr()) };
    if written < 1 || written as usize > capacity {
        return Err(parser_failed());
    }
    buffer.truncate(written as usize - 1);
    Ok(buffer)
}

/// Untuk tiap unit, karakter PDFium asalnya; kosong bila itu tak bisa dipastikan.
fn places(text: &TextPage<'_>, units: usize, count: i32) -> Vec<i32> {
    let b = text.b;
    let from_text = |i: usize| -> i32 {
        // SAFETY: PDFium menjawab -1 untuk indeks di luar rentang.
        unsafe { b.FPDFText_GetCharIndexFromTextIndex(text.raw, i as i32) }
    };
    if units == 0 || from_text(units) != -1 {
        return Vec::new();
    }
    if units as i64 == i64::from(count) && from_text(units - 1) == count - 1 {
        return (0..count).collect();
    }
    let mut out: Vec<i32> = Vec::with_capacity(units);
    for i in 0..units {
        let at = from_text(i);
        if at < 0 || at >= count || out.last().is_some_and(|&previous| at <= previous) {
            return Vec::new();
        }
        out.push(at);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Sisi induk: lapisan teks menjadi baris dan kata

/// Jawaban "native" PDFium: teks sebagai unit UTF-16, kotak tiap unit (kiri, bawah, kanan, atas;
/// `None` bila PDFium tak memberi), kotak halaman, dan putaran halaman.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TextLayer {
    pub units: Vec<u16>,
    /// `None`: lapisan teks tanpa posisi.
    pub boxes: Option<Vec<Option<[f64; 4]>>>,
    pub bbox: [f64; 4],
    /// 0, 90, 180, atau 270.
    pub rotation: i32,
}

/// `str.isspace`: spasi Unicode dan empat pemisah informasi.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `unicode.IsPrint` Go untuk yang bukan spasi: huruf, tanda, angka, tanda baca, simbol. Rust
/// tidak membawa kategori umum Unicode; yang dibuang di sini adalah kendali (Cc), format (Cf),
/// pakai-pribadi (Co), dan bukan-karakter. Titik kode yang belum ditetapkan (Cn) dianggap
/// tercetak, sedangkan Go membuangnya.
fn is_print(c: char) -> bool {
    let u = u32::from(c);
    if c.is_control() || (0xE000..=0xF8FF).contains(&u) || u >= 0xF0000 {
        return false;
    }
    // Bukan-karakter: U+FDD0..U+FDEF dan dua titik kode terakhir tiap bidang.
    if (0xFDD0..=0xFDEF).contains(&u) || (u & 0xFFFE) == 0xFFFE {
        return false;
    }
    !matches!(
        u,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// Persegi di koordinat halaman sendiri (asal kiri bawah, belum diputar) menjadi pecahan halaman
/// sebagaimana ditampilkan. `Err`: tidak ada kotak sama sekali; `Ok(None)`: kotak tanpa luas.
fn displayed(
    bbox: &[f64; 4],
    rotation: i32,
    cell: Option<&[f64; 4]>,
) -> Result<Option<BoxOut>, ()> {
    let &[left, bottom, right, top] = cell.ok_or(())?;
    if right <= left || top <= bottom {
        return Ok(None);
    }
    let (x0, y1) = (bbox[0], bbox[3]);
    let width = (bbox[2] - bbox[0]).max(1e-9);
    let height = (bbox[3] - bbox[1]).max(1e-9);
    let (mut u0, mut u1) = ((left - x0) / width, (right - x0) / width);
    let (mut v0, mut v1) = ((y1 - top) / height, (y1 - bottom) / height);
    match rotation {
        90 => (u0, u1, v0, v1) = (1.0 - v1, 1.0 - v0, u0, u1),
        180 => (u0, u1, v0, v1) = (1.0 - u1, 1.0 - u0, 1.0 - v1, 1.0 - v0),
        270 => (u0, u1, v0, v1) = (v0, v1, 1.0 - u1, 1.0 - u0),
        _ => {}
    }
    Ok(clamped_box(u0, v0, u1 - u0, v1 - v0))
}

/// Baris dan kata dari lapisan teks. `Err`: PDFium tidak memberi kotak untuk karakter yang
/// tampak, padahal ia mengatakan teks dan karakternya berpadanan.
pub(crate) fn assemble(layer: &TextLayer) -> Result<NativePage, ()> {
    let boxed = layer.boxes.is_some();
    let mut page = NativePage {
        lines: Vec::new(),
        visible: 0,
        boxed,
    };
    let mut words: Vec<WordOut> = Vec::new();
    let mut text = String::new();
    let mut boxes: Vec<Option<BoxOut>> = Vec::new();

    fn end_word(words: &mut Vec<WordOut>, text: &mut String, boxes: &mut Vec<Option<BoxOut>>) {
        if !text.is_empty() {
            words.push(WordOut {
                index: words.len(),
                text: std::mem::take(text),
                confidence: None,
                bounding_box: merge(boxes.iter().map(Option::as_ref)),
            });
            boxes.clear();
        }
    }
    fn end_line(
        page: &mut NativePage,
        words: &mut Vec<WordOut>,
        text: &mut String,
        boxes: &mut Vec<Option<BoxOut>>,
    ) {
        end_word(words, text, boxes);
        if !words.is_empty() {
            page.lines
                .push(line_of(page.lines.len(), std::mem::take(words)));
        }
    }

    let units = &layer.units;
    let mut at = 0;
    while at < units.len() {
        let first = at;
        let mut r = u32::from(units[at]);
        at += 1;
        // Karakter di luar bidang dasar adalah dua unit; setengah pasangan tetap dirinya dan
        // dibuang bersama hal lain yang bukan teks.
        if (0xD800..=0xDBFF).contains(&r)
            && at < units.len()
            && (0xDC00..=0xDFFF).contains(&units[at])
        {
            r = 0x10000 + ((r - 0xD800) << 10) + u32::from(units[at]) - 0xDC00;
            at += 1;
        }
        let Some(c) = char::from_u32(r) else {
            continue;
        };
        if c == '\r' || c == '\n' {
            end_line(&mut page, &mut words, &mut text, &mut boxes);
        } else if is_space(c) {
            end_word(&mut words, &mut text, &mut boxes);
        } else if is_print(c) {
            page.visible += 1;
            let mut own: Vec<Option<BoxOut>> = Vec::new();
            if let Some(cells) = &layer.boxes {
                for i in first..at {
                    own.push(displayed(
                        &layer.bbox,
                        layer.rotation,
                        cells.get(i).and_then(Option::as_ref),
                    )?);
                }
            }
            text.push(c);
            boxes.push(merge(own.iter().map(Option::as_ref)));
        }
    }
    end_line(&mut page, &mut words, &mut text, &mut boxes);
    Ok(page)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use serde_json::Value;
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::config::Settings;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ocr")
            .join(name)
    }

    fn settings(library: &str) -> OcrSettings {
        let map: HashMap<String, String> = [
            ("FSA_OCR_ENABLED", "true"),
            ("FSA_OCR_PDFIUM_LIBRARY", library),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
            .unwrap()
            .ocr
    }

    /// Pustaka PDFium dari `FSA_OCR_PDFIUM_LIBRARY`; tanpanya uji PDFium dilewati dengan pesan.
    fn library(test: &str) -> Option<OcrSettings> {
        match std::env::var("FSA_OCR_PDFIUM_LIBRARY") {
            Ok(path) if !path.trim().is_empty() => Some(settings(&path)),
            _ => {
                eprintln!("DILEWATI {test}: FSA_OCR_PDFIUM_LIBRARY tidak diisi");
                None
            }
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esas-pdf-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Satu halaman 200x100 pt bertuliskan "Hello PDF" di kiri atas (seperti `writePDF` di Go),
    /// atau halaman kosong dengan ukuran `media`.
    fn write_pdf(tag: &str, rotate: i32, media: (u32, u32), text: bool) -> PathBuf {
        let content = if text {
            "BT /F1 20 Tf 20 60 Td (Hello PDF) Tj ET"
        } else {
            ""
        };
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Rotate {rotate} /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
                media.0, media.1
            ),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = String::from("%PDF-1.7\n");
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let start = out.len();
        out.push_str(&format!(
            "xref\n0 {}\n0000000000 65535 f \n",
            objects.len() + 1
        ));
        for o in offsets {
            out.push_str(&format!("{o:010} 00000 n \n"));
        }
        out.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        ));
        let path = scratch(tag).join("document.pdf");
        std::fs::write(&path, out).unwrap();
        path
    }

    fn dark(g: &GrayImage) -> usize {
        g.pix.iter().filter(|&&p| p < 128).count()
    }

    fn sha(g: &GrayImage) -> String {
        Sha256::digest(&g.pix)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn open_ok(cfg: &OcrSettings, path: &Path) -> Box<dyn PdfSource> {
        match open(path, cfg) {
            Ok(d) => d,
            Err(e) => panic!("{}: {} {:?}", path.display(), e.code, e.details),
        }
    }

    fn error_of<T>(r: Result<T, ApiError>) -> ApiError {
        match r {
            Ok(_) => panic!("seharusnya galat"),
            Err(e) => e,
        }
    }

    #[test]
    fn digital_pdf_has_native_text_with_boxes() {
        let Some(cfg) = library("digital_pdf_has_native_text_with_boxes") else {
            return;
        };
        let d = open_ok(&cfg, &fixture("digital.pdf"));
        assert_eq!(d.page_count(), 1);
        let info = d.info(0).unwrap();
        assert_eq!(
            info,
            PageInfo {
                width_pt: 612.0,
                height_pt: 792.0,
                image_coverage: 0.0
            }
        );
        let page = d.native(0).unwrap();
        assert!(page.boxed);
        assert_eq!(page.visible, 212);
        let texts: Vec<_> = page.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Quarterly Operations Report 2026",
                "Document ID: OPS-2026-1206-EN",
                "Prepared on December 6, 2026 for PT Sinergi Abadi Sentosa.",
                "Total Processed Invoices: 14,820 units across 3 regional hubs.",
                "Total Approved Amount: USD 248,950.75 payable within 30 days.",
            ]
        );
        for line in &page.lines {
            assert!(line.bounding_box.is_some(), "{line:?}");
            assert!(line.words.iter().all(|w| w.bounding_box.is_some()));
            assert_eq!(line.confidence, None);
        }
    }

    #[test]
    fn go_recording_matches_text_boxes_and_pixels() {
        let Some(cfg) = library("go_recording_matches_text_boxes_and_pixels") else {
            return;
        };
        let golden: Value =
            serde_json::from_slice(&std::fs::read(fixture("pdf_go_golden.json")).unwrap()).unwrap();
        for name in ["digital", "text-layer-odd", "rotate-90-digital"] {
            let want = &golden[name];
            let d = open_ok(&cfg, &fixture(&format!("{name}.pdf")));
            let info = d.info(0).unwrap();
            assert_eq!(info.width_pt, want["width_pt"].as_f64().unwrap(), "{name}");
            assert_eq!(
                info.height_pt,
                want["height_pt"].as_f64().unwrap(),
                "{name}"
            );
            assert_eq!(
                info.image_coverage,
                want["image_coverage"].as_f64().unwrap(),
                "{name}"
            );
            let page = d.native(0).unwrap();
            assert_eq!(
                page.visible as u64,
                want["visible"].as_u64().unwrap(),
                "{name}"
            );
            assert_eq!(page.boxed, want["boxed"].as_bool().unwrap(), "{name}");
            assert_eq!(
                serde_json::to_value(&page.lines).unwrap(),
                want["lines"],
                "{name}: baris dan kotak"
            );

            let plain = d.render(0, 72, &[], 10_000_000).unwrap();
            let rec = &want["render_72"];
            assert_eq!(
                (
                    plain.w as u64,
                    plain.h as u64,
                    dark(&plain) as u64,
                    sha(&plain)
                ),
                (
                    rec["w"].as_u64().unwrap(),
                    rec["h"].as_u64().unwrap(),
                    rec["dark"].as_u64().unwrap(),
                    rec["sha256"].as_str().unwrap().to_string()
                ),
                "{name}: render 72 dpi"
            );
            let boxes: Vec<BoxOut> = page
                .lines
                .iter()
                .flat_map(|l| &l.words)
                .filter_map(|w| w.bounding_box.clone())
                .collect();
            let painted = d.render(0, 150, &boxes, 10_000_000).unwrap();
            let rec = &want["render_150_white_out"];
            assert_eq!(
                (
                    painted.w as u64,
                    painted.h as u64,
                    dark(&painted) as u64,
                    sha(&painted)
                ),
                (
                    rec["w"].as_u64().unwrap(),
                    rec["h"].as_u64().unwrap(),
                    rec["dark"].as_u64().unwrap(),
                    rec["sha256"].as_str().unwrap().to_string()
                ),
                "{name}: render 150 dpi dengan penutup"
            );
        }
    }

    #[test]
    fn encrypted_pdf_is_pdf_password_protected() {
        let Some(cfg) = library("encrypted_pdf_is_pdf_password_protected") else {
            return;
        };
        let e = error_of(open(&fixture("encrypted.pdf"), &cfg));
        assert_eq!((e.status, e.code), (422, "pdf_password_protected"));
    }

    #[test]
    fn corrupt_pdf_is_document_decode_failed() {
        let Some(cfg) = library("corrupt_pdf_is_document_decode_failed") else {
            return;
        };
        let e = error_of(open(&fixture("corrupt.pdf"), &cfg));
        assert_eq!((e.status, e.code), (422, "document_decode_failed"));
        let missing = error_of(open(&fixture("tidak-ada.pdf"), &cfg));
        assert_eq!(
            (missing.status, missing.code),
            (422, "document_decode_failed")
        );
    }

    #[test]
    fn a_page_outside_the_document_is_a_decode_failure() {
        let Some(cfg) = library("a_page_outside_the_document_is_a_decode_failure") else {
            return;
        };
        let d = open_ok(&cfg, &fixture("digital.pdf"));
        for e in [
            error_of(d.info(1)),
            error_of(d.native(7)),
            error_of(d.render(1, 72, &[], 1_000_000)),
        ] {
            assert_eq!((e.status, e.code), (422, "document_decode_failed"));
        }
    }

    #[test]
    fn reads_a_page_written_here_and_paints_over_its_words() {
        let Some(cfg) = library("reads_a_page_written_here_and_paints_over_its_words") else {
            return;
        };
        let d = open_ok(&cfg, &write_pdf("hello", 0, (200, 100), true));
        assert_eq!(d.page_count(), 1);
        let info = d.info(0).unwrap();
        assert_eq!(
            (info.width_pt, info.height_pt, info.image_coverage),
            (200.0, 100.0, 0.0)
        );
        let text = d.native(0).unwrap();
        assert!(text.boxed);
        assert_eq!(text.visible, 8);
        assert_eq!(text.lines.len(), 1);
        assert_eq!(text.lines[0].text, "Hello PDF");
        let b = text.lines[0].bounding_box.as_ref().unwrap();
        assert!((0.05..=0.15).contains(&b.x), "{b:?}");
        assert!((0.2..=0.35).contains(&b.y), "{b:?}");

        let page = d.render(0, 144, &[], 1_000_000).unwrap();
        assert_eq!((page.w, page.h), (400, 200));
        assert_eq!(page.pix.len(), 400 * 200);
        assert!(dark(&page) > 0);

        let words: Vec<BoxOut> = text.lines[0]
            .words
            .iter()
            .filter_map(|w| w.bounding_box.clone())
            .collect();
        assert_eq!(words.len(), 2);
        let painted = d.render(0, 144, &words, 1_000_000).unwrap();
        assert_eq!(dark(&painted), 0, "piksel tinta tersisa di bawah kotak");
    }

    #[test]
    fn render_white_out_removes_ink_under_boxes() {
        let Some(cfg) = library("render_white_out_removes_ink_under_boxes") else {
            return;
        };
        let d = open_ok(&cfg, &write_pdf("whiteout", 0, (200, 100), true));
        let plain = d.render(0, 144, &[], 1_000_000).unwrap();
        // Hanya "Hello": kotak kata pertama; "PDF" tetap bertinta.
        let text = d.native(0).unwrap();
        let hello = text.lines[0].words[0].bounding_box.clone().unwrap();
        let partly = d
            .render(0, 144, std::slice::from_ref(&hello), 1_000_000)
            .unwrap();
        assert!(dark(&partly) > 0 && dark(&partly) < dark(&plain));
        let inside = |g: &GrayImage| -> usize {
            let (x0, x1) = (
                (hello.x * g.w as f64) as usize,
                ((hello.x + hello.width) * g.w as f64) as usize,
            );
            let (y0, y1) = (
                (hello.y * g.h as f64) as usize,
                ((hello.y + hello.height) * g.h as f64) as usize,
            );
            (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter(|&(x, y)| g.pix[y * g.w + x] < 128)
                .count()
        };
        assert!(inside(&plain) > 0);
        assert_eq!(inside(&partly), 0);
        // Kotak di luar halaman atau tak terhingga tidak melukai apa pun.
        let wild = [
            BoxOut {
                x: -5.0,
                y: -5.0,
                width: 0.01,
                height: 0.01,
            },
            BoxOut {
                x: 9.0,
                y: 9.0,
                width: 3.0,
                height: 3.0,
            },
        ];
        let same = d.render(0, 144, &wild, 1_000_000).unwrap();
        assert_eq!(sha(&same), sha(&plain));
    }

    #[test]
    fn a_page_turned_a_quarter_stands_upright_and_over_the_limit_is_refused() {
        let Some(cfg) =
            library("a_page_turned_a_quarter_stands_upright_and_over_the_limit_is_refused")
        else {
            return;
        };
        let d = open_ok(&cfg, &write_pdf("rotated", 90, (200, 100), true));
        let info = d.info(0).unwrap();
        assert_eq!((info.width_pt, info.height_pt), (100.0, 200.0));
        let text = d.native(0).unwrap();
        assert_eq!(text.lines.len(), 1);
        let b = text.lines[0].bounding_box.as_ref().unwrap();
        assert!(b.height > b.width, "{b:?}");
        let e = error_of(d.render(0, 2400, &[], 1000));
        assert_eq!((e.status, e.code), (413, "payload_too_large"));
    }

    #[test]
    fn render_over_pixel_limit_is_refused_before_allocating() {
        let Some(cfg) = library("render_over_pixel_limit_is_refused_before_allocating") else {
            return;
        };
        // 14400 x 14400 pt pada 300 dpi: 60000 x 60000 = 3,6 miliar piksel (10,8 GB BGR).
        let d = open_ok(&cfg, &write_pdf("big", 0, (14400, 14400), false));
        let started = std::time::Instant::now();
        let e = error_of(d.render(0, 300, &[], 1_000_000));
        assert_eq!((e.status, e.code), (413, "payload_too_large"));
        assert_eq!(e.details["limit"], "rendered_pixels");
        assert!(started.elapsed().as_secs() < 5, "penolakan harus segera");
        // Batas nol atau negatif menolak semuanya.
        for max in [0, -1] {
            let e = error_of(d.render(0, 72, &[], max));
            assert_eq!(e.details["limit"], "rendered_pixels");
        }
        // Halaman raksasa dari korpus (200000 pt) pun ditolak walau batasnya longgar.
        let huge = open_ok(&cfg, &fixture("huge-page.pdf"));
        let e = error_of(huge.render(0, 72, &[], 20_000_000));
        assert_eq!((e.status, e.code), (413, "payload_too_large"));
        // DPI di luar rentang adalah salah pemanggil, bukan dokumen.
        assert_eq!(error_of(d.render(0, 0, &[], 100)).code, "ocr_engine_failed");
        assert_eq!(
            error_of(d.render(0, 2401, &[], 100)).code,
            "ocr_engine_failed"
        );
    }

    #[test]
    fn the_exact_pixel_limit_still_renders() {
        let Some(cfg) = library("the_exact_pixel_limit_still_renders") else {
            return;
        };
        let d = open_ok(&cfg, &write_pdf("exact", 0, (200, 100), true));
        assert_eq!(d.render(0, 72, &[], 200 * 100).unwrap().pix.len(), 20_000);
        assert_eq!(
            error_of(d.render(0, 72, &[], 200 * 100 - 1)).code,
            "payload_too_large"
        );
    }

    #[test]
    fn documents_can_be_read_from_several_threads_at_once() {
        let Some(cfg) = library("documents_can_be_read_from_several_threads_at_once") else {
            return;
        };
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let cfg = cfg.clone();
                std::thread::spawn(move || {
                    let d = open(&fixture("digital.pdf"), &cfg).unwrap();
                    for _ in 0..3 {
                        assert_eq!(d.native(0).unwrap().lines.len(), 5);
                        assert_eq!(d.render(0, 96, &[], 5_000_000).unwrap().w, 816);
                    }
                    i
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn a_missing_library_is_engine_unavailable() {
        let e = error_of(open(
            &fixture("digital.pdf"),
            &settings("/tidak/ada/libpdfium.dylib"),
        ));
        assert_eq!((e.status, e.code), (503, "ocr_engine_unavailable"));
        assert_eq!(e.details["reason"], "pdf_library_not_installed");
        assert_eq!(
            error_of(check_library(Path::new("/tidak/ada/libpdfium.dylib"))).details["reason"],
            "pdf_library_not_installed"
        );
        // Berkas yang ada tetapi bukan PDFium diuji di tests/ocr_pdf_unloadable.rs: proses ini
        // mungkin sudah memuat pustaka asli, dan itu tetap dipakai.
    }

    // ---- sisi induk, tanpa PDFium ----

    fn layer(text: &str, boxes: Option<Vec<Option<[f64; 4]>>>, rotation: i32) -> TextLayer {
        TextLayer {
            units: text.encode_utf16().collect(),
            boxes,
            bbox: [0.0, 0.0, 200.0, 100.0],
            rotation,
        }
    }

    /// Kotak 10 x 10 pt di (kolom * 10, 80), sudut kiri bawah di PDF.
    fn cell(column: usize) -> Option<[f64; 4]> {
        let left = column as f64 * 10.0;
        Some([left, 80.0, left + 10.0, 90.0])
    }

    #[test]
    fn text_layer_without_positions_sets_boxed_false() {
        let page = assemble(&layer("Hello PDF\nsecond", None, 0)).unwrap();
        assert!(!page.boxed);
        assert_eq!(page.visible, 14);
        assert_eq!(page.lines.len(), 2);
        assert_eq!(page.lines[0].text, "Hello PDF");
        assert_eq!(page.lines[1].text, "second");
        for line in &page.lines {
            assert_eq!(line.bounding_box, None);
            assert!(line.words.iter().all(|w| w.bounding_box.is_none()));
        }
    }

    #[test]
    fn lines_words_and_boxes_follow_the_text() {
        let boxes: Vec<_> = (0..5).map(cell).collect();
        let page = assemble(&layer("ab cd", Some(boxes), 0)).unwrap();
        assert!(page.boxed);
        assert_eq!(page.visible, 4);
        let line = &page.lines[0];
        assert_eq!(line.text, "ab cd");
        assert_eq!(line.words.len(), 2);
        // Halaman 200 x 100; huruf pertama di x 0..10, y dari atas (100-90)/100 = 0,1.
        let b = line.words[0].bounding_box.as_ref().unwrap();
        assert_eq!((b.x, b.y, b.width, b.height), (0.0, 0.1, 0.1, 0.1));
        let all = line.bounding_box.as_ref().unwrap();
        assert_eq!((all.x, all.width), (0.0, 0.25));
    }

    #[test]
    fn separators_controls_and_lone_surrogates_are_not_text() {
        // Spasi, tab, NBSP, dan pemisah informasi (0x1c-0x1f) memutus kata; CR dan LF memutus
        // baris; kendali, format (soft hyphen, ZWSP), pakai-pribadi, dan setengah pasangan
        // pengganti dibuang tanpa memutus apa pun.
        let text = "a\u{1c}b\u{a0}c\td\r\ne\u{ad}f\u{200b}g\u{e000}h";
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.insert(1, 0xD800);
        let page = assemble(&TextLayer {
            units,
            boxes: None,
            bbox: [0.0, 0.0, 1.0, 1.0],
            rotation: 0,
        })
        .unwrap();
        let lines: Vec<_> = page.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(lines, ["a b c d", "efgh"]);
        assert_eq!(page.visible, 8);
    }

    #[test]
    fn a_character_beyond_the_basic_plane_is_one_character() {
        let boxes = vec![cell(0), cell(0), cell(1)];
        let page = assemble(&layer("\u{1F600}x", Some(boxes), 0)).unwrap();
        assert_eq!(page.visible, 2);
        assert_eq!(page.lines[0].text, "\u{1F600}x");
        // Kedua unit pasangan memakai kotak yang sama; gabungannya tetap satu sel.
        let b = page.lines[0].words[0].bounding_box.as_ref().unwrap();
        assert_eq!((b.x, b.width), (0.0, 0.1));
    }

    #[test]
    fn a_shown_character_without_a_box_is_a_parser_failure() {
        let boxes = vec![cell(0), None, cell(2)];
        assert!(assemble(&layer("abc", Some(boxes), 0)).is_err());
        // Yang tidak tampak boleh tanpa kotak.
        let boxes = vec![cell(0), None, cell(2)];
        let page = assemble(&layer("a c", Some(boxes), 0)).unwrap();
        assert_eq!(page.lines[0].text, "a c");
        // Kotak tanpa luas bukan galat: katanya ada, hanya tanpa kotak.
        let flat = vec![Some([5.0, 5.0, 5.0, 9.0])];
        let page = assemble(&layer("a", Some(flat), 0)).unwrap();
        assert_eq!(page.lines[0].bounding_box, None);
        assert_eq!(page.visible, 1);
    }

    #[test]
    fn rotation_maps_page_coordinates_to_the_displayed_page() {
        let one = |rotation: i32, bbox: [f64; 4], b: [f64; 4]| -> BoxOut {
            let page = assemble(&TextLayer {
                units: vec![u16::from(b'x')],
                boxes: Some(vec![Some(b)]),
                bbox,
                rotation,
            })
            .unwrap();
            page.lines[0].bounding_box.clone().unwrap()
        };
        let bbox = [0.0, 0.0, 200.0, 100.0];
        // Kotak 20..40 x 60..80 (kiri bawah): kiri atas halaman tegak (0,1; 0,2) berukuran 0,1 x 0,2.
        let b = [20.0, 60.0, 40.0, 80.0];
        let r0 = one(0, bbox, b);
        assert_eq!((r0.x, r0.y, r0.width, r0.height), (0.1, 0.2, 0.1, 0.2));
        let r90 = one(90, bbox, b);
        assert_eq!((r90.x, r90.y, r90.width, r90.height), (0.6, 0.1, 0.2, 0.1));
        let r180 = one(180, bbox, b);
        assert_eq!(
            (r180.x, r180.y, r180.width, r180.height),
            (0.8, 0.6, 0.1, 0.2)
        );
        let r270 = one(270, bbox, b);
        assert_eq!(
            (r270.x, r270.y, r270.width, r270.height),
            (0.2, 0.8, 0.2, 0.1)
        );
    }

    #[test]
    fn a_panic_in_the_reader_is_contained() {
        let e = error_of(guard::<()>(|| panic!("PDFium meledak")));
        assert_eq!((e.status, e.code), (422, "document_decode_failed"));
        assert_eq!(e.details["reason"], "pdf_parser_failed");
        assert!(!e.message.contains("meledak"));
        assert_eq!(guard(|| Ok(3)).unwrap(), 3);
    }
}
