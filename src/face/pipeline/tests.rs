//! Uji alur verifikasi foto diam dengan mesin tiruan.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;

use super::*;
use crate::config::Settings;
use crate::face::scoring::{Decision, round_decimal};
use crate::face::testutil::{FAKE_JPEG, FAKE_NAME, FakeFace, emb, face, face_of, png};

fn cfg(env: &[(&str, &str)]) -> FaceSettings {
    let map: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Settings::load(&|k| map.get(k).cloned(), Path::new("/"))
        .unwrap()
        .face
}

const CAPTURE_TAG: u8 = 100;

/// Foto rujukan ke-i membawa satu wajah yang kosinusnya terhadap tangkapan `[1, 0]` adalah
/// `cosines[i]`.
fn scene(cosines: &[f32]) -> (FakeFace, Vec<ReferenceUpload>) {
    let mut fake = FakeFace::new();
    let mut refs = Vec::new();
    for (i, c) in cosines.iter().enumerate() {
        let payload = png(640, 480, i as u8 + 1);
        fake = fake.with(payload.clone(), vec![face_of(emb(*c))]);
        refs.push(ReferenceUpload {
            index: i,
            filename: Some(format!("r{i}.png")),
            payload,
        });
    }
    (fake, refs)
}

fn capture() -> Vec<u8> {
    png(640, 480, CAPTURE_TAG)
}

fn with_capture(fake: FakeFace, faces: Vec<crate::face::engine::Face>) -> FakeFace {
    fake.with(capture(), faces)
}

fn run(
    fake: &FakeFace,
    cfg: &FaceSettings,
    refs: &[ReferenceUpload],
    ov: Overrides,
    include: bool,
) -> Result<ImageVerificationResponse, ApiError> {
    verify_image(
        fake,
        cfg,
        refs,
        &capture(),
        ov,
        include,
        &AtomicBool::new(false),
    )
}

const FIVE: [f32; 5] = [1.0, 0.9, 0.8, 0.2, 0.1];

fn five() -> (FakeFace, Vec<ReferenceUpload>) {
    let (fake, refs) = scene(&FIVE);
    (with_capture(fake, vec![face_of(vec![1.0, 0.0])]), refs)
}

#[test]
fn five_references_and_capture_match() {
    let (fake, refs) = five();
    let r = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    assert_eq!(
        (r.passed, r.matched, r.decision),
        (true, true, Decision::Match)
    );
    // Tiga kemiripan terbaik (1.0, 0.9, 0.8) dirata-rata.
    assert_eq!(
        (r.score, r.score_percent, r.confidence),
        (0.9, 90.0, 0.9986)
    );
    assert_eq!(r.capture.matched_references, 3);
    assert_eq!(r.capture.best_reference_index, Some(0));
    assert_eq!(r.capture.similarity, Some(1.0));
    assert!(r.capture.matched);
    assert_eq!(r.model, FAKE_NAME);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    assert_eq!(r.reference.submitted, 5);
    assert_eq!((r.reference.accepted, r.reference.rejected), (5, 0));
    assert_eq!(r.reference.cohesion, Some(0.6532));
    assert!(r.reference.consistent);
    assert_eq!(
        r.thresholds,
        crate::face::dto::ImageThresholds {
            match_threshold: 0.35,
            reference_match_threshold: 0.35,
            min_reference_matches: 3,
            top_k_references: 3,
            inconclusive_band: 0.02,
        }
    );
}

#[test]
fn references_report_their_similarity_to_the_group_and_to_the_capture() {
    let (fake, refs) = five();
    let r = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    let group: Vec<_> = r
        .reference
        .images
        .iter()
        .map(|i| i.similarity_to_group)
        .collect();
    assert_eq!(
        group,
        [0.5, 0.7531, 0.8016, 0.6375, 0.5739].map(Some).to_vec()
    );
    let to_capture: Vec<_> = r
        .reference
        .images
        .iter()
        .map(|i| i.capture_similarity)
        .collect();
    assert_eq!(to_capture, [1.0, 0.9, 0.8, 0.2, 0.1].map(Some).to_vec());
    let first = &r.reference.images[0];
    assert_eq!(first.index, 0);
    assert_eq!(first.filename.as_deref(), Some("r0.png"));
    assert!(first.face_detected);
    assert_eq!(first.detection_score, Some(0.9877));
    assert_eq!(first.skip_reason, None);
    assert_eq!(
        first.bbox,
        Some(crate::face::dto::BoundingBox {
            x: 10,
            y: 20,
            width: 100,
            height: 120
        })
    );
    assert_eq!(first.best_video_similarity, None);
}

