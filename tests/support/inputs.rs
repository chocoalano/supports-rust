//! Pemilihan percobaan LFW dan pembangkit masukan tambahan, semuanya deterministik: perekam dan
//! uji memanggil kode yang sama dan harus menghasilkan byte yang sama persis. Penyandian ulang
//! memakai Rust murni (`image`, `jpeg-encoder`); tidak ada Python, OpenCV, atau berkas gambar
//! yang di-commit.

use std::path::{Path, PathBuf};

use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

/// Benih percobaan LFW dan jumlahnya (sama dengan `GO/scripts/diff_face_image.py`: seed 7).
pub const LFW_SEED: u64 = 7;
pub const LFW_TRIALS: usize = 120;
/// Benih orang dasar untuk masukan tambahan.
pub const EXTRA_SEED: u64 = 11;
/// Kolam percobaan LFW untuk mencari skor dekat ambang: perekam menyaring kolam ini memakai skor
/// Go dan hanya yang terpilih masuk rekaman (`near-<indeks>`).
pub const NEAR_SEED: u64 = 13;
pub const NEAR_POOL: usize = 2000;

/// Pembangkit acak bersemai `splitmix64`, ditulis sendiri supaya urutannya tidak bergantung pada
/// versi pustaka mana pun.
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Bilangan bulat di `0..n` (pengali Lemire tanpa penolakan; biasnya diabaikan untuk n kecil).
    pub fn below(&mut self, n: usize) -> usize {
        assert!(n > 0);
        ((u128::from(self.next_u64()) * n as u128) >> 64) as usize
    }
}

/// Satu percobaan: lima foto rujukan dan satu tangkapan, jalur relatif terhadap `LFW_DIR`.
#[derive(Debug, Clone, PartialEq)]
pub struct Trial {
    pub genuine: bool,
    pub refs: [PathBuf; 5],
    pub capture: PathBuf,
}

/// Foto `.jpg` seseorang, urut nama.
fn photos_of(lfw: &Path, person: &str) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(lfw.join(person))
        .unwrap_or_else(|e| panic!("{}: {e}", lfw.join(person).display()))
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jpg"))
        .collect();
    files.sort();
    files
}

/// `n` percobaan. Aturan meniru skrip Go: orang dengan >= 7 foto, enam foto tanpa pengembalian
/// (lima rujukan lalu tangkapan), percobaan genap genuine (tangkapan = foto keenam orang yang
/// sama) dan ganjil impostor (satu foto acak orang lain). Urutan acaknya `SplitMix64`, bukan
/// milik Python.
pub fn pick_trials(lfw: &Path, seed: u64, n: usize) -> Vec<Trial> {
    let mut names: Vec<String> = std::fs::read_dir(lfw)
        .unwrap_or_else(|e| panic!("{}: {e}", lfw.display()))
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let people: Vec<(String, Vec<String>)> = names
        .into_iter()
        .map(|p| {
            let files = photos_of(lfw, &p);
            (p, files)
        })
        .filter(|(_, files)| !files.is_empty())
        .collect();
    let rich: Vec<usize> = (0..people.len())
        .filter(|&i| people[i].1.len() >= 7)
        .collect();
    assert!(!rich.is_empty(), "tidak ada orang dengan >= 7 foto");
    let mut rng = SplitMix64::new(seed);
    (0..n)
        .map(|t| {
            let p = rich[rng.below(rich.len())];
            let files = &people[p].1;
            // Fisher-Yates parsial: enam indeks berbeda.
            let mut order: Vec<usize> = (0..files.len()).collect();
            for i in 0..6 {
                let j = i + rng.below(order.len() - i);
                order.swap(i, j);
            }
            let pick = |person: usize, file: usize| {
                PathBuf::from(&people[person].0).join(file_of(&people, person, file))
            };
            let refs: [PathBuf; 5] = std::array::from_fn(|i| pick(p, order[i]));
            let genuine = t % 2 == 0;
            let capture = if genuine {
                pick(p, order[5])
            } else {
                let mut q = rng.below(people.len() - 1);
                if q >= p {
                    q += 1;
                }
                let f = rng.below(people[q].1.len());
                pick(q, f)
            };
            Trial {
                genuine,
                refs,
                capture,
            }
        })
        .collect()
}

