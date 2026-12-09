//! Citra BGR 8-bit milik layanan: dekode seperti `imdecode(IMREAD_COLOR)` OpenCV (orientasi EXIF
//! diterapkan, alfa dibuang, 16-bit diambil byte atasnya), pengecilan `INTER_AREA` yang meniru
//! `cv::resize`, dan JPEG base64 untuk `best_frame`. Port `downscale`, `Decode`, `EncodeJPEG` di
//! `GO/internal/face/opencv/engine.go`.

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use base64::Engine as _;
use image::{DynamicImage, ImageDecoder, ImageReader};

/// Citra BGR 8-bit, baris demi baris tanpa celah (seperti `Mat` CV_8UC3 yang kontinu).
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{} BGR)", self.width, self.height)
    }
}

impl Image {
    /// `None` bila panjang `data` bukan `width * height * 3`.
    pub fn from_bgr(width: u32, height: u32, data: Vec<u8>) -> Option<Image> {
        let len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(3)?;
        (data.len() == len).then_some(Image {
            width,
            height,
            data,
        })
    }

    /// Citra satu warna.
    pub fn filled(width: u32, height: u32, bgr: [u8; 3]) -> Image {
        let n = width as usize * height as usize;
        Image {
            width,
            height,
            data: bgr.repeat(n),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn as_bgr(&self) -> &[u8] {
        &self.data
    }

    /// Piksel `[B, G, R]`; koordinat harus di dalam citra.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = (y as usize * self.width as usize + x as usize) * 3;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }
}

/// Dekode lalu perkecil hingga sisi terpanjang <= `max_side` (0: tanpa batas). `None` bila
/// bukan citra yang bisa dibaca; masukan rusak atau bermusuhan tidak pernah membuat panik.
pub fn decode(payload: &[u8], max_side: u32) -> Option<Image> {
    let img = catch_unwind(AssertUnwindSafe(|| decode_oriented(payload))).ok()??;
    if img.is_empty() {
        return None;
    }
    Some(downscale(img, max_side))
}

/// Sisi terpanjang yang mau didekode (`CV_IO_MAX_IMAGE_WIDTH`/`HEIGHT` OpenCV).
const MAX_DECODE_SIDE: u32 = 1 << 20;
/// Batas memori hasil dekode. Pemanggil sudah menolak citra di atas `FSA_IMAGE_MAX_PIXELS` dari
/// header; ini pagar terakhir bila header berbohong (100 juta piksel RGBA 16-bit masih muat).
const MAX_DECODE_BYTES: u64 = 1 << 30;

fn decode_oriented(payload: &[u8]) -> Option<Image> {
    let mut reader = ImageReader::new(Cursor::new(payload))
        .with_guessed_format()
        .ok()?;
    reader.format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // `into_decoder` hanya memeriksa sisi; `ImageReader::decode` yang biasanya memesan
    // `max_alloc` tidak dipakai karena orientasi EXIF harus dibaca dari dekoder.
    if decoder.total_bytes() > MAX_DECODE_BYTES {
        return None;
    }
    // `imdecode` tanpa IMREAD_IGNORE_ORIENTATION memutar citra menurut tag EXIF.
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);
    to_bgr(img)
}

/// Kanal ke BGR seperti `IMREAD_COLOR`: abu-abu digandakan, alfa dibuang, 16-bit dipotong ke byte
/// atas (`png_set_strip_16`).
fn to_bgr(img: DynamicImage) -> Option<Image> {
    let (width, height) = (img.width(), img.height());
    let mut data = Vec::with_capacity(width as usize * height as usize * 3);
    let mut push = |r: u8, g: u8, b: u8| data.extend_from_slice(&[b, g, r]);
    match img {
        DynamicImage::ImageLuma8(m) => m.pixels().for_each(|p| push(p[0], p[0], p[0])),
        DynamicImage::ImageLumaA8(m) => m.pixels().for_each(|p| push(p[0], p[0], p[0])),
        DynamicImage::ImageRgb8(m) => m.pixels().for_each(|p| push(p[0], p[1], p[2])),
        DynamicImage::ImageRgba8(m) => m.pixels().for_each(|p| push(p[0], p[1], p[2])),
        DynamicImage::ImageLuma16(m) => m.pixels().for_each(|p| {
            let v = (p[0] >> 8) as u8;
            push(v, v, v)
        }),
        DynamicImage::ImageLumaA16(m) => m.pixels().for_each(|p| {
            let v = (p[0] >> 8) as u8;
            push(v, v, v)
        }),
        DynamicImage::ImageRgb16(m) => m
            .pixels()
            .for_each(|p| push((p[0] >> 8) as u8, (p[1] >> 8) as u8, (p[2] >> 8) as u8)),
        DynamicImage::ImageRgba16(m) => m
            .pixels()
            .for_each(|p| push((p[0] >> 8) as u8, (p[1] >> 8) as u8, (p[2] >> 8) as u8)),
        other => other
            .into_rgb8()
            .pixels()
            .for_each(|p| push(p[0], p[1], p[2])),
    }
    Image::from_bgr(width, height, data)
}

/// Ukuran baru menurut `downscale` Go: `int(float64(w)*scale)` (dipotong, minimal 1). `None` bila
/// citra sudah cukup kecil atau `max_side` 0.
pub fn downscale_size(width: u32, height: u32, max_side: u32) -> Option<(u32, u32)> {
    let longest = width.max(height);
    if max_side == 0 || longest <= max_side {
        return None;
    }
    let scale = f64::from(max_side) / f64::from(longest);
    let side = |v: u32| ((f64::from(v) * scale) as u32).max(1);
    Some((side(width), side(height)))
}

/// Perkecil hingga sisi terpanjang <= `max_side` dengan `INTER_AREA`.
pub fn downscale(img: Image, max_side: u32) -> Image {
    match downscale_size(img.width, img.height, max_side) {
        Some((w, h)) => resize_area(&img, w, h),
        None => img,
    }
}

/// JPEG base64 dari citra yang diperkecil ke `max_side`; `None` bila gagal disandikan.
pub fn encode_jpeg(img: &Image, max_side: u32, quality: u8) -> Option<String> {
    if img.is_empty() {
        return None;
    }
    let small = match downscale_size(img.width, img.height, max_side) {
        Some((w, h)) => resize_area(img, w, h),
        None => img.clone(),
    };
    let rgb: Vec<u8> = small
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| [p[2], p[1], p[0]])
        .collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
        .encode(
            &rgb,
            small.width,
            small.height,
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(out))
}