#[test]
fn threshold_below_floor_is_judged_at_floor() {
    let (fake, refs) = five();
    let ov = Overrides {
        match_threshold: Some(0.1),
        ..Overrides::default()
    };
    let r = run(&fake, &cfg(&[]), &refs, ov, false).unwrap();
    assert_eq!(r.thresholds.match_threshold, 0.285);
    assert_eq!(r.thresholds.reference_match_threshold, 0.285);
    // Kenaikan di atas lantai dipakai apa adanya, dan menggeser jumlah rujukan yang cocok.
    let ov = Overrides {
        match_threshold: Some(0.85),
        ..Overrides::default()
    };
    let r = run(&fake, &cfg(&[]), &refs, ov, false).unwrap();
    assert_eq!(r.thresholds.match_threshold, 0.85);
    assert_eq!(r.capture.matched_references, 2);
    assert_eq!(r.decision, Decision::Inconclusive);
    assert_eq!(
        r.warnings,
        [
            "Only 2 reference photo(s) matched individually (minimum 3); the capture may be at an unusual angle or badly lit."
        ]
    );
}

#[test]
fn closest_face_wins_not_largest() {
    let (fake, refs) = scene(&FIVE);
    // Yang terbesar tegak lurus dengan rujukan; yang kecil adalah orangnya.
    let bystander = face([0, 0, 300, 300], vec![0.0, 1.0]);
    let person = face([400, 50, 450, 110], vec![1.0, 0.0]);
    let fake = with_capture(fake, vec![bystander, person]);
    let r = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    assert_eq!(r.decision, Decision::Match);
    assert_eq!(r.capture.faces_found, 2);
    assert_eq!(
        r.capture.bbox,
        Some(crate::face::dto::BoundingBox {
            x: 400,
            y: 50,
            width: 50,
            height: 60
        })
    );
    assert_eq!(r.capture.face_pixels, Some(50));
    assert_eq!(
        r.warnings,
        [
            "2 faces appeared in the capture; the closest match was used. Ask for a picture with nobody else in frame."
        ]
    );
}

#[test]
fn no_face_in_capture_is_422_no_face_detected() {
    let (fake, refs) = scene(&FIVE);
    let fake = with_capture(fake, vec![]);
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (422, "no_face_detected"));
    assert_eq!(e.message, "No usable face was found in the capture.");
    assert_eq!(e.details["min_det_score"], 0.85);
    assert_eq!(e.details["min_face_pixels"], 40);
}

#[test]
fn reference_without_face_is_skipped_and_reported() {
    let (mut fake, mut refs) = scene(&[1.0, 0.9, 0.8, 0.3]);
    let blank = png(640, 480, 50);
    fake = fake.with(blank.clone(), vec![]);
    refs.insert(
        1,
        ReferenceUpload {
            index: 1,
            filename: None,
            payload: blank,
        },
    );
    for (i, r) in refs.iter_mut().enumerate() {
        r.index = i;
    }
    let fake = with_capture(fake, vec![face_of(vec![1.0, 0.0])]);
    let r = run(
        &fake,
        &cfg(&[("FSA_MIN_REFERENCE_IMAGES", "4")]),
        &refs,
        Overrides::default(),
        false,
    )
    .unwrap();
    assert_eq!(
        (
            r.reference.submitted,
            r.reference.accepted,
            r.reference.rejected
        ),
        (5, 4, 1)
    );
    let skipped = &r.reference.images[1];
    assert_eq!(skipped.index, 1);
    assert_eq!(skipped.filename, None);
    assert!(!skipped.face_detected);
    assert_eq!(skipped.skip_reason.as_deref(), Some("no_face_detected"));
    assert_eq!((&skipped.detection_score, &skipped.bbox), (&None, &None));
    assert_eq!(
        (skipped.similarity_to_group, skipped.capture_similarity),
        (None, None)
    );
    // Yang terpakai tetap membawa indeks aslinya.
    assert_eq!(r.reference.images[2].index, 2);
    assert_eq!(r.reference.images[2].capture_similarity, Some(0.9));
    assert_eq!(
        r.warnings,
        ["1 reference photo(s) were skipped; see reference.images for the reason."]
    );
    // Posisi dalam baris kemiripan mengikuti rujukan yang diterima, bukan indeks unggahan.
    assert_eq!(r.capture.best_reference_index, Some(0));
}

