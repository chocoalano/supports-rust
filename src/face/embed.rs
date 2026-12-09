//! Embedding SFace (`face_recognition_sface_2021dec`): tensor masukan seperti
//! `FaceRecognizerSF::feature` dan pemeriksaan serta normalisasi L2 seperti `embed` di
//! `GO/internal/face/opencv/engine.go`.

use crate::face::imaging::Image;

/// Panjang embedding SFace.
pub const EMBEDDING_DIM: usize = 128;
/// Norma di bawah ini dianggap tanpa wajah (`minEmbeddingNorm` Go).
pub const MIN_NORM: f64 = 1e-6;

/// `blobFromImage(aligned, 1, Size(112, 112), Scalar(), swapRB=true)`: NCHW float 0..255 dengan
/// urutan kanal RGB.
pub fn input_tensor(aligned: &Image) -> Vec<f32> {
    let plane = aligned.width() as usize * aligned.height() as usize;
    let mut tensor = vec![0f32; 3 * plane];
    for (i, px) in aligned.as_bgr().as_chunks::<3>().0.iter().enumerate() {
        tensor[i] = f32::from(px[2]);
        tensor[plane + i] = f32::from(px[1]);
        tensor[2 * plane + i] = f32::from(px[0]);
    }
    tensor
}

fn norm(v: &[f32]) -> f64 {
    v.iter()
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        .sqrt()
}

/// `v / |v|` di tempat, norma dihitung dalam f64 (`face.Normalise` Go); norma nol dibiarkan.
pub fn normalise(v: &mut [f32]) {
    let n = norm(v);
    if n == 0.0 {
        return;
    }
    for x in v.iter_mut() {
        *x = (f64::from(*x) / n) as f32;
    }
}

/// Kemiripan dua embedding ter-normalisasi L2, dipotong ke [-1, 1] (`face.Cosine` Go).
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    debug_assert_eq!(a.len(), b.len(), "panjang embedding berbeda");
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    dot.clamp(-1.0, 1.0)
}

/// Keluaran mentah SFace menjadi embedding satuan; `None` bila ukurannya bukan 128, ada nilai tak
/// hingga, atau normanya di bawah [`MIN_NORM`].
pub fn finish(raw: &[f32]) -> Option<Vec<f32>> {
    if raw.len() != EMBEDDING_DIM || !raw.iter().all(|v| v.is_finite()) || norm(raw) < MIN_NORM {
        return None;
    }
    let mut v = raw.to_vec();
    normalise(&mut v);
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_of_normalised_is_clamped() {
        let mut a = vec![3.0f32, 4.0];
        normalise(&mut a);
        assert_eq!(a, vec![0.6, 0.8]);
        // 0.6f32² + 0.8f32² = 1.0000000477 dalam f64: pembulatan float32 melewati 1, dipotong.
        assert!(f64::from(a[0]).powi(2) + f64::from(a[1]).powi(2) > 1.0);
        assert_eq!(cosine(&a, &a), 1.0);
        assert_eq!(cosine(&a, &[-0.6, -0.8]), -1.0);
        assert_eq!(cosine(&[2.0, 0.0], &[2.0, 0.0]), 1.0);
        assert_eq!(cosine(&[-2.0, 0.0], &[2.0, 0.0]), -1.0);
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        let mut zero = vec![0.0f32; 3];
        normalise(&mut zero);
        assert_eq!(zero, vec![0.0; 3]);
    }

    #[test]
    #[should_panic(expected = "panjang embedding berbeda")]
    #[cfg(debug_assertions)]
    fn cosine_of_different_lengths_is_a_bug() {
        cosine(&[1.0, 0.0], &[1.0]);
    }

    #[test]
    fn finish_checks_size_finiteness_and_norm() {
        let mut raw = vec![0.0f32; EMBEDDING_DIM];
        raw[0] = 3.0;
        raw[1] = -4.0;
        let unit = finish(&raw).unwrap();
        assert_eq!(unit.len(), EMBEDDING_DIM);
        assert!((unit[0] - 0.6).abs() < 1e-7 && (unit[1] + 0.8).abs() < 1e-7);
        assert!(finish(&raw[..127]).is_none());
        assert!(finish(&[0.0; EMBEDDING_DIM]).is_none());
        let mut tiny = vec![0.0f32; EMBEDDING_DIM];
        tiny[5] = 1e-7;
        assert!(finish(&tiny).is_none());
        raw[7] = f32::NAN;
        assert!(finish(&raw).is_none());
        raw[7] = f32::INFINITY;
        assert!(finish(&raw).is_none());
    }

    #[test]
    fn sface_input_swaps_to_rgb() {
        // Piksel merah murni di (0, 0): BGR = [0, 0, 255] masuk ke kanal 0 (R) untuk SFace.
        let mut data = vec![0u8; 112 * 112 * 3];
        data[2] = 255;
        data[3] = 7; // piksel (1, 0): B = 7
        let t = input_tensor(&Image::from_bgr(112, 112, data).unwrap());
        let plane = 112 * 112;
        assert_eq!(t.len(), 3 * plane);
        assert_eq!(t[0], 255.0);
        assert_eq!(t[2 * plane], 0.0);
        assert_eq!(t[2 * plane + 1], 7.0);
    }
}
