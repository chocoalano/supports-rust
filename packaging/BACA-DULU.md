# ESAS Supports (Rust) - pemasangan

Layanan transkripsi suara, text-to-speech, chatbot customer service, dan pelatih karyawan,
semuanya lokal (CPU). Tidak memerlukan
Python, Cargo, CMake, atau compiler, dan tidak membuka koneksi ke internet.

## Syarat host

| Paket | Sistem | CPU |
|---|---|---|
| `x86_64-pc-windows-msvc` | Windows 11 x64 | AVX2, FMA, F16C, BMI2 |
| `x86_64-unknown-linux-gnu` | Ubuntu 22.04 / 24.04 x64 | AVX2, FMA, F16C, BMI2 |
| `aarch64-apple-darwin` | macOS 15, Apple Silicon | arm64 |
| `x86_64-apple-darwin` | macOS 15, Intel | AVX2, FMA, F16C, BMI2 |

RAM bebas yang disarankan: 4 GB dengan chatbot, 2 GB tanpa chatbot (angka chatbot masih
perkiraan, belum diukur). Disk: sekitar 3 GB untuk program dan model.

Windows juga membutuhkan **Microsoft Visual C++ Redistributable 2015-2022 (x64)**; jalankan
`periksa-prasyarat.ps1`. Linux (pemasangan manual) membutuhkan `libgomp1` dan `libssl3`;
paket `.deb` memasangnya sendiri.

## Langkah

1. Pilih arsip sesuai OS dan arsitektur, lalu verifikasi:
   - Linux: `sha256sum -c SHA256SUMS --ignore-missing`
   - macOS: `shasum -a 256 -c SHA256SUMS --ignore-missing`
   - Windows: `Get-FileHash <arsip> -Algorithm SHA256` lalu cocokkan dengan `SHA256SUMS`
2. Ekstrak arsip layanan. Ekstrak arsip model **di dalam folder hasil ekstrak**, sehingga
   ada `models/manifest.json` di samping program.
3. Salin `esas.env.example` menjadi `esas.env` dan isi `FSA_API_KEYS`.
4. Periksa: `./esas-supports doctor` (Windows: `.\esas-supports.exe doctor`).
5. Jalankan: `./esas-supports serve`.
6. Cek siap: `GET http://127.0.0.1:8002/api/v1/speech/ready` -> `200`.
   Dokumentasi API (Swagger): `http://127.0.0.1:8002/docs/`.
7. Coba transkripsi:

   ```bash
   curl -H "X-API-Key: <key>" -F audio=@rekaman.wav -F language=id \
        -F include_segments=true http://127.0.0.1:8002/api/v1/speech/transcribe
   ```

Hanya **WAV** (PCM 8/16/24/32-bit atau float) yang diterima.

## Chatbot customer service

Chatbot menjawab **hanya dari dokumen yang Anda unggah**. Bila tidak ada dokumen yang cukup
mirip dengan pertanyaan, pelanggan diarahkan ke admin atau CS.

1. Unggah dokumen `.md` atau `.txt` (UTF-8). Di aplikasi: tab **Pengetahuan**, tombol
   **Unggah berkas…** atau seret berkas ke jendela. Lewat API:

   ```bash
   curl -H "X-API-Key: <key>" -F files=@faq.md -F files=@sop.md \
        http://127.0.0.1:8002/api/v1/kb/ingest
   ```

   Satu permintaan: maksimal 100 berkas, 1 MB per berkas, 20 MB total. Bila satu berkas
   ditolak, tidak ada yang disimpan. Mengunggah nama berkas yang sama mengganti isinya.

   Tiap dokumen punya **tujuan** (`category`): `cs` (bawaan, jawaban untuk pelanggan),
   `pelatihan` (materi karyawan), atau `panduan` (cara memakai aplikasi). Chatbot pelanggan
   hanya membaca `cs`, jadi materi internal tidak bocor ke sana. Di aplikasi pilih
   "Berkas baru untuk:"; lewat API tambahkan `-F category=pelatihan`.
