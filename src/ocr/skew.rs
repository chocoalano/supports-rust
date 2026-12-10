//! Kemiringan: `estimate_skew` dan `deskew` baseline dengan panggilan OpenCV (4.14) yang sama,
//! ditulis ulang dalam Rust murni (tanpa OpenCV): ambang Otsu, pengecilan `INTER_AREA`,
//! `warpAffine` dengan batas konstan (tetangga terdekat untuk pencarian sudut, bikubik 4x4
//! `INTER_CUBIC` berbobot titik tetap untuk halaman akhir). Port `GO/internal/ocr/skew_opencv.go`.

use std::sync::OnceLock;

use crate::error::ApiError;
use crate::ocr::errors::engine_failed;
use crate::ocr::imaging::GrayImage;
use crate::ocr::layout::Word;

/// Derajat yang dicari; lebih jauh dari ini difoto dari samping.
pub const MAX_SKEW: f64 = 10.0;
/// Kurang dari ini tak sepadan dengan pengambilan sampel ulang.
pub const MIN_SKEW: f64 = 0.4;
/// Seberapa lebih tajam baris teks yang diluruskan harus menjadi.
pub const MIN_SKEW_GAIN: f64 = 2.0;
/// Dan seberapa menonjol sudut terbaik dari yang lain.
pub const MIN_SKEW_PEAK: f64 = 8.0;
/// Sisi pendek salinan yang diperkecil.
pub const MIN_SKEW_SIDE: usize = 8;

/// Sisi terpanjang salinan tempat sudut dicari.
const SEARCH_SIDE: f64 = 800.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Interpolation {
    Nearest,
    Cubic,
}

/// `saturate_cast<int>(double)`: `cvRound` (setengah ke genap), dipotong ke jangkauan int.
fn cv_round(v: f64) -> i32 {
    v.round_ties_even()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// `cv::getRotationMatrix2D` pada (cx, cy), yang pusatnya `Point2f` (float32), skala 1.
pub(crate) fn rotation_matrix(cx: f64, cy: f64, angle: f64) -> [f64; 6] {
    let radians = angle * (std::f64::consts::PI / 180.0);
    let (alpha, beta) = (radians.cos(), radians.sin());
    let (cx, cy) = (f64::from(cx as f32), f64::from(cy as f32));
    [
        alpha,
        beta,
        (1.0 - alpha) * cx - beta * cy,
        -beta,
        alpha,
        beta * cx + (1.0 - alpha) * cy,
    ]
}

/// `cv::invertAffineTransform`.
fn invert_affine(m: &[f64; 6]) -> [f64; 6] {
    let d = m[0] * m[4] - m[1] * m[3];
    let d = if d != 0.0 { 1.0 / d } else { 0.0 };
    let (a11, a22, a12, a21) = (m[4] * d, m[0] * d, -m[1] * d, -m[3] * d);
    [
        a11,
        a12,
        -a11 * m[2] - a12 * m[5],
        a21,
        a22,
        -a21 * m[2] - a22 * m[5],
    ]
}

const AB_BITS: i32 = 10;
const AB_SCALE: f64 = (1 << AB_BITS) as f64;
const INTER_BITS: i32 = 5;
const INTER_TAB_SIZE: usize = 1 << INTER_BITS;
const REMAP_COEF_BITS: i32 = 15;
const REMAP_COEF_SCALE: f32 = (1 << REMAP_COEF_BITS) as f32;

/// `interpolateCubic` OpenCV (A = -0.75), float32.
fn cubic_coefficients(x: f32) -> [f32; 4] {
    const A: f32 = -0.75;
    let c0 = ((A * (x + 1.0) - 5.0 * A) * (x + 1.0) + 8.0 * A) * (x + 1.0) - 4.0 * A;
    let c1 = ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
    let c2 = ((A + 2.0) * (1.0 - x) - (A + 3.0)) * (1.0 - x) * (1.0 - x) + 1.0;
    [c0, c1, c2, 1.0 - c0 - c1 - c2]
}

/// `BicubicTab_i` (`initInterTab2D`): 32 x 32 sel, 16 bobot `short` berskala 2^15 yang jumlahnya
/// dipaksa tepat 2^15 dengan mengoreksi bobot terbesar/terkecil di empat sel tengah.
fn cubic_table() -> &'static [[i16; 16]] {
    static TABLE: OnceLock<Vec<[i16; 16]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let scale = 1.0f32 / INTER_TAB_SIZE as f32;
        let axis: Vec<[f32; 4]> = (0..INTER_TAB_SIZE)
            .map(|i| cubic_coefficients(i as f32 * scale))
            .collect();
        let mut out = Vec::with_capacity(INTER_TAB_SIZE * INTER_TAB_SIZE);
        for vy in &axis {
            for vx in &axis {
                let mut cell = [0i16; 16];
                let mut sum = 0i32;
                for k1 in 0..4 {
                    for k2 in 0..4 {
                        let v = vy[k1] * vx[k2];
                        let q = (v * REMAP_COEF_SCALE)
                            .round_ties_even()
                            .clamp(f32::from(i16::MIN), f32::from(i16::MAX))
                            as i16;
                        cell[k1 * 4 + k2] = q;
                        sum += i32::from(q);
                    }
                }
                if sum != 1 << REMAP_COEF_BITS {
                    let diff = sum - (1 << REMAP_COEF_BITS);
                    let (mut max_at, mut min_at) = (10usize, 10usize);
                    for k1 in 2..4 {
                        for k2 in 2..4 {
                            let at = k1 * 4 + k2;
                            if cell[at] < cell[min_at] {
                                min_at = at;
                            } else if cell[at] > cell[max_at] {
                                max_at = at;
                            }
                        }
                    }
                    if diff < 0 {
                        cell[max_at] = (i32::from(cell[max_at]) - diff) as i16;
                    } else {
                        cell[min_at] = (i32::from(cell[min_at]) - diff) as i16;
                    }
                }
                out.push(cell);
            }
        }
        out
    })
}

