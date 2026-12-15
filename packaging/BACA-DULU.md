# ESAS Supports (Rust) - pemasangan

Layanan transkripsi suara, text-to-speech, chatbot customer service, dan pelatih karyawan,
semuanya lokal (CPU). Tidak memerlukan
Python, Cargo, CMake, atau compiler. Saat berjalan layanan tidak membuka koneksi ke internet;
satu-satunya unduhan adalah model bahasa chatbot yang Anda pasang sekali (lihat di bawah).

## Syarat host

| Paket | Sistem | CPU |
|---|---|---|
| `x86_64-pc-windows-msvc` | Windows 11 x64 | AVX2, FMA, F16C, BMI2 |
| `x86_64-unknown-linux-gnu` | Ubuntu 22.04 / 24.04 x64 | AVX2, FMA, F16C, BMI2 |
| `aarch64-apple-darwin` | macOS 15, Apple Silicon | arm64 |
| `x86_64-apple-darwin` | macOS 15, Intel | AVX2, FMA, F16C, BMI2 |

RAM bebas yang disarankan: 6 GB dengan chatbot, 2 GB tanpa chatbot. Pada Apple Silicon,
`llama-server` (Qwen3.5-4B) terukur sekitar 3,3 GB setelah beberapa pertanyaan; sisanya
perkiraan untuk transkripsi dan embedding. Disk: sekitar 1 GB untuk program dan model, ditambah
2,74 GB untuk model bahasa chatbot.
Pertanyaan chatbot pertama setelah mulai menunggu sekitar setengah menit (model dimuat);
berikutnya beberapa detik.

Windows juga membutuhkan **Microsoft Visual C++ Redistributable 2015-2022 (x64)**; jalankan
`periksa-prasyarat.ps1`. Linux (pemasangan manual) membutuhkan `libgomp1` dan `libssl3`;
paket `.deb` memasangnya sendiri.

## Langkah

1. Pilih arsip sesuai OS dan arsitektur, lalu verifikasi:
   - Linux: `sha256sum -c SHA256SUMS --ignore-missing`
   - macOS: `shasum -a 256 -c SHA256SUMS --ignore-missing`
   - Windows: `Get-FileHash <arsip> -Algorithm SHA256` lalu cocokkan dengan `SHA256SUMS`
2. Ekstrak arsip layanan. Ekstrak arsip model **di dalam folder hasil ekstrak**, sehingga
   ada `models/manifest.json` di samping program. Arsip model **tidak berisi model bahasa
   chatbot** (2,74 GB; di atas batas 2 GiB GitHub Release): pasang dengan langkah "Model bahasa
   chatbot" di bawah bila Anda memakai chatbot atau pelatih.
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

## Akses dari komputer lain

Layanan mendengarkan di semua antarmuka (`FSA_LISTEN_ADDR=0.0.0.0:8002`). Dari komputer lain,
buka `http://<IP-komputer-server>:8002/docs/`; API key tetap wajib. IP server dilihat dengan
`ipconfig` (Windows), `ipconfig getifaddr en0` (macOS), atau `hostname -I` (Linux).

- **Lalu lintasnya HTTP tanpa enkripsi**, termasuk API key. Pakai hanya di jaringan tepercaya;
  jangan meneruskan port ini ke internet tanpa TLS/reverse proxy.
- Windows: installer membuka port untuk komputer di jaringan privat (10.x, 172.16-31.x,
  192.168.x) pada **semua profil jaringan**, jadi tetap terbuka walau Windows menandai jaringan
  sebagai Public sesudah restart. Aturannya bernama "ESAS Supports" dan dipulihkan setiap kali
  Start ditekan di jendela kontrol. Alamat di luar rentang itu ditolak; ubah aturannya sendiri
  (`wf.msc`) bila server aplikasi ada di luar rentang tersebut.
- Linux dengan `ufw` aktif: `sudo ufw allow from <subnet> to any port 8002 proto tcp`.
- macOS dengan firewall aktif: izinkan `esas-supports` saat diminta.
- Pemasangan yang diperbarui memakai `esas.env` lama. Bila isinya masih `127.0.0.1:8002`,
  ganti menjadi `0.0.0.0:8002` lalu Restart.
- Hanya komputer ini: isi `FSA_LISTEN_ADDR=127.0.0.1:8002`.