2. Tanya:

   ```bash
   curl -H "X-API-Key: <key>" -H "Content-Type: application/json" \
        -d '{"message":"Berapa lama pengembalian dana?","session_id":"pelanggan-1"}' \
        http://127.0.0.1:8002/api/v1/chat
   ```

   Jawaban berisi `answer`, `found`, dan `sources`. `found: false` berarti pertanyaan perlu
   diteruskan ke manusia. Tambahkan `"stream": true` (dan `curl -N`) untuk jawaban bertahap
   (`text/event-stream`). `session_id` yang sama membuat chatbot mengingat 4 tanya-jawab
   terakhir selama 30 menit; riwayat hanya di memori dan hilang saat layanan dimulai ulang.
3. Lihat dan hapus: `GET /api/v1/kb/list`, `DELETE /api/v1/kb/{id}`.

Pertanyaan pertama setelah layanan menyala lebih lambat karena model bahasa baru dimuat saat
itu. Hanya satu jawaban disusun pada satu waktu, empat permintaan lain menunggu, sisanya
dijawab `503 busy`.

**Perlu diperhatikan:**

- Siapa pun yang memegang API key bisa menambah dan menghapus dokumen. Jangan menaruh API key
  di browser atau aplikasi pelanggan; panggil layanan ini dari server Anda.
- Tab **Pengetahuan** tidak meminta password.
- Model bahasanya kecil dan bisa keliru. Periksa jawabannya dengan dokumen Anda sendiri
  sebelum dipakai pelanggan.
- Kemiripan di atas ambang belum tentu berarti jawabannya ada. Naikkan `FSA_CHAT_THRESHOLD`
  bila pertanyaan di luar topik masih dijawab, turunkan bila pertanyaan yang ada di dokumen
  ditolak.
- Cadangkan folder basis pengetahuan (`FSA_KB_DIR`, default `kb` di folder program). Aplikasi
  terpasang menyimpannya di `C:\ProgramData\ESAS Supports\kb`,
  `~/Library/Application Support/ESAS Supports/kb`, atau `~/.local/share/esas-supports/kb`.

## Suara (bicara dan mendengar)

Teks menjadi MP3:

```bash
curl -H "X-API-Key: <key>" -H "Content-Type: application/json" \
     -d '{"text":"Paket Anda tiba pukul 14.00.","voice":"id_female"}' \
     http://127.0.0.1:8002/api/v1/speech/synthesize -o jawaban.mp3
```

Semua percakapan (`chat`, `trainer/ask`, `trainer/guide`, kuis, latihan CS) juga menerima
rekaman WAV sebagai pengganti `message`, dan membacakan jawabannya bila diminta:

```bash
curl -H "X-API-Key: <key>" -F audio=@tanya.wav -F language=id -F speak=true \
     http://127.0.0.1:8002/api/v1/chat
```

Balasannya memuat `transcript` (yang terdengar) dan `audio.base64` (MP3). Dengan
`stream=true`, tiap kalimat menyusul sebagai event `audio`. Rekaman hening dijawab
`422 no_speech`. Bila suara gagal dibuat, jawaban teks tetap dikirim dengan `audio_error`.

Suaranya buatan mesin: lisensi modelnya mewajibkan pendengar diberi tahu. Mutu pelafalan
belum dinilai; dengarkan dulu sebelum dipakai ke pelanggan.

## Pelatih

Semua rute di bawah `/api/v1/trainer`; bentuk lengkapnya ada di Swagger.

| Untuk | Cara |
|---|---|
| Karyawan bertanya soal materi | Unggah ke `pelatihan`, lalu `POST ask` |
| Dipandu memakai aplikasi | Unggah ke `panduan`, lalu `POST guide`. Tulis langkahnya sebagai daftar bernomor (`1.`, `2.`, …) di bawah satu judul; balas `lanjut`, `ulangi`, atau `sebelumnya` |
| Kuis | Buat draf (`POST questions/generate`) atau tulis sendiri (`POST questions`), setujui (`PUT questions/{id}` dengan `{"approved": true}`), lalu `POST quiz` dan `POST quiz/{id}/answer` |
| Latihan menjadi CS | Setujui soal berkategori `cs`, lalu `POST roleplay`, `roleplay/{id}/reply`, `roleplay/{id}/finish` |
| Membetulkan jawaban chatbot | `POST corrections` dengan `{"question", "answer"}` |
| Melihat yang gagal dijawab | `GET unanswered` |

Yang perlu diketahui:

- **Periksa setiap draf soal sebelum menyetujuinya.** Dalam uji, sekitar satu dari tiga draf
  keliru. Soal kehilangan persetujuan bila isi dokumennya berubah, dan ikut terhapus bila
  dokumennya dihapus.
