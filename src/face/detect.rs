//! YuNet (`face_detection_yunet_2023mar`): tensor masukan dan dekode keluaran seperti
//! `FaceDetectorYN` OpenCV 4.x (`modules/objdetect/src/face_detect.cpp`), termasuk NMS-nya
//! (`dnn::NMSBoxes` atas kotak bilangan bulat). Semua aritmetika float32 seperti OpenCV.

use crate::face::imaging::Image;

/// Langkah tiap kepala keluaran, urutan keluaran OpenCV (`cls_8, cls_16, cls_32`, dst.).
pub const STRIDES: [usize; 3] = [8, 16, 32];
/// Masukan dipad ke kelipatan ini (`padWithDivisor`).
const DIVISOR: usize = 32;
/// Sisi terpanjang citra yang diberikan ke detektor (`detSize` di Go).
pub const DET_SIZE: u32 = 640;

/// Dua belas keluaran YuNet per stride 8, 16, 32: `cls`/`obj` satu nilai per sel, `bbox` empat,
/// `kps` sepuluh, sel berurutan baris demi baris.
pub struct YunetOutputs<'a> {
    pub cls: [&'a [f32]; 3],
    pub obj: [&'a [f32]; 3],
    pub bbox: [&'a [f32]; 3],
    pub kps: [&'a [f32]; 3],
}

/// Satu baris hasil `FaceDetectorYN::detect`, dalam piksel masukan model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawDetection {
    /// x1, y1, lebar, tinggi.
    pub bbox: [f32; 4],
    /// Mata kanan wajah (kiri di citra), mata kiri, ujung hidung, sudut mulut kanan, sudut mulut kiri.
    pub landmarks: [[f32; 2]; 5],
    pub score: f32,
}

impl RawDetection {
    /// Urutan kolom OpenCV: x1, y1, w, h, lima pasang titik kunci, skor.
    pub fn row(&self) -> [f32; 15] {
        let mut row = [0f32; 15];
        row[..4].copy_from_slice(&self.bbox);
        for (i, p) in self.landmarks.iter().enumerate() {
            row[4 + 2 * i] = p[0];
            row[5 + 2 * i] = p[1];
        }
        row[14] = self.score;
        row
    }
}

/// Sisi setelah dipad: `((size - 1) / 32 + 1) * 32`.
pub fn padded(size: u32) -> usize {
    (size as usize).saturating_sub(1) / DIVISOR * DIVISOR + DIVISOR
}

/// Skala dan ukuran citra untuk detektor seperti `Detect` Go: sisi terpanjang dikecilkan ke 640,
/// ukuran dibulatkan setengah-ke-genap (`math.RoundToEven`). `None` bila tidak perlu diperkecil.
pub fn detector_size(width: u32, height: u32) -> (f64, Option<(u32, u32)>) {
    let scale = (f64::from(DET_SIZE) / f64::from(width.max(height))).min(1.0);
    if scale >= 1.0 {
        return (1.0, None);
    }
    let side = |v: u32| (f64::from(v) * scale).round_ties_even().max(1.0) as u32;
    (scale, Some((side(width), side(height))))
}

/// `_to_original` Go: empat nilai kotak dan sepuluh nilai titik kunci dibagi `scale` supaya kembali
/// ke koordinat citra yang belum diperkecil; skor (kolom terakhir) tidak berubah.
pub fn to_original(raw: &[f32; 15], scale: f64) -> [f64; 15] {
    std::array::from_fn(|c| f64::from(raw[c]) / if c < 14 { scale } else { 1.0 })
}

/// Tensor NCHW float tanpa normalisasi dengan urutan kanal BGR, dipad nol di kanan dan bawah
/// (`blobFromImage(padWithDivisor(img))`). Mengembalikan (lebar dipad, tinggi dipad, data).
pub fn input_tensor(img: &Image) -> (usize, usize, Vec<f32>) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (pw, ph) = (padded(img.width()), padded(img.height()));
    let plane = pw * ph;
    let mut tensor = vec![0f32; 3 * plane];
    if img.is_empty() {
        return (pw, ph, tensor);
    }
    for (y, row) in img.as_bgr().chunks_exact(w * 3).enumerate().take(h) {
        for (x, px) in row.as_chunks::<3>().0.iter().enumerate() {
            for (c, &v) in px.iter().enumerate() {
                tensor[c * plane + y * pw + x] = f32::from(v);
            }
        }
    }
    (pw, ph, tensor)
}

/// `FaceDetectorYNImpl::postProcess`: prior per sel, skor `sqrt(cls * obj)`, kotak dan lima titik
/// kunci, lalu NMS bila lebih dari satu kandidat. `input_w`/`input_h` ukuran citra sebelum dipad.
/// Keluaran yang ukurannya tidak cocok menghasilkan daftar kosong.
pub fn decode_yunet(
    outputs: &YunetOutputs<'_>,
    input_w: u32,
    input_h: u32,
    score_threshold: f32,
    nms_threshold: f32,
    top_k: usize,
) -> Vec<RawDetection> {
    let (pad_w, pad_h) = (padded(input_w), padded(input_h));
    let mut faces = Vec::new();
    for (i, &stride) in STRIDES.iter().enumerate() {
        let (cols, rows) = (pad_w / stride, pad_h / stride);
        let cells = cols * rows;
        let (cls, obj, bbox, kps) = (
            outputs.cls[i],
            outputs.obj[i],
            outputs.bbox[i],
            outputs.kps[i],
        );
        if cls.len() < cells
            || obj.len() < cells
            || bbox.len() < cells * 4
            || kps.len() < cells * 10
        {
            return Vec::new();
        }
        let s = stride as f32;
        for r in 0..rows {
            for c in 0..cols {
                let idx = r * cols + c;
                let score = (cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0)).sqrt();
                if score.is_nan() || score < score_threshold {
                    continue;
                }
                let b = &bbox[idx * 4..idx * 4 + 4];
                let (cx, cy) = ((c as f32 + b[0]) * s, (r as f32 + b[1]) * s);
                let (w, h) = (b[2].exp() * s, b[3].exp() * s);
                let k = &kps[idx * 10..idx * 10 + 10];
                faces.push(RawDetection {
                    bbox: [cx - w / 2.0, cy - h / 2.0, w, h],
                    landmarks: std::array::from_fn(|n| {
                        [(k[2 * n] + c as f32) * s, (k[2 * n + 1] + r as f32) * s]
                    }),
                    score,
                });
            }
        }
    }
    if faces.len() <= 1 {
        return faces;
    }
    nms_boxes(&faces, score_threshold, nms_threshold, top_k)
        .into_iter()
        .map(|i| faces[i])
        .collect()
}

