//! Mesin wajah tiruan untuk uji: wajah yang dikembalikan diskrip per isi unggahan, sehingga
//! kemiripan yang ingin diuji dapat dibuat persis lewat embedding buatan.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::error::ApiError;
use crate::face::engine::{Face, FaceEngine, Image};

pub const FAKE_NAME: &str = "fake-face-engine";
pub const FAKE_JPEG: &str = "ZmFrZS1qcGVn";

/// Unggahan PNG yang lolos pengintaian header; `tag` membedakan isinya.
pub fn png(width: u32, height: u32, tag: u8) -> Vec<u8> {
    let mut p = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    p.extend_from_slice(&width.to_be_bytes());
    p.extend_from_slice(&height.to_be_bytes());
    p.extend_from_slice(&[8, 2, 0, 0, 0, tag]);
    p
}

/// Embedding dua dimensi yang kosinusnya terhadap `[1, 0]` tepat `cos`.
pub fn emb(cos: f32) -> Vec<f32> {
    vec![cos, (1.0 - cos * cos).max(0.0).sqrt()]
}

pub fn face(bbox: [i32; 4], embedding: Vec<f32>) -> Face {
    Face {
        embedding,
        bbox,
        det_score: 0.987_654,
        keypoints: [[0.0; 2]; 5],
    }
}

/// Wajah 100x120 di (10, 20).
pub fn face_of(embedding: Vec<f32>) -> Face {
    face([10, 20, 110, 140], embedding)
}

/// Menahan `detect` sampai dilepas, supaya uji bisa menjatuhkan permintaan di tengah pekerjaan.
#[derive(Default)]
pub struct Latch {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Latch {
    pub fn entered(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    pub fn release(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }

    fn pass(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.0 = true;
        while !state.1 {
            let (next, timeout) = self
                .changed
                .wait_timeout(state, Duration::from_secs(10))
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            if timeout.timed_out() {
                break;
            }
        }
    }
}

#[derive(Default)]
pub struct FakeFace {
    scripts: Vec<(Vec<u8>, Vec<Face>)>,
    pub decodes: AtomicUsize,
    pub detects: AtomicUsize,
    pub encodes: AtomicUsize,
    loaded: AtomicBool,
    /// Membuat `detect` panik, seperti galat pustaka native yang tak terduga.
    pub explode: AtomicBool,
    refusal: Mutex<Option<ApiError>>,
    latch: Mutex<Option<Arc<Latch>>>,
}

impl FakeFace {
    pub fn new() -> FakeFace {
        FakeFace::default()
    }

    /// Unggahan `payload` terbaca dan berisi `faces` (terbesar lebih dulu).
    pub fn with(mut self, payload: Vec<u8>, faces: Vec<Face>) -> FakeFace {
        self.scripts.push((payload, faces));
        self
    }

    pub fn refuse_with(&self, error: ApiError) {
        *self.refusal.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
    }

    pub fn hold_detect(&self) -> Arc<Latch> {
        let latch = Arc::new(Latch::default());
        *self.latch.lock().unwrap_or_else(PoisonError::into_inner) = Some(latch.clone());
        latch
    }

    pub fn set_loaded(&self, loaded: bool) {
        self.loaded.store(loaded, Ordering::SeqCst);
    }

    pub fn count(counter: &AtomicUsize) -> usize {
        counter.load(Ordering::SeqCst)
    }
}

impl FaceEngine for FakeFace {
    fn name(&self) -> &str {
        FAKE_NAME
    }

    fn loaded(&self) -> bool {
        self.loaded.load(Ordering::SeqCst)
    }

    fn load(&self) -> Result<(), ApiError> {
        if let Some(e) = self
            .refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Err(e);
        }
        self.set_loaded(true);
        Ok(())
    }

    fn decode(&self, payload: &[u8], _max_side: u32) -> Option<Image> {
        self.decodes.fetch_add(1, Ordering::SeqCst);
        let at = self.scripts.iter().position(|(p, _)| p == payload)?;
        Some(Image::filled(8, 8, [at as u8, 0, 0]))
    }

    fn detect(&self, img: &Image) -> Result<Vec<Face>, ApiError> {
        self.load()?;
        self.detects.fetch_add(1, Ordering::SeqCst);
        assert!(
            !self.explode.load(Ordering::SeqCst),
            "rahasia-dalam: detail galat mesin"
        );
        let latch = self
            .latch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(latch) = latch {
            latch.pass();
        }
        Ok(self.scripts[usize::from(img.pixel(0, 0)[0])].1.clone())
    }

    fn encode_jpeg(&self, _img: &Image, _max_side: u32, _quality: u8) -> Option<String> {
        self.encodes.fetch_add(1, Ordering::SeqCst);
        Some(FAKE_JPEG.to_string())
    }
}
