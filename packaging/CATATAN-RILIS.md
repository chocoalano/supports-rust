**Pra-rilis untuk uji coba.** Belum melalui uji penerimaan di host target.

Layanan transkripsi lokal berbasis CPU. Unduh **dua** berkas: layanan sesuai sistem, dan model.

| Sistem | Berkas layanan |
|---|---|
| Windows x64 | `esas-supports-rust-<versi>-x86_64-pc-windows-msvc.zip` |
| Linux x64 (Ubuntu 22.04 / 24.04) | `esas-supports-rust-<versi>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS 15, Apple Silicon | `esas-supports-rust-<versi>-aarch64-apple-darwin.tar.gz` |
| macOS 15, Intel | `esas-supports-rust-<versi>-x86_64-apple-darwin.tar.gz` |

Model untuk semua sistem: `esas-supports-rust-models-<versi>.tar.gz`.

Cocokkan checksum dengan `SHA256SUMS`, lalu ikuti `BACA-DULU.md` di dalam paket layanan.

Batasan:

- Hanya menerima WAV, dan hanya transkripsi (STT).
- Program belum ditandatangani; Windows SmartScreen atau macOS Gatekeeper dapat memperingatkan.
- Diuji pada runner GitHub Actions (Windows Server 2025, bukan Windows 11), belum pada host bersih.
- Akurasi, latensi, dan pemakaian memori belum dibandingkan dengan layanan yang sedang dipakai.
