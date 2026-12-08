# Pilot, cutover, dan rollback

## Prasyarat

- Matriks CI keempat target hijau untuk tag kandidat yang sama; arsip yang diuji adalah
  artefak `release-candidate` itu (cocokkan `SHA256SUMS`).
- Host bersih per target menjalankan `doctor`, readiness, dan satu transkripsi dengan
  internet dimatikan.
- Perbedaan kontrak di [kontrak.md](kontrak.md) disetujui.
- Hasil `scripts/evaluate.py` untuk layanan lama dan Rust pada korpus yang dibekukan.

## Routing

`SpeechApiClient` memakai satu `SPEECH_API_URL` untuk STT dan TTS. Dua pilihan:

1. **Reverse proxy (disarankan).** Hanya rute transkripsi yang diarahkan ke Rust:

   ```nginx
   location = /api/v1/speech/transcribe {
       client_max_body_size 101m;
       proxy_request_buffering off;
       proxy_read_timeout 3600s;
       proxy_pass http://127.0.0.1:8012;   # esas-supports (FSA_LISTEN_ADDR)
   }
   location / {
       proxy_pass http://127.0.0.1:8002;   # layanan lama: TTS dan lainnya
   }
   ```

2. **Alamat STT terpisah** di aplikasi pemanggil (butuh perubahan kode `tenancy-app`).

API key Rust harus sama dengan yang dikirim pemanggil. `SPEECH_API_TIMEOUT` pemanggil
(default 130 detik) lebih pendek daripada audio 30 menit; sesuaikan atau batasi
`FSA_STT_MAX_AUDIO_SECONDS`.

## Cutover

1. Jalankan Rust di host pilot pada port lain; layanan lama tetap hidup.
2. `GET /api/v1/speech/ready` -> 200.
3. Arahkan rute transkripsi, lalu kirim satu transkripsi dari aplikasi ESAS.
4. Pantau log: `status`, `code`, `latency_ms`, `audio_seconds`.

## Rollback

1. Kembalikan alamat backend rute transkripsi ke layanan lama (reload proxy).
2. `GET /api/v1/speech/ready` pada alamat yang dipakai pemanggil -> 200.
3. Kirim satu transkripsi dari aplikasi ESAS dan periksa hasilnya.
4. Matikan proses Rust bila sudah tidak menerima permintaan.

Latih langkah ini sebelum cutover dan simpan bukti (waktu, checksum kandidat, hasil).

## Matriks penerimaan per kandidat

| Target | SHA-256 arsip | Host uji | doctor | ready | Transkripsi offline | Rollback |
|---|---|---|---|---|---|---|
| `x86_64-pc-windows-msvc` | | Windows 11 25H2 tanpa Visual Studio | | | | |
| `x86_64-unknown-linux-gnu` | | Ubuntu 22.04 dan 24.04 | | | | |
| `aarch64-apple-darwin` | | macOS 15 Apple Silicon | | | | |
| `x86_64-apple-darwin` | | macOS 15 Intel | | | | |