fn saturate_i16(v: i32) -> i32 {
    v.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// `cv::warpAffine` untuk satu kanal 8-bit dengan batas konstan `border`: `m` adalah matriks maju
/// (sumber ke tujuan), dibalik di dalam seperti OpenCV. Koordinat memakai titik tetap OpenCV
/// (10 bit, 5 bit sub-piksel untuk bikubik); bobot bikubik dari `cubic_table`.
pub(crate) fn warp_affine(
    src: &GrayImage,
    m: &[f64; 6],
    w: usize,
    h: usize,
    interpolation: Interpolation,
    border: u8,
) -> GrayImage {
    let inv = invert_affine(m);
    let mut out = GrayImage {
        w,
        h,
        pix: vec![border; w * h],
    };
    if src.w == 0 || src.h == 0 || w == 0 || h == 0 {
        return out;
    }
    let nearest = interpolation == Interpolation::Nearest;
    let round_delta = if nearest {
        (1 << AB_BITS) / 2
    } else {
        (1 << AB_BITS) / INTER_TAB_SIZE as i32 / 2
    };
    let adelta: Vec<i32> = (0..w)
        .map(|x| cv_round(inv[0] * x as f64 * AB_SCALE))
        .collect();
    let bdelta: Vec<i32> = (0..w)
        .map(|x| cv_round(inv[3] * x as f64 * AB_SCALE))
        .collect();
    let (sw, sh) = (src.w as i32, src.h as i32);
    let table = (!nearest).then(cubic_table);
    let inside_w = (sw - 3).max(0) as u32;
    let inside_h = (sh - 3).max(0) as u32;
    let tap = |x: i32, y: i32| -> i32 {
        if (x as u32) < sw as u32 && (y as u32) < sh as u32 {
            i32::from(src.pix[y as usize * src.w + x as usize])
        } else {
            i32::from(border)
        }
    };

    for y in 0..h {
        let x0 = cv_round((inv[1] * y as f64 + inv[2]) * AB_SCALE).wrapping_add(round_delta);
        let y0 = cv_round((inv[4] * y as f64 + inv[5]) * AB_SCALE).wrapping_add(round_delta);
        let row = &mut out.pix[y * w..(y + 1) * w];
        for (x, d) in row.iter_mut().enumerate() {
            let (fx, fy) = (x0.wrapping_add(adelta[x]), y0.wrapping_add(bdelta[x]));
            let Some(table) = table else {
                let (sx, sy) = (saturate_i16(fx >> AB_BITS), saturate_i16(fy >> AB_BITS));
                *d = tap(sx, sy) as u8;
                continue;
            };
            let (fx, fy) = (fx >> (AB_BITS - INTER_BITS), fy >> (AB_BITS - INTER_BITS));
            let sx = saturate_i16(fx >> INTER_BITS) - 1;
            let sy = saturate_i16(fy >> INTER_BITS) - 1;
            let alpha = ((fy & (INTER_TAB_SIZE as i32 - 1)) * INTER_TAB_SIZE as i32
                + (fx & (INTER_TAB_SIZE as i32 - 1))) as usize;
            let weights = &table[alpha];
            let mut sum = 0i32;
            if (sx as u32) < inside_w && (sy as u32) < inside_h {
                for k1 in 0..4 {
                    let base = (sy as usize + k1) * src.w + sx as usize;
                    for k2 in 0..4 {
                        sum += i32::from(src.pix[base + k2]) * i32::from(weights[k1 * 4 + k2]);
                    }
                }
            } else {
                for k1 in 0..4 {
                    for k2 in 0..4 {
                        sum +=
                            tap(sx + k2 as i32, sy + k1 as i32) * i32::from(weights[k1 * 4 + k2]);
                    }
                }
            }
            *d = ((sum + (1 << (REMAP_COEF_BITS - 1))) >> REMAP_COEF_BITS).clamp(0, 255) as u8;
        }
    }
    out
}

/// `getThreshVal_Otsu_8u` OpenCV: ambang yang memaksimalkan varians antar-kelas; 0 bila
/// citra hanya punya satu kelas.
pub(crate) fn otsu_threshold(pix: &[u8]) -> u8 {
    let mut hist = [0u32; 256];
    for &v in pix {
        hist[usize::from(v)] += 1;
    }
    let scale = 1.0 / pix.len() as f64;
    let mut mu = 0.0f64;
    for (i, &count) in hist.iter().enumerate() {
        mu += i as f64 * f64::from(count);
    }
    mu *= scale;
    let (mut mu1, mut q1, mut max_sigma, mut max_val) = (0.0f64, 0.0f64, 0.0f64, 0usize);
    let eps = f64::from(f32::EPSILON);
    for (i, &count) in hist.iter().enumerate() {
        let p = f64::from(count) * scale;
        mu1 *= q1;
        q1 += p;
        let q2 = 1.0 - q1;
        if q1.min(q2) < eps || q1.max(q2) > 1.0 - eps {
            continue;
        }
        mu1 = (mu1 + i as f64 * p) / q1;
        let mu2 = (mu - q1 * mu1) / q2;
        let sigma = q1 * q2 * (mu1 - mu2) * (mu1 - mu2);
        if sigma > max_sigma {
            max_sigma = sigma;
            max_val = i;
        }
    }
    max_val as u8
}

fn saturate_u8(v: f32) -> u8 {
    v.round_ties_even().clamp(0.0, 255.0) as u8
}

/// `cv::resize(src, dst, Size(), scale, scale, INTER_AREA)` untuk pengecilan (`scale < 1`):
/// ukuran tujuan `cvRound(sisi * scale)` dan faktor `1/scale` apa adanya (bukan rasio ukuran),
/// seperti OpenCV bila `dsize` kosong. Skala bulat memakai jalur cepat rerata blok; selain itu
/// tabel bobot luas `computeResizeAreaTab` dengan akumulasi float dalam urutan yang sama.
pub(crate) fn resize_area(src: &GrayImage, scale: f64) -> GrayImage {
    let dw = cv_round(src.w as f64 * scale).max(1) as usize;
    let dh = cv_round(src.h as f64 * scale).max(1) as usize;
    if src.pix.is_empty() || scale >= 1.0 {
        return src.clone();
    }
    let inv = 1.0 / scale;
    let ix = cv_round(inv);
    let fast = (inv - f64::from(ix)).abs() < f64::EPSILON;
    let pix = if fast {
        area_fast(src, dw, dh, ix as usize)
    } else {
        area_general(src, dw, dh, inv)
    };
    GrayImage { w: dw, h: dh, pix }
}

/// `resizeAreaFast_` satu kanal: rerata blok `k x k`; blok terpotong di tepi dirata menurut
/// jumlah pikselnya. Skala 2 memakai `ResizeAreaFastVec` yang membulatkan setengah ke atas
/// (`(jumlah + 2) >> 2`); skala bulat lain `cvRound(jumlah * (1.f / luas))`.
fn area_fast(src: &GrayImage, dw: usize, dh: usize, k: usize) -> Vec<u8> {
    let (sw, sh) = (src.w, src.h);
    let scale = 1.0f32 / (k * k) as f32;
    let full_cols = sw / k;
    let mut out = vec![0u8; dw * dh];
    for dy in 0..dh {
        let sy0 = dy * k;
        if sy0 >= sh {
            continue;
        }
        let full_rows = sy0 + k <= sh;
        for dx in 0..dw {
            let sx0 = dx * k;
            out[dy * dw + dx] = if full_rows && dx < full_cols {
                let mut sum = 0i32;
                for sy in sy0..sy0 + k {
                    for sx in sx0..sx0 + k {
                        sum += i32::from(src.pix[sy * sw + sx]);
                    }
                }
                if k == 2 {
                    ((sum + 2) >> 2) as u8
                } else {
                    saturate_u8(sum as f32 * scale)
                }
            } else {
                let (mut sum, mut count) = (0i32, 0i32);
                for sy in sy0..(sy0 + k).min(sh) {
                    for sx in sx0..(sx0 + k).min(sw) {
                        sum += i32::from(src.pix[sy * sw + sx]);
                        count += 1;
                    }
                }
                if count == 0 {
                    0
                } else {
                    saturate_u8(sum as f32 / count as f32)
                }
            };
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
fn area_tab(ssize: usize, dsize: usize, scale: f64) -> Vec<Decimate> {
    let mut tab = Vec::with_capacity(ssize * 2);
    for dx in 0..dsize {
        let fsx1 = dx as f64 * scale;
        let fsx2 = fsx1 + scale;
        let cell = scale.min(ssize as f64 - fsx1);
        let sx2 = (fsx2.floor() as i64).min(ssize as i64 - 1);
        let sx1 = (fsx1.ceil() as i64).min(sx2);
        if sx1 as f64 - fsx1 > 1e-3 && sx1 >= 1 {
            tab.push(Decimate {
                di: dx,
                si: (sx1 - 1) as usize,
                alpha: ((sx1 as f64 - fsx1) / cell) as f32,
            });
        }
        for sx in sx1.max(0)..sx2 {
            tab.push(Decimate {
                di: dx,
                si: sx as usize,
                alpha: (1.0 / cell) as f32,
            });
        }
        if fsx2 - sx2 as f64 > 1e-3 && sx2 >= 0 {
            tab.push(Decimate {
                di: dx,
                si: sx2 as usize,
                alpha: ((fsx2 - sx2 as f64).min(1.0).min(cell) / cell) as f32,
            });
        }
    }
    tab
}

/// `ResizeArea_Invoker` satu kanal: baris sumber ditimbang per kolom ke `buf`, lalu dijumlah per
/// baris tujuan ke `sum` dan ditulis saat baris tujuan berganti. Kali dan tambah terpisah (IEEE);
/// OpenCV aarch64 menyatukannya menjadi FMA sehingga di sana ada selisih +-1 pada sebagian kecil
/// piksel.
fn area_general(src: &GrayImage, dw: usize, dh: usize, scale: f64) -> Vec<u8> {
    let sw = src.w;
    let xtab = area_tab(sw, dw, scale);
    let ytab = area_tab(src.h, dh, scale);
    let mut out = vec![0u8; dw * dh];
    let (mut buf, mut sum) = (vec![0f32; dw], vec![0f32; dw]);
    let Some(first) = ytab.first() else {
        return out;
    };
    let mut prev_dy = first.di;
    let flush = |out: &mut [u8], dy: usize, sum: &[f32]| {
        for (d, s) in out[dy * dw..(dy + 1) * dw].iter_mut().zip(sum) {
            *d = saturate_u8(*s);
        }
    };
    for y in &ytab {
        let row = &src.pix[y.si * sw..(y.si + 1) * sw];
        buf.fill(0.0);
        for x in &xtab {
            buf[x.di] += f32::from(row[x.si]) * x.alpha;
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

/// `numpy.arange` untuk float: `start + i*delta` dengan delta selisih dua nilai pertama.
fn arange(start: f64, stop: f64, step: f64) -> Vec<f64> {
    let n = ((stop - start) / step).ceil().max(0.0) as usize;
    let delta = (start + step) - start;
    (0..n).map(|i| start + i as f64 * delta).collect()
}

/// Derajat memutar halaman berlawanan arah jarum jam agar barisnya datar, atau 0. Teks yang
/// berbaris menyisakan proyeksi tintanya ke sumbu tegak dengan punggung tajam; kemiringan
/// mengaburkannya. Dicari pada salinan yang diperkecil, dua tahap.
pub fn estimate_skew(gray: &GrayImage) -> f64 {
    if gray.pix.is_empty() {
        return 0.0;
    }
    let scale = SEARCH_SIDE / gray.w.max(gray.h) as f64;
    if scale < 1.0 && (gray.w.min(gray.h) as f64) * scale < MIN_SKEW_SIDE as f64 {
        return 0.0;
    }
    let shrunk;
    let small = if scale < 1.0 {
        shrunk = resize_area(gray, scale);
        &shrunk
    } else {
        gray
    };
    // THRESH_BINARY_INV | THRESH_OTSU: tinta 255 di bawah (atau pada) ambang.
    let threshold = otsu_threshold(&small.pix);
    let ink = GrayImage {
        w: small.w,
        h: small.h,
        pix: small
            .pix
            .iter()
            .map(|&v| if v <= threshold { 255 } else { 0 })
            .collect(),
    };
    let total: u64 = ink.pix.iter().map(|&v| u64::from(v)).sum();
    if ink.pix.is_empty() || (total as f64) / (ink.pix.len() as f64) / 255.0 < 0.001 {
        return 0.0; // nyaris tanpa tinta
    }

    let (width, height) = (ink.w, ink.h);
    let sharpness = |angle: f64| -> f64 {
        let m = rotation_matrix(width as f64 / 2.0, height as f64 / 2.0, angle);
        let turned = warp_affine(&ink, &m, width, height, Interpolation::Nearest, 0);
        let (mut previous, mut score) = (0.0f64, 0.0f64);
        for y in 0..height {
            let row: f64 = turned.pix[y * width..(y + 1) * width]
                .iter()
                .map(|&v| f64::from(v))
                .sum();
            if y > 0 {
                let d = row - previous;
                score += d * d;
            }
            previous = row;
        }
        score
    };

    let grid = arange(-MAX_SKEW, MAX_SKEW + 0.01, 0.5);
    let scores: Vec<f64> = grid.iter().map(|&a| sharpness(a)).collect();
    let mut best = 0;
    for (i, &s) in scores.iter().enumerate() {
        if s > scores[best] {
            best = i;
        }
    }
    let coarse = grid[best];
    let level = sharpness(0.0);
    let mut ordered = scores.clone();
    ordered.sort_by(f64::total_cmp);
    let mut median = ordered[ordered.len() / 2];
    if ordered.len().is_multiple_of(2) {
        median = (ordered[ordered.len() / 2 - 1] + median) / 2.0;
    }
    if level <= 0.0
        || median <= 0.0
        || coarse.abs() >= MAX_SKEW - 0.5
        || scores[best] / level < MIN_SKEW_GAIN
        || scores[best] / median < MIN_SKEW_PEAK
    {
        return 0.0;
    }

    let (mut fine, mut fine_score) = (0.0f64, f64::NEG_INFINITY);
    for angle in arange(coarse - 0.5, coarse + 0.51, 0.1) {
        let s = sharpness(angle);
        if s > fine_score || (s == fine_score && angle.abs() < fine.abs()) {
            fine = angle;
            fine_score = s;
        }
    }
    if fine.abs() < MIN_SKEW {
        return 0.0;
    }
    format!("{fine:.2}").parse().unwrap_or(fine)
}

/// Halaman dengan teks datar dan matriks yang membawa pikselnya kembali ke asal, atau halaman
/// tak berubah dan `None`. Kanvas membesar memuat semua sudut; area baru putih kertas.
pub fn deskew(gray: &GrayImage) -> Result<(GrayImage, Option<[f64; 6]>), ApiError> {
    let angle = estimate_skew(gray);
    if angle == 0.0 {
        return Ok((gray.clone(), None));
    }
    let (width, height) = (gray.w as f64, gray.h as f64);
    let mut m = rotation_matrix(width / 2.0, height / 2.0, angle);
    let (cos, sin) = (m[0].abs(), m[1].abs());
    let new_w = (height * sin + width * cos).ceil();
    let new_h = (height * cos + width * sin).ceil();
    if !(new_w >= 1.0 && new_h >= 1.0 && new_w <= 65_535.0 * 2.0 && new_h <= 65_535.0 * 2.0) {
        return Err(engine_failed("The page could not be straightened."));
    }
    m[2] += new_w / 2.0 - width / 2.0;
    m[5] += new_h / 2.0 - height / 2.0;
    let level = warp_affine(
        gray,
        &m,
        new_w as usize,
        new_h as usize,
        Interpolation::Cubic,
        255,
    );

    // cv2.invertAffineTransform
    let d = m[0] * m[4] - m[1] * m[3];
    let d = if d != 0.0 { 1.0 / d } else { d };
    let (a11, a22, a12, a21) = (m[4] * d, m[0] * d, -m[1] * d, -m[3] * d);
    let inverse = [
        a11,
        a12,
        -a11 * m[2] - a12 * m[5],
        a21,
        a22,
        -a21 * m[2] - a22 * m[5],
    ];
    Ok((level, Some(inverse)))
}

/// Menempatkan kembali kata yang dibaca pada halaman lurus ke halaman semula: sudut tiap kotak
/// melewati kebalikan putaran dan kotak menjadi persegi yang memuatnya.
pub fn map_back(words: Vec<Word>, inverse: &[f64; 6], width: i32, height: i32) -> Vec<Word> {
    words
        .into_iter()
        .map(|mut w| {
            let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
            let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            let corners = [
                (w.left, w.top),
                (w.left + w.w, w.top),
                (w.left, w.top + w.h),
                (w.left + w.w, w.top + w.h),
            ];
            for (cx, cy) in corners {
                let (cx, cy) = (f64::from(cx), f64::from(cy));
                let x = cx * inverse[0] + cy * inverse[1] + inverse[2];
                let y = cx * inverse[3] + cy * inverse[4] + inverse[5];
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            let left = (min_x.floor() as i32).max(0);
            let top = (min_y.floor() as i32).max(0);
            let right = (max_x.ceil() as i32).min(width);
            let bottom = (max_y.ceil() as i32).min(height);
            w.left = left;
            w.top = top;
            w.w = (right - left).max(0);
            w.h = (bottom - top).max(0);
            w
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::fixture;
    use crate::ocr::imaging::{decode_png, prepare};
    use serde_json::Value;

    /// Halaman sintetis: dua belas baris teks (balok gelap berspasi) di atas kertas putih.
    fn text_page(w: usize, h: usize) -> GrayImage {
        let mut img = GrayImage {
            w,
            h,
            pix: vec![255; w * h],
        };
        let mut seed = 12345u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize
        };
        let (mut y, line_h, pitch) = (h / 8, 12usize, 34usize);
        while y + line_h < h - h / 8 {
            let mut x = w / 8;
            while x < w - w / 8 {
                let word = 20 + next() % 60;
                for yy in y..y + line_h {
                    for xx in x..(x + word).min(w - w / 8) {
                        img.pix[yy * w + xx] = 20;
                    }
                }
                x += word + 10 + next() % 8;
            }
            y += pitch;
        }
        img
    }

    fn tilt(img: &GrayImage, degrees: f64) -> GrayImage {
        let m = rotation_matrix(img.w as f64 / 2.0, img.h as f64 / 2.0, degrees);
        warp_affine(img, &m, img.w, img.h, Interpolation::Cubic, 255)
    }

    fn manifest() -> Value {
        serde_json::from_slice(&fixture("manifest.json")).unwrap()
    }

    #[test]
    fn deskew_levels_a_3_degree_tilt() {
        let level = text_page(900, 640);
        let tilted = tilt(&level, 3.0);
        let angle = estimate_skew(&tilted);
        assert!(
            (angle.abs() - 3.0).abs() <= 0.3,
            "sudut terestimasi {angle}"
        );
        assert!(
            angle < 0.0,
            "memutar halaman yang miring +3 butuh sudut negatif: {angle}"
        );
        let (fixed, inverse) = deskew(&tilted).unwrap();
        assert!(inverse.is_some());
        assert!(fixed.w > tilted.w && fixed.h > tilted.h, "kanvas membesar");
        // Setelah diluruskan, tak ada kemiringan berarti yang tersisa.
        assert!(
            estimate_skew(&fixed).abs() < MIN_SKEW,
            "sisa {}",
            estimate_skew(&fixed)
        );
    }

    #[test]
    fn deskew_leaves_level_page_alone() {
        let level = text_page(900, 640);
        let (same, inverse) = deskew(&level).unwrap();
        assert_eq!(inverse, None);
        assert_eq!(same, level);
        // Miring 0.2 derajat: di bawah ambang 0.4, tak sepadan dengan sampel ulang.
        let slight = tilt(&level, 0.2);
        assert!(estimate_skew(&slight).abs() < MIN_SKEW);
        let (same, inverse) = deskew(&slight).unwrap();
        assert_eq!((inverse, same), (None, slight));
    }

    #[test]
    fn deskew_blank_page_is_identity() {
        for (w, h) in [(300, 200), (1, 1), (3, 2000), (0, 0)] {
            let blank = GrayImage {
                w,
                h,
                pix: vec![255; w * h],
            };
            let (same, inverse) = deskew(&blank).unwrap();
            assert_eq!((inverse, same), (None, blank), "{w}x{h}");
        }
        // Lembar hitam polos: Otsu tak menemukan dua kelas, tak ada kemiringan.
        let black = GrayImage {
            w: 100,
            h: 100,
            pix: vec![0; 10_000],
        };
        assert_eq!(deskew(&black).unwrap().1, None);
    }

    #[test]
    fn deskew_matches_the_go_baseline_on_its_pages() {
        let skew = manifest()["skew"].clone();
        for (name, want) in skew.as_object().unwrap() {
            let gray = decode_png(&fixture(&format!("page_{name}.png")), 1_000_000_000).unwrap();
            let prepared = prepare(gray);
            let angle = estimate_skew(&prepared);
            let want_angle = want["angle"].as_f64().unwrap();
            assert!(
                (angle - want_angle).abs() < 1e-9,
                "{name}: sudut {angle}, baseline {want_angle}"
            );
            let (level, inverse) = deskew(&prepared).unwrap();
            assert_eq!(
                (level.w as u64, level.h as u64),
                (
                    want["width"].as_u64().unwrap(),
                    want["height"].as_u64().unwrap()
                ),
                "{name}: ukuran kanvas"
            );
            match (&inverse, want["inverse"].as_array()) {
                (None, None) => assert_eq!(level, prepared, "{name}"),
                (Some(got), Some(want)) => {
                    for (i, v) in want.iter().enumerate() {
                        assert!(
                            (got[i] - v.as_f64().unwrap()).abs() < 1e-9,
                            "{name}: inverse[{i}]"
                        );
                    }
                }
                other => panic!("{name}: kebalikan {other:?}"),
            }
        }
    }

    #[test]
    fn deskewed_pixels_equal_the_go_baseline_byte_for_byte() {
        let skew = manifest()["skew"].clone();
        let mut straightened = 0;
        for (name, want) in skew.as_object().unwrap() {
            let prepared =
                prepare(decode_png(&fixture(&format!("page_{name}.png")), 1_000_000_000).unwrap());
            let (level, inverse) = deskew(&prepared).unwrap();
            assert_eq!(
                sha(&level.pix),
                want["level_sha256"].as_str().unwrap(),
                "{name}: piksel halaman lurus berbeda dari baseline"
            );
            if inverse.is_some() {
                // Halaman hasil baseline sendiri (level_*.png) sama dengan yang dihitung ulang.
                let golden =
                    decode_png(&fixture(&format!("level_{name}.png")), 1_000_000_000).unwrap();
                assert_eq!(level, golden, "{name}");
                straightened += 1;
            }
        }
        assert_eq!(straightened, 4);
    }

    fn sha(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn map_back_takes_boxes_through_the_inverse() {
        // Putaran 3 derajat: kotak di halaman lurus kembali ke sekitar tempat asalnya.
        let level = text_page(900, 640);
        let tilted = tilt(&level, 3.0);
        let (_, inverse) = deskew(&tilted).unwrap();
        let inverse = inverse.unwrap();
        let word = |left, top, w, h| Word {
            text: "x".into(),
            left,
            top,
            w,
            h,
            ..Word::default()
        };
        let out = map_back(
            vec![word(100, 200, 80, 20), word(0, 0, 5000, 5000)],
            &inverse,
            900,
            640,
        );
        assert_eq!(out.len(), 2);
        let first = &out[0];
        assert!(
            first.w >= 80 && first.h >= 20,
            "kotak memuat sudut-sudut yang diputar: {first:?}"
        );
        assert!(first.left >= 0 && first.top >= 0);
        // Kotak raksasa dipotong ke halaman.
        let big = &out[1];
        assert_eq!(
            (big.left, big.top, big.left + big.w, big.top + big.h),
            (0, 0, 900, 640)
        );
        // Identitas: kotak tetap.
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let same = map_back(vec![word(10, 20, 30, 40)], &identity, 100, 100);
        assert_eq!(
            (same[0].left, same[0].top, same[0].w, same[0].h),
            (10, 20, 30, 40)
        );
    }

    #[test]
    fn rotation_matrix_is_getrotationmatrix2d() {
        let m = rotation_matrix(450.0, 320.0, 3.0);
        let (s, c) = (3.0f64.to_radians().sin(), 3.0f64.to_radians().cos());
        let want = [
            c,
            s,
            (1.0 - c) * 450.0 - s * 320.0,
            -s,
            c,
            s * 450.0 + (1.0 - c) * 320.0,
        ];
        for i in 0..6 {
            assert!((m[i] - want[i]).abs() < 1e-12, "m[{i}]");
        }
        // Pusat dibulatkan ke float32 seperti Point2f.
        let off = rotation_matrix(0.1, 0.1, 0.0);
        assert_eq!(off[2], 0.0);
    }

    #[test]
    fn warp_identity_and_translation_are_exact() {
        let img = text_page(64, 48);
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        for how in [Interpolation::Nearest, Interpolation::Cubic] {
            assert_eq!(warp_affine(&img, &identity, 64, 48, how, 0), img, "{how:?}");
        }
        // Geser 5 piksel ke kanan: kolom kiri terisi warna batas.
        let shift = [1.0, 0.0, 5.0, 0.0, 1.0, 0.0];
        let moved = warp_affine(&img, &shift, 64, 48, Interpolation::Cubic, 77);
        assert!(
            moved
                .pix
                .chunks(64)
                .all(|row| row[..5].iter().all(|&v| v == 77))
        );
        for y in 0..48 {
            assert_eq!(
                &moved.pix[y * 64 + 5..y * 64 + 64],
                &img.pix[y * 64..y * 64 + 59]
            );
        }
    }

    #[test]
    fn otsu_splits_two_levels() {
        let mut pix = vec![200u8; 100];
        pix[..30].fill(40);
        let t = otsu_threshold(&pix);
        assert!((40..200).contains(&t), "{t}");
        assert_eq!(otsu_threshold(&[7u8; 50]), 0, "satu kelas: tak ada ambang");
    }

    #[test]
    fn area_resize_averages_blocks() {
        let flat = GrayImage {
            w: 1600,
            h: 1000,
            pix: vec![123; 1_600_000],
        };
        let small = resize_area(&flat, 0.5);
        assert_eq!((small.w, small.h), (800, 500));
        assert!(small.pix.iter().all(|&v| v == 123));
        // 2x2 dirata dengan pembulatan setengah ke atas: (0+0+0+255+2)>>2 = 64.
        let mut quad = GrayImage {
            w: 4,
            h: 2,
            pix: vec![0; 8],
        };
        quad.pix[1] = 255;
        quad.pix[2] = 255;
        quad.pix[3] = 255;
        quad.pix[6] = 255;
        quad.pix[7] = 255;
        let half = resize_area(&quad, 0.5);
        assert_eq!(
            (half.w, half.h, half.pix.as_slice()),
            (2, 1, &[64u8, 255][..])
        );
        // Skala tak bulat: nilai tetap dalam jangkauan sumber.
        let page = text_page(1100, 700);
        let shrunk = resize_area(&page, 800.0 / 1100.0);
        assert_eq!((shrunk.w, shrunk.h), (800, 509));
        assert!(shrunk.pix.iter().all(|&v| (20..=255).contains(&v)));
    }
}