#[test]
fn too_few_usable_references_is_422_reference_faces_unusable() {
    let (mut fake, mut refs) = scene(&[1.0, 0.9, 0.8]);
    for i in 3..5u8 {
        let blank = png(640, 480, 50 + i);
        fake = fake.with(blank.clone(), vec![]);
        refs.push(ReferenceUpload {
            index: i as usize,
            filename: None,
            payload: blank,
        });
    }
    let fake = with_capture(fake, vec![face_of(vec![1.0, 0.0])]);
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (422, "reference_faces_unusable"));
    assert_eq!(
        e.message,
        "Not enough reference photos contain a usable face (3/5 accepted)."
    );
    assert_eq!(
        (e.details["accepted"].clone(), e.details["required"].clone()),
        (3.into(), 5.into())
    );
    let images = e.details["images"].as_array().unwrap();
    assert_eq!(images.len(), 5);
    assert_eq!(images[4]["skip_reason"], "no_face_detected");
    assert!(images[4]["bbox"].is_null());
    // Tangkapan tidak disentuh bila rujukan sudah tidak cukup.
    assert_eq!(FakeFace::count(&fake.decodes), 5);
}

#[test]
fn huge_declared_pixels_is_413_before_decode() {
    let (fake, mut refs) = five();
    refs[0].payload = png(60_000, 60_000, 1);
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (413, "payload_too_large"));
    assert_eq!(
        e.message,
        "Reference image #1 is 60000 x 60000 pixels; the maximum is 100000000 pixels."
    );
    assert_eq!(e.details["width"], 60_000);
    assert_eq!(e.details["height"], 60_000);
    assert_eq!(e.details["max_pixels"], 100_000_000);
    assert_eq!(FakeFace::count(&fake.decodes), 0);
    assert_eq!(FakeFace::count(&fake.detects), 0);

    // Tangkapan diperiksa dengan cara yang sama, dengan labelnya sendiri.
    let (fake, refs) = five();
    let e = verify_image(
        &fake,
        &cfg(&[]),
        &refs,
        &png(40_000, 40_000, CAPTURE_TAG),
        Overrides::default(),
        false,
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(
        e.message.starts_with("Capture is 40000 x 40000 pixels"),
        "{}",
        e.message
    );
    assert_eq!(FakeFace::count(&fake.decodes), 5);
}

#[test]
fn a_zero_pixel_cap_disables_the_header_check() {
    let (fake, mut refs) = five();
    refs[0].payload = png(60_000, 60_000, 1);
    let fake = fake.with(refs[0].payload.clone(), vec![face_of(emb(1.0))]);
    // Dekoder tiruan tetap membaca foto itu: hanya pemeriksaan piksel dari header yang mati.
    let r = run(
        &fake,
        &cfg(&[("FSA_IMAGE_MAX_PIXELS", "0")]),
        &refs,
        Overrides::default(),
        false,
    );
    assert!(r.is_ok(), "{:?}", r.err());
}

