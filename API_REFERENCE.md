# Referensi API ESAS Supports

Panduan untuk developer aplikasi lain yang memanggil layanan ESAS Supports: transkripsi suara,
text-to-speech, chatbot customer service, pelatih karyawan, kemiripan wajah, dan OCR. Semuanya
berjalan di server sendiri (CPU), tanpa layanan cloud.

Berlaku untuk versi **0.3.2**. Skema yang bisa dibaca mesin tersedia di `GET /openapi.json`, dan
halaman coba-langsung (Swagger) di `/docs/`.

## Daftar isi

1. [Mulai cepat](#1-mulai-cepat)
2. [Aturan umum](#2-aturan-umum)
3. [Daftar endpoint](#3-daftar-endpoint)
4. [Status layanan](#4-status-layanan)
5. [Transkripsi suara](#5-transkripsi-suara)
6. [Text-to-speech](#6-text-to-speech)
7. [Basis pengetahuan](#7-basis-pengetahuan)
8. [Chatbot](#8-chatbot)
9. [Pelatih karyawan](#9-pelatih-karyawan)
10. [Kemiripan wajah](#10-kemiripan-wajah)
11. [OCR](#11-ocr)
12. [Daftar kode galat](#12-daftar-kode-galat)
13. [Contoh klien](#13-contoh-klien)
14. [Pengaturan server yang memengaruhi klien](#14-pengaturan-server-yang-memengaruhi-klien)
15. [Daftar periksa integrasi](#15-daftar-periksa-integrasi)

## 1. Mulai cepat

Minta dua hal ke operator server: **alamat server** dan **API key**. Pada pemasangan dengan
installer, key ada di jendela ESAS Supports (tab **Akses**, tombol **Salin**) atau di
`FSA_API_KEYS` pada `esas.env`.

```bash
export BASE=http://<IP-SERVER>:8002/api/v1
export KEY=<api-key-anda>

# 1. Layanan hidup? (tanpa key)
curl $BASE/health

# 2. Panggilan pertama dengan key
curl -H "X-API-Key: $KEY" $BASE/speech/capabilities
```

## 2. Aturan umum

### Alamat

| | |
|---|---|
| Base URL | `http://<IP-SERVER>:8002/api/v1` |
| Port bawaan | `8002` |
| Prefix | `/api/v1` (bisa diubah operator dengan `FSA_API_PREFIX`) |
| Swagger | `http://<IP-SERVER>:8002/docs/` (di luar prefix) |
| OpenAPI | `http://<IP-SERVER>:8002/openapi.json` (di luar prefix) |

### Autentikasi

Kirim API key di header pada setiap permintaan:

```
X-API-Key: <api-key>
```

Hanya `GET /health`, `GET /speech/ready`, dan `GET /ocr/ready` yang terbuka tanpa key.

Operator bisa membuat beberapa key berlabel, satu per aplikasi pemanggil:
`FSA_API_KEYS=hris:key-pertama,toko:key-kedua`. Mintalah key sendiri untuk aplikasi Anda, karena
riwayat percakapan, sesi kuis, dan batas permintaan dipisahkan per label key.

### Header

| Header | Arah | Keterangan |
|---|---|---|
| `X-API-Key` | permintaan | Wajib, kecuali tiga rute terbuka di atas. |
| `X-Tenant` | permintaan | Opsional, maksimal 64 karakter. Memisahkan batas permintaan per tenant dan dicatat di log. **Tidak** memisahkan data atau sesi. |
| `X-Request-ID` | dua arah | Opsional, 8-64 karakter `A-Z a-z 0-9 . _ -`. Dikembalikan di setiap jawaban `/api/v1`; bila tidak dikirim, dibuatkan. Catat nilainya untuk melacak masalah di log server. |
| `Retry-After` | jawaban | Detik yang harus ditunggu, pada `429` dan `503 busy`. |

### Keamanan: panggil dari server Anda, bukan dari browser

- **Tidak ada CORS.** JavaScript di browser dari alamat lain akan ditolak browser. Panggil layanan
  ini dari backend aplikasi Anda, lalu backend meneruskan hasilnya.
- **API key adalah rahasia.** Jangan menaruhnya di kode frontend atau aplikasi mobile.
- **Lalu lintasnya HTTP tanpa enkripsi.** Pakai hanya di jaringan tepercaya. Untuk jaringan lain,
  minta operator memasang TLS lewat reverse proxy.

### Format permintaan

- Unggahan berkas memakai `multipart/form-data`.
- Selain unggahan, badan permintaan berupa JSON (`Content-Type: application/json`).
- Rute JSON **menolak field yang tidak dikenal** dengan `422`, bukan mengabaikannya.
- Field formulir opsional yang dikirim kosong dianggap tidak dikirim.
- Semua teks UTF-8.

### Bentuk galat

Hampir semua galat berbentuk:

```json
{
  "error": {
    "code": "rate_limited",
    "message": "Too many requests. Try again in 12s.",
    "details": {"retry_after_seconds": 12, "limit": 60}
  }
}
```

Gunakan `error.code` untuk logika program. `message` berbahasa Inggris dan bisa berubah.

Ada bentuk kedua, `{"detail": ...}`, pada:

- Validasi formulir di `speech/transcribe`, `face/verify-image`, dan `ocr/extract` (`422`):

  ```json
  {"detail": [{"type": "missing", "loc": ["body", "audio"], "msg": "Field required", "input": {}}]}
  ```

- Rute atau metode yang tidak ada: `{"detail": "Not Found"}` (404), `{"detail": "Method Not Allowed"}` (405).
- Field teks formulir yang terlalu besar (400).

Klien yang tangguh memeriksa `error` lebih dulu, lalu `detail`.

### Batas permintaan dan antrean

- **60 permintaan per menit** per pasangan (label key, `X-Tenant`). Lewat dari itu `429
  rate_limited`. Operator mengubahnya dengan `FSA_RATE_LIMIT_PER_MINUTE` (0 = tanpa batas).
- Pekerjaan berat dibatasi dan diantrekan. Antrean penuh dijawab `503 busy` dengan `Retry-After`.

| Pekerjaan | Berjalan bersamaan | Antrean | Lama menunggu antrean |
|---|---|---|---|
| Transkripsi | 2 | 4 | 60 detik |
| Chatbot dan penilaian pelatih (model bahasa) | 1 | 4 | 60 detik |
| Text-to-speech | 1 | 8 | 60 detik |
| Kemiripan wajah | 2 | 200 | 20 detik |
| OCR | 2 | 4 | 15 detik |

Model bahasa menjawab **satu per satu**. Jangan mengirim banyak pertanyaan sekaligus.

### Batas waktu di sisi klien

| Panggilan | Saran `timeout` |
|---|---|
| Status, daftar, CRUD | 30 detik |
| Chatbot dan pelatih | 300 detik (pertanyaan pertama memuat model bahasa) |
| Text-to-speech, wajah, OCR | 120 detik |
| Transkripsi rekaman panjang | sesuai durasi; batas server bawaannya 1 jam |

### Mengulang permintaan

| Jawaban | Tindakan |
|---|---|
| `429`, `503 busy` | Tunggu sebanyak `Retry-After`, lalu ulangi. |
| `503` dengan `details.reason` = `loading` | Layanan baru menyala; ulangi beberapa detik lagi. |
| `502`, `504` | Boleh diulang sekali. |
| `503` lainnya, `4xx` lainnya | Jangan diulang; perbaiki permintaan atau hubungi operator. |

### Data yang disimpan

Rekaman, foto, dan dokumen OCR diproses lalu dibuang. Yang disimpan di server: dokumen basis
pengetahuan, koreksi jawaban, soal pelatih, dan (bila diaktifkan) pertanyaan pelanggan yang tidak
terjawab. Riwayat percakapan dan sesi hanya di memori. Jawaban API berisi
`Cache-Control: no-store`.

## 3. Daftar endpoint

Semua jalur di bawah relatif terhadap base URL.

| Metode | Jalur | Kegunaan | Key |
|---|---|---|---|
| GET | `/health` | Proses hidup | tidak |
| GET | `/speech/ready` | Transkripsi dan suara siap | tidak |
| GET | `/speech/capabilities` | Batas ukuran, bahasa, suara | ya |
| POST | `/speech/transcribe` | WAV menjadi teks | ya |
| POST | `/speech/synthesize` | Teks menjadi MP3 | ya |
| GET | `/speech/voices` | Daftar suara | ya |
| POST | `/kb/ingest` | Tambah dokumen pengetahuan | ya |
| GET | `/kb/list` | Daftar dokumen | ya |
| DELETE | `/kb/{id}` | Hapus dokumen | ya |
| POST | `/chat` | Chatbot customer service | ya |
| POST | `/llm/complete` | Jawaban model dari pesan aplikasi Anda | ya |
| POST | `/embeddings` | Teks menjadi vektor | ya |
| POST | `/trainer/ask` | Tanya materi pelatihan | ya |
| POST | `/trainer/guide` | Panduan langkah demi langkah | ya |
| GET, POST | `/trainer/questions` | Daftar dan tulis soal | ya |
| POST | `/trainer/questions/generate` | Draf soal dari dokumen | ya |
| PUT, DELETE | `/trainer/questions/{id}` | Ubah, setujui, atau hapus soal | ya |
| POST | `/trainer/quiz` | Mulai kuis | ya |
| POST | `/trainer/quiz/{id}/answer` | Jawab soal kuis | ya |
| POST | `/trainer/roleplay` | Mulai latihan menjadi CS | ya |
| POST | `/trainer/roleplay/{id}/reply` | Balas pelanggan simulasi | ya |
| POST | `/trainer/roleplay/{id}/finish` | Selesaikan latihan | ya |
| GET, POST | `/trainer/corrections` | Daftar dan tetapkan jawaban chatbot | ya |
| DELETE | `/trainer/corrections/{id}` | Hapus koreksi | ya |
| GET, DELETE | `/trainer/unanswered` | Pertanyaan belum terjawab | ya |
| POST | `/face/verify-image` | Kemiripan wajah | ya |
| POST | `/ocr/extract` | PNG atau PDF menjadi teks | ya |
| GET | `/ocr/ready` | OCR siap | tidak |

## 4. Status layanan

### `GET /health`

```json
{"status": "ok", "version": "0.3.2", "model": "whisper-small-multilingual", "model_loaded": true}
```

### `GET /speech/ready`

`200` bila transkripsi siap, `503` bila belum. `reason`: `loading`, `disabled`,
`engine_not_installed`, `model_not_provisioned`, `model_not_verified`, `model_incompatible`.

```json
{
  "status": "ready",
  "stt": {"enabled": true, "ready": true, "reason": null},
  "tts": {"enabled": true, "ready": true, "reason": null}
}
```

### `GET /speech/capabilities`

Berisi batas yang berlaku di server ini (ukuran, durasi, bahasa, suara, panjang teks). Bacalah
saat aplikasi mulai, jangan menanam angkanya di kode.

## 5. Transkripsi suara

### `POST /speech/transcribe`

`multipart/form-data`:

| Field | Wajib | Keterangan |
|---|---|---|
| `audio` | ya | Berkas **WAV** (PCM 8/16/24/32-bit atau float). MP3, M4A, dan OGG ditolak; ubah dulu ke WAV. |
| `language` | tidak | Kode bahasa, misalnya `id` atau `en`. Kosong: bahasa bawaan server atau deteksi otomatis. |
| `include_segments` | tidak | `true` untuk menyertakan potongan teks beserta waktunya. Bawaan `false`. |

Batas bawaan: 100 MB dan 30 menit per rekaman. `Content-Type` berkas yang diterima:
`audio/wav`, `audio/x-wav`, `audio/wave`, `audio/vnd.wave`, `application/octet-stream`.

```bash
curl -H "X-API-Key: $KEY" \
     -F audio=@rekaman.wav -F language=id -F include_segments=true \
     $BASE/speech/transcribe
```

```json
{
  "text": "Walaupun ada 3 orang di dalam rumah yang ditabrak mobil, tak satu pun yang cedera.",
  "duration_seconds": 6.48,
  "language": "id",
  "language_probability": null,
  "segments": [{"start": 0.368, "end": 5.868, "text": "Walaupun ada 3 orang di dalam rumah yang ditabrak mobil, tak satu pun yang cedera."}],
  "processing_ms": 1283
}
```

- `language_probability` hanya terisi bila bahasanya dideteksi (tidak dikirim dan server tidak
  punya bawaan).
- `segments` selalu ada; kosong bila `include_segments` tidak diminta.

Mengubah rekaman ke WAV dengan ffmpeg: `ffmpeg -i rekaman.m4a -ar 16000 -ac 1 rekaman.wav`.

## 6. Text-to-speech

**Suaranya buatan mesin.** Beri tahu pendengar bahwa itu bukan suara manusia.

### `POST /speech/synthesize`

JSON. Jawabannya **berkas MP3** (`audio/mpeg`), bukan JSON.

| Field | Wajib | Keterangan |
|---|---|---|
| `text` | ya | Maksimal 3000 karakter. Angka, rupiah, dan jam dibacakan dalam bahasa Indonesia. |
| `voice` | tidak | `default`, `id_male`, atau `id_female`. |
| `rate` | tidak | Kecepatan, `-100%` sampai `+100%`. Tanda `+`/`-` wajib. |
| `volume` | tidak | Format sama dengan `rate`. |

```bash
curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"text":"Paket Anda tiba pukul 14.00.","voice":"id_female","rate":"+10%"}' \
     $BASE/speech/synthesize -o jawaban.mp3
```

Periksa status HTTP sebelum menyimpan: saat galat, isinya JSON.

### `GET /speech/voices`

Mengembalikan `default_voice` dan `voices` (id dan keterangan tiap suara).

## 7. Basis pengetahuan

Chatbot dan pelatih menjawab **hanya dari dokumen yang diunggah**. Tiap dokumen punya kategori:

| `category` | Dipakai oleh |
|---|---|
| `cs` (bawaan) | `/chat` (jawaban untuk pelanggan), latihan menjadi CS |
| `pelatihan` | `/trainer/ask`, kuis |
| `panduan` | `/trainer/guide` |

Chatbot pelanggan tidak pernah membaca `pelatihan` atau `panduan`.

### `POST /kb/ingest`

Cara 1, unggah berkas (`multipart/form-data`): field `files` (boleh berulang) dan `category`
(opsional, berlaku untuk semua berkas).

- Hanya `.md` dan `.txt` UTF-8. Maksimal 100 berkas, 1 MB per berkas, 20 MB per permintaan.
- Judul diambil dari heading `# ` pertama, atau nama berkas.
- Nama berkas yang sama pada kategori yang sama **menggantikan** dokumen lama.
- Bila satu berkas ditolak, tidak ada yang disimpan.

```bash
curl -H "X-API-Key: $KEY" \
     -F files=@pengembalian.md -F files=@jam-layanan.md -F category=cs \
     $BASE/kb/ingest
```

Cara 2, satu teks sebagai JSON: `title` (wajib, 1-200 karakter), `text` (wajib), `source`
(opsional, penanda asal; bawaan sama dengan judul), `category`.

```bash
curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"title":"Reset kata sandi","text":"# Reset kata sandi\n\n1. Buka menu Akun.\n2. Pilih Lupa kata sandi.","category":"panduan"}' \
     $BASE/kb/ingest
```

Jawaban:

```json
{
  "documents": [
    {"id": "fb101ce86a901edd", "title": "Pengembalian dana", "source": "pengembalian.md",
     "category": "cs", "words": 15, "chunks": 1, "created_at": 1796876423}
  ]
}
```

`created_at` adalah detik sejak 1970 (UTC). Simpan `id` bila aplikasi Anda perlu menghapusnya.

### `GET /kb/list`

`{"documents": [...], "total": 2}` dengan bentuk dokumen seperti di atas.

### `DELETE /kb/{id}`

`{"deleted": "<id>"}`, atau `404 not_found`.

## 8. Chatbot

### `POST /chat`

| Field | Wajib | Keterangan |
|---|---|---|
| `message` | ya, atau `audio` | Pertanyaan, 1-2000 karakter. |
| `audio` | ya, atau `message` | Rekaman WAV (harus `multipart/form-data`). |
| `language` | tidak | Bahasa rekaman, hanya bersama `audio`. |
| `session_id` | tidak | 1-64 karakter `A-Z a-z 0-9 . _ -`. Bila tidak dikirim, dibuatkan. |
| `stream` | tidak | `true` untuk jawaban mengalir (SSE). Sama dengan header `Accept: text/event-stream`. |
| `speak` | tidak | `true` untuk menyertakan suara MP3. |
| `voice` | tidak | `default`, `id_male`, `id_female`. |

```bash
curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"message":"Berapa lama pengembalian dana diproses?","session_id":"pelanggan-123"}' \
     $BASE/chat
```

```json
{
  "answer": "Pengembalian dana diproses paling lambat 7 hari kerja setelah barang kami terima.",
  "found": true,
  "session_id": "pelanggan-123",
  "sources": [{"id": "fb101ce86a901edd", "title": "Pengembalian dana", "source": "pengembalian.md", "chunk": 0, "score": 0.8808}]
}
```

- **`found: false`** berarti belum ada jawaban, dan `sources` kosong. Pada chatbot pelanggan,
  `answer` pertama-tama berisi **pertanyaan balik**: pilihan berhuruf dari panduan terdekat, atau
  permintaan penjelasan bila tidak ada panduan yang mirip. Kirim balasan penanya dengan
  `session_id` yang sama. Bila tetap tidak terjawab, atau penanya memilih "Bukan semuanya",
  `answer` berisi kalimat baku yang mengarahkan ke admin atau CS. Teruskan ke manusia pada saat
  itu, bukan pada `found: false` yang pertama.
- Dengan `audio`, jawaban juga berisi `transcript`.
- Dengan `speak`, jawaban berisi `audio: {"mime": "audio/mpeg", "base64": "…"}`. Bila suaranya
  gagal, jawaban teks tetap ada dan berisi `audio_error` (kode galat).

### Percakapan dan `session_id`

- Server mengingat **4 giliran terakhir** per `session_id`, hilang setelah **30 menit** diam atau
  layanan dimulai ulang.
- **Buat `session_id` yang unik untuk tiap pengguna akhir.** Sesi dipisahkan per label API key,
  bukan per `X-Tenant`: dua pengguna dengan `session_id` sama akan berbagi riwayat.

### Jawaban mengalir (SSE)

```bash
curl -N -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"message":"Jam berapa layanan pelanggan buka?","stream":true}' \
     $BASE/chat
```

Jawabannya `text/event-stream`. Tiap event membawa `data` berupa JSON:

| `event` | Isi | Keterangan |
|---|---|---|
| `meta` | `session_id`, `found`, `sources`, `transcript?` | Pertama. `found` masih perkiraan. |
| `token` | `text` | Potongan jawaban; sambung berurutan. |
| `audio` | `index`, `mime`, `base64` | Hanya dengan `speak`, satu per kalimat. |
| `audio_error` | `code` | Suara gagal; teks tetap berjalan. |
| `done` | `answer`, `found` | Penutup. **Inilah jawaban dan `found` yang pasti.** |
| `error` | `code`, `message` | Penutup bila model gagal. |

Saat menerima `done`, **ganti** teks yang sudah ditampilkan dengan `done.answer`: bila model
ternyata tidak bisa menjawab, `done.answer` berisi kalimat baku yang berbeda dari potongan
sebelumnya. Karena rute ini `POST`, `EventSource` bawaan browser tidak bisa dipakai; baca
alirannya dari backend (lihat contoh Node.js).

## 8a. Model bahasa dan embedding untuk aplikasi

Dua rute ini untuk aplikasi yang sudah memegang datanya sendiri (misalnya data karyawan) dan hanya
butuh modelnya. Keduanya **tidak** membaca basis pengetahuan dan tidak menyimpan isi permintaan.
Layanan tidak tahu siapa boleh melihat apa: aplikasi pemanggil wajib memeriksa izin sebelum
mengirim fakta. Tersedia bila chatbot siap (`503 chat_unavailable` bila belum).

### `POST /llm/complete`

| Field | Wajib | Keterangan |
|---|---|---|
| `messages` | ya | 1-64 pesan `{role, content}`; `role` = `system`, `user`, atau `assistant`. Total 60.000 karakter. |
| `temperature` | tidak | 0-2, bawaan 0,2. |
| `max_tokens` | tidak | 1-2048, bawaan `FSA_CHAT_MAX_TOKENS`. |
| `json_schema` | tidak | Memaksa jawaban berupa JSON sesuai skema. |

```json
{"content": "Sisa cuti Anda 7 hari.", "model": "qwen3.5-2b-q4_k_m",
 "usage": {"prompt_tokens": 210, "completion_tokens": 12}}
```

Berbagi antrean dengan chatbot (satu jawaban sekali jalan). Bila pemanggil memutus sambungan,
model berhenti. Pesan yang melebihi konteks model (`FSA_CHAT_CONTEXT_TOKENS`) dijawab
`502 generation_failed`.

### `POST /embeddings`

| Field | Wajib | Keterangan |
|---|---|---|
| `input` | ya | 1-64 teks, masing-masing 1-8000 karakter. Model hanya membaca sekitar 512 token pertama. |
| `type` | tidak | `passage` (bawaan, untuk isi dokumen) atau `query` (untuk pertanyaan). |

```json
{"model": "multilingual-e5-small@...", "dimensions": 384, "embeddings": [[0.01, -0.02]]}
```

## 9. Pelatih karyawan

Semua rute percakapan pelatih menerima `audio` (+`language`) sebagai pengganti `message`, serta
`speak` dan `voice`, seperti `/chat`. Sesi kuis dan latihan hangus setelah 30 menit diam.

### `POST /trainer/ask`

Sama dengan `/chat` (termasuk SSE), tetapi membaca dokumen kategori `pelatihan`. Kalimat baku saat
`found: false` berbeda, misalnya "Maaf, materi pelatihan belum membahas hal itu."

### `POST /trainer/guide`

Memandu satu prosedur **satu langkah per giliran**. Prosedurnya diambil dari daftar bernomor pada
dokumen kategori `panduan`.

```bash
curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"message":"Bagaimana cara reset kata sandi?","session_id":"karyawan-1"}' \
     $BASE/trainer/guide

curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"message":"lanjut","session_id":"karyawan-1"}' \
     $BASE/trainer/guide
```

```json
{"session_id": "karyawan-1", "answer": "Reset kata sandi.\nLangkah 1 dari 2: Buka menu Akun.",
 "found": true, "done": false, "step": 1, "total": 2, "title": "Reset kata sandi"}
```

Perintah yang dikenali: `lanjut` (juga `berikutnya`, `next`, `oke`, `sudah`), `ulangi`, dan
`sebelumnya` (juga `kembali`, `mundur`). Selain itu dianggap pertanyaan baru. Bila jawabannya
bukan prosedur bernomor, `step`, `total`, dan `title` bernilai `null`.

### Bank soal

| Rute | Badan | Keterangan |
|---|---|---|
| `GET /trainer/questions` | - | `{"questions": [...], "total": n}` |
| `POST /trainer/questions` | `question`, `answer`, `category?`, `document_id?` | Langsung disetujui. `category` bawaan `pelatihan`. |
| `POST /trainer/questions/generate` | `document_id`, `chunk?` (mulai 0) | Model membuat draf. **Draf belum dipakai** sampai disetujui. |
| `PUT /trainer/questions/{id}` | `question?`, `answer?`, `approved?` | Menyetujui: `{"approved": true}`. |
| `DELETE /trainer/questions/{id}` | - | `{"deleted": "<id>"}` |

Bentuk soal: `id`, `document_id`, `category`, `question`, `answer`, `quote`, `approved`.
Periksa draf buatan model sebelum menyetujuinya; sebagian bisa keliru.

### Kuis

1. `POST /trainer/quiz` dengan `category?` (bawaan `pelatihan`), `document_id?`, `count?`
   (1-20, bawaan 5). Hanya soal yang sudah disetujui; bila tidak ada, `422 no_questions`.

   ```json
   {"session_id": "…", "answer": "Soal 1 dari 5: …", "question": "…", "number": 1, "total": 5}
   ```

2. `POST /trainer/quiz/{session_id}/answer` dengan `message`.

   ```json
   {"session_id": "…", "answer": "Benar. Soal 2 dari 5: …", "correct": true,
    "reference_answer": "…", "question": "…", "number": 2, "total": 5, "done": false,
    "score": {"correct": 1, "total": 5}}
   ```

   Pada soal terakhir `done: true`, `question: null`, dan ada `review` berisi soal yang salah
   (`question`, `reference_answer`, `your_answer`). Sesinya lalu dihapus.

Penilaian memakai model kecil: hanya benar atau salah, dan bisa keliru.

### Latihan menjadi CS

Bot berperan sebagai pelanggan, karyawan menjawab. Memakai soal kategori `cs` yang disetujui.

1. `POST /trainer/roleplay` dengan `document_id?`, `count?` (1-20, bawaan 3). `answer` berisi
   pesan pelanggan pertama.
2. `POST /trainer/roleplay/{session_id}/reply` dengan `message`. Jawaban berisi `sesuai_sop`,
   `sopan`, `reference_answer`, `done`, dan `answer` (pesan pelanggan berikutnya).
3. `POST /trainer/roleplay/{session_id}/finish` dengan `{}`. Mengembalikan ringkasan: `replies`,
   `total`, `sesuai_sop` (jumlah), `sopan` (jumlah), dan `turns`.

### Koreksi jawaban chatbot

Bila chatbot menjawab keliru, tetapkan jawabannya:

```bash
curl -H "X-API-Key: $KEY" -H "Content-Type: application/json" \
     -d '{"question":"Apakah bisa bayar di tempat?","answer":"Bisa, untuk wilayah Jabodetabek."}' \
     $BASE/trainer/corrections
```

Pertanyaan yang kata pentingnya sama (urutan dan sapaan diabaikan) dijawab persis dengan teks itu,
tanpa model, berlaku seketika. `question` maksimal 2000 karakter, `answer` 4000.
`GET /trainer/corrections` memberi daftarnya; `DELETE /trainer/corrections/{id}` menghapus.

### Pertanyaan yang belum terjawab

`GET /trainer/unanswered` mengembalikan hingga 500 pertanyaan pelanggan terakhir yang dijawab
`found: false`: `{"questions": [{"question": "…", "times": 1, "last_asked": 1796876452}], "total": 1, "enabled": true}`. `DELETE` mengosongkannya
(`{"cleared": n}`). Operator bisa mematikan pencatatan (`FSA_UNANSWERED_ENABLED=false`).

## 10. Kemiripan wajah

### `POST /face/verify-image`

Membandingkan **5 foto rujukan** satu orang dengan **1 foto tangkapan**.

> Rute ini **hanya mengukur kemiripan**, bukan membuktikan orangnya hadir. Foto dari layar atau
> kertas bisa lolos. Bukti kehadiran harus diperiksa dengan cara lain.

`multipart/form-data`:

| Field | Wajib | Keterangan |
|---|---|---|
| `images` | ya | Foto rujukan. Kirim field ini **5 kali**, satu per foto. |
| `image` | ya | Foto yang diperiksa. |
| `match_threshold` | tidak | -1 sampai 1. **Jangan dikirim** kecuali sengaja; bawaan server 0,35. Nilai 1 membuat semua `no_match`. |
| `include_capture` | tidak | `true` mengembalikan foto yang diukur (JPEG base64). |

Format JPEG, PNG, WebP, atau BMP; maksimal 8 MB per foto.

```bash
curl -H "X-API-Key: $KEY" \
     -F images=@ref1.jpg -F images=@ref2.jpg -F images=@ref3.jpg \
     -F images=@ref4.jpg -F images=@ref5.jpg \
     -F image=@absen.jpg \
     $BASE/face/verify-image
```

Contoh bentuk jawaban (angkanya ilustrasi, sebagian field per foto diringkas):

```json
{
  "passed": true,
  "match": true,
  "decision": "match",
  "score": 0.6852,
  "score_percent": 68.52,
  "confidence": 0.9824,
  "thresholds": {"match_threshold": 0.35, "reference_match_threshold": 0.35,
                 "min_reference_matches": 3, "top_k_references": 3, "inconclusive_band": 0.02},
  "reference": {"submitted": 5, "accepted": 5, "rejected": 0, "cohesion": 0.71, "consistent": true,
                "images": [{"index": 0, "filename": "ref1.jpg", "face_detected": true,
                            "capture_similarity": 0.69, "skip_reason": null}]},
  "capture": {"face_detected": true, "faces_found": 1, "similarity": 0.70, "matched": true,
              "best_reference_index": 0, "matched_references": 5, "image_base64": null},
  "warnings": [],
  "model": "…",
  "processing_ms": 420
}
```

Cara membaca hasil:

| Field | Arti |
|---|---|
| `decision` | `match`, `no_match`, atau `inconclusive` (skor terlalu dekat ambang, atau terlalu sedikit rujukan yang cocok). |
| `passed` | `true` hanya bila `match`. **Pakai ini untuk keputusan.** |
| `score` | Kemiripan (kosinus), makin tinggi makin mirip. |
| `confidence` | Keyakinan atas **vonisnya**, bukan peluang orangnya sama. `no_match` yang yakin juga bernilai tinggi. |
| `warnings` | Tampilkan atau catat; misalnya ada foto rujukan yang dilewati atau lebih dari satu wajah. |

Untuk `inconclusive`, minta pengguna mengambil foto ulang.

Galat khas: `422 no_face_detected` (tidak ada wajah di `image`), `422 reference_faces_unusable`
(foto rujukan yang berwajah kurang; lihat `details.images`), `422 invalid_upload` (jumlah foto
rujukan salah), `503 engine_unavailable` (model wajah belum dipasang; lihat `details.reason`).

Fitur ini **tidak aktif** sampai operator memasang model dan menyetujui lisensinya.

## 11. OCR

### `POST /ocr/extract`

`multipart/form-data`:

| Field | Wajib | Keterangan |
|---|---|---|
| `file` | ya | PNG atau PDF. Jenis ditentukan dari isi berkas. |
| `languages` | tidak | Kode Tesseract dipisah koma atau `+`, misalnya `ind,eng`. Harus termasuk bahasa yang diizinkan server. |
| `detail` | tidak | `page` (teks saja), `line` (bawaan), `word` (baris berikut kata). |
| `mode` | tidak | Khusus PDF: `auto` (bawaan), `native` (hanya teks asli), `ocr` (baca sebagai gambar). |
| `page_from`, `page_to` | tidak | Rentang halaman, mulai 1, keduanya ikut dibaca. |

Batas bawaan: 20 MB, 30 halaman PDF, tenggat 90 detik.

```bash
curl -H "X-API-Key: $KEY" -F file=@dokumen.pdf -F languages=ind,eng -F detail=page \
     $BASE/ocr/extract
```

Contoh jawaban untuk gambar PNG berisi tulisan "HELLO 123" dengan `detail=word`:

```json
{
  "success": true,
  "request_id": "18efc99efed751a8-000012",
  "data": [
    {
      "page": 1, "method": "ocr", "status": "completed",
      "text": "HELLO 123", "confidence": 0.6243,
      "lines": [
        {"index": 0, "text": "HELLO 123", "confidence": 0.6243,
         "bounding_box": {"x": 0.064516, "y": 0.266667, "width": 0.854839, "height": 0.466667},
         "words": [
           {"index": 0, "text": "HELLO", "confidence": 0.5955,
            "bounding_box": {"x": 0.064516, "y": 0.266667, "width": 0.467742, "height": 0.466667}}
         ]}
      ],
      "warnings": [], "rotation_applied": 0
    }
  ],
  "meta": {"schema_version": "1.0", "file_type": "png", "total_pages": 1, "processed_pages": 1,
           "page_from": 1, "page_to": 1, "languages": ["eng"], "detail": "word", "mode": "auto",
           "processing_time_ms": 181, "engine": "tesseract", "engine_version": "5.5.5",
           "status": "completed"}
}
```

- `bounding_box` berupa pecahan 0-1 dari lebar dan tinggi halaman.
- `method`: `native` (teks asli PDF), `ocr`, atau `hybrid`.
- Hasilnya semua-atau-tidak-sama-sekali: bila satu halaman gagal, jawabannya galat.
- Halaman tanpa teks berstatus `no_text`.
- Teks terlalu besar dijawab `413` dengan `details.limit = "response_bytes"`: baca bertahap dengan
  `page_from` dan `page_to`.

### `GET /ocr/ready`

Tanpa key. `200` bila siap, `503` beserta `reason`:

```json
{"status": "not_ready", "engine": "tesseract", "engine_version": "5.5.5", "reason": "pdf_library_not_installed"}
```

Dengan `reason` `pdf_library_not_installed`, **PNG tetap bisa dibaca**; hanya PDF yang belum. Fitur ini **mati** sampai operator memasang
Tesseract (dan PDFium untuk PDF) lalu mengisi `FSA_OCR_ENABLED=true`.

## 12. Daftar kode galat

| HTTP | `error.code` | Arti dan tindakan |
|---|---|---|
| 401 | `unauthorized` | Key tidak dikirim atau tidak dikenal. |
| 404 | `not_found` | Dokumen, soal, koreksi, atau sesi tidak ada (sesi mungkin sudah hangus). |
| 413 | `payload_too_large` | Melebihi batas ukuran; lihat `details`. |
| 415 | `unsupported_media_type` | Jenis berkas atau `Content-Type` salah. |
| 422 | `invalid_request` | Field salah, kurang, atau tidak dikenal. |
| 422 | `invalid_upload` | Berkas kosong atau jumlahnya salah. |
| 422 | `language_not_supported` | Bahasa tidak diizinkan server; lihat `details.allowed`. |
| 422 | `no_speech` | Tidak ada ucapan di rekaman (chatbot dan pelatih). |
| 422 | `voice_not_available` | Nama suara tidak dikenal. |
| 422 | `no_questions` | Belum ada soal disetujui. |
| 422 | `no_face_detected`, `reference_faces_unusable` | Foto tidak bisa dipakai. |
| 422 | `document_decode_failed`, `pdf_password_protected` | Dokumen rusak atau terkunci. |
| 429 | `rate_limited` | Tunggu `Retry-After`. |
| 499 | `client_disconnected` | Klien memutus sambungan. |
| 500 | `internal_error`, `ocr_engine_failed` | Kesalahan server; catat `X-Request-ID`. |
| 502 | `generation_failed`, `speech_provider_failed` | Model gagal; boleh diulang sekali. |
| 503 | `busy` | Antrean penuh; tunggu `Retry-After`. |
| 503 | `api_keys_not_configured` | Operator belum mengisi `FSA_API_KEYS`. |
| 503 | `stt_disabled`, `tts_disabled`, `chat_disabled`, `ocr_disabled` | Fitur dimatikan operator. |
| 503 | `speech_engine_unavailable`, `chat_unavailable`, `engine_unavailable`, `ocr_engine_unavailable`, `ocr_language_data_missing` | Mesin atau model belum siap; lihat `details.reason`. |
| 504 | `speech_timeout`, `processing_timeout` | Pekerjaan melewati tenggat. |

`chat_unavailable` dengan `details.reason` `model_not_provisioned` berarti model bahasa belum
dipasang di server (model ini dipasang terpisah dari installer).

## 13. Contoh klien

### Python (`pip install requests`)

```python
import os
import time

import requests

BASE = os.environ["ESAS_BASE"]          # http://<IP-SERVER>:8002/api/v1
HEADERS = {"X-API-Key": os.environ["ESAS_KEY"]}


class EsasError(Exception):
    def __init__(self, status, code, message):
        super().__init__(f"{status} {code}: {message}")
        self.status, self.code = status, code


def call(method, path, *, attempts=3, timeout=300, **kwargs):
    for attempt in range(1, attempts + 1):
        response = requests.request(method, BASE + path, headers=HEADERS, timeout=timeout, **kwargs)
        if response.ok:
            return response
        try:
            body = response.json()
        except ValueError:
            body = {}
        error = body.get("error", {})
        code = error.get("code", "")
        if attempt < attempts and (response.status_code == 429 or code == "busy"):
            time.sleep(int(response.headers.get("Retry-After", 5)))
            continue
        raise EsasError(response.status_code, code, error.get("message") or body.get("detail"))


def chat(message, session_id):
    return call("POST", "/chat", json={"message": message, "session_id": session_id}).json()


def transcribe(path, language="id"):
    # Berkas dibaca ke memori supaya bisa dikirim ulang bila antrean penuh.
    with open(path, "rb") as f:
        audio = f.read()
    files = {"audio": ("rekaman.wav", audio, "audio/wav")}
    return call("POST", "/speech/transcribe", files=files, data={"language": language},
                timeout=3600).json()


def synthesize(text, out="jawaban.mp3"):
    audio = call("POST", "/speech/synthesize", json={"text": text}).content
    with open(out, "wb") as f:
        f.write(audio)


answer = chat("Berapa lama pengembalian dana diproses?", "pelanggan-123")
print(answer["answer"] if answer["found"] else "Teruskan ke CS manusia")
```

### Node.js 18+ (tanpa pustaka tambahan)

```js
import { readFile } from "node:fs/promises";

const BASE = process.env.ESAS_BASE; // http://<IP-SERVER>:8002/api/v1
const HEADERS = { "X-API-Key": process.env.ESAS_KEY };

async function check(response) {
  if (response.ok) return response;
  const body = await response.json().catch(() => ({}));
  const code = body.error?.code ?? "";
  throw new Error(`${response.status} ${code}: ${body.error?.message ?? JSON.stringify(body.detail)}`);
}

export async function chat(message, sessionId) {
  const response = await check(await fetch(`${BASE}/chat`, {
    method: "POST",
    headers: { ...HEADERS, "Content-Type": "application/json" },
    body: JSON.stringify({ message, session_id: sessionId }),
    signal: AbortSignal.timeout(300_000),
  }));
  return response.json();
}

export async function transcribe(path, language = "id") {
  const form = new FormData();
  form.set("audio", new Blob([await readFile(path)], { type: "audio/wav" }), "rekaman.wav");
  form.set("language", language);
  const response = await check(await fetch(`${BASE}/speech/transcribe`, {
    method: "POST", headers: HEADERS, body: form,
  }));
  return response.json();
}

// Jawaban mengalir: onText menerima teks yang harus ditampilkan saat ini.
export async function chatStream(message, sessionId, onText) {
  const response = await check(await fetch(`${BASE}/chat`, {
    method: "POST",
    headers: { ...HEADERS, "Content-Type": "application/json" },
    body: JSON.stringify({ message, session_id: sessionId, stream: true }),
  }));
  let buffer = "";
  let shown = "";
  for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
    buffer += chunk;
    let end;
    while ((end = buffer.indexOf("\n\n")) >= 0) {
      const block = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);
      const event = block.match(/^event: ?(.*)$/m)?.[1];
      const data = block.match(/^data: ?(.*)$/m)?.[1];
      if (!data) continue; // baris keep-alive
      const value = JSON.parse(data);
      if (event === "token") onText((shown += value.text));
      if (event === "done") {
        onText(value.answer);
        return value;
      }
      if (event === "error") throw new Error(`${value.code}: ${value.message}`);
    }
  }
  throw new Error("Aliran terputus sebelum selesai");
}
```

### PHP (ekstensi cURL)

```php
<?php
const BASE = 'http://<IP-SERVER>:8002/api/v1';

function esas(string $path, $body, bool $json = true): array
{
    $headers = ['X-API-Key: ' . getenv('ESAS_KEY')];
    if ($json) {
        $headers[] = 'Content-Type: application/json';
        $body = json_encode($body);
    }
    $ch = curl_init(BASE . $path);
    curl_setopt_array($ch, [
        CURLOPT_POST => true,
        CURLOPT_POSTFIELDS => $body,
        CURLOPT_HTTPHEADER => $headers,
        CURLOPT_RETURNTRANSFER => true,
        CURLOPT_TIMEOUT => 300,
    ]);
    $raw = curl_exec($ch);
    if ($raw === false) {
        throw new RuntimeException(curl_error($ch));
    }
    $status = curl_getinfo($ch, CURLINFO_HTTP_CODE);
    $result = json_decode($raw, true) ?? [];
    if ($status >= 300) {
        throw new RuntimeException($status . ' ' . ($result['error']['code'] ?? $raw));
    }
    return $result;
}

$jawaban = esas('/chat', ['message' => 'Jam berapa buka?', 'session_id' => 'pelanggan-123']);
$teks = esas('/speech/transcribe', [
    'audio' => new CURLFile('rekaman.wav', 'audio/wav'),
    'language' => 'id',
], false);
```

## 14. Pengaturan server yang memengaruhi klien

Diatur operator di `esas.env` (di folder program), berlaku setelah layanan dimulai ulang.

| Variabel | Bawaan | Pengaruh |
|---|---|---|
| `FSA_API_KEYS` | key acak `panel:…` (installer) | `label:key`, dipisah koma. |
| `FSA_LISTEN_ADDR` | `0.0.0.0:8002` | `127.0.0.1:8002` = hanya komputer server. |
| `FSA_API_PREFIX` | `/api/v1` | Awalan semua rute API. |
| `FSA_RATE_LIMIT_PER_MINUTE` | `60` | Batas per key dan tenant. |
| `FSA_DOCS_ENABLED` | `true` | Swagger dan `openapi.json`. |
| `FSA_STT_DEFAULT_LANGUAGE`, `FSA_STT_ALLOWED_LANGUAGES` | `id`, `id,en` (installer) | Bahasa transkripsi. |
| `FSA_STT_MAX_AUDIO_BYTES`, `FSA_STT_MAX_AUDIO_SECONDS` | 100 MB, 1800 | Batas rekaman. |
| `FSA_TTS_MAX_TEXT_CHARS` | `3000` | Panjang teks TTS. |
| `FSA_CHAT_FALLBACK` | kalimat "hubungi admin atau CS" | Jawaban saat `found: false`. |
| `FSA_CHAT_MODEL` | model 4b | `2b` untuk server ber-RAM kecil. |
| `FSA_CHAT_GPU` | `false` | `true`: model bahasa memakai GPU (Metal di Mac Apple Silicon), jauh lebih cepat. |
| `FSA_CHAT_THREADS` | jumlah inti, maks 8 | Di Apple Silicon isi sebanyak inti performa (misalnya 4); lebih banyak justru lebih lambat. |
| `FSA_UNANSWERED_ENABLED` | `true` | Pencatatan pertanyaan tak terjawab. |
| `FSA_OCR_ENABLED` | `false` | Menyalakan OCR. |

Daftar lengkap ada di `esas.env.example`; cara memasang model dan fitur ada di
`packaging/BACA-DULU.md`.

Komputer lain tidak bisa tersambung? Periksa `FSA_LISTEN_ADDR`, firewall server (installer Windows
membuka jaringan Private dan Domain saja), dan apakah layanan sedang berjalan.

## 15. Daftar periksa integrasi

- [ ] Key disimpan di backend, bukan di browser atau aplikasi mobile.
- [ ] Aplikasi punya key berlabel sendiri.
- [ ] `session_id` unik per pengguna akhir.
- [ ] `found: false` diteruskan ke CS manusia.
- [ ] `429` dan `503 busy` diulang sesuai `Retry-After`; galat lain tidak diulang membabi buta.
- [ ] `timeout` klien cukup panjang untuk pertanyaan chatbot pertama.
- [ ] Rekaman dikirim sebagai WAV.
- [ ] Keputusan wajah memakai `passed`/`decision`, bukan `confidence`, dan ada pemeriksaan
      kehadiran terpisah.
- [ ] Pengguna diberi tahu bahwa suara TTS buatan mesin.
- [ ] `X-Request-ID` dicatat untuk melacak masalah.