- Nilai kuis hanya benar atau salah, dan model kecil bisa salah menilai.
- Koreksi berlaku seketika, dijawab persis seperti tulisan Anda. Ia cocok bila kata-kata
  penting pertanyaannya sama (urutan, sapaan, dan akhiran "-nya" diabaikan). Pertanyaan yang
  sama dengan kata lain ("COD" dan "bayar di tempat") perlu koreksi sendiri.
- Sesi panduan, kuis, dan latihan hanya di memori; hangus setelah 30 menit diam.
- **Pertanyaan pelanggan yang tidak terjawab disimpan di disk** (500 terakhir). Matikan dengan
  `FSA_UNANSWERED_ENABLED=false`.
- Pemegang API key mana pun bisa menambah koreksi (langsung tampil ke pelanggan), mengubah
  soal, dan melihat jawaban acuan. Aplikasi untuk karyawan sebaiknya memanggil layanan ini
  lewat server Anda.

## Diagnosa

`doctor` keluar dengan kode 0 bila semua sehat, selain itu 1. `doctor --json` untuk mesin.
Kode `reason` yang sama muncul di `/api/v1/speech/ready`:

| reason | Arti | Tindakan |
|---|---|---|
| `loading` | Model sedang dimuat | Tunggu |
| `model_not_provisioned` | Model tidak ada | Ekstrak arsip model ke folder program |
| `model_not_verified` | Ukuran/SHA-256 tidak cocok (rusak) | Ekstrak ulang arsip model yang terverifikasi |
| `model_incompatible` | Format atau versi model tidak cocok | Pakai arsip model dengan versi yang sama dengan layanan |
| `engine_not_installed` | ONNX Runtime gagal dimuat | Ekstrak ulang arsip layanan; Windows: pasang VC++ Redistributable |
| `engine_failed_to_load` | Model gagal dibuka mesin | Lihat detail di log |
| `cpu_not_supported` | CPU tidak punya instruksi minimum | Pindah ke host yang memenuhi syarat |

Chatbot diperiksa terpisah; transkripsi tetap berjalan bila chatbot bermasalah. `doctor`
menampilkannya sebagai baris "chatbot", dan rute `/chat` serta `/kb` menjawab
`503 chat_unavailable` dengan `details.reason`:

| reason | Arti | Tindakan |
|---|---|---|
| `loading` | Masih dimuat | Tunggu |
| `model_not_provisioned`, `model_not_verified`, `model_incompatible` | Model chatbot tidak ada, rusak, atau salah versi | Ekstrak ulang arsip model |
| `llm_not_installed` | `llama-server` tidak ada | Ekstrak ulang arsip layanan |
| `engine_not_installed`, `embedding_failed` | ONNX Runtime atau model embedding gagal dimuat | Lihat detail di log |
| `kb_not_writable` | Folder basis pengetahuan tidak bisa ditulis | Perbaiki izin folder `FSA_KB_DIR` |

Suara diperiksa terpisah juga (`doctor` baris "suara (text-to-speech)"). Rute suara menjawab
`503 speech_engine_unavailable` dengan `details.reason` yang sama seperti tabel pertama.

`502 generation_failed` berarti model bahasa gagal menjawab. Bila `FSA_LOG_FILE` diisi,
keluarannya ada di `llama-server.log` di folder yang sama.

Perintah gagal sebelum API aktif menulis penyebabnya ke stderr dan keluar dengan kode:
`1` pemeriksaan gagal, `2` konfigurasi salah, `3` port tidak bisa dipakai.

## macOS: Gatekeeper

Paket ini untuk distribusi internal dan belum ditandatangani/notarized. Bila macOS menolak
menjalankannya setelah checksum diverifikasi:
`xattr -dr com.apple.quarantine <folder paket>`.

## Rollback

Layanan lama tetap berjalan selama pilot. Rollback berarti mengembalikan alamat backend STT
di aplikasi pemanggil ke layanan lama, lalu memeriksa `GET /api/v1/speech/ready` dan satu
transkripsi. Rute TTS memakai bentuk permintaan yang sama dengan layanan lama, tetapi
suaranya berbeda (`default`, `id_male`, `id_female`); periksa id suara yang dikirim aplikasi
pemanggil sebelum mengalihkan lalu lintas TTS, atau matikan dengan `FSA_TTS_ENABLED=false`.