/// `saturate_cast<uchar>(float)`: `cvRound` (setengah-ke-genap) lalu dipotong ke 0..=255.
fn saturate_u8(v: f32) -> u8 {
    v.round_ties_even().clamp(0.0, 255.0) as u8
}

/// `cv::resize(src, dst, Size(width, height), 0, 0, INTER_AREA)` untuk pengecilan: jalur cepat
/// bila skala bulat, selain itu tabel bobot luas `computeResizeAreaTab` dengan akumulasi float
/// dalam urutan yang sama. Pembesaran tidak dipakai layanan; ukuran >= sumber dikembalikan apa adanya.
pub fn resize_area(src: &Image, width: u32, height: u32) -> Image {
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (dw, dh) = (width.max(1) as usize, height.max(1) as usize);
    if src.is_empty() || dw > sw || dh > sh || (dw == sw && dh == sh) {
        return src.clone();
    }
    let scale_x = 1.0 / (dw as f64 / sw as f64);
    let scale_y = 1.0 / (dh as f64 / sh as f64);
    let (ix, iy) = (scale_x as usize, scale_y as usize);
    let fast =
        (scale_x - ix as f64).abs() < f64::EPSILON && (scale_y - iy as f64).abs() < f64::EPSILON;
    let data = if fast {
        area_fast(src, dw, dh, ix, iy)
    } else {
        area_general(src, dw, dh, scale_x, scale_y)
    };
    Image {
        width: dw as u32,
        height: dh as u32,
        data,
    }
}

