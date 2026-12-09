//! `OrtEngine` dengan model asli. Butuh `FSA_TEST_MODEL_DIR` (berkas YuNet dan SFace terkunci) dan
//! `FSA_ORT_LIBRARY` (ONNX Runtime 1.23.x); foto LFW dari `LFW_DIR` atau
//! `~/.cache/esas-fsa-testdata/lfw`. Tanpa salah satunya tiap uji melapor DILEWATI dan lulus.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use esas_supports_rust::config::Settings;
use esas_supports_rust::face::embed::cosine;
use esas_supports_rust::face::engine::{Face, FaceEngine, Image, OrtEngine};
use esas_supports_rust::face::imaging::resize_area;
use esas_supports_rust::face::models::LICENSE_ACK;

fn engine_with(extra: &[(&str, &str)]) -> Option<OrtEngine> {
    let dir = std::env::var("FSA_TEST_MODEL_DIR").ok()?;
    let library = std::env::var("FSA_ORT_LIBRARY").ok()?;
    let env: HashMap<String, String> = [
        ("FSA_FACE_MODEL_DIR", dir.as_str()),
        ("FSA_FACE_MODEL_LICENSE_ACK", LICENSE_ACK),
        ("FSA_ORT_LIBRARY", library.as_str()),
    ]
    .iter()
    .chain(extra)
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let settings = Settings::load(&|k| env.get(k).cloned(), Path::new("/")).unwrap();
    let engine = OrtEngine::new(settings.face);
    engine.load().expect("model asli harus termuat");
    Some(engine)
}

/// Satu mesin bersama: memuat SFace (39 MB) sekali saja untuk semua uji.
fn engine(test: &str) -> Option<&'static OrtEngine> {
    static ENGINE: OnceLock<Option<OrtEngine>> = OnceLock::new();
    let engine = ENGINE.get_or_init(|| engine_with(&[])).as_ref();
    if engine.is_none() {
        eprintln!("DILEWATI {test}: FSA_TEST_MODEL_DIR dan FSA_ORT_LIBRARY harus diisi");
    }
    engine
}

fn lfw(test: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("LFW_DIR").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/esas-fsa-testdata/lfw"))
    })?;
    if dir.is_dir() {
        Some(dir)
    } else {
        eprintln!("DILEWATI {test}: foto LFW tidak ada di {}", dir.display());
        None
    }
}

/// `n` foto pertama (urut nama) seseorang.
fn photos(lfw: &Path, person: &str, n: usize) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(lfw.join(person))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jpg"))
        .collect();
    files.sort();
    files.truncate(n);
    assert_eq!(files.len(), n, "{person} butuh {n} foto");
    files
}

fn decode(engine: &OrtEngine, path: &Path) -> Image {
    engine
        .decode(&std::fs::read(path).unwrap(), 1600)
        .expect("foto LFW harus terbaca")
}

fn largest(engine: &OrtEngine, path: &Path) -> Face {
    let faces = engine.detect(&decode(engine, path)).unwrap();
    faces
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("tanpa wajah: {}", path.display()))
}

#[test]
fn lfw_photo_has_one_large_face() {
    let (Some(engine), Some(lfw)) = (
        engine("lfw_photo_has_one_large_face"),
        lfw("lfw_photo_has_one_large_face"),
    ) else {
        return;
    };
    let img = decode(engine, &photos(&lfw, "Andre_Agassi", 1)[0]);
    let faces = engine.detect(&img).unwrap();
    assert!(!faces.is_empty());
    assert!(
        faces.windows(2).all(|w| w[0].area() >= w[1].area()),
        "terbesar lebih dulu"
    );
    let face = &faces[0];
    assert_eq!(face.embedding.len(), 128);
    let norm: f64 = face
        .embedding
        .iter()
        .map(|v| f64::from(*v).powi(2))
        .sum::<f64>()
        .sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "{norm}");
    let [x1, y1, x2, y2] = face.bbox;
    assert!(
        0 <= x1 && x1 < x2 && x2 <= img.width() as i32,
        "{:?}",
        face.bbox
    );
    assert!(
        0 <= y1 && y1 < y2 && y2 <= img.height() as i32,
        "{:?}",
        face.bbox
    );
    assert!(face.shortest_side() >= 40);
    // Wajah terbesar adalah wajah tengah foto LFW: pusat kotaknya di sepertiga tengah citra.
    let (cx, cy) = (f64::from(x1 + x2) / 2.0, f64::from(y1 + y2) / 2.0);
    let (w, h) = (f64::from(img.width()), f64::from(img.height()));
    assert!(
        (w / 3.0..=2.0 * w / 3.0).contains(&cx) && (h / 3.0..=2.0 * h / 3.0).contains(&cy),
        "pusat ({cx}, {cy}) di luar sepertiga tengah citra {w}x{h}: {:?}",
        face.bbox
    );
    assert!(face.det_score >= 0.85 && face.det_score <= 1.0);
    let (mx, my) = (0.35 * f64::from(x2 - x1), 0.35 * f64::from(y2 - y1));
    for [x, y] in face.keypoints {
        assert!(
            x >= f64::from(x1) - mx && x <= f64::from(x2) + mx,
            "{:?}",
            face.keypoints
        );
        assert!(
            y >= f64::from(y1) - my && y <= f64::from(y2) + my,
            "{:?}",
            face.keypoints
        );
    }
    // Urutan YuNet: mata kanan wajah (kiri di citra) lalu mata kiri; sudut mulut sama.
    let kp = face.keypoints;
    assert!(kp[0][0] < kp[1][0] && kp[3][0] < kp[4][0], "{kp:?}");
    assert!(kp[2][1] > kp[0][1] && kp[3][1] > kp[2][1], "{kp:?}");
    eprintln!(
        "lfw_photo_has_one_large_face: {} wajah, terbesar {:?} skor {:.4}",
        faces.len(),
        face.bbox,
        face.det_score
    );
}