fn file_of(people: &[(String, Vec<String>)], person: usize, file: usize) -> &str {
    &people[person].1[file]
}

// ---------------------------------------------------------------- permintaan

/// Satu berkas unggahan; jenis isinya diturunkan dari ekstensi nama file (`multipart::body`).
#[derive(Debug, Clone, PartialEq)]
pub struct Upload {
    pub filename: String,
    pub data: Vec<u8>,
}

impl Upload {
    pub fn new(filename: impl Into<String>, data: Vec<u8>) -> Self {
        Self {
            filename: filename.into(),
            data,
        }
    }
}

/// Satu permintaan `/face/verify-image` lengkap dengan keterangannya untuk rekaman.
#[derive(Debug, Clone)]
pub struct Case {
    /// Nama unik, dipakai sebagai kunci rekaman.
    pub name: String,
    /// `lfw` atau nama kelas masukan tambahan.
    pub class: String,
    pub genuine: Option<bool>,
    /// Keterangan tiap rujukan dan tangkapan: jalur LFW relatif, atau `gen:<tag>:<jalur>`.
    pub refs: Vec<String>,
    pub capture: String,
    pub request_refs: Vec<Upload>,
    pub request_capture: Upload,
}

impl Case {
    /// `(Content-Type, badan)` seperti yang dikirim ke layanan mana pun.
    pub fn multipart(&self) -> (String, Vec<u8>) {
        let mut files: Vec<(&str, &str, Vec<u8>)> = self
            .request_refs
            .iter()
            .map(|u| ("images", u.filename.as_str(), u.data.clone()))
            .collect();
        files.push((
            "image",
            self.request_capture.filename.as_str(),
            self.request_capture.data.clone(),
        ));
        super::multipart::body(&[("include_capture", "false")], &files)
    }
}

fn read(lfw: &Path, rel: &Path) -> Vec<u8> {
    std::fs::read(lfw.join(rel)).unwrap_or_else(|e| panic!("{}: {e}", rel.display()))
}

/// Percobaan LFW apa adanya: byte berkas asli dikirim tanpa diubah.
pub fn lfw_cases(lfw: &Path, n: usize) -> Vec<Case> {
    let all: Vec<usize> = (0..n).collect();
    trial_cases(lfw, LFW_SEED, n, &all, "lfw", "lfw")
}

/// Percobaan kolam dekat-ambang bernomor `indices` (lihat `NEAR_POOL`).
pub fn near_cases(lfw: &Path, indices: &[usize]) -> Vec<Case> {
    trial_cases(lfw, NEAR_SEED, NEAR_POOL, indices, "near", "near_threshold")
}

fn trial_cases(
    lfw: &Path,
    seed: u64,
    n: usize,
    indices: &[usize],
    prefix: &str,
    class: &str,
) -> Vec<Case> {
    let trials = pick_trials(lfw, seed, n);
    indices
        .iter()
        .map(|&t| (t, &trials[t]))
        .map(|(t, trial)| Case {
            name: format!("{prefix}-{t:03}"),
            class: class.into(),
            genuine: Some(trial.genuine),
            refs: trial.refs.iter().map(|p| p.display().to_string()).collect(),
            capture: trial.capture.display().to_string(),
            request_refs: trial
                .refs
                .iter()
                .enumerate()
                .map(|(i, p)| Upload::new(format!("ref{i}.jpg"), read(lfw, p)))
                .collect(),
            request_capture: Upload::new("capture.jpg", read(lfw, &trial.capture)),
        })
        .collect()
}

// ----------------------------------------------------------- penyandi masukan

