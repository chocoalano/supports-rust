//! Pembungkus Tesseract lewat proses anak yang bisa dibunuh. Port `GO/internal/ocr/tesseract.go`
//! (argumen, `--tessdata-dir`, `parse_tsv`, bukti pemuatan bahasa, kode alasan `ready`).
//!
//! Kode alasan stabil (`REASON_*`) tidak pernah memuat jalur atau pesan mentah mesin; yang dikatakan
//! Tesseract bisa mengutip dokumen, jadi tidak satu pun disimpan atau dicatat.

use std::collections::{HashMap, HashSet};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::OcrSettings;
use crate::error::ApiError;
use crate::face::errors::client_disconnected;
use crate::ocr::errors::{
    MAX_IMAGE_SIDE, engine_failed, image_side_too_long, language_data_missing, unavailable,
};
use crate::ocr::imaging::{GrayImage, encode_png};
use crate::ocr::layout::{Word, round};
use crate::ocr::process::{self, Output, ProcessError, ProcessSpec};

pub const REASON_NOT_INSTALLED: &str = "engine_not_installed";
pub const REASON_FAILED_TO_RUN: &str = "engine_failed_to_run";
pub const REASON_LANG_MISSING: &str = "language_data_missing";
pub const REASON_LANG_UNREADABLE: &str = "language_data_unreadable";
pub const REASON_LANG_NOT_LOADABLE: &str = "language_data_not_loadable";
pub const REASON_TEMP_DIR: &str = "temp_dir_unusable";
pub const REASON_OSD_MISSING: &str = "orientation_data_missing";
pub const REASON_OSD_NOT_LOADABLE: &str = "orientation_data_not_loadable";

const LANGUAGE_CACHE: Duration = Duration::from_secs(30);
const LOAD_PROOF_KEEP: Duration = Duration::from_secs(5 * 60);
const LOAD_PROOF_TIMEOUT: Duration = Duration::from_secs(30);
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
const LIST_LANGS_TIMEOUT: Duration = Duration::from_secs(15);
/// Awalan yang sama dengan baseline: sapuan boot mengenalinya.
const WORKDIR_PREFIX: &str = "fsa-ocr-";
const MAX_ENGINE_OUT_BYTES: usize = 64 << 20;
/// Panduan Tesseract sendiri.
const MIN_ORIENTATION_CONFIDENCE: f64 = 2.0;
/// Mode segmentasi yang dipakai layanan: halaman (3), blok (6), satu baris (7), satu kata (8).
const SEGMENTATION_MODES: [u8; 4] = [3, 6, 7, 8];

/// Tidak pernah terpasang: untuk pemanggilan yang tidak bisa dibatalkan (versi, kesiapan).
static NEVER: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Readiness {
    pub ready: bool,
    /// Kode stabil. `ready` dengan alasan berarti "membaca dokumen, tetapi tidak sesuai
    /// konfigurasi"; tidak `ready` selalu punya kode.
    pub reason: Option<String>,
}

struct Proof {
    sig: String,
    at: Instant,
    loaded: bool,
}

#[derive(Default)]
struct State {
    version: Option<String>,
    langs: Option<(HashSet<String>, Instant)>,
    data_dir: Option<PathBuf>,
    proofs: HashMap<String, Proof>,
}

pub struct Tesseract {
    cfg: OcrSettings,
    /// Satu penyelidikan pada satu waktu; sisanya menemukan jawaban tersimpan.
    asking: Mutex<()>,
    state: Mutex<State>,
}

/// Mengapa mesin tidak bisa ditanya: kode stabil, atau pembatalan oleh pemanggil.
struct Unaskable {
    reason: &'static str,
    cancelled: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Tesseract {
    pub fn new(cfg: OcrSettings) -> Tesseract {
        Tesseract {
            cfg,
            asking: Mutex::new(()),
            state: Mutex::new(State::default()),
        }
    }

    pub fn name(&self) -> &'static str {
        "tesseract"
    }

