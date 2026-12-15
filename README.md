# ESAS Supports (Rust)

Layanan transkripsi, text-to-speech, chatbot customer service, pelatih karyawan, dan kemiripan
wajah, lokal berbasis CPU: Rust (API,
konfigurasi, observabilitas) + `whisper.cpp` (transkripsi) + Silero VAD lewat ONNX Runtime.
Chatbot (RAG) memakai embedding `multilingual-e5-small` lewat `fastembed` dan model bahasa
Qwen3.5-4B yang dijalankan `llama-server` (llama.cpp) di loopback. Suara dibuat Supertonic 3
(ONNX) dan dikirim sebagai MP3 (LAME). Lihat [PRD.md](PRD.md).

Transkripsi menerima **WAV** saja. Kontrak STT mengikuti layanan lama; perbedaannya ada di
[docs/kontrak.md](docs/kontrak.md).

Panduan operator (ikut di dalam paket): [packaging/BACA-DULU.md](packaging/BACA-DULU.md).

## Menjalankan dari kode sumber

Cara cepat (macOS dan Linux), setelah alat di [langkah 1](#1-siapkan-alat) terpasang:

```bash
sh scripts/jalankan.sh doctor   # periksa kelengkapan
sh scripts/jalankan.sh          # jalankan; Ctrl+C untuk berhenti
```

[scripts/jalankan.sh](scripts/jalankan.sh) mengerjakan langkah 2 sampai 4: mengunduh yang belum
ada, membuat `esas.env` dengan API key acak bila belum ada (hanya bisa diakses dari komputer
ini), membangun, lalu menjalankan. Langkah di bawah menjelaskan hal yang sama satu per satu.

Perintah di bawah untuk **Mac Apple Silicon** dan dijalankan dari folder `supports-rust`.
Untuk sistem lain lihat [tabel jalur](#sistem-lain). Bila hanya ingin memakai aplikasinya tanpa
membangun sendiri, lompat ke [Memakai installer](#memakai-installer).

### 1. Siapkan alat

- Rust lewat `rustup` (versinya otomatis mengikuti `rust-toolchain.toml`)
- Xcode Command Line Tools (`xcode-select --install`) untuk compiler C/C++ dan libclang
- CMake (`brew install cmake`)
- Python 3.10+. `python3` bawaan macOS masih 3.9, jadi pakai misalnya `python3.12`
- RAM bebas sekitar 6 GB bila chatbot dipakai, 2 GB tanpa chatbot

### 2. Unduh dan bangun (cukup sekali)

```bash
python3.12 scripts/fetch_assets.py runtime   # ONNX Runtime dan llama.cpp -> vendor/
python3.12 scripts/fetch_assets.py models    # Whisper, Silero, e5, Qwen 4B, Supertonic -> models/ (~3,5 GB)
cargo build --release --locked
```

Ulangi `cargo build` setiap kali kode berubah.

Di Windows, set dulu `CMAKE_C_FLAGS_RELEASE` dan `CMAKE_CXX_FLAGS_RELEASE` seperti langkah
"Optimasi whisper.cpp" di [ci.yml](.github/workflows/ci.yml); tanpa itu whisper.cpp
dikompilasi tanpa optimasi.

### 3. Buat berkas konfigurasi (cukup sekali)

```bash
D="$HOME/Library/Application Support/ESAS Supports"
mkdir -p "$D"
[ -f "$D/esas.env" ] || cp packaging/esas.env.example "$D/esas.env"
openssl rand -hex 32     # bahan API key
```

Buka `esas.env` itu, lalu isi dua baris ini (berkas yang sudah ada tidak ditimpa):

```ini
FSA_API_KEYS=dev:<hasil openssl>
FSA_LISTEN_ADDR=127.0.0.1:8002
```

Formatnya `label:key`. Yang dikirim klien di header `X-API-Key` hanya bagian setelah titik dua.
Bawaan `0.0.0.0:8002` membuka layanan ke seluruh jaringan lewat HTTP tanpa enkripsi.

### 4. Jalankan

```bash
R="$PWD"
D="$HOME/Library/Application Support/ESAS Supports"
export FSA_MODEL_DIR="$R/models"
export FSA_ORT_LIBRARY="$R/vendor/onnxruntime/aarch64-apple-darwin/lib/libonnxruntime.dylib"
export FSA_LLM_SERVER="$R/vendor/llama/aarch64-apple-darwin/llama-server"
export FSA_KB_DIR="$D/kb"      # basis pengetahuan; cadangkan folder ini
export FSA_CHAT_GPU=true       # model bahasa memakai GPU (Metal)
export FSA_CHAT_THREADS=4      # sebanyak inti performa (Apple M2)
cargo run --release --locked -- --config "$D/esas.env" serve
```

Layanan berjalan di terminal itu; hentikan dengan `Ctrl+C`. Setelah komputer dinyalakan ulang,
jalankan lagi.

Sebelum `serve`, kelengkapan bisa diperiksa dengan mengganti kata `serve` menjadi `doctor`.
Hasil akhirnya harus `SIAP`.

Jangan hilangkan `FSA_CHAT_GPU` di Apple Silicon: di Mac M2 8 GB, jawaban chatbot dengan GPU
sekitar 5-10 detik, sedangkan dengan CPU saja bisa beberapa menit. Pertanyaan pertama lebih lama
karena model baru dimuat.

### 5. Cek bahwa sudah jalan

Buka Swagger di <http://127.0.0.1:8002/docs/>, atau dari terminal lain:

```bash
KEY=<bagian setelah "dev:">
curl -H "X-API-Key: $KEY" http://127.0.0.1:8002/api/v1/health
curl -H "X-API-Key: $KEY" http://127.0.0.1:8002/api/v1/speech/ready
curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"message":"Bagaimana cara mengajukan cuti?"}' \
     http://127.0.0.1:8002/api/v1/chat
```

Chatbot hanya menjawab dari dokumen yang sudah diunggah. Pada pemasangan baru, unggah dulu
berkas `.md`/`.txt` (ulangi `-F` untuk beberapa berkas):

```bash
curl -H "X-API-Key: $KEY" -F files=@panduan.md http://127.0.0.1:8002/api/v1/kb/ingest
```

### 6. Hubungkan ke tenancy-app

Isi di `tenancy-app/.env`, lalu jalankan `php artisan config:clear`:

```ini
ESAS_AI_SERVICE=esas_supports
ESAS_SUPPORTS_URL=http://127.0.0.1:8002
ESAS_SUPPORTS_KEY=<bagian setelah "dev:">
```

Fitur suara memakai `SPEECH_API_URL` dan `SPEECH_API_KEY`; isi dengan nilai yang sama.

### Bila gagal

| Gejala | Penyebab dan tindakan |
|---|---|
| `Address already in use` | Sudah ada layanan di port 8002. Cari dengan `lsof -nP -iTCP:8002 -sTCP:LISTEN`, lalu `kill <PID>` |
| Semua permintaan dijawab `503` | `FSA_API_KEYS` kosong |
| `401` | Key di header salah, atau ikut menyertakan `dev:` |
| Chat `503 chat_unavailable` | Lihat `details.reason` di jawabannya, lalu jalankan `doctor` (biasanya model atau `llama-server` tidak ditemukan) |
| Chat selalu menjawab "informasi tersebut belum tersedia" | Dokumen belum diunggah, atau `FSA_KB_DIR` menunjuk folder lain |
| Jawaban sangat lambat | `FSA_CHAT_GPU` belum `true`, atau RAM penuh sehingga memakai swap |

### Sistem lain

Ganti dua jalur pada langkah 4 sesuai sistem (`rustc -vV` menampilkan nama host):

| Host | `FSA_ORT_LIBRARY` (di bawah `vendor/onnxruntime/`) | `FSA_LLM_SERVER` (di bawah `vendor/llama/`) |
|---|---|---|
| `aarch64-apple-darwin` | `aarch64-apple-darwin/lib/libonnxruntime.dylib` | `aarch64-apple-darwin/llama-server` |
| `x86_64-apple-darwin` | `x86_64-apple-darwin/lib/libonnxruntime.dylib` | `x86_64-apple-darwin/llama-server` |
| `x86_64-unknown-linux-gnu` | `x86_64-unknown-linux-gnu/lib/libonnxruntime.so` | `x86_64-unknown-linux-gnu/llama-server` |
| `x86_64-pc-windows-msvc` | `x86_64-pc-windows-msvc/onnxruntime.dll` | `x86_64-pc-windows-msvc/llama-server.exe` |

Di luar Apple Silicon, buang `FSA_CHAT_GPU` dan `FSA_CHAT_THREADS`.

## Memakai installer

Pasang installer dari halaman Releases (`.exe`, `.dmg`, atau `.deb`), buka **ESAS Supports**,
tekan **Start** dan masukkan password, lalu **Buka Swagger** (`http://127.0.0.1:8002/docs/`).
Model sudah termasuk, API key dibuat otomatis (tab **Akses**).

| Sistem | Layanan berjalan sebagai | Konfigurasi `esas.env` |
|---|---|---|
| Windows | Windows Service `ESASSupports` (akun LocalService) | `C:\Program Files\ESAS Supports\` |
| macOS | LaunchAgent `com.esas.supports` | `~/Library/Application Support/ESAS Supports/` |
| Linux | unit systemd pengguna `esas-supports` | `~/.config/esas-supports/` |

Tanpa layar (server): `esas-panel start | stop | restart | status`. Di Linux, jalankan
`loginctl enable-linger <pengguna>` agar layanan tetap hidup tanpa sesi login.

## Fitur

### Chatbot dan basis pengetahuan

Tab **Pengetahuan** mengunggah banyak berkas `.md`/`.txt` sekaligus, menampilkan daftar, dan
menghapus dokumen. API-nya: `POST /api/v1/kb/ingest`, `GET /api/v1/kb/list`,
`DELETE /api/v1/kb/{id}`, `POST /api/v1/chat`. Aplikasi yang memegang datanya sendiri memakai
`POST /api/v1/llm/complete` dan `POST /api/v1/embeddings` (lihat [API_REFERENCE.md](API_REFERENCE.md)). Cara pakai dan batasnya ada di
[packaging/BACA-DULU.md](packaging/BACA-DULU.md#chatbot-customer-service).

### Suara dan pelatih

`POST /api/v1/speech/synthesize` untuk text-to-speech; semua percakapan menerima rekaman WAV
dan bisa menjawab dengan suara. Pelatih di `/api/v1/trainer`: tanya materi, panduan aplikasi,
kuis, latihan menjadi CS, koreksi chatbot, dan pertanyaan yang belum terjawab. Cara pakai:
[packaging/BACA-DULU.md](packaging/BACA-DULU.md#pelatih).

### Kemiripan wajah

`POST /api/v1/face/verify-image` (5 foto rujukan + 1 foto tangkapan, `multipart/form-data`)
menjawab skor kosinus dan keputusan `match`/`no_match`/`inconclusive`. Kontraknya mengikuti
`supports-go`; yang dibawa baru foto-lawan-foto (klip video dan liveness belum). Mesinnya
YuNet + SFace lewat ONNX Runtime yang sama dengan VAD dan suara, tanpa OpenCV. Selisih skornya
dari mesin Go diukur di [docs/evidence/face-score-delta.md](docs/evidence/face-score-delta.md).

Model wajah **tidak dibundel di installer** dan layanan menolak permintaan wajah sampai modelnya
terpasang dan operator mencatat pernyataan lisensi (`FSA_FACE_MODEL_LICENSE_ACK`). Jendela kontrol
(tab **Wajah**), installer Windows, dan `esas-supports face status|download|accept` mengantar
operator ke sana: lihat [packaging/BACA-DULU.md](packaging/BACA-DULU.md#kemiripan-wajah).

```bash
python3 scripts/fetch_assets.py face-models     # -> models/face (~39 MB, SHA-256 diperiksa)
```

### OCR

`POST /api/v1/ocr/extract` membaca PNG atau PDF menjadi teks per halaman (baris, kotak posisi,
keyakinan mesin) dan `GET /api/v1/ocr/ready` melapor siap atau tidaknya; kontraknya mengikuti
`supports-go` (`ocr/extract-fields` belum). Tesseract berjalan sebagai proses anak yang dibunuh
bila klien pergi atau tenggat habis; PDF dirender PDFium yang dimuat saat jalan; halaman miring
diluruskan oleh kode Rust sendiri (tanpa OpenCV).

OCR **mati bawaannya** dan Tesseract serta PDFium **tidak ikut installer**: pasang sendiri, lalu
`FSA_OCR_ENABLED=true` (lihat [packaging/BACA-DULU.md](packaging/BACA-DULU.md#ocr-baca-teks-dokumen)).
Uji Tesseract sungguhan dilewati bila program atau data bahasanya tidak ada:

```bash
cargo test --test ocr_tesseract --test ocr_pdf_unloadable
```

### Pemakaian CPU dan RAM

Selama berjalan, layanan mencatat CPU dan RAM tiap 2 detik ke `penggunaan.csv` di folder
log (riwayat lebih dari 24 jam; berkas lama menjadi `penggunaan.csv.1`). Tab **Ringkasan**
menampilkannya sebagai angka (sekarang, rata-rata, puncak), grafik 5 menit / 1 jam / 24 jam,
atau tabel. CPU dihitung dari seluruh inti komputer (0-100 %).

### Password Start, Stop, dan Restart

Jendela dan perintah `esas-panel start | stop | restart` meminta password. Di terminal
password diketik tersembunyi; untuk skrip, isi `ESAS_PASSWORD` atau kirim lewat masukan.
Yang tersimpan di kode hanya hash Argon2id ([panel/src/password.rs](panel/src/password.rs)).

Untuk mengganti: jalankan `esas-panel hash`, tempel hasilnya ke `password.rs`, lalu bangun
ulang. Jangan menulis password-nya di berkas mana pun dalam repositori ini.

Batasnya: ini kunci pada jendela dan perintah `esas-panel`, bukan pengaman sistem operasi.
Administrator (di macOS/Linux: pemilik akun) tetap bisa menghentikan layanan lewat pengelola
layanan, dan menghapus aplikasi tidak meminta password.

## Menguji

```bash
cargo test --workspace                                       # unit, kontrak HTTP, CLI, panel
cargo test --release --test native -- --ignored --test-threads=1   # model nyata
FSA_TEST_MODEL_DIR=models/face FSA_ORT_LIBRARY=<libonnxruntime> \
  cargo test --release --test face_engine --test face_verify_image --test face_lfw   # model wajah nyata (LFW_DIR untuk fotonya)
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all --check
```

## Paket dan smoke test

`package.py` mengambil binary dari `target/<triple>/release/`, jadi build dengan `--target`
(contoh untuk Apple Silicon; triple host ada di `rustc -vV`):

```bash
cargo build --release --locked --target aarch64-apple-darwin -p esas-supports-rust -p esas-panel
python3 scripts/package.py installer    # .dmg / .deb / setup.exe, lengkap dengan model
python3 scripts/package.py service      # dist/esas-supports-rust-<v>-<target>.tar.gz|zip
python3 scripts/package.py models       # dist/esas-supports-rust-models-<v>.tar.gz
python3 scripts/smoke.py --archive dist/<arsip> --models dist/<arsip model> --offline
```

Model bahasa chatbot (Qwen3.5-4B, 2,74 GB) **tidak** ikut installer dan arsip model: berkas
GitHub Release harus di bawah 2 GiB dan GGUF tidak bisa dimampatkan. Manifest tetap memuatnya,
dan paket membawa `pasang-model-bahasa.sh`/`.ps1` (dibuat dari `deps/assets.lock.json`) yang
mengunduh dan memeriksa SHA-256-nya. Model bahasa dipilih lewat `FSA_CHAT_MODEL` (`4b` bawaan, atau `2b`; nama lengkap
di manifest juga bisa); `fetch_assets.py models --llm default|all|none|2b` mengatur apa yang diunduh. `--with-llm` pada `package.py models` dan `installer`
menyertakannya untuk paket internal yang tidak diterbitkan ke GitHub. `smoke.py --llm-from models`
memasangnya seperti operator; tanpa itu smoke memastikan chatbot melapor `model_not_provisioned`.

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
| `src/http/` | Rute, form, urutan penolakan, access log, Swagger (`openapi.json`) |
| `src/server.rs`, `src/winservice.rs` | Jalannya server; integrasi Windows Service |
| `panel/` | Jendela kontrol, grafik pemakaian, kunci password, perintah `esas-panel` |
| `src/monitor.rs`, `src/usage.rs` | Merekam CPU/RAM; format log pemakaian |
| `src/admission.rs`, `src/auth.rs` | Slot dan antrean; API key dan rate limit |
| `src/audio.rs` | WAV -> mono 16 kHz |
| `src/vad.rs`, `src/segmentation.rs` | Silero VAD dan potongan ucapan |
| `src/whisper.rs`, `src/engine.rs` | Mesin transkripsi dan batasnya |
| `src/rag/` | Chatbot: potongan teks, embedding, penyimpanan vektor, riwayat, `llama-server` |
| `src/tts/` | Teks yang diucapkan, mesin suara, MP3 |
| `src/trainer/` | Koreksi, pertanyaan gagal, panduan, bank soal, kuis, latihan CS |
| `src/manifest.rs`, `src/doctor.rs`, `src/config.rs` | Verifikasi model, diagnosa, konfigurasi |

## Versi yang dikunci

Rust 1.100.1, `Cargo.lock`, `ort` 2.0.0-rc.11, `fastembed` 5.13.0, ONNX Runtime 1.23.2,
`whisper-rs` 0.16.0, llama.cpp b13070, model dan checksum di [deps/assets.lock.json](deps/assets.lock.json). Flag CPU di
[.cargo/config.toml](.cargo/config.toml).

**Mac Intel:** Microsoft berhenti menyediakan binary macOS x86_64 sejak ONNX Runtime 1.24.
Alih-alih membangun dari source (PRD 5.1), seluruh target memakai 1.23.2 yang masih punya
binary resmi untuk keempatnya. Konsekuensinya: jalur ini tidak menerima pembaruan runtime;
bila 1.23.2 harus diganti, Mac Intel kembali membutuhkan build dari source. Karena itu pula
`fastembed` dan `ort` dikunci: versi yang lebih baru meminta ONNX Runtime 1.24.
