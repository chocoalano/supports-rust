//! Pembantu bersama perekam (`examples/record_face_golden.rs`) dan uji diferensial
//! (`tests/face_lfw.rs`): keduanya HARUS membangkitkan masukan yang sama persis, jadi kodenya
//! satu. Dimuat lewat `mod support;` (uji) atau `#[path]` (contoh).
#![allow(dead_code)]

pub mod inputs;
pub mod multipart;
