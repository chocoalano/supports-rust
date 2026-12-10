//! Pencitraan: PNG menjadi abu-abu 8-bit setegak dan sebaca mungkin tanpa mengubahnya. Piksel
//! harus sama dengan baseline (Pillow): bacaan mesin atas halaman mengikutinya bit demi bit.
//! Port `GO/internal/ocr/imaging.go`; kemiringan ada di `skew.rs`.

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder};

use crate::error::ApiError;
use crate::ocr::errors::{
    decode_failed, engine_failed, invalid_upload, too_large, unsupported_media,
};

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Halaman yang piksel tergelap dan terterangnya lebih dekat dari ini direntangkan.
const LOW_CONTRAST_RANGE: i32 = 160;
/// Sisi terpanjang yang mau didekode (`CV_IO_MAX_IMAGE_WIDTH`/`HEIGHT` OpenCV).
const MAX_DECODE_SIDE: u32 = 1 << 20;
/// Batas memori hasil dekode dan penyangga dalam dekoder PNG. Pemanggil sudah menolak citra di
/// atas `FSA_OCR_MAX_IMAGE_PIXELS` dari header; ini pagar terakhir bila header berbohong.
const MAX_DECODE_BYTES: u64 = 1 << 30;

/// Gambar abu-abu 8-bit tegak, baris tanpa padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage {
    pub w: usize,
    pub h: usize,
    pub pix: Vec<u8>,
}

impl GrayImage {
    pub fn new(w: usize, h: usize) -> GrayImage {
        GrayImage {
            w,
            h,
            pix: vec![0; w * h],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Pdf,
}

/// `Png` atau `Pdf` dari byte pertama, atau mengapa bukan. Tanda tangan yang menentukan: nama
/// berkas dan Content-Type yang diklaim tidak dibaca.
pub fn sniff(head: &[u8]) -> Result<Kind, ApiError> {
    if head.starts_with(PNG_SIGNATURE) {
        return Ok(Kind::Png);
    }
    if head[..head.len().min(1024)]
        .windows(5)
        .any(|w| w == b"%PDF-")
    {
        return Ok(Kind::Pdf);
    }
    let other_media = [&b"\xff\xd8\xff"[..], b"GIF8", b"BM", b"II*\x00", b"MM\x00*"]
        .iter()
        .any(|magic| head.starts_with(magic))
        || (head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP");
    if other_media {
        return Err(unsupported_media());
    }
    Err(invalid_upload("The upload is not a PNG or a PDF document.")
        .with("supported", vec!["png", "pdf"]))
}

/// PNG sebagai abu-abu dengan transparansi diratakan ke putih. Ukuran dibaca dari header dan
/// diperiksa sebelum satu piksel pun didekode: berkas kecil bisa mengaku bergigapiksel.
pub fn decode_png(data: &[u8], max_pixels: i64) -> Result<GrayImage, ApiError> {
    let unreadable = || decode_failed("The PNG could not be read.");
    // Masukan rusak atau bermusuhan tidak pernah membuat panik.
    catch_unwind(AssertUnwindSafe(|| decode_checked(data, max_pixels)))
        .unwrap_or_else(|_| Err(unreadable()))
}

fn decode_checked(data: &[u8], max_pixels: i64) -> Result<GrayImage, ApiError> {
    let unreadable = || decode_failed("The PNG could not be read.");
    let mut limits = image::Limits::default();
    limits.max_image_width = None;
    limits.max_image_height = None;
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    let mut decoder =
        PngDecoder::with_limits(Cursor::new(data), limits).map_err(|_| unreadable())?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(unreadable());
    }
    if i64::from(width) > max_pixels / i64::from(height) {
        return Err(too_large(
            format!("The image is {width} x {height} pixels; the maximum is {max_pixels} pixels."),
            "image_pixels",
        )
        .with("width", width)
        .with("height", height)
        .with("max", max_pixels));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    decoder.set_limits(limits).map_err(|_| unreadable())?;
    if decoder.total_bytes() > MAX_DECODE_BYTES {
        return Err(unreadable());
    }
    let picture = DynamicImage::from_decoder(decoder).map_err(|_| unreadable())?;
    // IHDR: tanda tangan (8), panjang dan jenis (8), lebar, tinggi, kedalaman, jenis warna.
    let plain_gray = data.len() > 25 && data[25] == 0;
    Ok(flatten(picture, plain_gray))
}

/// `convert("L")` Pillow.
fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 19595 + u32::from(g) * 38470 + u32::from(b) * 7471 + 0x8000) >> 16) as u8
}

