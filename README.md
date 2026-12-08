# ESAS Supports (Rust)

Layanan transkripsi lokal berbasis CPU: Rust (API, konfigurasi, observabilitas) +
`whisper.cpp` (transkripsi) + Silero VAD lewat ONNX Runtime. Lihat [PRD.md](PRD.md).

Menerima **WAV** saja. Kontrak mengikuti layanan lama; perbedaannya ada di
[docs/kontrak.md](docs/kontrak.md).

Panduan operator (ikut di dalam paket): [packaging/BACA-DULU.md](packaging/BACA-DULU.md).

## Membangun

Butuh: Rust (dikunci di `rust-toolchain.toml`), CMake, compiler C/C++, libclang, Python 3.10+.
Di macOS, `python3` bawaan masih 3.9; ganti `python3` di bawah dengan misalnya `python3.12`.

```bash
python3 scripts/fetch_assets.py runtime     # ONNX Runtime sesuai host -> vendor/
python3 scripts/fetch_assets.py models      # Whisper small + Silero -> models/ (~490 MB)
cargo build --release --locked
```

Di Windows, set dulu `CMAKE_C_FLAGS_RELEASE` dan `CMAKE_CXX_FLAGS_RELEASE` seperti langkah
"Optimasi whisper.cpp" di [ci.yml](.github/workflows/ci.yml); tanpa itu whisper.cpp
dikompilasi tanpa optimasi.

Menjalankan dari folder sumber (runtime dan model ada di luar folder binary):

```bash
FSA_API_KEYS=dev:rahasia \
FSA_MODEL_DIR="$PWD/models" \
FSA_ORT_LIBRARY="$PWD/vendor/onnxruntime/aarch64-apple-darwin/lib/libonnxruntime.dylib" \
cargo run --release -- serve
```

## Menguji

```bash
cargo test                                                   # unit, kontrak HTTP, CLI
cargo test --release --test native -- --ignored --test-threads=1   # model nyata
cargo clippy --all-targets -- -D warnings && cargo fmt --check
```

## Paket dan smoke test

`package.py` mengambil binary dari `target/<triple>/release/`, jadi build dengan `--target`
(contoh untuk Apple Silicon; triple host ada di `rustc -vV`):

```bash
cargo build --release --locked --target aarch64-apple-darwin
python3 scripts/package.py service      # dist/esas-supports-rust-<v>-<target>.tar.gz|zip
python3 scripts/package.py models       # dist/esas-supports-rust-models-<v>.tar.gz
python3 scripts/smoke.py --archive dist/<arsip> --models dist/<arsip model> --offline
```

`package.py` menolak binary yang bergantung pada pustaka di luar OS dasar, dan menulis
`manifest.json`, SBOM CycloneDX, lisensi, serta `SHA256SUMS`.

## Evaluasi (NFR-02 sampai NFR-04)

```bash
python3 scripts/fetch_corpus.py                 # 20 klip id + 20 klip en (FLEURS, CC-BY 4.0)
FSA_EVAL_API_KEY=... python3 scripts/evaluate.py --url http://127.0.0.1:8002 --pid <pid>
```

Jalankan perintah yang sama terhadap layanan lama untuk memperoleh baseline.

## CI

[.github/workflows/ci.yml](.github/workflows/ci.yml): lint, build/test/paket/smoke offline
untuk empat target secara native, uji ulang Linux di Ubuntu 24.04, dan bundel
`release-candidate` pada tag `v*`. Pada tag, bundel itu juga diterbitkan sebagai GitHub
Release bertanda pra-rilis, dengan catatan dari
[packaging/CATATAN-RILIS.md](packaging/CATATAN-RILIS.md). Tag harus sama dengan versi di
`Cargo.toml` (misalnya `v0.1.0`).

## Susunan kode

| Modul | Tugas |
|---|---|
| `src/http/` | Rute, form, urutan penolakan, access log |
| `src/admission.rs`, `src/auth.rs` | Slot dan antrean; API key dan rate limit |
| `src/audio.rs` | WAV -> mono 16 kHz |
| `src/vad.rs`, `src/segmentation.rs` | Silero VAD dan potongan ucapan |
| `src/whisper.rs`, `src/engine.rs` | Mesin transkripsi dan batasnya |
| `src/manifest.rs`, `src/doctor.rs`, `src/config.rs` | Verifikasi model, diagnosa, konfigurasi |

## Versi yang dikunci

Rust 1.100.1, `Cargo.lock`, `ort` 2.0.0-rc.15 (`api-23`), ONNX Runtime 1.23.2, `whisper-rs`
0.16.0, model dan checksum di [deps/assets.lock.json](deps/assets.lock.json). Flag CPU di
[.cargo/config.toml](.cargo/config.toml).

**Mac Intel:** Microsoft berhenti menyediakan binary macOS x86_64 sejak ONNX Runtime 1.24.
Alih-alih membangun dari source (PRD 5.1), seluruh target memakai 1.23.2 yang masih punya
binary resmi untuk keempatnya. Konsekuensinya: jalur ini tidak menerima pembaruan runtime;
bila 1.23.2 harus diganti, Mac Intel kembali membutuhkan build dari source.