#[test]
fn same_image_cosine_is_one() {
    let (Some(engine), Some(lfw)) = (
        engine("same_image_cosine_is_one"),
        lfw("same_image_cosine_is_one"),
    ) else {
        return;
    };
    let path = &photos(&lfw, "Angelina_Jolie", 1)[0];
    let (a, b) = (largest(engine, path), largest(engine, path));
    assert_eq!(a.embedding, b.embedding);
    // Embedding satuan dalam float32: titik-kalinya sendiri 1 hingga galat pembulatan.
    let s = cosine(&a.embedding, &b.embedding);
    assert!((s - 1.0).abs() < 1e-6, "{s}");
}

#[test]
fn same_person_scores_above_different_person() {
    let (Some(engine), Some(lfw)) = (
        engine("same_person_scores_above_different_person"),
        lfw("same_person_scores_above_different_person"),
    ) else {
        return;
    };
    let people = ["Andre_Agassi", "Angelina_Jolie", "Abdullah_Gul"];
    let faces: Vec<(usize, Vec<f32>)> = people
        .iter()
        .enumerate()
        .flat_map(|(i, p)| photos(&lfw, p, 3).into_iter().map(move |f| (i, f)))
        .map(|(i, f)| (i, largest(engine, &f).embedding))
        .collect();
    let (mut genuine, mut impostor) = (Vec::new(), Vec::new());
    for (n, (pa, a)) in faces.iter().enumerate() {
        for (pb, b) in &faces[n + 1..] {
            let s = cosine(a, b);
            if pa == pb {
                genuine.push(s)
            } else {
                impostor.push(s)
            }
        }
    }
    let min_genuine = genuine.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_impostor = impostor.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    eprintln!(
        "same_person_scores_above_different_person: {} genuine min {min_genuine:.4}, {} impostor max {max_impostor:.4}",
        genuine.len(),
        impostor.len()
    );
    assert!(min_genuine > max_impostor, "{genuine:?} vs {impostor:?}");
}

#[test]
fn blank_image_has_no_faces() {
    let Some(engine) = engine("blank_image_has_no_faces") else {
        return;
    };
    for bgr in [[0, 0, 0], [128, 128, 128], [255, 255, 255]] {
        assert!(
            engine
                .detect(&Image::filled(320, 240, bgr))
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        engine
            .detect(&Image::filled(1, 1, [9, 9, 9]))
            .unwrap()
            .is_empty()
    );
    assert!(
        engine
            .detect(&Image::filled(0, 0, [0; 3]))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn face_under_min_pixels_is_dropped() {
    let (Some(engine), Some(lfw)) = (
        engine("face_under_min_pixels_is_dropped"),
        lfw("face_under_min_pixels_is_dropped"),
    ) else {
        return;
    };
    let img = decode(engine, &photos(&lfw, "Andre_Agassi", 1)[0]);
    let face = largest(engine, &photos(&lfw, "Andre_Agassi", 1)[0]);
    // Perkecil sehingga sisi terpendek wajah sekitar 28 px (< 40).
    let factor = 28.0 / f64::from(face.shortest_side());
    let (w, h) = (
        (f64::from(img.width()) * factor) as u32,
        (f64::from(img.height()) * factor) as u32,
    );
    let small = resize_area(&img, w, h);
    assert!(
        engine.detect(&small).unwrap().is_empty(),
        "wajah < 40 px harus dibuang"
    );
    // Dengan batas 10 px wajah yang sama terlihat: yang membuangnya adalah batas, bukan detektor.
    let lenient = engine_with(&[("FSA_MIN_FACE_PIXELS", "10")]).unwrap();
    let found = lenient.detect(&small).unwrap();
    assert!(
        !found.is_empty() && found[0].shortest_side() < 40,
        "{found:?}"
    );
}

#[test]
fn detect_is_deterministic() {
    let (Some(engine), Some(lfw)) = (
        engine("detect_is_deterministic"),
        lfw("detect_is_deterministic"),
    ) else {
        return;
    };
    let img = decode(engine, &photos(&lfw, "Abdullah_Gul", 1)[0]);
    let first = engine.detect(&img).unwrap();
    assert!(!first.is_empty());
    for _ in 0..3 {
        assert_eq!(engine.detect(&img).unwrap(), first);
    }
}
