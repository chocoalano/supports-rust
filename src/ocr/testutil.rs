//! Mesin OCR dan pembaca PDF tiruan untuk uji layanan (`ocr::service`) dan rute (`http::ocr`):
//! yang dibaca mesin dan isi tiap halaman PDF diskrip oleh uji, dan tiap pemakaian dihitung.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::error::ApiError;
use crate::ocr::imaging::{GrayImage, encode_png};
use crate::ocr::layout::{BoxOut, LineOut, Word, WordOut};
use crate::ocr::pdf::{NativePage, PageInfo, PdfSource};
use crate::ocr::service::{PdfReader, Recognizer};
use crate::ocr::tesseract::Readiness;

pub const FAKE_VERSION: &str = "5.5.0-fake";

type ReadFn = dyn Fn(&GrayImage, &AtomicBool) -> Result<Vec<Word>, ApiError> + Send + Sync;
type TurnFn = dyn Fn(&GrayImage) -> i32 + Send + Sync;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Satu kata mesin dalam piksel gambar yang dibaca.
pub fn word(text: &str, confidence: Option<f64>, left: i32, top: i32, line: i32) -> Word {
    Word {
        text: text.to_string(),
        confidence,
        left,
        top,
        w: 20,
        h: 10,
        block: 1,
        para: 1,
        line,
    }
}

/// Tesseract tiruan. Bawaan: bahasa `eng`, `ind`, `osd` terpasang, siap, tidak memutar, dan
/// setiap gambar dibaca sebagai "HELLO WORLD" dengan keyakinan 0.9.
pub struct FakeEngine {
    pub installed: Mutex<HashSet<String>>,
    pub readiness: Mutex<Readiness>,
    read: Box<ReadFn>,
    turn: Box<TurnFn>,
    /// Lebar tiap gambar yang dibaca, sesuai urutan.
    pub widths: Mutex<Vec<usize>>,
    pub reads: AtomicUsize,
    pub turns: AtomicUsize,
    pub asked_ready: AtomicUsize,
    pub asked_installed: AtomicUsize,
}

impl Default for FakeEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeEngine {
    pub fn new() -> FakeEngine {
        FakeEngine {
            installed: Mutex::new(["eng", "ind", "osd"].map(String::from).into()),
            readiness: Mutex::new(Readiness {
                ready: true,
                reason: None,
            }),
            read: Box::new(|_, _| {
                Ok(vec![
                    word("HELLO", Some(0.9), 10, 10, 1),
                    word("WORLD", Some(0.9), 40, 10, 1),
                ])
            }),
            turn: Box::new(|_| 0),
            widths: Mutex::new(Vec::new()),
            reads: AtomicUsize::new(0),
            turns: AtomicUsize::new(0),
            asked_ready: AtomicUsize::new(0),
            asked_installed: AtomicUsize::new(0),
        }
    }

    pub fn reading(
        mut self,
        read: impl Fn(&GrayImage, &AtomicBool) -> Result<Vec<Word>, ApiError> + Send + Sync + 'static,
    ) -> Self {
        self.read = Box::new(read);
        self
    }

    pub fn turning(mut self, turn: impl Fn(&GrayImage) -> i32 + Send + Sync + 'static) -> Self {
        self.turn = Box::new(turn);
        self
    }

    pub fn with_languages(self, codes: &[&str]) -> Self {
        *lock(&self.installed) = codes.iter().map(|c| c.to_string()).collect();
        self
    }

    pub fn count(n: &AtomicUsize) -> usize {
        n.load(Ordering::SeqCst)
    }
}