/// `resizeAreaFast_`: rerata blok `ix * iy`; blok terpotong di tepi dirata menurut jumlah pikselnya.
/// Skala 2×2 memakai `ResizeAreaFastVec` OpenCV yang membulatkan setengah ke atas
/// (`(jumlah + 2) >> 2`); skala bulat lain `cvRound(jumlah * (1.f / luas))`.
fn area_fast(src: &Image, dw: usize, dh: usize, ix: usize, iy: usize) -> Vec<u8> {
    const CN: usize = 3;
    let (sw, sh) = (src.width as usize, src.height as usize);
    let scale = 1.0f32 / (ix * iy) as f32;
    let halving = ix == 2 && iy == 2;
    let full_cols = sw / ix;
    let mut out = vec![0u8; dw * dh * CN];
    for dy in 0..dh {
        let sy0 = dy * iy;
        if sy0 >= sh {
            continue;
        }
        let full_rows = sy0 + iy <= sh;
        for dx in 0..dw {
            for c in 0..CN {
                let sx0 = dx * ix;
                let value = if full_rows && dx < full_cols {
                    let mut sum = 0i32;
                    for sy in sy0..sy0 + iy {
                        for sx in sx0..sx0 + ix {
                            sum += i32::from(src.data[(sy * sw + sx) * CN + c]);
                        }
                    }
                    if halving {
                        ((sum + 2) >> 2) as u8
                    } else {
                        saturate_u8(sum as f32 * scale)
                    }
                } else {
                    let (mut sum, mut count) = (0i32, 0i32);
                    for sy in sy0..(sy0 + iy).min(sh) {
                        for sx in sx0..(sx0 + ix).min(sw) {
                            sum += i32::from(src.data[(sy * sw + sx) * CN + c]);
                            count += 1;
                        }
                    }
                    if count == 0 {
                        0
                    } else {
                        saturate_u8(sum as f32 / count as f32)
                    }
                };
                out[(dy * dw + dx) * CN + c] = value;
            }
        }
    }
    out
}

/// Satu entri `DecimateAlpha`: piksel tujuan `di`, sumber `si`, bobot `alpha`.
struct Decimate {
    di: usize,
    si: usize,
    alpha: f32,
}

/// `computeResizeAreaTab` OpenCV, termasuk ambang 1e-3 untuk potongan sel di tepi.
fn area_tab(ssize: usize, dsize: usize, cn: usize, scale: f64) -> Vec<Decimate> {
    let mut tab = Vec::with_capacity(ssize * 2);
    for dx in 0..dsize {
        let fsx1 = dx as f64 * scale;
        let fsx2 = fsx1 + scale;
        let cell = scale.min(ssize as f64 - fsx1);
        let sx2 = (fsx2.floor() as i64).min(ssize as i64 - 1);
        let sx1 = (fsx1.ceil() as i64).min(sx2);
        if sx1 as f64 - fsx1 > 1e-3 && sx1 >= 1 {
            tab.push(Decimate {
                di: dx * cn,
                si: (sx1 - 1) as usize * cn,
                alpha: ((sx1 as f64 - fsx1) / cell) as f32,
            });
        }
        for sx in sx1.max(0)..sx2 {
            tab.push(Decimate {
                di: dx * cn,
                si: sx as usize * cn,
                alpha: (1.0 / cell) as f32,
            });
        }
        if fsx2 - sx2 as f64 > 1e-3 && sx2 >= 0 {
            tab.push(Decimate {
                di: dx * cn,
                si: sx2 as usize * cn,
                alpha: ((fsx2 - sx2 as f64).min(1.0).min(cell) / cell) as f32,
            });
        }
    }
    tab
}