/// `Rect2i(int(x), int(y), int(w), int(h))`: dipotong ke arah nol seperti cast C++ (dan dijenuhkan,
/// bukan perilaku tak terdefinisi). Dihitung dalam i128 supaya luas kotak raksasa tidak meluap.
fn int_rect(d: &RawDetection) -> [i128; 4] {
    d.bbox.map(|v| i128::from(v as i32))
}

/// `rectOverlap` = 1 - `jaccardDistance` untuk `Rect2i`.
fn overlap(a: &[i128; 4], b: &[i128; 4]) -> f32 {
    let (area_a, area_b) = (a[2] * a[3], b[2] * b[3]);
    if area_a + area_b <= 0 {
        return 1.0;
    }
    let empty = |r: &[i128; 4]| r[2] <= 0 || r[3] <= 0;
    let (x1, y1) = (a[0].max(b[0]), a[1].max(b[1]));
    let (w, h) = (
        (a[0] + a[2]).min(b[0] + b[2]) - x1,
        (a[1] + a[3]).min(b[1] + b[3]) - y1,
    );
    let inter = if empty(a) || empty(b) || w <= 0 || h <= 0 {
        0.0
    } else {
        (w * h) as f64
    };
    let distance = 1.0 - inter / ((area_a + area_b) as f64 - inter);
    1.0 - distance as f32
}

