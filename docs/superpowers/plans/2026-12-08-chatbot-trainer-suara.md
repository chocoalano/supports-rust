# Chatbot Trainer dan Suara - Rencana Implementasi

> Dikerjakan berurutan dalam satu sesi (superpowers:executing-plans), TDD per tugas.
> Tanpa commit: pengguna belum memintanya.

**Goal:** TTS lokal, suara pada semua percakapan, dan empat kemampuan trainer berbasis dokumen.

**Architecture:** `src/tts/` (Supertonic di atas `ort` yang ada, keluaran MP3) dan `src/trainer/`
(status trainer, tanpa HTTP). Rute di `src/http/`, memakai `Embedder` dan `Generator` yang ada.

**Tech Stack:** Rust 2024, axum 0.8, ort 2.0.0-rc.11, ONNX Runtime 1.23.2, Supertonic 3 int8,
`mp3lame-encoder`, llama.cpp b13070.

**Spec:** [rancangan](../specs/2026-12-08-chatbot-trainer-suara-design.md)

## Global Constraints

- Tidak ada koneksi internet saat berjalan.
- Komentar, dokumentasi, dan UI berbahasa Indonesia; nama uji kalimat bahasa Inggris.
- Log tidak memuat audio, transkrip, atau isi percakapan.
- `synthesize`: `{text, voice?, rate?, volume?}`, `rate`/`volume` berbentuk `+0%` (-100..+100),
  field lain ditolak, keluaran `audio/mpeg`, teks maksimal 3000 karakter.
- `/chat` hanya membaca kategori `cs`.
- Password panel tidak pernah ditulis di mana pun; baris di README.md dibiarkan.

## Review Focus

1. Audio tanpa ucapan: `422 no_speech`, model tidak dipanggil.
2. Angka, "Rp300.000", "14.00", dan markdown dalam jawaban: dibaca dalam bahasa Indonesia.
3. Keluaran terstruktur model yang rusak: `502 generation_failed`, bukan nilai "salah".
4. Dokumen `pelatihan`/`panduan` tidak pernah muncul di `/chat`.
5. Dokumen dihapus saat kuis atau latihan berjalan: sesi tetap selesai.

## Tugas

### 1. Teks yang diucapkan (`src/tts/text.rs`)
- `pub fn spoken(text: &str) -> String`; `pub fn sentences(text: &str, max_chars: usize) -> Vec<String>`
- Uji: `spoken("Rp300.000")` memuat "tiga ratus ribu rupiah"; `"14.00 WIB"` -> "empat belas";
  `"**1.** a"` tanpa bintang; `sentences` tidak memotong di "14.00".

### 2. Mesin suara dan MP3 (`src/tts/{engine,mp3}.rs`, `src/manifest.rs`, `deps/assets.lock.json`)
- `pub trait Synthesizer: Send + Sync { fn voices(&self) -> &[Voice]; fn synthesize(&self, text: &str, voice: &str, speed: f32) -> Result<Pcm, String>; }`
- `pub struct Pcm { pub samples: Vec<f32>, pub rate: u32 }`, `pub struct Voice { id, label, language, gender }`
- `pub fn mp3::encode(pcm: &Pcm, gain: f32) -> Result<Vec<u8>, String>`
- `pub fn manifest::verify_tts(dir) -> Result<TtsModels, ModelProblem>`
- Uji: MP3 diawali frame sync; manifest tanpa model suara -> `model_not_provisioned`;
  uji native `#[ignore]`: kalimat Indonesia menghasilkan audio > 1 detik dan Whisper
  mengenali kata kuncinya.

