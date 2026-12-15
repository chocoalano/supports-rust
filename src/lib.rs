pub mod admission;
pub mod audio;
pub mod auth;
pub mod config;
pub mod cpu;
pub mod doctor;
pub mod engine;
pub mod envfile;
pub mod error;
pub mod face;
pub mod http;
pub mod lan;
pub mod manifest;
pub mod monitor;
pub mod ocr;
pub mod rag;
pub mod segmentation;
pub mod server;
pub mod trainer;
pub mod tts;
pub mod usage;
pub mod vad;
pub mod whisper;
#[cfg(windows)]
pub mod winservice;

#[cfg(test)]
mod testutil;
