**Pra-rilis untuk uji coba.** Belum melalui uji penerimaan di host target.

Transkripsi suara, text-to-speech, chatbot customer service, pelatih karyawan, kemiripan wajah,
dan OCR lokal (CPU) dengan jendela kontrol, grafik pemakaian CPU/RAM, dan dokumentasi Swagger.
Start, Stop, dan Restart dilindungi password (minta ke admin).

## Yang baru di 0.3.2

- **Installer Windows mengunduh semua model yang dibutuhkan** (model bahasa 4b dan model wajah),
  memeriksa SHA-256-nya, dan menolak lanjut memasang bila gagal. `/SKIPMODELS=1` untuk mesin tanpa
  internet. Pernyataan lisensi model wajah tetap keputusan operator, tetapi tidak perlu lagi
  mengedit `esas.env`: kotak centang di wizard installer, tab **Wajah** di jendela kontrol
  (unduh model, centang, password), atau `esas-supports face status|download|accept`.
- **Windows pulih sendiri:** layanan dinyalakan lagi oleh Windows bila mati, menunggu port atau
  alamat yang belum siap saat boot, dan mencegah komputer tidur selama hidup. Firewall dibuka
  untuk jaringan privat pada semua profil (sebelumnya hanya Private dan Domain, sehingga
  jaringan yang berubah menjadi Public memutus akses). Log mencatat alamat server dan
  memperingatkan bila IP berubah; `doctor` memperingatkan `FSA_LISTEN_ADDR` loopback.
  Lihat "Pemulihan otomatis" di `BACA-DULU.md`.

## Yang baru di 0.3.1

- **API LLM:** `POST /llm/complete` dan `POST /embeddings` untuk dipakai aplikasi ESAS (tenancy-app).
- Asisten dan sesi chat diperluas (`src/rag`), dengan tes tambahan.
- Skrip `scripts/jalankan.sh` untuk menjalankan ESAS Supports dari terminal.
- `API_REFERENCE.md` dilengkapi.

## Yang baru di 0.3.0

- **Kemiripan wajah:** `POST /api/v1/face/verify-image` (mati sampai modelnya dipasang).
- **OCR:** `POST /api/v1/ocr/extract` untuk PNG dan PDF (mati sampai diaktifkan).
- Model bahasa chatbot menjadi Qwen3.5-4B, dipasang terpisah, dan bisa diganti lewat `FSA_CHAT_MODEL`.
- Dokumentasi Swagger berbahasa Indonesia.
- **Layanan bisa diakses komputer lain** (`0.0.0.0:8002`); installer Windows membuka firewall untuk
  jaringan Private dan Domain. Lalu lintasnya HTTP tanpa enkripsi, jadi pakai di jaringan
  tepercaya. Pemasangan lama tetap memakai `esas.env`-nya; lihat "Akses dari komputer lain" di
  `BACA-DULU.md`.
- Kolom opsional di formulir Swagger tidak lagi terisi otomatis. Sebelumnya `match_threshold`
  terisi `1` sehingga semua wajah dinyatakan `no_match`, dan OCR hanya membaca halaman pertama.

## Pasang

Unduh **satu** berkas sesuai sistem (kurang dari 1 GB; model transkripsi, suara, dan embedding
sudah ada di dalamnya). **Model bahasa chatbot (2,74 GB) tidak ikut** karena melebihi batas
2 GiB GitHub Release; pasang sekali dengan `pasang-model-bahasa` (lihat di bawah).

| Sistem | Berkas | Cara pasang |
|---|---|---|
| Windows 10/11 x64 | `esas-supports-<versi>-windows-x64-setup.exe` | Klik dua kali, ikuti petunjuk |
| macOS 15, Apple Silicon | `esas-supports-<versi>-macos-arm64.dmg` | Buka, seret **ESAS Supports** ke Applications |
| macOS 15, Intel | `esas-supports-<versi>-macos-intel.dmg` | Sama seperti di atas |
| Ubuntu 22.04 / 24.04 x64 | `esas-supports_<versi>_amd64.deb` | `sudo apt install ./esas-supports_<versi>_amd64.deb` |

Lalu pasang model bahasa bila Anda memakai chatbot atau pelatih. Skrip `pasang-model-bahasa`
ada di folder program (Windows: `C:\Program Files\ESAS Supports`, jalankan PowerShell sebagai
Administrator; macOS: `/Applications/ESAS Supports.app/Contents/Resources/service`; Linux:
`/opt/esas-supports`), langkah lengkapnya di `BACA-DULU.md`. Mac/Linux: `sudo sh pasang-model-bahasa.sh`.
Untuk mesin ber-RAM kecil pasang varian 2b (`ESAS_LLM=2b`, Windows `-Model 2b`) dan isi `FSA_CHAT_MODEL=2b`.
Tanpa itu chatbot menjawab `503 model_not_provisioned`; fitur lain tidak terpengaruh.