#[test]
fn undecodable_and_unaccepted_images_are_refused_with_their_own_words() {
    let (fake, mut refs) = five();
    refs[2].payload = b"bukan gambar".to_vec();
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (422, "invalid_upload"));
    assert_eq!(
        e.message,
        "Reference image #3 is not a recognisable image file."
    );

    // Header sah tetapi dekoder tidak membacanya.
    let (fake, mut refs) = five();
    refs[0].payload = png(10, 10, 99);
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (422, "invalid_upload"));
    assert_eq!(
        e.message,
        "Reference image #1 could not be decoded as an image."
    );

    // GIF dikenali, tetapi tidak termasuk jenis yang diterima.
    let (fake, mut refs) = five();
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&[10, 0, 10, 0, 0, 0, 0]);
    refs[0].payload = gif.clone();
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (415, "unsupported_media_type"));
    assert_eq!(
        e.message,
        "Reference image #1 is an image/gif file, which is not an accepted image type."
    );
    assert_eq!(e.details["content_type"], "image/gif");
    assert_eq!(
        e.details["allowed"],
        serde_json::json!(["image/jpeg", "image/png", "image/webp", "image/bmp"])
    );
    // Daftar yang mengizinkannya (tanpa memandang huruf besar) atau `*` meloloskannya ke dekoder.
    for allowed in ["IMAGE/GIF", "*"] {
        let e = run(
            &fake,
            &cfg(&[("FSA_ALLOWED_IMAGE_TYPES", allowed)]),
            &refs,
            Overrides::default(),
            false,
        )
        .unwrap_err();
        assert_eq!(e.code, "invalid_upload", "{allowed}");
    }
}

