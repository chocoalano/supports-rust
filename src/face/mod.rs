//! Pengenalan kemiripan wajah: inspeksi header gambar, penilaian, model terkunci, dan mesin
//! (YuNet + penyelarasan lima titik + SFace lewat ONNX Runtime).

pub mod align;
pub mod detect;
pub mod dto;
pub mod embed;
pub mod engine;
pub mod errors;
pub mod fetch;
pub mod imaging;
pub mod media;
pub mod models;
mod onnx;
pub mod pipeline;
pub mod scoring;
pub mod setup;
#[cfg(test)]
pub mod testutil;
