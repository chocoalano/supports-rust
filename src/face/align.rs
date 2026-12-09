//! Penyelarasan lima titik ke templat 112×112 SFace, seperti `FaceRecognizerSF::alignCrop`
//! (`modules/objdetect/src/face_recognize.cpp`): transformasi kesamaan kuadrat terkecil
//! (`getSimilarityTransformMatrix`, Umeyama) lalu `warpAffine` bilinear dengan tepi konstan 0.

use crate::face::imaging::Image;

/// Sisi citra selaras.
pub const SIDE: u32 = 112;

/// Templat SFace: mata kanan wajah (kiri di citra), mata kiri, hidung, sudut mulut kanan, kiri.
pub const TEMPLATE: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// Matriks `[a, b, tx, c, d, ty]` (tujuan = `[[a b tx] [c d ty]]` · sumber) yang membawa lima titik
/// kunci ke [`TEMPLATE`] dengan skala, rotasi, dan geser saja.
///
/// Masukan dibaca sebagai float32 seperti `alignCrop`. Rerata dan selisih dihitung float32 dan
/// kovarians dijumlah f64 seperti `getSimilarityTransformMatrix`, termasuk rerata templat yang
/// ditulis tangan di OpenCV. Untuk 2×2, Umeyama (SVD dengan koreksi pencerminan) punya bentuk
/// tertutup: rotasi `atan2(β, α)` dan skala `2·√(α²+β²)/σ²`, dengan `α = (A00 + A11)/2`,
/// `β = (A10 - A01)/2`, `A = Σ tujuan·sumberᵀ / 5`, `σ²` ragam sumber.
pub fn similarity_to_template(keypoints: &[[f64; 2]; 5]) -> [f64; 6] {
    let src = keypoints.map(|p| [p[0] as f32, p[1] as f32]);
    let mean = |k: usize| (src[0][k] + src[1][k] + src[2][k] + src[3][k] + src[4][k]) / 5.0;
    let src_mean = [mean(0), mean(1)];
    let sd = src.map(|p| [p[0] - src_mean[0], p[1] - src_mean[1]]);
    let dd = TEMPLATE.map(|p| [p[0] - TEMPLATE_MEAN[0], p[1] - TEMPLATE_MEAN[1]]);
    let cov = |i: usize, j: usize| {
        let sum: f64 = (0..5).map(|n| f64::from(dd[n][i] * sd[n][j])).sum();
        sum / 5.0
    };
    let (a00, a01, a10, a11) = (cov(0, 0), cov(0, 1), cov(1, 0), cov(1, 1));
    let var = |k: usize| (0..5).map(|n| f64::from(sd[n][k] * sd[n][k])).sum::<f64>() / 5.0;
    let k = 2.0 / (var(0) + var(1));
    let (alpha, beta) = ((a00 + a11) / 2.0, (a10 - a01) / 2.0);
    let (m00, m01, m10, m11) = (k * alpha, -k * beta, k * beta, k * alpha);
    let (mx, my) = (f64::from(src_mean[0]), f64::from(src_mean[1]));
    [
        m00,
        m01,
        f64::from(TEMPLATE_MEAN[0]) - (m00 * mx + m01 * my),
        m10,
        m11,
        f64::from(TEMPLATE_MEAN[1]) - (m10 * mx + m11 * my),
    ]
}

/// Rerata templat sebagaimana ditulis di `getSimilarityTransformMatrix` OpenCV.
const TEMPLATE_MEAN: [f32; 2] = [56.0262, 71.9008];