## Pemulihan otomatis (Windows)

Layanan dipasang agar naik sendiri tanpa ditunggui:

- **Restart Windows (Windows Update, mati listrik):** layanan menyala lagi saat boot, asalkan
  pernah ditekan **Start** (Stop mengembalikannya ke manual).
- **Mati sendiri:** Windows menyalakannya lagi setelah 5 detik, 5 detik, lalu tiap 30 detik.
  Penghitung kegagalan di-reset sehari sekali.
- **Port atau alamat belum siap saat boot:** layanan menunggu sampai 60 detik sebelum menyerah
  (lalu Windows menyalakannya lagi), bukan langsung berhenti.
- **Komputer tidur:** selama layanan hidup, Windows tidak masuk sleep atau hibernate karena
  komputer diam. Menutup layar laptop atau Sleep manual tetap menidurkan.
- **IP berubah (DHCP):** setiap menyala, log mencatat alamat yang dipakai komputer lain
  (`komputer lain menghubungi layanan di http://...`). Bila berbeda dari penyalaan sebelumnya,
  log memberi peringatan `alamat server berubah`. Perbaikan tetap manual: beri komputer ini IP
  tetap (DHCP reservation di router atau IP statis), karena aplikasi yang memanggil perlu alamat
  yang tidak berubah.
- `FSA_LISTEN_ADDR=127.0.0.1:...` membuat layanan tidak bisa dicapai komputer lain. Log dan
  `esas-supports doctor` memperingatkannya.

Restart paksa oleh Windows Update tidak bisa dicegah aplikasi; atur Active Hours atau kebijakan
"No auto-restart with logged on users" bila restart saat jam kerja mengganggu.

## Model bahasa chatbot (dipasang terpisah)

**Installer Windows mengunduhnya sendiri**: sebelum memasang, wizard mengunduh model bahasa
(Qwen3.5-4B, 2,74 GB) dan model wajah, memeriksa SHA-256-nya, dan tidak lanjut memasang bila
ada yang gagal (internet putus: periksa koneksi, lalu tekan Install lagi). Pemasangan tanpa
layar (`/VERYSILENT`) ikut mengunduh dan dibatalkan (kode keluar 8) bila gagal. Untuk mesin tanpa
internet, tambahkan `/SKIPMODELS=1`, lalu pasang modelnya dengan skrip di bawah. Ruang kosong yang
dibutuhkan sekitar 6 GB (unduhan singgah di folder sementara sebelum disalin). Pembaruan tidak
mengunduh ulang berkas yang sudah sah.

Arsip rilis dan installer macOS/Linux tidak membawa model bahasa (Qwen3.5-4B, 2,74 GB). Transkripsi, suara,
dan fitur lain jalan tanpanya; chatbot dan pelatih menjawab `503 chat_unavailable` dengan
`details.reason` `model_not_provisioned` sampai model dipasang. Pasang sekali, butuh internet
hanya saat itu:

- macOS / Linux (folder program: `/Applications/ESAS Supports.app/Contents/Resources/service`
  di macOS, `/opt/esas-supports` di Linux; atau folder arsip yang Anda ekstrak):

  ```bash
  sudo sh pasang-model-bahasa.sh
  ```

- Windows (PowerShell **sebagai Administrator**, di `C:\Program Files\ESAS Supports`):

  ```powershell
  powershell -ExecutionPolicy Bypass -File .\pasang-model-bahasa.ps1
  ```

Skrip mengunduh dari Hugging Face (revisi terkunci), memeriksa ukuran dan SHA-256, lalu
menaruh berkas di `models/`. Unduhan di macOS/Linux bisa dilanjutkan bila terputus. Layanan
memeriksa SHA-256 yang sama setiap kali memuat model, jadi berkas yang rusak atau salah
ditolak. Untuk host tanpa internet, unduh berkasnya di komputer lain (alamatnya tertulis di
dalam skrip dan di `models/manifest.json`), salin ke `models/`, atau arahkan skrip ke cermin
internal dengan `ESAS_LLM_URL`. Setelah itu mulai ulang layanan; pertanyaan chatbot pertama
memuat model (sekitar setengah menit).

### Memilih model bahasa