#[test]
fn multiple_faces_in_a_reference_use_the_largest_and_say_so() {
    let (mut fake, mut refs) = scene(&[1.0, 0.9, 0.8, 0.7, 0.6]);
    let crowd = png(640, 480, 60);
    fake = fake.with(
        crowd.clone(),
        vec![
            face_of(emb(0.95)),
            face([300, 300, 330, 340], vec![0.0, 1.0]),
        ],
    );
    refs[3].payload = crowd;
    let fake = with_capture(fake, vec![face_of(vec![1.0, 0.0])]);
    let r = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    let image = &r.reference.images[3];
    assert!(image.face_detected);
    assert_eq!(
        image.skip_reason.as_deref(),
        Some("multiple_faces_largest_used")
    );
    assert_eq!(image.capture_similarity, Some(0.95));
    // Tetap diterima: tidak ada peringatan "skipped".
    assert_eq!(r.reference.accepted, 5);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn unlike_references_warn_about_cohesion() {
    // Dua orang berbeda: kosinus antar-rujukan jauh di bawah 0.35.
    let (mut fake, mut refs) = scene(&[1.0, 1.0, 1.0, 1.0, 1.0]);
    for (i, r) in refs.iter_mut().enumerate().skip(3) {
        let other = png(640, 480, 70 + i as u8);
        fake = fake.with(other.clone(), vec![face_of(vec![0.0, 1.0])]);
        r.payload = other;
    }
    let fake = with_capture(fake, vec![face_of(vec![1.0, 0.0])]);
    let strict = cfg(&[("FSA_REFERENCE_COHESION_THRESHOLD", "0.5")]);
    let r = run(&fake, &strict, &refs, Overrides::default(), false).unwrap();
    assert!(!r.reference.consistent);
    assert_eq!(r.reference.cohesion, Some(0.4));
    assert_eq!(
        r.warnings,
        ["The reference photos do not look like the same person (cohesion 0.40 < 0.50)."]
    );
}

#[test]
fn cohesion_is_absent_with_a_single_reference() {
    let (fake, refs) = scene(&[1.0]);
    let fake = with_capture(fake, vec![face_of(vec![1.0, 0.0])]);
    let r = run(
        &fake,
        &cfg(&[("FSA_MIN_REFERENCE_IMAGES", "1")]),
        &refs,
        Overrides::default(),
        false,
    )
    .unwrap();
    assert_eq!(r.reference.cohesion, None);
    assert!(r.reference.consistent);
    assert_eq!(r.reference.images[0].similarity_to_group, None);
}

#[test]
fn numbers_are_rounded_to_four_and_two_places() {
    let (fake, refs) = scene(&[0.987_654_3, 0.5, 0.5, 0.5, 0.5]);
    let fake = with_capture(fake, vec![face_of(vec![1.0, 0.0])]);
    let r = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    // top-3 = (0.9876543 + 0.5 + 0.5) / 3.
    let score = (f64::from(0.987_654_3f32) + 0.5 + 0.5) / 3.0;
    assert_eq!(r.score, round_decimal(score, 4));
    assert_eq!(r.score, 0.6626);
    assert_eq!(r.score_percent, 66.26);
    assert_eq!(r.capture.similarity, Some(0.9877));
    assert_eq!(r.capture.detection_score, Some(0.9877));
    let p = 1.0 / (1.0 + (-12.0 * (score - 0.35)).exp());
    assert_eq!(r.confidence, round_decimal(p, 4));
}

#[test]
fn a_non_matching_capture_gets_the_complementary_confidence() {
    let (fake, refs) = scene(&FIVE);
    // Berlawanan arah dengan semua rujukan: kemiripan -1.0 .. -0.1.
    let fake = with_capture(fake, vec![face_of(vec![-1.0, 0.0])]);
    let r = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    assert_eq!(
        (r.passed, r.matched, r.decision),
        (false, false, Decision::NoMatch)
    );
    // Tiga terbaik: -0.1, -0.2, -0.8. Skor negatif tidak menjadi persen negatif.
    assert_eq!(r.score, -0.3667);
    assert_eq!(r.score_percent, 0.0);
    assert_eq!(r.confidence, 0.9998);
    assert_eq!(
        (r.capture.matched, r.capture.matched_references),
        (false, 0)
    );
    assert_eq!(r.capture.similarity, Some(-0.1));
    assert_eq!(r.capture.best_reference_index, Some(4));
}

#[test]
fn include_capture_adds_the_encoded_image_only_when_asked() {
    let (fake, refs) = five();
    let without = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap();
    assert_eq!(without.capture.image_base64, None);
    assert_eq!(FakeFace::count(&fake.encodes), 0);
    let with = run(&fake, &cfg(&[]), &refs, Overrides::default(), true).unwrap();
    assert_eq!(with.capture.image_base64.as_deref(), Some(FAKE_JPEG));
    assert_eq!(FakeFace::count(&fake.encodes), 1);
}

#[test]
fn engine_refusals_pass_through_unchanged() {
    let (fake, refs) = five();
    fake.refuse_with(crate::face::models::unavailable(&["license_ack_missing"]));
    let e = run(&fake, &cfg(&[]), &refs, Overrides::default(), false).unwrap_err();
    assert_eq!((e.status, e.code), (503, "engine_unavailable"));
    assert_eq!(e.details["reason"], "license_ack_missing");
}

#[test]
fn a_cancelled_request_stops_between_stages() {
    let (fake, refs) = five();
    let cancel = AtomicBool::new(true);
    let e = verify_image(
        &fake,
        &cfg(&[]),
        &refs,
        &capture(),
        Overrides::default(),
        false,
        &cancel,
    )
    .unwrap_err();
    assert_eq!((e.status, e.code), (499, "client_disconnected"));
    assert_eq!(FakeFace::count(&fake.decodes), 0);

    // Dibatalkan di tengah rujukan: yang berikutnya tidak dikerjakan.
    let (fake, refs) = five();
    let latch = fake.hold_detect();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    std::thread::scope(|s| {
        let job = s.spawn(|| {
            verify_image(
                &fake,
                &cfg(&[]),
                &refs,
                &capture(),
                Overrides::default(),
                false,
                &cancel,
            )
        });
        while !latch.entered() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        cancel.store(true, Ordering::SeqCst);
        latch.release();
        let e = job.join().unwrap().unwrap_err();
        assert_eq!(e.code, "client_disconnected");
    });
    assert_eq!(FakeFace::count(&fake.detects), 1);
}