/// `dnn::NMSBoxes(boxes, scores, score_threshold, nms_threshold, keep, 1.f, top_k)`: kandidat
/// berskor > ambang diurut menurun stabil, dipotong ke `top_k` (0: tanpa batas), lalu yang
/// tumpang-tindihnya > `nms_threshold` dengan yang sudah disimpan dibuang. Indeks urut skor.
fn nms_boxes(
    faces: &[RawDetection],
    score_threshold: f32,
    nms_threshold: f32,
    top_k: usize,
) -> Vec<usize> {
    let boxes: Vec<[i128; 4]> = faces.iter().map(int_rect).collect();
    let mut order: Vec<usize> = (0..faces.len())
        .filter(|&i| faces[i].score > score_threshold)
        .collect();
    order.sort_by(|&a, &b| faces[b].score.total_cmp(&faces[a].score));
    if top_k > 0 && top_k < order.len() {
        order.truncate(top_k);
    }
    let mut keep: Vec<usize> = Vec::new();
    for i in order {
        if keep
            .iter()
            .all(|&k| overlap(&boxes[i], &boxes[k]) <= nms_threshold)
        {
            keep.push(i);
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keluaran buatan untuk masukan `w`x`h`: semua sel skor nol, kotak dan titik kunci nol.
    struct Fake {
        cls: Vec<Vec<f32>>,
        obj: Vec<Vec<f32>>,
        bbox: Vec<Vec<f32>>,
        kps: Vec<Vec<f32>>,
        cols: Vec<usize>,
    }

    impl Fake {
        fn new(w: u32, h: u32) -> Fake {
            let (pw, ph) = (padded(w), padded(h));
            let cells: Vec<usize> = STRIDES.iter().map(|s| (pw / s) * (ph / s)).collect();
            Fake {
                cls: cells.iter().map(|&n| vec![0.0; n]).collect(),
                obj: cells.iter().map(|&n| vec![0.0; n]).collect(),
                bbox: cells.iter().map(|&n| vec![0.0; n * 4]).collect(),
                kps: cells.iter().map(|&n| vec![0.0; n * 10]).collect(),
                cols: STRIDES.iter().map(|s| pw / s).collect(),
            }
        }

        /// Sel (r, c) pada stride ke-`i`: skor `score` (cls = obj = score, jadi sqrt = score),
        /// kotak berpusat di sel dengan sisi `side` piksel.
        fn set(&mut self, i: usize, r: usize, c: usize, score: f32, side: f32) {
            let idx = r * self.cols[i] + c;
            self.cls[i][idx] = score;
            self.obj[i][idx] = score;
            let s = STRIDES[i] as f32;
            self.bbox[i][idx * 4..idx * 4 + 4].copy_from_slice(&[
                0.5,
                0.5,
                (side / s).ln(),
                (side / s).ln(),
            ]);
            for k in 0..5 {
                self.kps[i][idx * 10 + 2 * k] = 0.1 * k as f32;
                self.kps[i][idx * 10 + 2 * k + 1] = 0.2;
            }
        }

        fn outputs(&self) -> YunetOutputs<'_> {
            fn pick(v: &[Vec<f32>]) -> [&[f32]; 3] {
                [&v[0], &v[1], &v[2]]
            }
            YunetOutputs {
                cls: pick(&self.cls),
                obj: pick(&self.obj),
                bbox: pick(&self.bbox),
                kps: pick(&self.kps),
            }
        }
    }

    #[test]
    fn decode_yunet_nms_keeps_best_of_overlapping() {
        let mut fake = Fake::new(100, 60);
        // Dua kotak 40 px bertumpuk (sel bertetangga di stride 8), skor 0.9 dan 0.95.
        fake.set(0, 3, 5, 0.9, 40.0);
        fake.set(0, 3, 6, 0.95, 40.0);
        // Di bawah ambang: dibuang.
        fake.set(1, 0, 0, 0.5, 20.0);
        let found = decode_yunet(&fake.outputs(), 100, 60, 0.85, 0.3, 50);
        assert_eq!(found.len(), 1, "{found:?}");
        let best = found[0];
        assert!((best.score - 0.95).abs() < 1e-6);
        // cx = (6 + 0.5) * 8 = 52, lebar 40 -> x1 = 32; cy = (3 + 0.5) * 8 = 28 -> y1 = 8.
        assert!((best.bbox[0] - 32.0).abs() < 1e-3 && (best.bbox[1] - 8.0).abs() < 1e-3);
        assert!((best.bbox[2] - 40.0).abs() < 1e-3 && (best.bbox[3] - 40.0).abs() < 1e-3);
        // Titik kunci k: ((0.1k + c) * 8, (0.2 + r) * 8).
        assert!((best.landmarks[2][0] - (0.2 + 6.0) * 8.0).abs() < 1e-4);
        assert!((best.landmarks[2][1] - (0.2 + 3.0) * 8.0).abs() < 1e-4);
        assert_eq!(best.row()[14], best.score);
    }

    #[test]
    fn decode_yunet_keeps_separate_faces_in_score_order_up_to_top_k() {
        let mut fake = Fake::new(200, 100);
        fake.set(0, 2, 2, 0.88, 16.0);
        fake.set(0, 2, 20, 0.97, 16.0);
        fake.set(0, 9, 10, 0.92, 16.0);
        let all = decode_yunet(&fake.outputs(), 200, 100, 0.85, 0.3, 50);
        let scores: Vec<f32> = all.iter().map(|d| d.score).collect();
        assert_eq!(scores.len(), 3);
        assert!(scores[0] > scores[1] && scores[1] > scores[2], "{scores:?}");
        // top_k memotong kandidat sebelum NMS, seperti NMSBoxes.
        let two = decode_yunet(&fake.outputs(), 200, 100, 0.85, 0.3, 2);
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].score, scores[0]);
        // Satu kandidat tidak melewati NMS (OpenCV hanya memanggil NMSBoxes bila > 1).
        let mut single = Fake::new(64, 64);
        single.set(2, 0, 0, 0.9, 30.0);
        assert_eq!(
            decode_yunet(&single.outputs(), 64, 64, 0.85, 0.3, 50).len(),
            1
        );
    }

    #[test]
    fn decode_yunet_rejects_mismatched_outputs() {
        let fake = Fake::new(64, 64);
        // Masukan 640x640 butuh sel jauh lebih banyak dari yang ada.
        assert!(decode_yunet(&fake.outputs(), 640, 640, 0.0, 0.3, 50).is_empty());
    }

    #[test]
    fn padding_rounds_up_to_multiples_of_32() {
        assert_eq!(padded(1), 32);
        assert_eq!(padded(32), 32);
        assert_eq!(padded(33), 64);
        assert_eq!(padded(250), 256);
        assert_eq!(padded(640), 640);
    }

    #[test]
    fn bgr_order_is_used_for_model_input() {
        // Piksel merah murni (B=0, G=0, R=255) di (1, 0) pada citra 2x1.
        let img = Image::from_bgr(2, 1, vec![0, 0, 0, 0, 0, 255]).unwrap();
        let (pw, ph, t) = input_tensor(&img);
        assert_eq!((pw, ph), (32, 32));
        assert_eq!(t.len(), 3 * 32 * 32);
        let plane = pw * ph;
        assert_eq!(t[2 * plane + 1], 255.0);
        assert_eq!(t[1], 0.0);
        assert_eq!(t[plane + 1], 0.0);
        // Padding nol.
        assert!(t[2 * plane + 2..3 * plane].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn detector_size_rounds_half_to_even_like_go() {
        // Nilai harapan dari `math.RoundToEven` Go.
        assert_eq!(
            detector_size(1001, 999),
            (0.6393606393606394, Some((640, 639)))
        );
        assert_eq!(detector_size(1919, 1081).1, Some((640, 361)));
        assert_eq!(detector_size(3000, 7).1, Some((640, 1)));
        assert_eq!(detector_size(641, 640).1, Some((640, 639)));
        assert_eq!(detector_size(640, 480), (1.0, None));
        assert_eq!(detector_size(250, 250), (1.0, None));
    }

    #[test]
    fn to_original_divides_box_and_landmarks_but_not_the_score() {
        let raw: [f32; 15] = std::array::from_fn(|c| (c + 1) as f32 * 10.0);
        let row = to_original(&raw, 0.5);
        for c in 0..14 {
            assert_eq!(row[c], f64::from(raw[c]) / 0.5, "kolom {c}");
        }
        assert_eq!(row[14], f64::from(raw[14]));
        // Skala 1 (tanpa perkecilan) tidak mengubah apa pun.
        let same = to_original(&raw, 1.0);
        assert!(same.iter().zip(raw).all(|(a, b)| *a == f64::from(b)));
    }
}