/// `warpAffine(src, dst, m, Size(112, 112), INTER_LINEAR, BORDER_CONSTANT, 0)`: `m` memetakan
/// sumber ke tujuan dan dibalik di sini seperti OpenCV. Aritmetika titik-tetap `WarpAffineInvoker`
/// dan `remapBilinear` OpenCV untuk CV_8UC3: koordinat dengan presisi 1/32 piksel (`INTER_BITS` 5,
/// `AB_BITS` 10), bobot 15-bit, dibulatkan setengah ke atas. Sama byte demi byte dengan OpenCV 4.14
/// pada uji pengembangan. Matriks yang tak bisa dibalik atau tak hingga menghasilkan citra hitam.
pub fn warp_112(src: &Image, m: &[f64; 6]) -> Image {
    /// `1 << AB_BITS`.
    const AB_SCALE: f64 = 1024.0;
    /// `AB_SCALE / INTER_TAB_SIZE / 2`.
    const ROUND_DELTA: i64 = 16;
    let black = Image::filled(SIDE, SIDE, [0; 3]);
    let det = m[0] * m[4] - m[1] * m[3];
    if !m.iter().all(|v| v.is_finite()) || det == 0.0 || !det.is_finite() || src.is_empty() {
        return black;
    }
    let d = 1.0 / det;
    let (i0, i1, i3, i4) = (m[4] * d, m[1] * -d, m[3] * -d, m[0] * d);
    let inv = [
        i0,
        i1,
        -i0 * m[2] - i1 * m[5],
        i3,
        i4,
        -i3 * m[2] - i4 * m[5],
    ];
    if !inv.iter().all(|v| v.is_finite()) {
        return black;
    }
    // `saturate_cast<int>(double)`: cvRound, dijenuhkan ke rentang int.
    let fixed = |v: f64| {
        v.round_ties_even()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i64
    };
    let adelta: Vec<i64> = (0..SIDE)
        .map(|x| fixed(inv[0] * f64::from(x) * AB_SCALE))
        .collect();
    let bdelta: Vec<i64> = (0..SIDE)
        .map(|x| fixed(inv[3] * f64::from(x) * AB_SCALE))
        .collect();
    let (w, h) = (i64::from(src.width()), i64::from(src.height()));
    let data = src.as_bgr();
    let pixel = |x: i64, y: i64| -> [i64; 3] {
        if x < 0 || y < 0 || x >= w || y >= h {
            return [0; 3];
        }
        let i = ((y * w + x) * 3) as usize;
        [data[i], data[i + 1], data[i + 2]].map(i64::from)
    };
    let mut out = Vec::with_capacity((SIDE * SIDE * 3) as usize);
    for y in 0..SIDE {
        let x0 = fixed((inv[1] * f64::from(y) + inv[2]) * AB_SCALE) + ROUND_DELTA;
        let y0 = fixed((inv[4] * f64::from(y) + inv[5]) * AB_SCALE) + ROUND_DELTA;
        for (ad, bd) in adelta.iter().zip(&bdelta) {
            let (sx, sy) = ((x0 + ad) >> 5, (y0 + bd) >> 5);
            let (fx, fy) = (sx & 31, sy & 31);
            let (sx, sy) = (sx >> 5, sy >> 5);
            // Bobot (1-fy)(1-fx), (1-fy)fx, fy(1-fx), fy*fx dalam skala 1 << 15.
            let weights = [
                (32 - fy) * (32 - fx) * 32,
                (32 - fy) * fx * 32,
                fy * (32 - fx) * 32,
                fy * fx * 32,
            ];
            let corners = [
                pixel(sx, sy),
                pixel(sx + 1, sy),
                pixel(sx, sy + 1),
                pixel(sx + 1, sy + 1),
            ];
            for c in 0..3 {
                let v: i64 = corners.iter().zip(weights).map(|(p, w)| p[c] * w).sum();
                out.push(((v + (1 << 14)) >> 15).clamp(0, 255) as u8);
            }
        }
    }
    Image::from_bgr(SIDE, SIDE, out).unwrap_or(black)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template() -> [[f64; 2]; 5] {
        TEMPLATE.map(|p| [f64::from(p[0]), f64::from(p[1])])
    }

    fn apply(m: &[f64; 6], p: [f64; 2]) -> [f64; 2] {
        [
            m[0] * p[0] + m[1] * p[1] + m[2],
            m[3] * p[0] + m[4] * p[1] + m[5],
        ]
    }

    #[test]
    fn alignment_maps_template_to_itself() {
        let m = similarity_to_template(&template());
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        for (got, want) in m.iter().zip(identity) {
            // Translasi menyerap selisih rerata templat yang ditulis tangan di OpenCV (< 1e-4).
            assert!((got - want).abs() < 1e-4, "{m:?}");
        }
        for i in [0, 1, 3, 4] {
            assert!((m[i] - identity[i]).abs() < 1e-6, "{m:?}");
        }
    }

    #[test]
    fn alignment_recovers_a_known_similarity() {
        // Sumber = templat diputar 20 derajat, diperbesar 2.5 kali, digeser (300, -40).
        let (s, theta, tx, ty) = (2.5f64, 20f64.to_radians(), 300.0, -40.0);
        let (c, n) = (theta.cos(), theta.sin());
        let forward = [s * c, -s * n, tx, s * n, s * c, ty];
        let source = template().map(|p| apply(&forward, p));
        let m = similarity_to_template(&source);
        // Kebalikan: skala 1/s, rotasi -theta.
        assert!(
            (m[0] - c / s).abs() < 1e-5 && (m[1] - n / s).abs() < 1e-5,
            "{m:?}"
        );
        assert!(
            (m[3] + n / s).abs() < 1e-5 && (m[4] - c / s).abs() < 1e-5,
            "{m:?}"
        );
        for (src, want) in source.iter().zip(template()) {
            let got = apply(&m, *src);
            assert!((got[0] - want[0]).abs() < 1e-3 && (got[1] - want[1]).abs() < 1e-3);
        }
    }

    #[test]
    fn alignment_ignores_reflection() {
        // Titik dicerminkan kiri-kanan: hasilnya tetap rotasi murni (determinan positif).
        let mirrored = template().map(|p| [200.0 - p[0], p[1]]);
        let m = similarity_to_template(&mirrored);
        assert!(m[0] * m[4] - m[1] * m[3] > 0.0, "{m:?}");
        assert!(m.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn warp_with_identity_copies_and_pads_with_zero() {
        let mut data = Vec::new();
        for y in 0..60u32 {
            for x in 0..50u32 {
                data.extend_from_slice(&[(x * 5) as u8, (y * 4) as u8, 200]);
            }
        }
        let src = Image::from_bgr(50, 60, data).unwrap();
        let out = warp_112(&src, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert_eq!((out.width(), out.height()), (SIDE, SIDE));
        assert_eq!(out.pixel(10, 20), src.pixel(10, 20));
        assert_eq!(out.pixel(49, 59), src.pixel(49, 59));
        assert_eq!(out.pixel(80, 80), [0, 0, 0]);
        assert_eq!(out.pixel(30, 100), [0, 0, 0]);
    }

    #[test]
    fn warp_interpolates_bilinearly() {
        // Geser setengah piksel ke kiri: tujuan x mengambil rerata sumber x dan x+1.
        let row: Vec<u8> = (0..4).flat_map(|v: u8| [v * 40, v * 40, v * 40]).collect();
        let src = Image::from_bgr(4, 1, row).unwrap();
        let out = warp_112(&src, &[1.0, 0.0, -0.5, 0.0, 1.0, 0.0]);
        assert_eq!(out.pixel(0, 0), [20, 20, 20]);
        assert_eq!(out.pixel(1, 0), [60, 60, 60]);
        // Setengah di luar: dicampur dengan tepi 0.
        assert_eq!(out.pixel(3, 0), [60, 60, 60]);
    }

    #[test]
    fn degenerate_matrix_gives_a_black_crop() {
        let src = Image::filled(20, 20, [9, 9, 9]);
        let out = warp_112(&src, &[0.0; 6]);
        assert_eq!(out, Image::filled(SIDE, SIDE, [0; 3]));
        let out = warp_112(&src, &[f64::NAN, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert_eq!(out, Image::filled(SIDE, SIDE, [0; 3]));
    }
}