impl Recognizer for FakeEngine {
    fn name(&self) -> &'static str {
        "tesseract"
    }

    fn version(&self) -> String {
        FAKE_VERSION.to_string()
    }

    fn ready(&self) -> Readiness {
        self.asked_ready.fetch_add(1, Ordering::SeqCst);
        lock(&self.readiness).clone()
    }

    fn installed_languages(&self) -> Result<HashSet<String>, ApiError> {
        self.asked_installed.fetch_add(1, Ordering::SeqCst);
        Ok(lock(&self.installed).clone())
    }

    fn recognize(
        &self,
        gray: &GrayImage,
        _langs: &[String],
        _psm: u8,
        cancel: &AtomicBool,
    ) -> Result<Vec<Word>, ApiError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        lock(&self.widths).push(gray.w);
        (self.read)(gray, cancel)
    }

    fn detect_rotation(&self, gray: &GrayImage, _cancel: &AtomicBool) -> Result<i32, ApiError> {
        self.turns.fetch_add(1, Ordering::SeqCst);
        Ok((self.turn)(gray))
    }
}

/// Mesin yang "membaca" seperti proses anak yang lama: menunggu sampai bendera berhenti dipasang
/// (paling lama `limit`), lalu menjawab seperti Tesseract yang dibunuh.
pub fn waits_for_cancel(limit: Duration) -> FakeEngine {
    FakeEngine::new().reading(move |_, cancel| {
        let until = std::time::Instant::now() + limit;
        while !cancel.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= until {
                return Ok(Vec::new());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(crate::face::errors::client_disconnected())
    })
}

/// Satu halaman PDF tiruan. `picture` adalah hasil render-nya (ukurannya membedakan halaman bagi
/// mesin tiruan), `broken` membuat `info` gagal.
#[derive(Clone)]
pub struct FakePage {
    pub info: PageInfo,
    pub native: NativePage,
    pub picture: GrayImage,
    pub broken: bool,
}

/// Halaman Letter (612 x 792 pt) tanpa gambar dan tanpa lapisan teks; gambar render-nya
/// `100 + nomor` piksel lebarnya.
pub fn scanned(number: usize) -> FakePage {
    let mut picture = GrayImage::new(100 + number, 50);
    picture.pix.fill(255);
    FakePage {
        info: PageInfo {
            width_pt: 612.0,
            height_pt: 792.0,
            image_coverage: 1.0,
        },
        native: NativePage {
            lines: Vec::new(),
            visible: 0,
            boxed: true,
        },
        picture,
        broken: false,
    }
}

/// Halaman dengan lapisan teks `lines` (tiap kata berkotak bila `boxed`).
pub fn digital(number: usize, lines: &[&str], boxed: bool) -> FakePage {
    let mut page = scanned(number);
    page.info.image_coverage = 0.0;
    page.native = native(lines, boxed);
    page
}

pub fn native(lines: &[&str], boxed: bool) -> NativePage {
    let mut visible = 0;
    let out: Vec<LineOut> = lines
        .iter()
        .enumerate()
        .map(|(i, text)| {
            visible += text.chars().filter(|c| !c.is_whitespace()).count();
            let words: Vec<WordOut> = text
                .split_whitespace()
                .enumerate()
                .map(|(j, w)| WordOut {
                    index: j,
                    text: w.to_string(),
                    confidence: None,
                    bounding_box: boxed.then_some(BoxOut {
                        x: 0.1 * j as f64,
                        y: 0.05 * i as f64,
                        width: 0.08,
                        height: 0.02,
                    }),
                })
                .collect();
            LineOut {
                index: i,
                text: text.to_string(),
                confidence: None,
                bounding_box: words.first().and_then(|w| w.bounding_box.clone()),
                words,
            }
        })
        .collect();
    NativePage {
        lines: out,
        visible,
        boxed,
    }
}

/// Satu render yang diminta: indeks halaman, dpi, dan jumlah kotak yang dicat putih.
pub type Render = (usize, u32, usize);

#[derive(Default)]
struct Shared {
    pages: Vec<FakePage>,
    renders: Mutex<Vec<Render>>,
    natives: AtomicUsize,
}

/// PDFium tiruan: setiap berkas yang dibuka adalah dokumen `pages`.
pub struct FakePdf {
    shared: Arc<Shared>,
    pub problem: Mutex<Option<&'static str>>,
    pub open_error: Mutex<Option<ApiError>>,
    /// Berkas yang dibuka dan izin direktorinya saat itu (`mode & 0o777`).
    pub opened: Mutex<Vec<(PathBuf, u32)>>,
    pub asked_problem: AtomicUsize,
}

impl FakePdf {
    pub fn new(pages: Vec<FakePage>) -> FakePdf {
        FakePdf {
            shared: Arc::new(Shared {
                pages,
                ..Shared::default()
            }),
            problem: Mutex::new(None),
            open_error: Mutex::new(None),
            opened: Mutex::new(Vec::new()),
            asked_problem: AtomicUsize::new(0),
        }
    }

    pub fn renders(&self) -> Vec<Render> {
        lock(&self.shared.renders).clone()
    }

    pub fn natives(&self) -> usize {
        self.shared.natives.load(Ordering::SeqCst)
    }
}

struct FakeDoc(Arc<Shared>);

impl PdfReader for FakePdf {
    fn open(&self, path: &Path) -> Result<Box<dyn PdfSource>, ApiError> {
        use std::os::unix::fs::PermissionsExt;
        let mode = path
            .parent()
            .and_then(|d| std::fs::metadata(d).ok())
            .map_or(0, |m| m.permissions().mode() & 0o777);
        lock(&self.opened).push((path.to_path_buf(), mode));
        if let Some(e) = lock(&self.open_error).clone() {
            return Err(e);
        }
        Ok(Box::new(FakeDoc(self.shared.clone())))
    }

    fn problem(&self) -> Option<&'static str> {
        self.asked_problem.fetch_add(1, Ordering::SeqCst);
        *lock(&self.problem)
    }
}