Manifest memuat dua model bahasa: **4b** (Qwen3.5-4B, 2,74 GB, bawaan, jawaban lebih baik) dan
**2b** (Qwen3.5-2B, 1,28 GB, untuk mesin dengan RAM kecil). Pilih lewat `FSA_CHAT_MODEL` di
`esas.env`, dengan nama lengkap (`qwen3.5-2b-instruct`) atau ukurannya (`2b`); kosong berarti
model pertama (4b). Berkas model yang dipilih harus sudah terpasang:

```bash
ESAS_LLM=2b sudo -E sh pasang-model-bahasa.sh      # macOS / Linux
powershell -ExecutionPolicy Bypass -File .\pasang-model-bahasa.ps1 -Model 2b   # Windows
```

Lalu isi `FSA_CHAT_MODEL=2b` dan mulai ulang layanan. Pilihan yang tidak dikenal atau berkasnya
belum ada menjawab `503 chat_unavailable` dengan `details.reason` `model_incompatible` atau
`model_not_provisioned`; nama yang tersedia tertulis di log layanan dan keluaran `esas-supports doctor`. Mengganti model tidak
mengubah basis pengetahuan; model hanya menyusun kalimat dari sumber yang sudah ditemukan.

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

## Kemiripan wajah

`POST /api/v1/face/verify-image` membandingkan **5 foto rujukan** (`images`, satu orang) dengan
**satu foto tangkapan** (`image`) dan menjawab seberapa mirip orangnya: `score` (kosinus, makin
tinggi makin mirip), `decision` (`match`, `no_match`, atau `inconclusive`), `passed`, ambang yang
dipakai, dan laporan tiap foto rujukan. Isian opsional: `match_threshold` (-1 sampai 1) dan
`include_capture` (mengembalikan foto yang diukur sebagai JPEG base64). Foto JPEG, PNG, WebP, atau
BMP sampai 8 MiB. Bentuk permintaan dan jawabannya sama dengan `supports-go`; tidak ada yang
disimpan.

Rute ini **hanya mengukur kemiripan**. Ia tidak menyatakan bahwa orangnya hadir: foto dari layar
atau kertas bisa lolos. Pemanggil yang butuh bukti kehadiran harus memeriksanya dengan cara lain.

Model wajah (YuNet dan SFace, sekitar 39 MB) tidak dibundel di dalam installer, karena syarat
penggunaan data latihnya belum terverifikasi untuk pemakaian komersial. Karena itu layanan baru
mau memakainya setelah dua hal beres: **modelnya terpasang** dan **operator menyatakan sudah
menimbang risiko lisensinya**. Pernyataan itu keputusan operator; aplikasi tidak pernah
mengisinya sendiri.

**Cara termudah (semua sistem operasi):** buka jendela kontrol. Selama belum siap, ada tanda
`•` pada tab **Wajah** dan sebuah pita yang mengantar ke sana. Tab itu berisi tiga langkah:

1. **Model wajah**: tombol *Unduh model* (SHA-256 diperiksa; tanpa password).
2. **Pernyataan lisensi**: baca penjelasannya, centang, lalu *Aktifkan verifikasi wajah*
   (meminta password; layanan yang sedang berjalan dimulai ulang agar membacanya).
3. **Siap dipakai**: tab menampilkan alamat yang dipanggil aplikasi lain.

**Installer Windows** sudah mengerjakan langkah 1 (unduhan model) dan menanyakan langkah 2 di
wizard (kotak centang "Verifikasi wajah"). Pemasangan tanpa layar: `/FACEACK=1` mencatat
pernyataan itu. Wizard tidak menanyakannya lagi pada pembaruan bila sudah tercatat.

**Lewat terminal** (pemasangan tanpa jendela, atau skrip):

```
esas-supports face status      # apa yang masih kurang (--json untuk mesin)
esas-supports face download    # unduh model, SHA-256 diperiksa, yang sudah sah dilewati
esas-supports face accept      # catat pernyataan lisensi di esas.env
```

Perintah-perintah itu memakai `esas.env` di folder program (atau `--config <berkas>`). Setelah
`face accept`, mulai ulang layanan. Cara manual juga tetap bisa: unduh dengan
`python3 scripts/fetch_assets.py face-models --out <folder>/models/face`
(bawaannya layanan mencari di `models/face` di folder paket; ubah dengan `FSA_FACE_MODEL_DIR`),
lalu isi `FSA_FACE_MODEL_LICENSE_ACK=yunet-2023mar+sface-2021dec:training-data-terms-unverified-i-accept-the-risk`
di `esas.env`. Menghapus baris itu mencabut pernyataan. `esas-supports doctor` melaporkan baris
"kemiripan wajah"; baris itu tidak memengaruhi status SIAP.

