# Rancangan: Chatbot Trainer dan suara (STT + TTS)

Status: disetujui 8 Desember 2026, lalu disesuaikan setelah uji model (lihat bagian terakhir).

## Tujuan

- Empat kemampuan trainer berbasis dokumen yang diunggah:
  1. melatih karyawan: menjelaskan materi, memberi kuis, menilai;
  2. latihan jadi CS: bot berperan sebagai pelanggan dan menilai jawaban karyawan;
  3. melatih chatbot CS: admin mengoreksi jawaban dan melihat pertanyaan yang gagal dijawab;
  4. memandu pengguna mengoperasikan aplikasi, langkah demi langkah.
- Semua chatbot menerima suara (STT) dan bisa menjawab dengan suara (TTS).
- Tetap lokal: tidak ada koneksi internet saat berjalan.

**Bukan tujuan:** halaman web atau mikrofon di aplikasi (suara lewat API saja), akun
karyawan, dan penyimpanan nilai kuis (aplikasi pemanggil yang menyimpannya).

## Pendekatan: dari mana soal kuis berasal

| Pendekatan | Kelebihan | Kekurangan |
|---|---|---|
| A. Dibuat model setiap kali kuis dimulai | Tanpa pekerjaan admin | Lambat; soal salah langsung sampai ke karyawan |
| **B. Draf dibuat model, disimpan sebagai bank soal yang bisa diubah (disarankan)** | Bisa diperiksa dan diperbaiki; kuis cepat dimulai | Perlu endpoint bank soal |
| C. Ditulis admin sepenuhnya | Paling akurat | Pekerjaan admin paling banyak |

B menerima soal tulisan admin juga, jadi C tetap bisa dipakai.

## Rancangan

### Kategori dokumen

Setiap dokumen punya kategori: `cs` (default), `pelatihan`, `panduan`. Ingest menerima
`category`. `POST /chat` untuk pelanggan **hanya** membaca `cs`, supaya materi internal tidak
bocor ke pelanggan. Dokumen yang sudah ada menjadi `cs`.

### Suara

- `POST /api/v1/speech/synthesize` dan `GET /speech/voices` mengikuti kontrak layanan lama
  (`text`, `voice`, `rate`, `volume`; keluaran **MP3**), sehingga `SpeechApiClient` di
  aplikasi HR bisa dipakai tanpa diubah.
- Semua endpoint percakapan menerima JSON `message`, atau `multipart` berisi `audio` (WAV).
  Bila suara, respons memuat `transcript`.
- `speak: true` menambah `audio` (MP3, base64). Pada streaming, audio dikirim per kalimat
  lewat event `audio`.
- Mesin: Supertonic 3 int8 (sekitar 145 MB) di atas ONNX Runtime yang sudah ada, diadaptasi
  dari contoh Rust resminya. MP3 dibuat dengan LAME (lisensi LGPL).
- Lisensi model (OpenRAIL-M) mewajibkan audio ditandai sebagai buatan mesin; aplikasi
  pemanggil harus memberi tahu pendengarnya.

### Trainer

| Kemampuan | Endpoint (awalan `/api/v1/trainer`) | Perilaku |
|---|---|---|
| Tanya materi | `POST /ask` | Seperti `/chat`, membaca kategori `pelatihan` |
| Bank soal | `POST /questions/generate`, `GET`/`POST /questions`, `PUT`/`DELETE /questions/{id}` | Draf soal dan jawaban acuan per dokumen |
| Kuis | `POST /quiz`, `POST /quiz/{id}/answer` | Satu soal **yang sudah disetujui** per giliran; nilai benar / salah, jawaban acuan; ringkasan di akhir |
| Latihan CS | `POST /roleplay`, `POST /roleplay/{id}/reply`, `POST /roleplay/{id}/finish` | Bot bertanya sebagai pelanggan berdasarkan soal `cs` yang disetujui; tiap balasan dinilai sesuai SOP (ya/tidak) dan sopan (ya/tidak) |
| Panduan aplikasi | `POST /guide` | Membaca `panduan`; satu langkah per giliran, mengerti "lanjut" dan "ulangi" |
| Koreksi chatbot | `GET`/`POST /corrections`, `DELETE /corrections/{id}` | Pertanyaan yang kata-kata pentingnya sama dengan koreksi (urutan, sapaan, dan akhiran diabaikan) dijawab persis seperti tulisan admin, tanpa model. Bukan kemiripan embedding: model asli memberi 0,950 untuk "buka hari Minggu" dan "buka hari Sabtu", dan 0,955 untuk "bisa" dan "tidak bisa bayar di tempat" |
| Pertanyaan gagal | `GET`/`DELETE /unanswered` | Daftar pertanyaan pelanggan yang tidak terjawab |

Sesi kuis, latihan, dan panduan disimpan di memori dan hangus setelah 30 menit.
Penilaian memakai keluaran JSON terstruktur dari `llama-server`: pertanyaan ya/tidak dengan
beberapa contoh.

**Perubahan privasi:** "Pertanyaan gagal" menulis teks pertanyaan pelanggan ke disk (maksimal
500 terakhir, bisa dimatikan). Sebelumnya isi percakapan tidak disimpan sama sekali.

## Urutan pengerjaan

Tiap tahap bisa diuji sendiri.

1. TTS (`synthesize`, `voices`) dan suara pada chatbot yang ada.
2. Kategori dokumen, koreksi, pertanyaan gagal.
3. Panduan aplikasi.
4. Bank soal dan kuis.
5. Latihan CS.

## Risiko

- Model bahasa 2B belum pernah dijalankan. Mutu soal, penilaian, dan peran pelanggan bisa
  tidak memadai; tahap 4 dan 5 paling bergantung padanya.
- Mutu suara Indonesia Supertonic int8 belum didengar.
- Installer saat ini sekitar 2,06 GB sebelum dikompres; dengan TTS sekitar 2,2 GB, sedangkan
  batas GitHub Release 2 GiB (2,15 GB) per berkas. Kompresi dinaikkan dan ukuran diperiksa
  saat memaket; bila masih lewat, model suara menjadi unduhan terpisah.
- Pemegang API key mana pun bisa menambah koreksi, yang langsung tampil ke pelanggan.

## Hasil uji model (Qwen3.5-2B, Apple M2, 8 GB)

| Hal | Hasil |
|---|---|
| Kecepatan dan RAM | 1 sampai 3 detik per jawaban; `llama-server` sekitar 1,7 GB |
| Chatbot pelanggan | Umumnya benar atau menolak; **gagal membandingkan jam** ("jam 3 sore" dijawab dikirim hari yang sama, batasnya 14.00) |
| Prompt lebih longgar, mode berpikir | Ditolak: yang pertama mengarang, yang kedua 55 detik dan kosong |
| Penilaian tiga tingkat dengan alasan | Ditolak: jawaban benar dinilai salah |
| Penilaian ya/tidak dengan contoh | 12/12 (kuis), 8/8 (isi balasan CS), 6/6 (kesopanan) |
| Draf soal | 2 dari 3 benar, jadi draf wajib disetujui sebelum dipakai |

Set ujinya kecil; angka di atas indikasi, bukan jaminan.