/// `ResizeArea_Invoker` untuk tiga kanal: baris sumber ditimbang per kolom ke `buf`, lalu
/// dijumlah per baris tujuan ke `sum` dan ditulis saat baris tujuan berganti. Kali dan tambah
/// terpisah (IEEE, seperti build OpenCV x86-64); build OpenCV aarch64 menyatukan akumulasi kolom
/// menjadi FMA, sehingga di sana ±1 pada sebagian kecil piksel (terukur < 0,01%).
fn area_general(src: &Image, dw: usize, dh: usize, scale_x: f64, scale_y: f64) -> Vec<u8> {
    const CN: usize = 3;
    let sw = src.width as usize;
    let xtab = area_tab(sw, dw, CN, scale_x);
    let ytab = area_tab(src.height as usize, dh, 1, scale_y);
    let width = dw * CN;
    let mut out = vec![0u8; width * dh];
    let (mut buf, mut sum) = (vec![0f32; width], vec![0f32; width]);
    let Some(first) = ytab.first() else {
        return out;
    };
    let mut prev_dy = first.di;
    let flush = |out: &mut [u8], dy: usize, sum: &[f32]| {
        for (d, s) in out[dy * width..(dy + 1) * width].iter_mut().zip(sum) {
            *d = saturate_u8(*s);
        }
    };
    for y in &ytab {
        let row = &src.data[y.si * sw * CN..(y.si + 1) * sw * CN];
        buf.fill(0.0);
        for x in &xtab {
            for c in 0..CN {
                buf[x.di + c] += f32::from(row[x.si + c]) * x.alpha;
            }
        }
        if y.di != prev_dy {
            flush(&mut out, prev_dy, &sum);
            for (s, b) in sum.iter_mut().zip(&buf) {
                *s = y.alpha * b;
            }
            prev_dy = y.di;
        } else {
            for (s, b) in sum.iter_mut().zip(&buf) {
                *s += y.alpha * b;
            }
        }
    }
    flush(&mut out, prev_dy, &sum);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(img: &image::RgbImage) -> Vec<u8> {
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn downscale_matches_go_size_rounding() {
        // Nilai harapan dari `int(float64(w)*scale)` Go (dipotong, bukan dibulatkan).
        assert_eq!(downscale_size(4032, 3024, 1600), Some((1600, 1200)));
        assert_eq!(downscale_size(1001, 999, 640), Some((640, 638)));
        assert_eq!(downscale_size(3000, 7, 1600), Some((1600, 3)));
        assert_eq!(downscale_size(5000, 1, 1600), Some((1600, 1)));
        assert_eq!(downscale_size(1919, 1081, 1600), Some((1600, 901)));
        assert_eq!(downscale_size(1600, 900, 1600), None);
        assert_eq!(downscale_size(5000, 4000, 0), None);
    }

    #[test]
    fn decode_converts_rgb_to_bgr_and_downscales() {
        let mut img = image::RgbImage::new(40, 20);
        img.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        let bytes = png(&img);
        let full = decode(&bytes, 0).unwrap();
        assert_eq!((full.width(), full.height()), (40, 20));
        assert_eq!(full.pixel(0, 0), [0, 0, 255]);
        let small = decode(&bytes, 10).unwrap();
        assert_eq!((small.width(), small.height()), (10, 5));
    }

    #[test]
    fn decode_respects_exif_orientation() {
        // 2x1: kiri merah, kanan biru; EXIF orientasi 6 (putar 90 derajat searah jarum jam).
        let mut img = image::RgbImage::new(2, 1);
        img.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        img.put_pixel(1, 0, image::Rgb([0, 0, 255]));
        let mut jpeg = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100);
        image::ImageEncoder::set_exif_metadata(&mut enc, exif_orientation(6)).unwrap();
        image::ImageEncoder::write_image(enc, img.as_raw(), 2, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        let out = decode(&jpeg, 0).unwrap();
        assert_eq!((out.width(), out.height()), (1, 2));
        // Setelah diputar, merah (kiri) di atas, biru di bawah; kanal BGR.
        let (top, bottom) = (out.pixel(0, 0), out.pixel(0, 1));
        assert!(top[2] > 200 && top[0] < 60, "{top:?}");
        assert!(bottom[0] > 200 && bottom[2] < 60, "{bottom:?}");
    }

    /// Blok EXIF TIFF little-endian minimal dengan satu tag Orientation.
    fn exif_orientation(value: u16) -> Vec<u8> {
        let mut v = b"II*\0\x08\0\0\0\x01\0".to_vec();
        v.extend_from_slice(&0x0112u16.to_le_bytes());
        v.extend_from_slice(&3u16.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes());
        v.extend_from_slice(&value.to_le_bytes());
        v.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        v
    }

    #[test]
    fn hostile_payloads_decode_to_none() {
        assert!(decode(b"", 1600).is_none());
        assert!(decode(b"\xff\xd8\xff\xe0garbage", 1600).is_none());
        assert!(decode(&[0u8; 64], 1600).is_none());
        // Header PNG yang mengaku 100000x100000 lalu putus.
        let mut huge = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        huge.extend_from_slice(&100_000u32.to_be_bytes());
        huge.extend_from_slice(&100_000u32.to_be_bytes());
        huge.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert!(decode(&huge, 1600).is_none());
        let mut cut = png(&image::RgbImage::new(8, 8));
        cut.truncate(cut.len() / 2);
        assert!(decode(&cut, 1600).is_none());

        // JPEG asli yang SOF0-nya diubah mengaku 65000x65000: ditolak batas alokasi, tanpa
        // mencoba memesan 12 GB.
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode(&[128; 8 * 8 * 3], 8, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        let sof = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        jpeg[sof + 5..sof + 9].copy_from_slice(&[0xfd, 0xe8, 0xfd, 0xe8]);
        assert!(decode(&jpeg, 1600).is_none());
        let half = jpeg.len() / 2;
        assert!(decode(&jpeg[..half], 1600).is_none());
    }

    #[test]
    fn one_pixel_image_survives_decode_resize_and_encode() {
        let one = decode(&png(&image::RgbImage::new(1, 1)), 1600).unwrap();
        assert_eq!((one.width(), one.height()), (1, 1));
        assert!(encode_jpeg(&one, 640, 85).is_some());
        assert_eq!(resize_area(&one, 1, 1), one);
    }

    #[test]
    fn area_fast_rounds_like_opencv() {
        let gray = |v: &[u8]| v.iter().flat_map(|&v| [v, v, v]).collect::<Vec<u8>>();
        // 2x2 (`ResizeAreaFastVec`): (jumlah + 2) >> 2, setengah ke atas. Baris 0: 2 2 3 3,
        // baris 1: 3 3 4 4 -> blok kiri 10 -> 2.5 -> 3, kanan 14 -> 3.5 -> 4.
        let src = Image::from_bgr(4, 2, gray(&[2, 2, 3, 3, 3, 3, 4, 4])).unwrap();
        let small = resize_area(&src, 2, 1);
        assert_eq!((small.pixel(0, 0), small.pixel(1, 0)), ([3; 3], [4; 3]));
        // 2x1: cvRound(jumlah * 0.5f), setengah-ke-genap: 2+3 -> 2.5 -> 2, 3+4 -> 3.5 -> 4.
        let src = Image::from_bgr(4, 1, gray(&[2, 3, 3, 4])).unwrap();
        let small = resize_area(&src, 2, 1);
        assert_eq!((small.pixel(0, 0), small.pixel(1, 0)), ([2; 3], [4; 3]));
    }

    #[test]
    fn area_general_weights_partial_cells() {
        // 3 -> 2 kolom: sel 1.5 piksel; kolom tengah dibagi dua.
        let row = [0u8, 90, 180];
        let data = row.iter().flat_map(|&v| [v, v, v]).collect::<Vec<u8>>();
        let src = Image::from_bgr(3, 1, data).unwrap();
        let small = resize_area(&src, 2, 1);
        // (0*1 + 90*0.5)/1.5 = 30, (90*0.5 + 180*1)/1.5 = 150.
        assert_eq!(small.pixel(0, 0), [30, 30, 30]);
        assert_eq!(small.pixel(1, 0), [150, 150, 150]);
    }

    #[test]
    fn encode_jpeg_round_trips_and_downscales() {
        let img = Image::filled(100, 50, [10, 120, 240]);
        let b64 = encode_jpeg(&img, 40, 85).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let back = decode(&bytes, 0).unwrap();
        assert_eq!((back.width(), back.height()), (40, 20));
        let p = back.pixel(20, 10);
        assert!(p[0].abs_diff(10) < 8 && p[2].abs_diff(240) < 8, "{p:?}");
        assert!(encode_jpeg(&Image::filled(0, 0, [0; 3]), 40, 85).is_none());
    }
}
