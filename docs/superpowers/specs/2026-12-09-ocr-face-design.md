# OCR, face similarity, dan liveness di ESAS Supports (Rust): rancangan

Tanggal 9 Desember 2026. Menggantikan rancangan proyek terpisah `supports-vision-rust`: atas
permintaan pemilik produk, fitur ini dibangun **di repo ini** sebagai bagian layanan yang sama.

## 1. Maksud

Swagger layanan ini tidak memuat OCR dan face karena API itu belum ada; keduanya masih di
`supports-go`. Tujuannya: layanan Rust yang satu ini melayani seluruh kontrak
`supports-go/contract` (OCR dan face), supaya pemanggil cukup menunjuk satu alamat dan Swagger
memuat semuanya.

## 2. Tujuan, bukan-tujuan, anti-tujuan

**Tujuan.** Sembilan rute: `ocr/extract`, `ocr/extract-fields`, `ocr/extract-fields/capabilities`,
`ocr/ready`, `face/verify`, `face/verify-image`, `liveness/challenge`, `liveness/verify`, dan
`health` yang sudah ada. Bentuk permintaan, jawaban, dan kode galat sama dengan kontrak Go. Satu
program, satu port (8002), satu `X-API-Key`, satu installer per OS, tanpa Python dan tanpa OpenCV.

**Bukan-tujuan.** Mengubah `supports-go`. GPU. Skor wajah identik bit-per-bit dengan OpenCV (diukur
dan dicatat selisihnya). Demo UI.

**Anti-tujuan.** Swagger memuat rute yang menjawab 404, atau rute hidup yang tidak ada di Swagger.
Wajah diproses sebelum operator menerima ketentuan model. Satu mesin diam-diam digantikan mesin lain
saat gagal. Fitur lama (suara, chatbot, pelatih) berubah perilaku atau melambat.

## 3. Pendekatan (dipilih pemilik produk: A)

- **Face:** YuNet (deteksi) dan SFace (embedding 128 dimensi, kosinus) lewat `ort`, runtime yang
  sudah dipakai proyek ini. Tanpa OpenCV.
- **OCR:** Tesseract 5 sebagai program pendamping (pola yang sama dengan `llama-server`), data
  bahasa `ind,eng` ikut paket. PDF dirender PDFium.
- **Video** (tahap 2): ffmpeg pendamping, build LGPL, frame mentah lewat pipa.
- **Extract-fields** (tahap 3): port dari `supports-go/internal/fields`, kasus emasnya jadi uji.
- Ditolak: OpenCV penuh (berat dikemas di tiga OS); membungkus biner Go (bukan proyek Rust).

## 4. Rancangan di repo ini

Modul baru sejajar `rag/`, `tts/`, `trainer/`: `src/face/`, `src/ocr/`, `src/liveness/`,
`src/fields/`; rute di `src/http/face.rs`, `ocr.rs`, `liveness.rs`. Pola yang sama dengan TTS dan
chatbot: status muat (`Loading`/`Ready`/`Failed(alasan)`) per fitur, `doctor` memeriksanya, batas
beban dan antrean sendiri (`admission`), `503` dengan `details.reason` saat belum siap, dan transkripsi
tetap jalan bila face atau OCR bermasalah. Konfigurasi `FSA_FACE_*`, `FSA_OCR_*`, `FSA_LIVENESS_*`
mengikuti `.env.example` Go; `FSA_FACE_ENABLED` dan `FSA_OCR_ENABLED` bawaannya `true` bila
modelnya ada, dan bisa dimatikan.

**Swagger.** `openapi.json` ditambah rute baru hanya bersama kode rutenya. Uji otomatis memeriksa
dua arah: setiap path di Swagger dijawab selain 404, dan setiap rute router tercantum di Swagger.

**Pengemasan.** Aset baru (Tesseract, data bahasa, PDFium, ffmpeg) masuk `deps/assets.lock.json`
dengan SHA-256, diunduh `scripts/fetch_assets.py`, dipaketkan `scripts/package.py`, dan dicek
dependensinya seperti `llama-server`. Lisensi ikut ke folder `licenses`.

## 5. Dua kendala yang diketahui

1. **Lisensi model wajah.** YuNet dan SFace (OpenCV Zoo) berlisensi MIT dan Apache-2.0 pada
   berkasnya, tetapi data latihnya belum terverifikasi untuk pemakaian komersial. Karena itu layanan
   menolak permintaan wajah sampai `FSA_FACE_MODEL_LICENSE_ACK` diisi, dan model wajah **tidak
   dimasukkan ke installer yang diterbitkan publik**; operator memasangnya lewat skrip unduh
   ber-SHA-256. Tanpa model, `ready` menjawab `model_not_provisioned`. OCR tidak terpengaruh.
2. **Batas 2 GiB GitHub Release.** Installer 0.2.1 sekitar 1,97 GB, tersisa sekitar 174 MB.
   Tesseract, data bahasa, PDFium, dan ffmpeg harus muat di sana; `package.py` sudah menolak berkas
   di atas batas itu. Bila tidak muat, model bahasa dipisah dari installer.

## 6. Tahapan dan bukti

1. **Tahap 1: `face/verify-image`, `ocr/extract` (PNG dan PDF), `ocr/ready`, `doctor`, Swagger.**
   Bukti: skor dan keputusan wajah pada subset LFW berselisih dalam toleransi terukur dari keluaran
   Go; teks OCR fixtures mendekati keluaran Tesseract di Go; PDF dan PNG lulus uji nyata.
2. **Tahap 2: `face/verify`, `liveness/*`, video.** Bukti: klip fixtures; tantangan palsu atau
   kedaluwarsa ditolak.
3. **Tahap 3: `ocr/extract-fields` dan `capabilities`.** Bukti: seluruh kasus emas Go lulus.
4. **Tahap 4: pengemasan tiga OS, CI, rilis.** Bukti: pasang, jalankan, hapus di runner CI.

Tiap tahap berakhir dengan Swagger yang memuat tepat rute yang sudah hidup.

## 7. Diserahkan kepada pembangun

Pilihan crate (gambar, PDFium, regex), pra-pemrosesan dan penyelarasan wajah, nilai ambang awal
(dari `.env.example` Go, lalu diukur), cara mengemas Tesseract/PDFium/ffmpeg per OS (resep Windows
ada di `supports-go/scripts/ci`).