/// Satu kanal `alpha_composite` Pillow di atas putih buram.
fn on_white(value: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 255;
    }
    let (v, a) = (u32::from(value), u32::from(alpha));
    let mut t = (v * a + 255 * (255 - a)) << 7;
    t += 0x80 << 7;
    ((((t >> 8) + t) >> 8) >> 7) as u8
}

fn composed(r: u8, g: u8, b: u8, a: u8) -> u8 {
    luma(on_white(r, a), on_white(g, a), on_white(b, a))
}

/// Abu-abu 16-bit: Pillow mengambil byte atas, kecuali tak ada nilai yang memerlukannya.
fn sixteen(values: &[u16]) -> Vec<u8> {
    let shift = if values.iter().any(|&v| v > 255) {
        8
    } else {
        0
    };
    values.iter().map(|&v| (v >> shift) as u8).collect()
}

fn flatten(picture: DynamicImage, plain_gray: bool) -> GrayImage {
    let (w, h) = (picture.width() as usize, picture.height() as usize);
    let hi = |v: u16| (v >> 8) as u8;
    let pix = match picture {
        DynamicImage::ImageLuma8(m) => m.into_raw(),
        DynamicImage::ImageLumaA8(m) => m.pixels().map(|p| on_white(p[0], p[1])).collect(),
        DynamicImage::ImageLuma16(m) => sixteen(&m.into_raw()),
        // Abu-abu 16-bit dengan warna transparan: Pillow mengabaikannya (jenis warna 0).
        DynamicImage::ImageLumaA16(m) if plain_gray => {
            sixteen(&m.pixels().map(|p| p[0]).collect::<Vec<_>>())
        }
        DynamicImage::ImageLumaA16(m) => m.pixels().map(|p| on_white(hi(p[0]), hi(p[1]))).collect(),
        DynamicImage::ImageRgb8(m) => m.pixels().map(|p| luma(p[0], p[1], p[2])).collect(),
        DynamicImage::ImageRgb16(m) => m
            .pixels()
            .map(|p| luma(hi(p[0]), hi(p[1]), hi(p[2])))
            .collect(),
        DynamicImage::ImageRgba16(m) => m
            .pixels()
            .map(|p| composed(hi(p[0]), hi(p[1]), hi(p[2]), hi(p[3])))
            .collect(),
        other => other
            .into_rgba8()
            .pixels()
            .map(|p| composed(p[0], p[1], p[2], p[3]))
            .collect(),
    };
    GrayImage { w, h, pix }
}

/// Merentangkan gambar pudar ke jangkauan penuh dan membiarkan yang normal apa adanya.
pub fn prepare(gray: GrayImage) -> GrayImage {
    let (Some(&low), Some(&high)) = (gray.pix.iter().min(), gray.pix.iter().max()) else {
        return gray;
    };
    if i32::from(high) - i32::from(low) >= LOW_CONTRAST_RANGE || high <= low {
        return gray;
    }
    // Dalam float32, seperti numpy menghitungnya.
    let gain = (255.0 / f64::from(high - low)) as f32;
    let mut table = [0u8; 256];
    for v in low..=high {
        let stretched = (f32::from(v) - f32::from(low)) * gain;
        table[usize::from(v)] = f64::from(stretched).round_ties_even().clamp(0.0, 255.0) as u8;
    }
    GrayImage {
        pix: gray.pix.iter().map(|&v| table[usize::from(v)]).collect(),
        ..gray
    }
}

/// Memutar seperempat putaran searah jarum jam: tanpa interpolasi, tanpa piksel baru. Sudut yang
/// bukan kelipatan 90 mengembalikan salinan tak berubah.
pub fn rotate_clockwise(gray: &GrayImage, degrees: i32) -> GrayImage {
    let (w, h) = (gray.w, gray.h);
    match degrees.rem_euclid(360) {
        90 => {
            let mut out = GrayImage::new(h, w);
            for y in 0..out.h {
                for x in 0..out.w {
                    out.pix[y * out.w + x] = gray.pix[(h - 1 - x) * w + y];
                }
            }
            out
        }
        180 => GrayImage {
            w,
            h,
            pix: gray.pix.iter().rev().copied().collect(),
        },
        270 => {
            let mut out = GrayImage::new(h, w);
            for y in 0..out.h {
                for x in 0..out.w {
                    out.pix[y * out.w + x] = gray.pix[x * w + (w - 1 - y)];
                }
            }
            out
        }
        _ => gray.clone(),
    }
}