pub fn decode_rgb(bytes: &[u8]) -> RgbImage {
    image::load_from_memory(bytes)
        .expect("foto uji terbaca")
        .to_rgb8()
}

pub fn jpeg(
    img: &RgbImage,
    quality: u8,
    sampling: SamplingFactor,
    progressive: bool,
    orientation: Option<u16>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = Encoder::new(&mut out, quality);
    enc.set_sampling_factor(sampling);
    enc.set_progressive(progressive);
    if let Some(o) = orientation {
        enc.add_exif_metadata(&exif_orientation(o)).unwrap();
    }
    enc.encode(
        img.as_raw(),
        u16::try_from(img.width()).unwrap(),
        u16::try_from(img.height()).unwrap(),
        ColorType::Rgb,
    )
    .unwrap();
    out
}

pub fn jpeg_gray(img: &RgbImage, quality: u8) -> Vec<u8> {
    let gray = image::DynamicImage::ImageRgb8(img.clone()).to_luma8();
    let mut out = Vec::new();
    Encoder::new(&mut out, quality)
        .encode(
            gray.as_raw(),
            u16::try_from(img.width()).unwrap(),
            u16::try_from(img.height()).unwrap(),
            ColorType::Luma,
        )
        .unwrap();
    out
}

/// JPEG baseline 4:2:0, 92: bentuk standar masukan yang disandi ulang.
pub fn jpeg_default(img: &RgbImage) -> Vec<u8> {
    jpeg(img, 92, SamplingFactor::F_2_2, false, None)
}