impl PdfSource for FakeDoc {
    fn page_count(&self) -> usize {
        self.0.pages.len()
    }

    fn info(&self, index: usize) -> Result<PageInfo, ApiError> {
        let page = &self.0.pages[index];
        if page.broken {
            return Err(crate::ocr::errors::decode_failed(
                "The PDF could not be read.",
            ));
        }
        Ok(page.info)
    }

    fn native(&self, index: usize) -> Result<NativePage, ApiError> {
        self.0.natives.fetch_add(1, Ordering::SeqCst);
        Ok(self.0.pages[index].native.clone())
    }

    fn render(
        &self,
        index: usize,
        dpi: u32,
        white_out: &[BoxOut],
        _max_pixels: i64,
    ) -> Result<GrayImage, ApiError> {
        lock(&self.0.renders).push((index, dpi, white_out.len()));
        Ok(self.0.pages[index].picture.clone())
    }
}

/// PNG abu-abu `w` x `h` yang sah dan putih polos: tidak ada yang diluruskan, jadi mesin tiruan
/// menerima gambar persis berukuran ini (atau diputar).
pub fn png(w: usize, h: usize) -> Vec<u8> {
    let mut g = GrayImage::new(w, h);
    g.pix.fill(255);
    encode_png(&g).expect("PNG uji")
}

/// Derau abu-abu deterministik: halaman yang membuat Tesseract sungguhan sibuk lama.
pub fn noise_png(w: usize, h: usize) -> Vec<u8> {
    let mut g = GrayImage::new(w, h);
    let mut state: u32 = 0x2545_f491;
    for p in &mut g.pix {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *p = (state >> 24) as u8;
    }
    encode_png(&g).expect("PNG uji")
}

/// Tesseract di PATH atau di tempat Homebrew/apt memasangnya.
pub fn find_tesseract() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    dirs.into_iter()
        .map(|d| d.join("tesseract"))
        .find(|p| p.is_file())
}

/// PID proses yang baris perintahnya menyebut `dir` (anak Tesseract membawa jalur gambarnya).
pub fn processes_mentioning(dir: &Path) -> Vec<u32> {
    let needle = dir.to_string_lossy().into_owned();
    let Ok(out) = std::process::Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,command="])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains(&needle))
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Direktori uji yang dihapus saat dijatuhkan.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "esas-ocr-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(std::fs::canonicalize(&dir).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Isi direktori ini (nama saja).
    pub fn entries(&self) -> Vec<String> {
        std::fs::read_dir(&self.0)
            .map(|d| {
                d.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
