# ESAS Supports (Rust) - pemasangan

Layanan transkripsi lokal (CPU). Tidak memerlukan Python, Cargo, CMake, atau compiler,
dan tidak membuka koneksi ke internet.

## Syarat host

| Paket | Sistem | CPU |
|---|---|---|
| `x86_64-pc-windows-msvc` | Windows 11 x64 | AVX2, FMA, F16C, BMI2 |
| `x86_64-unknown-linux-gnu` | Ubuntu 22.04 / 24.04 x64 | AVX2, FMA, F16C, BMI2 |
| `aarch64-apple-darwin` | macOS 15, Apple Silicon | arm64 |
| `x86_64-apple-darwin` | macOS 15, Intel | AVX2, FMA, F16C, BMI2 |

RAM bebas yang disarankan: 2 GB. Windows juga membutuhkan **Microsoft Visual C++
Redistributable 2015-2022 (x64)**; jalankan `periksa-prasyarat.ps1`.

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
7. Coba transkripsi:

   ```bash
   curl -H "X-API-Key: <key>" -F audio=@rekaman.wav -F language=id \
        -F include_segments=true http://127.0.0.1:8002/api/v1/speech/transcribe
   ```

Hanya **WAV** (PCM 8/16/24/32-bit atau float) yang diterima.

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

Perintah gagal sebelum API aktif menulis penyebabnya ke stderr dan keluar dengan kode:
`1` pemeriksaan gagal, `2` konfigurasi salah, `3` port tidak bisa dipakai.

## macOS: Gatekeeper

Paket ini untuk distribusi internal dan belum ditandatangani/notarized. Bila macOS menolak
menjalankannya setelah checksum diverifikasi:
`xattr -dr com.apple.quarantine <folder paket>`.

## Rollback

Layanan lama tetap berjalan selama pilot. Rollback berarti mengembalikan alamat backend STT
di aplikasi pemanggil ke layanan lama, lalu memeriksa `GET /api/v1/speech/ready` dan satu
transkripsi. Layanan ini hanya STT: rute TTS menjawab `503 tts_disabled`, jadi jangan
mengalihkan lalu lintas TTS ke sini.