pub fn png(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

/// PNG RGBA dengan alfa seragam (OpenCV dan `image` sama-sama membuang alfa).
pub fn png_rgba(img: &RgbImage, alpha: u8) -> Vec<u8> {
    let rgba = RgbaImage::from_fn(img.width(), img.height(), |x, y| {
        let Rgb([r, g, b]) = *img.get_pixel(x, y);
        Rgba([r, g, b, alpha])
    });
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    out
}

/// WebP tanpa kehilangan (penyandi lossy butuh pustaka C, tidak dipakai).
pub fn webp_lossless(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

pub fn bmp(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::bmp::BmpEncoder::new(&mut out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

/// Blok TIFF little-endian minimal dengan satu tag Orientation.
pub fn exif_orientation(value: u16) -> Vec<u8> {
    let mut v = b"II*\0\x08\0\0\0\x01\0".to_vec();
    v.extend_from_slice(&0x0112u16.to_le_bytes());
    v.extend_from_slice(&3u16.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(&value.to_le_bytes());
    v.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    v
}

/// Piksel tersimpan untuk citra yang tampil tegak bila tag EXIF Orientation = `orientation`.
pub fn pre_rotate(display: &RgbImage, orientation: u16) -> RgbImage {
    match orientation {
        3 => imageops::rotate180(display),
        // Tampil = simpanan diputar 90 derajat searah jarum jam.
        6 => imageops::rotate270(display),
        // Tampil = simpanan diputar 90 derajat berlawanan arah jarum jam.
        8 => imageops::rotate90(display),
        other => panic!("orientasi {other} tidak dipakai"),
    }
}

/// JPEG yang tampil tegak sebagai `display` hanya bagi dekoder yang memutar menurut EXIF.
pub fn exif_jpeg(display: &RgbImage, orientation: u16) -> Vec<u8> {
    jpeg(
        &pre_rotate(display, orientation),
        92,
        SamplingFactor::F_2_2,
        false,
        Some(orientation),
    )
}

/// Bagian atas citra (`3/4` tinggi) supaya tidak persegi: putaran 90 derajat jadi terlihat dari
/// ukurannya. Wajah LFW ada di tengah, jadi tetap utuh.
pub fn landscape(img: &RgbImage) -> RgbImage {
    imageops::crop_imm(img, 0, 0, img.width(), img.height() * 17 / 20).to_image()
}

/// Skala ke sisi terpanjang `long` (Lanczos3, Rust murni).
pub fn resize_long(img: &RgbImage, long: u32) -> RgbImage {
    let scale = f64::from(long) / f64::from(img.width().max(img.height()));
    let (w, h) = (
        ((f64::from(img.width()) * scale).round() as u32).max(1),
        ((f64::from(img.height()) * scale).round() as u32).max(1),
    );
    imageops::resize(img, w, h, FilterType::Lanczos3)
}

/// Dua foto berdampingan pada kanvas abu-abu: foto kedua diperkecil ke `second_side`.
pub fn side_by_side(a: &RgbImage, b: &RgbImage, second_side: u32) -> RgbImage {
    let b = imageops::resize(b, second_side, second_side, FilterType::Lanczos3);
    let mut canvas = RgbImage::from_pixel(a.width() + b.width(), a.height(), Rgb([128; 3]));
    imageops::replace(&mut canvas, a, 0, 0);
    imageops::replace(&mut canvas, &b, i64::from(a.width()), 0);
    canvas
}

/// Header PNG yang mengaku `w` x `h` piksel, tanpa data piksel (CRC benar).
pub fn png_declaring(w: u32, h: u32) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// GIF 1x1 yang sah; layanan tidak menerima GIF.
pub fn gif_tiny() -> Vec<u8> {
    let mut v = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff".to_vec();
    v.extend_from_slice(b",\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;");
    v
}

/// Byte acak deterministik tanpa penanda format apa pun.
pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = SplitMix64::new(seed);
    let mut out: Vec<u8> = (0..len).map(|_| (rng.next_u64() >> 24) as u8).collect();
    // Hindari kebetulan yang terbaca sebagai JPEG, PNG, WebP, BMP, atau GIF.
    out[0] = 0x00;
    out
}

// ------------------------------------------------------------ masukan tambahan

/// Foto dasar satu percobaan tambahan, sudah didekode.
struct Base {
    refs_rel: Vec<String>,
    capture_rel: String,
    genuine: bool,
    refs: Vec<RgbImage>,
    capture: RgbImage,
    /// Foto orang lain untuk kanvas dua wajah.
    other: RgbImage,
    ref_bytes: Vec<Vec<u8>>,
    capture_bytes: Vec<u8>,
}

fn bases(lfw: &Path, n: usize) -> Vec<Base> {
    let trials = pick_trials(lfw, EXTRA_SEED, n + 1);
    (0..n)
        .map(|i| {
            let t = &trials[i];
            let ref_bytes: Vec<Vec<u8>> = t.refs.iter().map(|p| read(lfw, p)).collect();
            let capture_bytes = read(lfw, &t.capture);
            Base {
                refs_rel: t.refs.iter().map(|p| p.display().to_string()).collect(),
                capture_rel: t.capture.display().to_string(),
                genuine: t.genuine,
                refs: ref_bytes.iter().map(|b| decode_rgb(b)).collect(),
                capture: decode_rgb(&capture_bytes),
                other: decode_rgb(&read(lfw, &trials[i + 1].capture)),
                ref_bytes,
                capture_bytes,
            }
        })
        .collect()
}

impl Base {
    /// Rujukan asli (JPEG LFW apa adanya).
    fn original_refs(&self) -> Vec<Upload> {
        self.ref_bytes
            .iter()
            .enumerate()
            .map(|(i, b)| Upload::new(format!("ref{i}.jpg"), b.clone()))
            .collect()
    }

    fn original_capture(&self) -> Upload {
        Upload::new("capture.jpg", self.capture_bytes.clone())
    }

    /// Semua rujukan disandi ulang dengan `encode`, berekstensi `ext`.
    fn recoded_refs(&self, ext: &str, encode: &dyn Fn(&RgbImage) -> Vec<u8>) -> Vec<Upload> {
        self.refs
            .iter()
            .enumerate()
            .map(|(i, img)| Upload::new(format!("ref{i}.{ext}"), encode(img)))
            .collect()
    }

    fn case(&self, tag: &str, refs: Vec<Upload>, capture: Upload, derived_refs: bool) -> Case {
        let describe = |rel: &str| format!("gen:{tag}:{rel}");
        Case {
            name: String::new(),
            class: String::new(),
            genuine: Some(self.genuine),
            refs: self
                .refs_rel
                .iter()
                .take(refs.len())
                .map(|r| if derived_refs { describe(r) } else { r.clone() })
                .chain(
                    // Berkas tambahan di luar lima rujukan (6 rujukan): foto pertama diulang.
                    std::iter::repeat_n(self.refs_rel[0].clone(), refs.len().saturating_sub(5)),
                )
                .collect(),
            capture: if tag.is_empty() {
                self.capture_rel.clone()
            } else {
                describe(&self.capture_rel)
            },
            request_refs: refs,
            request_capture: capture,
        }
    }
}

/// Masukan di luar jangkauan foto LFW 250 px: ukuran besar (jalur perkecil detektor 640 dan
/// dekode 1600), orientasi EXIF, JPEG progresif dan subsampling kroma lain, format selain JPEG,
/// campuran format, nama file non-ASCII, dan permintaan yang harus ditolak.
pub fn extra_cases(lfw: &Path) -> Vec<Case> {
    let bases = bases(lfw, 64);
    let mut next = 0usize;
    let mut out: Vec<Case> = Vec::new();
    let mut take = |class: &str, count: usize, make: &dyn Fn(&Base, usize) -> Case| {
        for k in 0..count {
            let base = &bases[next];
            next += 1;
            let mut case = make(base, k);
            case.name = format!("x-{class}-{k}");
            case.class = class.to_string();
            out.push(case);
        }
    };
    let up = |long: u32| {
        move |b: &Base, _k: usize| {
            let big = resize_long(&b.capture, long);
            b.case(
                &format!("up{long}"),
                b.original_refs(),
                Upload::new(
                    "capture.jpg",
                    jpeg(&big, 90, SamplingFactor::F_2_2, false, None),
                ),
                false,
            )
        }
    };
    take("up1000", 4, &up(1000));
    take("up2400", 4, &up(2400));
    take("exif", 4, &|b, k| {
        let orientation = [6u16, 6, 3, 8][k];
        let display = landscape(&b.capture);
        b.case(
            &format!("exif{orientation}"),
            b.original_refs(),
            Upload::new("capture.jpg", exif_jpeg(&display, orientation)),
            false,
        )
    });
    take("progressive", 3, &|b, k| {
        let enc = |i: &RgbImage| jpeg(i, 92, SamplingFactor::F_2_2, true, None);
        let refs = if k == 0 {
            b.recoded_refs("jpg", &enc)
        } else {
            b.original_refs()
        };
        b.case(
            "progressive",
            refs,
            Upload::new("capture.jpg", enc(&b.capture)),
            k == 0,
        )
    });
    for (class, factor) in [
        ("chroma444", SamplingFactor::F_1_1),
        ("chroma422", SamplingFactor::F_2_1),
    ] {
        take(class, 2, &|b, k| {
            let enc = |i: &RgbImage| jpeg(i, 92, factor, false, None);
            let refs = if k == 0 {
                b.recoded_refs("jpg", &enc)
            } else {
                b.original_refs()
            };
            b.case(
                class,
                refs,
                Upload::new("capture.jpg", enc(&b.capture)),
                k == 0,
            )
        });
    }
    take("grayscale", 2, &|b, _| {
        b.case(
            "grayscale",
            b.original_refs(),
            Upload::new("capture.jpg", jpeg_gray(&b.capture, 92)),
            false,
        )
    });
    take("png", 3, &|b, k| {
        let refs = if k == 0 {
            b.recoded_refs("png", &png)
        } else {
            b.original_refs()
        };
        b.case(
            "png",
            refs,
            Upload::new("capture.png", png(&b.capture)),
            k == 0,
        )
    });
    take("png_alpha", 1, &|b, _| {
        b.case(
            "png_alpha200",
            b.original_refs(),
            Upload::new("capture.png", png_rgba(&b.capture, 200)),
            false,
        )
    });
    take("webp_lossless", 3, &|b, k| {
        let refs = if k == 0 {
            b.recoded_refs("webp", &webp_lossless)
        } else {
            b.original_refs()
        };
        b.case(
            "webp_lossless",
            refs,
            Upload::new("capture.webp", webp_lossless(&b.capture)),
            k == 0,
        )
    });
    take("bmp", 1, &|b, _| {
        b.case(
            "bmp",
            b.original_refs(),
            Upload::new("capture.bmp", bmp(&b.capture)),
            false,
        )
    });
    take("mixed_refs", 3, &|b, k| {
        let refs: Vec<Upload> = b
            .refs
            .iter()
            .enumerate()
            .map(|(i, img)| match (i + k) % 5 {
                0 => Upload::new(format!("ref{i}.jpg"), b.ref_bytes[i].clone()),
                1 => Upload::new(format!("ref{i}.png"), png(img)),
                2 => Upload::new(format!("ref{i}.webp"), webp_lossless(img)),
                3 => Upload::new(
                    format!("ref{i}.jpg"),
                    jpeg(img, 92, SamplingFactor::F_2_2, true, None),
                ),
                _ => Upload::new(
                    format!("ref{i}.jpg"),
                    jpeg(img, 92, SamplingFactor::F_1_1, false, None),
                ),
            })
            .collect();
        b.case("mixed", refs, b.original_capture(), true)
    });
    take("filename_utf8", 1, &|b, _| {
        let mut refs = b.original_refs();
        for (r, name) in refs
            .iter_mut()
            .zip(["foto-é-1.jpg", "foto-ü-2.jpg", "写真-3.jpg"])
        {
            r.filename = name.to_string();
        }
        b.case("", refs, b.original_capture(), false)
    });
    take("two_faces_capture", 1, &|b, _| {
        let both = side_by_side(&b.capture, &b.other, 175);
        b.case(
            "two_faces",
            b.original_refs(),
            Upload::new("capture.jpg", jpeg_default(&both)),
            false,
        )
    });
    take("two_faces_reference", 1, &|b, _| {
        let mut refs = b.original_refs();
        refs[2] = Upload::new(
            "ref2.jpg",
            jpeg_default(&side_by_side(&b.refs[2], &b.other, 175)),
        );
        b.case("two_faces_ref2", refs, b.original_capture(), false)
    });
    take("blank_reference", 1, &|b, _| {
        let mut refs = b.original_refs();
        refs[1] = Upload::new(
            "ref1.jpg",
            jpeg_default(&RgbImage::from_pixel(300, 300, Rgb([128; 3]))),
        );
        b.case("blank_ref1", refs, b.original_capture(), false)
    });
    take("all_blank_references", 1, &|b, _| {
        let blank = jpeg_default(&RgbImage::from_pixel(300, 300, Rgb([128; 3])));
        let refs = (0..5)
            .map(|i| Upload::new(format!("ref{i}.jpg"), blank.clone()))
            .collect();
        b.case("blank_refs", refs, b.original_capture(), true)
    });
    take("no_face_capture", 1, &|b, _| {
        let blank = jpeg_default(&RgbImage::from_pixel(400, 400, Rgb([128; 3])));
        b.case(
            "blank_capture",
            b.original_refs(),
            Upload::new("capture.jpg", blank),
            false,
        )
    });
    // Wajah LFW sekitar 100 px pada 250 px; 64 dan 80 px menyisakan sekitar 26 dan 32 px (di bawah
    // 40), 100 dan 120 px sekitar 40 dan 48 px (di sekitar batas).
    for (class, sides) in [("small_face", [64u32, 80]), ("borderline_face", [100, 120])] {
        take(class, 2, &|b, k| {
            let small = resize_long(&b.capture, sides[k]);
            b.case(
                &format!("{class}{}", sides[k]),
                b.original_refs(),
                Upload::new("capture.jpg", jpeg_default(&small)),
                false,
            )
        });
    }
    take("four_references", 1, &|b, _| {
        let mut refs = b.original_refs();
        refs.pop();
        b.case("", refs, b.original_capture(), false)
    });
    take("six_references", 1, &|b, _| {
        let mut refs = b.original_refs();
        refs.push(refs[0].clone());
        b.case("", refs, b.original_capture(), false)
    });
    take("gif_declared", 1, &|b, _| {
        b.case(
            "gif",
            b.original_refs(),
            Upload::new("capture.gif", gif_tiny()),
            false,
        )
    });
    take("gif_sniffed", 1, &|b, _| {
        b.case(
            "gif_as_jpg",
            b.original_refs(),
            Upload::new("capture.jpg", gif_tiny()),
            false,
        )
    });
    take("png_huge_header", 1, &|b, _| {
        b.case(
            "png_60000x60000",
            b.original_refs(),
            Upload::new("capture.png", png_declaring(60_000, 60_000)),
            false,
        )
    });
    take("garbage_capture", 1, &|b, _| {
        b.case(
            "noise",
            b.original_refs(),
            Upload::new("capture.jpg", noise(3000, 5)),
            false,
        )
    });
    out
}

/// Percobaan yang dibandingkan lewat kembaran lossless (`twin-<nama>`): beda hasilnya muncul pada
/// masukan JPEG yang sama dan hilang pada PNG berpiksel sama, jadi sebabnya dekoder JPEG.
pub const TWIN_OF: &[&str] = &["lfw-010", "x-mixed_refs-1", "near-517", "near-818"];

/// Kembaran lossless: setiap unggahan didekode dengan Rust lalu disandi PNG, sehingga Go dan Rust
/// menerima piksel yang sama persis.
pub fn twin(base: &Case) -> Case {
    let png_of = |u: &Upload, name: String| Upload::new(name, png(&decode_rgb(&u.data)));
    Case {
        name: format!("twin-{}", base.name),
        class: "lossless_twin".into(),
        genuine: base.genuine,
        refs: base
            .refs
            .iter()
            .map(|r| format!("gen:png_twin:{r}"))
            .collect(),
        capture: format!("gen:png_twin:{}", base.capture),
        request_refs: base
            .request_refs
            .iter()
            .enumerate()
            .map(|(i, u)| png_of(u, format!("ref{i}.png")))
            .collect(),
        request_capture: png_of(&base.request_capture, "capture.png".into()),
    }
}

/// Percobaan sesuai daftar nama rekaman, berurutan: LFW, masukan tambahan, dekat-ambang, dan
/// kembaran lossless.
pub fn cases_named(lfw: &Path, names: &[String]) -> Vec<Case> {
    let near: Vec<usize> = names
        .iter()
        .filter_map(|n| n.strip_prefix("near-")?.parse().ok())
        .collect();
    let mut pool = all_cases(lfw);
    pool.extend(near_cases(lfw, &near));
    let find = |pool: &[Case], n: &str| {
        pool.iter()
            .find(|c| c.name == n)
            .cloned()
            .unwrap_or_else(|| panic!("rekaman memuat percobaan yang tidak dikenal: {n}"))
    };
    names
        .iter()
        .map(|n| match n.strip_prefix("twin-") {
            Some(base) => twin(&find(&pool, base)),
            None => find(&pool, n),
        })
        .collect()
}

/// Semua percobaan tetap: 120 LFW lalu masukan tambahan (tanpa kolam dekat-ambang).
pub fn all_cases(lfw: &Path) -> Vec<Case> {
    let mut cases = lfw_cases(lfw, LFW_TRIALS);
    cases.extend(extra_cases(lfw));
    cases
}