    fn env(&self) -> Vec<(String, String)> {
        let n = self.cfg.engine_threads.to_string();
        // Satu utas OpenMP per halaman: konkurensi datang dari permintaan, yang dibatasi gerbang.
        process::safe_env(&[
            ("LC_ALL", "C".to_string()),
            ("OMP_THREAD_LIMIT", n.clone()),
            ("OMP_NUM_THREADS", n),
        ])
    }

    fn tessdata(&self) -> Vec<String> {
        match &self.cfg.tessdata_dir {
            None => Vec::new(),
            Some(dir) => {
                // Anak bekerja di direktori miliknya sendiri.
                let abs = std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
                vec![
                    "--tessdata-dir".to_string(),
                    abs.to_string_lossy().into_owned(),
                ]
            }
        }
    }

    fn plain(
        &self,
        args: Vec<String>,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Output, ProcessError> {
        process::run(
            ProcessSpec {
                path: self.cfg.tesseract_binary.clone(),
                args,
                env: self.env(),
                timeout,
                ..Default::default()
            },
            cancel,
        )
    }

    /// Versi mesin, atau "unknown".
    pub fn version(&self) -> String {
        if let Some(v) = lock(&self.state).version.clone() {
            return v;
        }
        let _asking = lock(&self.asking);
        let found = self
            .plain(vec!["--version".into()], VERSION_TIMEOUT, &NEVER)
            .ok()
            .and_then(|out| {
                let mut all = out.stdout;
                all.extend_from_slice(&out.stderr);
                let text = String::from_utf8_lossy(&all).into_owned();
                find_version(text.lines().next().unwrap_or(""))
            })
            .unwrap_or_else(|| "unknown".to_string());
        lock(&self.state).version = Some(found.clone());
        found
    }

    /// Bahasa terpasang menurut `--list-langs`, disimpan sebentar supaya bahasa yang baru
    /// dipasang terlihat.
    pub fn installed_languages(&self) -> Result<HashSet<String>, ApiError> {
        self.installed(&NEVER)
    }

    fn installed(&self, cancel: &AtomicBool) -> Result<HashSet<String>, ApiError> {
        self.languages(cancel).map_err(|u| {
            if u.cancelled {
                client_disconnected()
            } else if u.reason == REASON_NOT_INSTALLED {
                unavailable("The OCR engine is not installed on this server.", u.reason)
            } else {
                unavailable("The OCR engine could not be started.", u.reason)
            }
        })
    }

    fn languages(&self, cancel: &AtomicBool) -> Result<HashSet<String>, Unaskable> {
        if let Some((langs, at)) = &lock(&self.state).langs
            && at.elapsed() < LANGUAGE_CACHE
        {
            return Ok(langs.clone());
        }
        let _asking = lock(&self.asking);
        self.ask_languages(cancel)
    }

    fn ask_languages(&self, cancel: &AtomicBool) -> Result<HashSet<String>, Unaskable> {
        let mut args = vec!["--list-langs".to_string()];
        args.extend(self.tessdata());
        let out = self
            .plain(args, LIST_LANGS_TIMEOUT, cancel)
            .map_err(|e| Unaskable {
                reason: reason_of(e),
                cancelled: e == ProcessError::Cancelled,
            })?;
        if out.exit_code != 0 {
            return Err(Unaskable {
                reason: REASON_FAILED_TO_RUN,
                cancelled: false,
            });
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let mut lines = text.split('\n');
        let dir = lines.next().and_then(header_dir);
        let langs: HashSet<String> = lines
            .map(str::trim)
            .filter(|l| language_ok(l))
            .map(str::to_string)
            .collect();
        let mut st = lock(&self.state);
        st.langs = Some((langs.clone(), Instant::now()));
        st.data_dir = dir;
        Ok(langs)
    }

    /// Apakah dokumen bisa dibaca sekarang: bukan sekadar berkas bernama benar ada. Tiap bahasa
    /// bawaan diminta memuat sekali, dan diulang hanya bila berkasnya berubah.
    pub fn ready(&self) -> Readiness {
        if let Some(reason) = workdir_problem(self.cfg.temp_dir.as_deref()) {
            return not_ready(reason);
        }
        let installed = match self.languages(&NEVER) {
            Ok(l) => l,
            Err(u) => return not_ready(u.reason),
        };
        let mut wanted = self.cfg.default_langs.clone();
        wanted.sort();
        if wanted.iter().any(|c| !installed.contains(c)) {
            return not_ready(REASON_LANG_MISSING);
        }
        if wanted.iter().any(|c| self.unreadable(c)) {
            return not_ready(REASON_LANG_UNREADABLE);
        }
        for c in &wanted {
            if let Some(p) = self.load_problem(c, &NEVER) {
                return not_ready(&p);
            }
        }
        Readiness {
            ready: true,
            reason: self.orientation_problem(&installed).map(|r| r.to_string()),
        }
    }

    fn orientation_problem(&self, installed: &HashSet<String>) -> Option<&'static str> {
        if !self.cfg.auto_rotate {
            return None;
        }
        if !installed.contains("osd") {
            return Some(REASON_OSD_MISSING);
        }
        if self.unreadable("osd") || self.load_problem("osd", &NEVER).is_some() {
            return Some(REASON_OSD_NOT_LOADABLE);
        }
        None
    }

    fn data_file(&self, code: &str) -> Option<PathBuf> {
        let dir = self
            .cfg
            .tessdata_dir
            .clone()
            .or_else(|| lock(&self.state).data_dir.clone())?;
        Some(dir.join(format!("{code}.traineddata")))
    }

    fn unreadable(&self, code: &str) -> bool {
        let Some(f) = self.data_file(code) else {
            return false;
        };
        if !fs::metadata(&f).map(|m| m.is_file()).unwrap_or(false) {
            return false;
        }
        fs::File::open(&f).is_err()
    }

    fn load_problem(&self, code: &str, cancel: &AtomicBool) -> Option<String> {
        if !language_ok(code) {
            return Some(REASON_LANG_NOT_LOADABLE.into());
        }
        let sig = self
            .data_file(code)
            .and_then(|f| fs::metadata(f).ok())
            .map(|m| {
                let nanos = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                format!("{}/{nanos}", m.len())
            })
            .unwrap_or_default();
        if let Some(known) = lock(&self.state).proofs.get(code)
            && known.sig == sig
        {
            let age = known.at.elapsed();
            let kept = !sig.is_empty() || age < LOAD_PROOF_KEEP;
            if (known.loaded && kept) || (!known.loaded && age < LANGUAGE_CACHE) {
                return if known.loaded {
                    None
                } else {
                    Some(REASON_LANG_NOT_LOADABLE.into())
                };
            }
        }
        let mut opts: Vec<String> = ["-l", code, "--psm", "6"].map(String::from).to_vec();
        opts.extend(self.tessdata());
        let out = match self.run(&opts, &blank_png(), LOAD_PROOF_TIMEOUT, cancel) {
            Ok(o) => o,
            Err(e) => {
                // Tidak menjawab bukan putusan atas datanya.
                return Some(
                    e.details
                        .get("reason")
                        .and_then(|r| r.as_str())
                        .unwrap_or(REASON_FAILED_TO_RUN)
                        .to_string(),
                );
            }
        };
        let loaded = out.exit_code == 0 && !load_failure(&String::from_utf8_lossy(&out.stderr));
        lock(&self.state).proofs.insert(
            code.to_string(),
            Proof {
                sig,
                at: Instant::now(),
                loaded,
            },
        );
        if loaded {
            None
        } else {
            Some(REASON_LANG_NOT_LOADABLE.into())
        }
    }

    /// Membaca gambar tegak. `langs` sudah divalidasi terhadap daftar izin dan diperiksa lagi di
    /// sini; `psm` dari daftar tetap, tidak pernah teks dari pemanggil.
    pub fn recognize(
        &self,
        gray: &GrayImage,
        langs: &[String],
        psm: u8,
        cancel: &AtomicBool,
    ) -> Result<Vec<Word>, ApiError> {
        if langs.iter().any(|l| !language_ok(l)) {
            return Err(engine_failed("Invalid language code."));
        }
        if !SEGMENTATION_MODES.contains(&psm) {
            return Err(engine_failed("Invalid segmentation mode."));
        }
        if gray.w.max(gray.h) > MAX_IMAGE_SIDE {
            return Err(image_side_too_long());
        }
        let picture = encode_png(gray)?;
        // `-c tessedit_create_tsv=1`, bukan konfigurasi `tsv`: itu berkas di tessdata/configs,
        // yang tidak dimiliki direktori berisi data bahasa saja.
        let mut opts = vec![
            "-l".to_string(),
            langs.join("+"),
            "--psm".to_string(),
            psm.to_string(),
        ];
        opts.extend(self.tessdata());
        opts.extend(["-c".to_string(), "tessedit_create_tsv=1".to_string()]);
        let out = self.run(&opts, &picture, Duration::ZERO, cancel)?;
        if out.exit_code != 0 {
            let text = String::from_utf8_lossy(&out.stderr);
            if load_failure(&text) {
                // Yang ditemukan sebuah permintaan mengalahkan bukti sebelumnya.
                let mut st = lock(&self.state);
                st.langs = None;
                st.proofs.clear();
                return Err(language_data_missing());
            }
            if text.contains("Image too large") {
                return Err(image_side_too_long());
            }
            // Yang dikatakan Tesseract bisa mengutip dokumen: tidak satu pun disimpan.
            return Err(engine_failed(
                "The OCR engine could not read this document.",
            ));
        }
        let tsv = String::from_utf8_lossy(&out.stdout);
        Ok(parse_tsv(&tsv, gray.w as i32, gray.h as i32))
    }

    /// Derajat searah jarum jam yang menegakkan gambar; 0 bila tidak bisa memastikan.
    pub fn detect_rotation(&self, gray: &GrayImage, cancel: &AtomicBool) -> Result<i32, ApiError> {
        if gray.w.max(gray.h) > MAX_IMAGE_SIDE {
            return Ok(0); // pembacaan berikutnya yang menjelaskan
        }
        let picture = encode_png(gray)?;
        let mut opts: Vec<String> = ["--psm", "0", "-l", "osd"].map(String::from).to_vec();
        opts.extend(self.tessdata());
        let out = self.run(&opts, &picture, Duration::ZERO, cancel)?;
        if out.exit_code != 0 {
            return Ok(0); // "terlalu sedikit karakter": begitu halaman tanpa teks menjawab
        }
        Ok(parse_rotation(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Menaruh gambar di direktori pribadi milik pemanggilan ini dan menghapusnya bagaimanapun
    /// pemanggilan berakhir. Galatnya yang dihadapi pemanggil.
    fn run(
        &self,
        opts: &[String],
        payload: &[u8],
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Output, ApiError> {
        let unusable = || {
            unavailable(
                "The OCR working directory cannot be used on this server.",
                REASON_TEMP_DIR,
            )
        };
        let dir = PrivateDir::new(self.cfg.temp_dir.as_deref(), "page-").map_err(|_| unusable())?;
        let pic = dir.path().join("page.png");
        write_private(&pic, payload).map_err(|_| unusable())?;
        let mut args = vec![pic.to_string_lossy().into_owned(), "stdout".to_string()];
        args.extend_from_slice(opts);
        let res = process::run(
            ProcessSpec {
                path: self.cfg.tesseract_binary.clone(),
                args,
                dir: Some(dir.path().to_path_buf()),
                env: self.env(),
                timeout,
                max_output: MAX_ENGINE_OUT_BYTES,
                ..Default::default()
            },
            cancel,
        );
        match res {
            Ok(out) => Ok(out),
            Err(ProcessError::Cancelled) => Err(client_disconnected()),
            Err(ProcessError::NotFound) => Err(unavailable(
                "The OCR engine is not installed on this server.",
                REASON_NOT_INSTALLED,
            )),
            Err(ProcessError::OutputLimit) => Err(engine_failed(
                "The OCR engine could not read this document.",
            )),
            Err(_) => Err(unavailable(
                "The OCR engine could not be started.",
                REASON_FAILED_TO_RUN,
            )),
        }
    }
}

fn not_ready(reason: &str) -> Readiness {
    Readiness {
        ready: false,
        reason: Some(reason.to_string()),
    }
}

fn reason_of(e: ProcessError) -> &'static str {
    if e == ProcessError::NotFound {
        REASON_NOT_INSTALLED
    } else {
        REASON_FAILED_TO_RUN
    }
}

fn load_failure(stderr: &str) -> bool {
    stderr.contains("Failed loading language") || stderr.contains("Error opening data file")
}

/// `^[a-z]{3}(?:_[a-z]{2,8})?$`
fn language_ok(code: &str) -> bool {
    let lower = |s: &str| s.bytes().all(|b| b.is_ascii_lowercase());
    match code.split_once('_') {
        None => code.len() == 3 && lower(code),
        Some((a, b)) => a.len() == 3 && lower(a) && (2..=8).contains(&b.len()) && lower(b),
    }
}

/// `(\d+\.\d+(?:\.\d+)?\S*)`, kecocokan paling kiri.
fn find_version(line: &str) -> Option<String> {
    let b = line.as_bytes();
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    for start in 0..b.len() {
        let a = digits(start);
        if a == 0 || b.get(start + a) != Some(&b'.') {
            continue;
        }
        let c = digits(start + a + 1);
        if c == 0 {
            continue;
        }
        let mut end = start + a + 1 + c;
        while end < b.len() && !(b[end] as char).is_ascii_whitespace() {
            end += 1;
        }
        return Some(String::from_utf8_lossy(&b[start..end]).into_owned());
    }
    None
}

/// Direktori di antara tanda kutip pertama dan terakhir baris pertama `--list-langs`.
fn header_dir(line: &str) -> Option<PathBuf> {
    let first = line.find('"')?;
    let last = line.rfind('"')?;
    (last > first + 1).then(|| PathBuf::from(&line[first + 1..last]))
}

fn parse_rotation(osd: &str) -> i32 {
    let field = |key: &str| {
        osd.lines().find_map(|l| {
            l.strip_prefix(key)
                .map(|rest| rest.trim_start_matches(char::is_whitespace))
        })
    };
    let leading = |s: &str, dotted: bool| {
        s.chars()
            .take_while(|c| c.is_ascii_digit() || (dotted && *c == '.'))
            .collect::<String>()
    };
    let (Some(rotate), Some(conf)) = (field("Rotate:"), field("Orientation confidence:")) else {
        return 0;
    };
    let (rotate, conf) = (leading(rotate, false), leading(conf, true));
    let (Ok(degrees), Ok(figure)) = (rotate.parse::<i64>(), conf.parse::<f64>()) else {
        return 0;
    };
    let degrees = degrees % 360;
    if degrees % 90 != 0 || figure < MIN_ORIENTATION_CONFIDENCE {
        return 0;
    }
    degrees as i32
}

/// Kata baris level 5 saja, bila teksnya tercetak, sesuai urutan (urutan baca). Kepercayaan
/// 0-100 menjadi 0-1 dibulatkan 4 angka, -1 menjadi `None`; kotak di luar gambar dijepit, tidak
/// dipercaya. Baris rusak dilewati; tidak pernah panik.
pub fn parse_tsv(tsv: &str, page_w: i32, page_h: i32) -> Vec<Word> {
    let clamp = |v: i64, lo: i64, hi: i64| v.min(hi).max(lo);
    let mut words = Vec::new();
    for row in tsv.split('\n').skip(1) {
        let c: Vec<&str> = row.trim_end_matches('\r').split('\t').collect();
        if c.len() < 12 || c[0] != "5" {
            continue;
        }
        let text: String = c[11].chars().filter(|&ch| printable(ch)).collect();
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let mut n = [0i64; 7];
        let mut ok = true;
        for (slot, col) in n.iter_mut().zip([2, 3, 4, 6, 7, 8, 9]) {
            match c[col].parse::<i64>() {
                Ok(v) => *slot = v,
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        let Ok(fig) = c[10].parse::<f64>() else {
            continue;
        };
        if !ok {
            continue;
        }
        let confidence = (0.0..=100.0).contains(&fig).then(|| round(fig / 100.0, 4));
        let (pw, ph) = (i64::from(page_w), i64::from(page_h));
        let left = clamp(n[3], 0, pw);
        let top = clamp(n[4], 0, ph);
        let w = clamp(n[5], 0, pw - left);
        let h = clamp(n[6], 0, ph - top);
        let small = |v: i64| i32::try_from(v).ok();
        let (Some(block), Some(para), Some(line)) = (small(n[0]), small(n[1]), small(n[2])) else {
            continue;
        };
        words.push(Word {
            text: text.to_string(),
            confidence,
            left: left as i32,
            top: top as i32,
            w: w as i32,
            h: h as i32,
            block,
            para,
            line,
        });
    }
    words
}

/// `unicode.IsPrint` Go: huruf, tanda, angka, simbol, dan hanya spasi ASCII. Karakter kendali,
/// pemformat (Cf), spasi lain, dan area pribadi dibuang.
fn printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    !matches!(
        c as u32,
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x180E
            | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F
            | 0xFEFF | 0xFFF9..=0xFFFB
            | 0xE000..=0xF8FF | 0xF0000..=0x10FFFF
            | 0xFDD0..=0xFDEF
    ) && (c as u32 & 0xFFFE) != 0xFFFE
}

/// Gambar putih kecil: yang "dibaca" bahasa untuk membuktikan ia termuat.
fn blank_png() -> Vec<u8> {
    let (w, h) = (64, 32);
    let mut g = GrayImage::new(w, h);
    g.pix.fill(0xff);
    encode_png(&g).unwrap_or_default()
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    // Windows: direktori kerja di bawah profil pemakai sudah tertutup bagi pemakai lain.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(data)
}

/// Direktori kerja baru yang hanya bisa dimasuki pemakai ini (0700) di bawah `dir` (`None` =
/// milik sistem), dihapus beserta isinya di `Drop`. Jalur nyata dipakai, tautan diikuti:
/// pustaka citra Tesseract menulis ulang jalur /tmp di macOS.
pub struct PrivateDir {
    path: PathBuf,
}

impl PrivateDir {
    pub fn new(dir: Option<&Path>, kind: &str) -> Result<PrivateDir, &'static str> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = dir
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        let root = fs::canonicalize(base).map_err(|_| REASON_TEMP_DIR)?;
        for _ in 0..100 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let name = format!(
                "{WORKDIR_PREFIX}{kind}{:x}{:x}{:x}",
                std::process::id(),
                nanos,
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let path = root.join(name);
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            builder.mode(0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(PrivateDir { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(REASON_TEMP_DIR),
            }
        }
        Err(REASON_TEMP_DIR)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// `temp_dir_unusable` bila direktori kerja sebuah permintaan tidak bisa dibuat. Dicari tahu
/// dengan membuat dan menghapusnya: bit izin tidak mengatakan apa yang ditolak mount baca-saja
/// atau kotak pasir.
pub fn workdir_problem(dir: Option<&Path>) -> Option<&'static str> {
    PrivateDir::new(dir, "probe-").err()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::config::Settings;
    use std::os::unix::fs::PermissionsExt;

    const TSV: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
        4\t1\t1\t1\t1\t0\t5\t5\t90\t20\t-1\t\n\
        5\t1\t1\t1\t1\t1\t10\t20\t30\t15\t96.123456\tHello\n\
        5\t1\t1\t1\t1\t2\t45\t20\t300\t15\t-1\tWorld\n\
        5\t1\t1\t1\t2\t1\t10\t40\t30\t15\t80\t   \n\
        5\t1\t1\t1\t2\t2\tx\t40\t30\t15\t80\tBad\n";

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esas-tess-{tag}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn settings(tmp: &Path, binary: &str) -> OcrSettings {
        let map: HashMap<String, String> = [
            ("FSA_OCR_ENABLED", "true"),
            ("FSA_OCR_DEFAULT_LANGUAGES", "eng"),
            ("FSA_OCR_ALLOWED_LANGUAGES", "eng"),
            ("FSA_OCR_TESSERACT_BINARY", binary),
            ("FSA_OCR_TEMP_DIR", &tmp.to_string_lossy()),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
            .unwrap()
            .ocr
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(WORKDIR_PREFIX)
            })
            .count()
    }

    #[test]
    fn tsv_rows_become_words_with_fraction_boxes() {
        let w = parse_tsv(TSV, 100, 60);
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(w[0].text, "Hello");
        assert_eq!(w[0].confidence, Some(0.9612));
        assert_eq!((w[0].block, w[0].para, w[0].line), (1, 1, 1));
        assert_eq!((w[0].left, w[0].top, w[0].w, w[0].h), (10, 20, 30, 15));
        // Kotak keluar halaman dijepit, -1 menjadi tanpa kepercayaan.
        assert_eq!(w[1].confidence, None);
        assert_eq!((w[1].left, w[1].w), (45, 55));
    }

    #[test]
    fn tsv_with_garbage_rows_does_not_panic() {
        let garbage = [
            "",
            "\n\n\n",
            "header only",
            "h\n5",
            "h\n5\t\t\t\t\t\t\t\t\t\t\t",
            "h\n5\t1\t1\t1\t1\t1\t-9\t-9\t-9\t-9\t50\tx",
            "h\n5\t1\t1\t1\t1\t1\t99999999999999999999\t0\t0\t0\t50\tx",
            "h\n5\t99999999999\t1\t1\t1\t1\t0\t0\t1\t1\t50\tx",
            "h\n5\t1\t1\t1\t1\t1\t0\t0\t1\t1\tNaN\tx",
            "h\n5\t1\t1\t1\t1\t1\t0\t0\t1\t1\t1e999\tx",
            "h\n5\t1\t1\t1\t1\t1\t0\t0\t1\t1\t50\t\u{0}\u{7}\u{200b}",
            "h\r\n5\t1\t1\t1\t1\t1\t0\t0\t1\t1\t50\tok\r\n",
            "h\n5\t1\t1\t1\t1\t1\t0\t0\t1\t1\t50\t\u{ffff}",
        ];
        for g in garbage {
            let _ = parse_tsv(g, 100, 60);
            let _ = parse_tsv(g, 0, 0);
            let _ = parse_tsv(g, -5, -5);
        }
        let w = parse_tsv(garbage[11], 100, 60);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].text, "ok");
        // Kepercayaan di luar 0..100 menjadi tanpa kepercayaan; tepi jatuh di dalam.
        let w = parse_tsv(garbage[9], 100, 60);
        assert_eq!(w[0].confidence, None);
        let w = parse_tsv("h\n5\t1\t1\t1\t1\t1\t0\t0\t1\t1\t100\tx", 10, 10);
        assert_eq!(w[0].confidence, Some(1.0));
    }

    #[test]
    fn version_and_header_are_read_like_the_baseline() {
        assert_eq!(find_version("tesseract 5.5.5").as_deref(), Some("5.5.5"));
        assert_eq!(
            find_version("tesseract v4.1.1-rc2 x").as_deref(),
            Some("4.1.1-rc2")
        );
        assert_eq!(find_version("tesseract 5").as_deref(), None);
        assert_eq!(
            header_dir("List of available languages in \"/opt/x y/tessdata/\" (2):"),
            Some(PathBuf::from("/opt/x y/tessdata/"))
        );
        assert_eq!(header_dir("no quotes"), None);
    }

    #[test]
    fn language_codes_are_the_baseline_shape() {
        for ok in ["eng", "ind", "chi_sim", "osd"] {
            assert!(language_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "en",
            "ENG",
            "eng; rm -rf",
            "eng+ind",
            "eng_",
            "../eng",
            "eng_a",
            "eng\n",
        ] {
            assert!(!language_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn rotation_needs_both_fields_and_enough_confidence() {
        let osd = |rot: &str, conf: &str| {
            format!(
                "Page number: 0\nOrientation in degrees: 90\nRotate: {rot}\nOrientation confidence: {conf}\n"
            )
        };
        assert_eq!(parse_rotation(&osd("270", "5.63")), 270);
        assert_eq!(parse_rotation(&osd("90", "1.99")), 0);
        assert_eq!(parse_rotation(&osd("45", "9.0")), 0);
        assert_eq!(parse_rotation(&osd("450", "9.0")), 90);
        assert_eq!(parse_rotation("Rotate: 90\n"), 0);
        assert_eq!(parse_rotation(""), 0);
    }

    #[test]
    fn private_dir_is_0700_and_removed_on_drop() {
        let tmp = scratch("private");
        let path = {
            let d = PrivateDir::new(Some(&tmp), "page-").unwrap();
            let mode = fs::metadata(d.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
            assert!(
                d.path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("fsa-ocr-page-")
            );
            fs::write(d.path().join("x"), b"y").unwrap();
            d.path().to_path_buf()
        };
        assert!(!path.exists());
        assert_eq!(workdir_problem(Some(&tmp)), None);
        assert_eq!(
            workdir_problem(Some(Path::new("/definitely/not/here"))),
            Some(REASON_TEMP_DIR)
        );
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn missing_binary_is_reported_as_not_installed() {
        let tmp = scratch("missing");
        let t = Tesseract::new(settings(&tmp, "/definitely/not/tesseract"));
        let r = t.ready();
        assert_eq!(
            r,
            Readiness {
                ready: false,
                reason: Some(REASON_NOT_INSTALLED.into())
            }
        );
        let e = t.installed_languages().unwrap_err();
        assert_eq!((e.status, e.code), (503, "ocr_engine_unavailable"));
        assert_eq!(e.details["reason"], REASON_NOT_INSTALLED);
        assert_eq!(t.version(), "unknown");
        let e = t
            .recognize(&GrayImage::new(8, 8), &["eng".into()], 6, &NEVER)
            .unwrap_err();
        assert_eq!(e.details["reason"], REASON_NOT_INSTALLED);
        assert_eq!(leftovers(&tmp), 0);
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn recognize_refuses_bad_input_before_running() {
        let tmp = scratch("refuse");
        let t = Tesseract::new(settings(&tmp, "/definitely/not/tesseract"));
        let g = GrayImage::new(10, 10);
        let code = |gray: &GrayImage, l: &str, psm: u8| {
            t.recognize(gray, &[l.to_string()], psm, &NEVER)
                .unwrap_err()
                .code
        };
        assert_eq!(code(&g, "eng; rm -rf", 6), "ocr_engine_failed");
        assert_eq!(code(&g, "eng", 11), "ocr_engine_failed");
        assert_eq!(code(&g, "eng", 0), "ocr_engine_failed");
        let long = GrayImage {
            w: 40_000,
            h: 1,
            pix: vec![255; 40_000],
        };
        assert_eq!(code(&long, "eng", 6), "payload_too_large");
        assert_eq!(t.detect_rotation(&long, &NEVER).unwrap(), 0);
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn stderr_is_not_in_error_message() {
        // `ls` berlaku sebagai "mesin" yang gagal: ia mengeluh di stderr dengan jalur kerja.
        let tmp = scratch("stderr");
        let t = Tesseract::new(settings(&tmp, "ls"));
        let e = t
            .recognize(&GrayImage::new(8, 8), &["eng".into()], 6, &NEVER)
            .unwrap_err();
        assert_eq!((e.status, e.code), (500, "ocr_engine_failed"));
        let shown = format!("{} {:?}", e.message, e.details);
        for leak in ["No such file", "page.png", "fsa-ocr", "esas-tess", "stdout"] {
            assert!(!shown.contains(leak), "{leak} bocor: {shown}");
        }
        assert_eq!(leftovers(&tmp), 0, "direktori kerja bocor");
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn cancelled_call_reports_client_disconnected_and_cleans_up() {
        let tmp = scratch("cancel");
        let t = Tesseract::new(settings(&tmp, "sleep"));
        // `sleep page.png stdout ...` gagal cepat; yang diuji: dibatalkan sebelum mulai.
        let cancel = AtomicBool::new(true);
        let e = t
            .recognize(&GrayImage::new(8, 8), &["eng".into()], 6, &cancel)
            .unwrap_err();
        assert_eq!((e.status, e.code), (499, "client_disconnected"));
        assert_eq!(leftovers(&tmp), 0);
        fs::remove_dir_all(&tmp).unwrap();
    }
}