Selama model atau pernyataan di atas belum ada, rute ini menjawab `503 engine_unavailable` dan
`details.reason` menyebut yang kurang (`license_ack_missing`, `model_dir_missing`,
`detector_file_missing`, ...). Transkripsi, suara, dan chatbot tetap berjalan. Model dimuat pada
permintaan wajah pertama (beberapa detik), lalu tetap di memori. `FSA_FACE_ENABLED=false`
mematikan rute ini. Ambang dan batas lain ada di bagian wajah pada `esas.env.example`.

## OCR (baca teks dokumen)

`POST /api/v1/ocr/extract` membaca **PNG** atau **PDF** (isinya yang menentukan, bukan nama atau
Content-Type) dan menjawab teksnya per halaman: `text`, `lines` dengan kotak posisi dan
keyakinan mesin, `method` (`native` untuk teks asli PDF, `ocr`, atau `hybrid`), dan `meta`
(jumlah halaman, bahasa, mesin). Isian: `file` (wajib), `languages` (`ind,eng`), `detail`
(`page`, `line`, `word`), `mode` (`auto`, `native`, `ocr`; PDF saja), `page_from` dan `page_to`.
`GET /api/v1/ocr/ready` (tanpa key) menjawab siap atau alasannya. Bentuknya sama dengan
`supports-go`; dokumen dibaca lalu dilupakan, dan hasilnya semua-atau-tidak-sama-sekali (halaman
yang gagal atau tenggat yang habis adalah galat, bukan daftar yang lebih pendek).

OCR **mati bawaannya** dan program pendampingnya **tidak ikut installer**:

1. **Tesseract 5** (`brew install tesseract`, `sudo apt install tesseract-ocr`, atau paket
   Windows UB Mannheim). Data bahasanya harus ada untuk bahasa bawaan: `ind` dan `eng`
   (`brew install tesseract-lang`, `sudo apt install tesseract-ocr-ind`). `tesseract --list-langs`
   menampilkan yang terpasang; `osd` dipakai untuk meluruskan halaman yang terputar.
   Jalur khusus: `FSA_OCR_TESSERACT_BINARY` dan `FSA_OCR_TESSDATA_DIR`.
2. **PDFium** hanya untuk PDF (PNG tidak membutuhkannya): taruh `libpdfium` di `lib/` folder
   paket atau tunjuk dengan `FSA_OCR_PDFIUM_LIBRARY`. Versi yang diuji sumbernya `chromium/8149`;
   tanpa pustaka itu PDF dijawab `503` dengan alasan `pdf_library_not_installed`.
3. Isi `FSA_OCR_ENABLED=true` di `esas.env` dan mulai ulang layanan. `esas-supports doctor`
   melaporkan baris "OCR"; baris itu tidak memengaruhi status SIAP.

Bahasa yang diminta tetapi datanya belum terpasang dijawab `503 ocr_language_data_missing`;
bahasa di luar `FSA_OCR_ALLOWED_LANGUAGES` dijawab `422 language_not_supported`. Unggahan
sampai 20 MiB dan 30 halaman bawaannya; batas, antrean, dan tenggat ada di bagian OCR pada
`esas.env.example`. OCR berjalan sebagai proses Tesseract sendiri yang dibunuh bila klien pergi
atau tenggat habis, dan tidak menyentuh transkripsi, suara, atau chatbot. `ocr/extract-fields`
(pembacaan terhadap skema) belum ada.

## Diagnosa

`doctor` keluar dengan kode 0 bila semua sehat, selain itu 1. `doctor --json` untuk mesin.
Kode `reason` yang sama muncul di `/api/v1/speech/ready`:

| reason | Arti | Tindakan |
|---|---|---|
| `loading` | Model sedang dimuat | Tunggu |
| `model_not_provisioned` | Model tidak ada | Ekstrak arsip model ke folder program; untuk chatbot, jalankan `pasang-model-bahasa` |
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