### 3. Rute TTS (`src/http/speech_out.rs`, `src/config.rs`, `src/server.rs`)
- `POST /speech/synthesize`, `GET /speech/voices`; `capabilities`/`ready`/`doctor` melaporkan TTS.
- Config: `FSA_TTS_ENABLED` (true), `FSA_TTS_DEFAULT_VOICE` (`default`), `FSA_TTS_MAX_TEXT_CHARS` (3000).
- Uji: MP3 200; `rate: "10"` -> 422; suara tak dikenal -> 422 `voice_not_available`; 3001
  karakter -> 413; TTS mati -> 503 `tts_disabled`.

### 4. Suara pada percakapan (`src/http/voice.rs`, `src/http/chat.rs`)
- `pub struct Incoming { message, transcript: Option<String>, session_id, stream, speak, voice }`
- JSON `{message, session_id?, stream?, speak?, voice?}` atau multipart `audio` + field sama.
- Respons menambah `transcript?` dan `audio?: {mime, base64}`; SSE `audio {index, mime, base64}`.
- Uji: audio -> `transcript`; hening -> 422 `no_speech`; `speak` -> base64 MP3; SSE audio per kalimat.

### 5. Kategori dokumen (`src/rag/{store,assistant}.rs`, `src/http/kb.rs`, panel)
- `pub enum Category { Cs, Pelatihan, Panduan }` (serde huruf kecil, default `cs`)
- `Store::search(vector, model, k, category)`; `Assistant::ingest(.., category, ..)`
- Ingest: field `category` (JSON/multipart); id `cs` tetap seperti dulu. Panel: pilihan kategori.
- Uji: berkas lama tanpa kategori terbaca `cs`; `/chat` tidak melihat `pelatihan`.

### 6. Koreksi dan pertanyaan gagal (`src/trainer/{corrections,unanswered}.rs`)
- `Corrections::{add, list, delete, matching(question) -> Option<Correction>}`; cocok bila
  kata pentingnya sama (ambang embedding 0,95 terbukti salah cocok dengan model asli)
- `Unanswered::{record, list, clear}`, maksimal 500; `FSA_UNANSWERED_ENABLED` (true)
- Uji: koreksi dijawab persis tanpa model; koreksi pertanyaan sama mengganti; entri ke-501
  membuang yang tertua; dimatikan -> tidak menulis berkas.

### 7. Tanya materi dan panduan (`src/trainer/guide.rs`)
- `POST /trainer/ask`, `POST /trainer/guide`
- Panduan: langkah diambil dari daftar bernomor di dokumen `panduan` tanpa model;
  "lanjut"/"ulangi" menggerakkan sesi.
- Uji: tiga langkah berurutan, "ulangi" mengulang, setelah terakhir `done: true`.

### 8. Bank soal dan kuis (`src/trainer/{questions,quiz}.rs`)
- `Generator::structured(messages, schema) -> Result<Value, String>`
- `Question { id, document_id, question, answer, approved }`; draf model `approved: false`,
  tulisan admin `approved: true`; `PUT` bisa menyetujui. Hanya yang disetujui dipakai.
- Nilai: benar/salah lewat ya/tidak berskema dengan contoh; jawaban berangka yang tidak memuat
  angka acuan langsung salah tanpa model.
- Uji: draf tersimpan dan bisa diubah; JSON rusak -> 502; ringkasan skor; kuis tanpa soal -> 422.

### 9. Latihan CS (`src/trainer/roleplay.rs`)
- `POST /trainer/roleplay`, `/{id}/reply`, `/{id}/finish`
- Pembuka: soal `cs` yang disetujui diubah menjadi pesan pelanggan; balasan dinilai
  `sesuai_sop` dan `sopan`; ringkasan dihitung tanpa model.
- Uji: pembuka dari soal `cs`; tiap balasan dinilai; `finish` merangkum; sesi milik key lain 404.

### 10. Dokumentasi dan paket
- `openapi.json`, `package.py`, `MODEL-LICENSES.md`, `smoke.py` (synthesize, kuis), batas ukuran
  2 GiB di `package.py`, BACA-DULU, CATATAN-RILIS, kontrak, README (tanpa menyentuh baris terakhir).