Lalu buka **ESAS Supports**, tekan **Start**, masukkan password, dan klik **Buka Swagger**.
Di Swagger, tekan **Authorize** dan tempel API key (tab **Akses**, tombol **Salin**).
Pemasangan tidak menyalakan layanan sendiri.

## Cek berkas sebelum memasang

Berkasnya besar, jadi bisa rusak saat diunduh atau disalin. Hitung checksum-nya:

- Windows (PowerShell, berkas di folder Downloads):

  ```powershell
  Get-FileHash "$env:USERPROFILE\Downloads\esas-supports-*-setup*.exe" | Format-List Path, Hash
  ```

- macOS: `shasum -a 256 <berkas>`
- Ubuntu: `sha256sum <berkas>`

Buka `SHA256SUMS` dari halaman rilis yang sama (bisa dengan Notepad) dan cari baris dengan
nama berkas Anda. Kedua nilainya harus sama persis; huruf besar atau kecil tidak berpengaruh.
Bila berbeda, hapus berkas itu dan unduh ulang.

## Bila pemasangan di Windows gagal: "The source file is corrupted"

Pesan ini berarti isi installer yang sedang dibaca tidak sama dengan aslinya.

1. Pilih **Cancel installation**. Jangan pilih **Skip this file**: pemasangan akan kehilangan
   berkas itu, dan bila berkasnya model, fitur yang memakainya tidak jalan.
2. Cek checksum seperti di atas.
3. **Berbeda:** hapus installer, lalu unduh ulang langsung lewat browser di komputer itu,
   tanpa download manager. Cek lagi sebelum memasang.
4. **Sama tetapi tetap gagal:** kemungkinan masalahnya di komputer itu. Salin installer ke
   drive lokal (bukan flashdisk), restart, dan coba lagi. Bila masih gagal, minta tim IT
   memeriksa disk (`chkdsk C: /scan` dari Command Prompt administrator), RAM (**Windows
   Memory Diagnostic**), dan riwayat antivirus.

## Suara dan pelatih

- `POST /api/v1/speech/synthesize` mengubah teks menjadi MP3. Semua percakapan bisa ditanya
  dengan rekaman WAV dan menjawab dengan suara. **Suaranya buatan mesin**; beri tahu pendengar.
- Pelatih (`/api/v1/trainer`): tanya materi, panduan aplikasi langkah demi langkah, kuis,
  latihan menjadi CS, koreksi jawaban chatbot, dan daftar pertanyaan yang belum terjawab.
  Draf soal buatan model harus disetujui dulu.

## Chatbot

Buka tab **Pengetahuan**, unggah dokumen `.md` atau `.txt` (boleh banyak sekaligus), lalu
tanya lewat `POST /api/v1/chat`. Chatbot menjawab hanya dari dokumen itu; pertanyaan di luar
dokumen diarahkan ke admin/CS. Pertanyaan pertama lebih lambat karena model baru dimuat.

Aplikasi belum ditandatangani:

- Windows: bila SmartScreen muncul, pilih **More info** lalu **Run anyway**.
- macOS: setelah ditolak pertama kali, buka **System Settings > Privacy & Security** lalu
  **Open Anyway**.

## Kemiripan wajah dan OCR

Keduanya **belum aktif** setelah pemasangan, dan program atau model pendampingnya tidak ikut
installer. Langkah lengkapnya di `BACA-DULU.md`, bagian "Kemiripan wajah" dan "OCR".

- Wajah: berkas model YuNet dan SFace, serta pernyataan persetujuan lisensi di `esas.env`
  (syarat data latih model belum terverifikasi untuk pemakaian komersial).
- OCR: Tesseract 5 beserta data bahasanya, pustaka PDFium untuk PDF, dan `FSA_OCR_ENABLED=true`.

## Berkas lain

Arsip `esas-supports-rust-<versi>-<target>` dan `esas-supports-rust-models-<versi>.tar.gz`
untuk pemasangan manual tanpa jendela. Checksum semua berkas ada di `SHA256SUMS`.

## Batasan

- Transkripsi hanya menerima WAV.
- Mutu suara dan pelafalan belum dinilai.
- Penilaian kuis dan latihan CS memakai model kecil: hanya benar/salah dan bisa keliru.
- Kemiripan wajah tidak membuktikan orangnya hadir: foto dari layar atau kertas bisa lolos.
  Ketepatannya belum diukur.
- OCR belum diuji dengan Tesseract dan PDFium nyata di Windows.
- Pertanyaan pelanggan yang tidak terjawab disimpan di disk (bisa dimatikan).
- RAM bebas yang disarankan 4 GB (perkiraan, belum diukur).
- Mutu jawaban chatbot belum dinilai. Model bahasanya kecil (Qwen3.5-4B) dan bisa keliru.
- Siapa pun yang memegang API key bisa menambah dan menghapus dokumen, koreksi, dan soal.
- Diuji pada runner GitHub Actions (Windows Server 2025, bukan Windows 11), belum pada host bersih.
- Akurasi, latensi, dan pemakaian memori transkripsi belum dibandingkan dengan layanan yang
  sedang dipakai.