/// PNG yang diserahkan ke mesin: abu-abu 8-bit, tanpa potongan resolusi.
pub fn encode_png(gray: &GrayImage) -> Result<Vec<u8>, ApiError> {
    let failed = || engine_failed("The page could not be prepared for the OCR engine.");
    let (w, h) = (
        u32::try_from(gray.w).map_err(|_| failed())?,
        u32::try_from(gray.h).map_err(|_| failed())?,
    );
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
        .write_image(&gray.pix, w, h, ExtendedColorType::L8)
        .map_err(|_| failed())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::fixture;
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    fn manifest() -> Value {
        serde_json::from_slice(&fixture("manifest.json")).unwrap()
    }

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= u32::from(b);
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

    #[test]
    fn sniff_reads_the_signature_not_the_name() {
        assert_eq!(sniff(&fixture("page_level.png")[..64]).unwrap(), Kind::Png);
        assert_eq!(sniff(b"%PDF-1.7\n...").unwrap(), Kind::Pdf);
        assert_eq!(
            sniff(b"\n\n junk before %PDF-1.4 header").unwrap(),
            Kind::Pdf
        );
        // PDF di luar 1 KiB pertama bukan PDF.
        let mut far = vec![b' '; 1100];
        far.extend_from_slice(b"%PDF-1.4");
        assert_eq!(sniff(&far).unwrap_err().code, "invalid_upload");
        assert_eq!(sniff(b"").unwrap_err().status, 422);
    }

    #[test]
    fn jpeg_is_415() {
        for head in [
            &b"\xff\xd8\xff\xe0JFIF"[..],
            b"GIF89a",
            b"BM\x00\x00",
            b"II*\x00\x08",
            b"MM\x00*\x00",
            b"RIFF\x24\x00\x00\x00WEBPVP8 ",
        ] {
            let e = sniff(head).unwrap_err();
            assert_eq!((e.status, e.code), (415, "unsupported_media_type"));
            assert_eq!(e.message, "Only PNG and PDF documents are accepted.");
            assert_eq!(e.details["supported"], serde_json::json!(["png", "pdf"]));
        }
        let e = sniff(b"plain text").unwrap_err();
        assert_eq!((e.status, e.code), (422, "invalid_upload"));
        assert_eq!(e.message, "The upload is not a PNG or a PDF document.");
    }

    #[test]
    fn decode_makes_the_baselines_gray() {
        let colour = manifest()["colour"].clone();
        let colour = colour.as_object().unwrap();
        assert_eq!(colour.len(), 17);
        for (name, want) in colour {
            let got = decode_png(&fixture(&format!("{name}.png")), 10_000)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let (w, h) = (
                want["width"].as_u64().unwrap(),
                want["height"].as_u64().unwrap(),
            );
            assert_eq!((got.w as u64, got.h as u64), (w, h), "{name}");
            assert!(
                got.pix == fixture(&format!("{name}.gray")),
                "{name}: abu-abu berbeda dari baseline"
            );
        }
    }

    #[test]
    fn prepare_matches_go_golden() {
        let skew = manifest()["skew"].clone();
        let skew = skew.as_object().unwrap();
        assert_eq!(skew.len(), 10);
        for (name, want) in skew {
            let gray = decode_png(&fixture(&format!("page_{name}.png")), 1_000_000_000).unwrap();
            let (w, h) = (gray.w, gray.h);
            let prepared = prepare(gray);
            assert_eq!((prepared.w, prepared.h), (w, h));
            assert_eq!(
                sha(&prepared.pix),
                want["prepared_sha256"].as_str().unwrap(),
                "{name}"
            );
        }
    }

    #[test]
    fn prepare_stretches_faded_pages_and_leaves_normal_ones() {
        let faded = GrayImage {
            w: 4,
            h: 1,
            pix: vec![100, 120, 140, 150],
        };
        // jangkauan 50 < 160: direntangkan ke 0..255 (float32, bulat ke genap).
        assert_eq!(prepare(faded).pix, vec![0, 102, 204, 255]);
        let normal = GrayImage {
            w: 3,
            h: 1,
            pix: vec![0, 128, 200],
        };
        assert_eq!(prepare(normal.clone()), normal);
        let flat = GrayImage {
            w: 3,
            h: 1,
            pix: vec![90, 90, 90],
        };
        assert_eq!(prepare(flat.clone()), flat);
        let empty = GrayImage::new(0, 0);
        assert_eq!(prepare(empty.clone()), empty);
    }

    #[test]
    fn png_truncated_is_422_document_decode_failed() {
        let whole = fixture("page_level.png");
        for (name, data) in [
            ("separuh", &whole[..whole.len() / 2]),
            ("hanya tanda tangan", &whole[..8]),
            ("kosong", &whole[..0]),
        ] {
            let e = decode_png(data, 1_000_000_000).unwrap_err();
            assert_eq!(
                (e.status, e.code, e.message.as_str()),
                (422, "document_decode_failed", "The PNG could not be read."),
                "{name}"
            );
        }
    }

    #[test]
    fn png_over_the_pixel_limit_is_413() {
        let e = decode_png(&fixture("page_blank.png"), 1000).unwrap_err();
        assert_eq!((e.status, e.code), (413, "payload_too_large"));
        assert_eq!(
            e.message,
            "The image is 300 x 200 pixels; the maximum is 1000 pixels."
        );
        assert_eq!(e.details["limit"], "image_pixels");
        assert_eq!(
            (
                e.details["width"].as_i64(),
                e.details["height"].as_i64(),
                e.details["max"].as_i64()
            ),
            (Some(300), Some(200), Some(1000))
        );
        // Tepat di batas lolos.
        assert!(decode_png(&fixture("page_blank.png"), 60_000).is_ok());
    }

    #[test]
    fn png_declaring_huge_size_is_413_before_decode() {
        // PNG 1x1 sungguhan; IHDR diubah menjadi 100000 x 100000 (CRC dihitung ulang). Datanya
        // tidak cukup untuk ukuran itu: yang menolaknya harus pemeriksaan header, bukan dekoder.
        let mut data = fixture("page_strip.png");
        data[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        data[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        let crc = crc32(&data[12..29]);
        data[29..33].copy_from_slice(&crc.to_be_bytes());
        let e = decode_png(&data, 40_000_000).unwrap_err();
        assert_eq!((e.status, e.code), (413, "payload_too_large"), "{e:?}");
        assert_eq!(e.details["limit"], "image_pixels");
        assert_eq!(e.details["width"], 100_000);
        assert_eq!(e.details["max"], 40_000_000);
    }

    #[test]
    fn rotate_clockwise_turns_quarters_without_inventing_pixels() {
        // 3 x 2:  1 2 3 / 4 5 6
        let g = GrayImage {
            w: 3,
            h: 2,
            pix: vec![1, 2, 3, 4, 5, 6],
        };
        let r90 = rotate_clockwise(&g, 90);
        assert_eq!(
            (r90.w, r90.h, r90.pix.as_slice()),
            (2, 3, &[4, 1, 5, 2, 6, 3][..])
        );
        let r180 = rotate_clockwise(&g, 180);
        assert_eq!(
            (r180.w, r180.h, r180.pix.as_slice()),
            (3, 2, &[6, 5, 4, 3, 2, 1][..])
        );
        let r270 = rotate_clockwise(&g, 270);
        assert_eq!(
            (r270.w, r270.h, r270.pix.as_slice()),
            (2, 3, &[3, 6, 2, 5, 1, 4][..])
        );
        assert_eq!(rotate_clockwise(&g, 0), g);
        assert_eq!(rotate_clockwise(&g, 360), g);
        assert_eq!(rotate_clockwise(&g, -90), r270);
        assert_eq!(rotate_clockwise(&g, 450), r90);
        assert_eq!(
            rotate_clockwise(&g, 45),
            g,
            "bukan seperempat putaran: tak diubah"
        );
    }

    #[test]
    fn encode_png_round_trips_as_8_bit_gray() {
        let g = GrayImage {
            w: 5,
            h: 3,
            pix: (0..15).map(|v| v * 17).collect(),
        };
        let png = encode_png(&g).unwrap();
        assert_eq!(sniff(&png).unwrap(), Kind::Png);
        assert_eq!(png[25], 0, "tipe warna abu-abu");
        assert_eq!(png[24], 8, "kedalaman 8-bit");
        assert!(
            !png.windows(4).any(|w| w == b"pHYs"),
            "tanpa potongan resolusi"
        );
        assert_eq!(decode_png(&png, 1000).unwrap(), g);
    }
}
