# PRD ESAS Supports Rust Lintas Platform

| Atribut | Ketentuan |
|---|---|
| Versi dokumen | 0.1 |
| Tanggal | 8 Desember 2026 |
| Status | Draf untuk review Product Owner dan tim engineering |
| Rilis awal | Layanan transkripsi lokal berbasis CPU untuk empat target native |
| Pengguna | Operator ESAS, aplikasi pemanggil API, dan tim rilis |

## 1. Masalah dan hasil yang diinginkan

Tim ESAS membutuhkan layanan transkripsi yang bisa dipasang di komputer Windows, server Linux, dan Mac menggunakan prosedur yang konsisten. Build yang berhasil di mesin pengembang belum memastikan library native termuat, model cocok, atau hasil transkripsi dapat dipakai oleh aplikasi yang sudah terintegrasi. Operator harus bisa memilih paket yang tepat, mengekstraknya, menjalankan pemeriksaan, lalu memproses audio secara lokal.

**Hasil rilis awal** adalah empat arsip CPU yang dapat dijalankan dari lokasi hasil ekstraksi, lulus uji transkripsi dengan audio sungguhan, dan dapat dibandingkan dengan layanan yang saat ini digunakan ESAS. GitHub Actions membangun artefak secara native dan memperlihatkan status setiap target.

**Asumsi integrasi.** PRD ini menggunakan jalur STT di `supports-go` sebagai kandidat baseline, termasuk `POST /speech/transcribe` yang tercatat pada laporan pekerjaan sebelumnya. Engineering harus memverifikasi URL, kontrak OpenAPI, versi yang sedang digunakan, serta pemanggil aktif di repositori saat pekerjaan dimulai. Implementasi mengikuti repositori dan pola integrasi yang berlaku. Produk menyediakan API HTTP lokal dengan executable yang bisa dijalankan dari terminal.

## 2. Pengguna dan alur utama

| Pengguna | Kebutuhan | Bukti berhasil |
|---|---|---|
| Operator ESAS | Memasang layanan tanpa toolchain pengembangan dan mengetahui penyebab jika gagal start. | Menjalankan pemeriksaan paket, menyiapkan model lokal, dan menyelesaikan satu transkripsi ketika akses internet dimatikan. |
| Aplikasi ESAS | Mengirim audio dan membaca hasil dengan kontrak yang sudah dipakai. | Uji dari pemanggil yang ada menerima hasil dan menangani error sesuai baseline. |
| Tim engineering | Menguji efek penggantian mesin STT pada audio dan hardware yang sama. | Laporan kualitas, latensi, dan memori menunjukkan versi serta konfigurasi kedua mesin. |
| Tim rilis dan operasi | Mengetahui artefak asal commit tertentu, menilai hasil CI, dan memulihkan layanan lama bila diperlukan. | Manifest, checksum, matriks hasil uji, dan bukti latihan rollback tersedia untuk release candidate yang sama. |

1. Operator memilih paket berdasarkan OS dan arsitektur, lalu memverifikasi checksum dan mengekstrak arsip.
2. Operator menyiapkan model Whisper multilingual dan model Silero VAD yang kompatibel dari paket model resmi untuk versi layanan tersebut.
3. Operator menjalankan pemeriksaan lokal dan menyalakan layanan. Endpoint readiness siap setelah runtime dan model berhasil dimuat.
4. Aplikasi ESAS mengirim audio. Layanan menormalkan input valid, mendeteksi bagian yang berisi ucapan, dan menghasilkan teks serta segmen waktu dalam kontrak yang berlaku.
5. Operator melihat status dan kode error dari log operasional. Paket versi sebelumnya tetap tersedia untuk prosedur rollback.

## 3. Ruang lingkup rilis awal

| Prioritas | Lingkup |
|---|---|
| P0 | STT batch lokal berbasis CPU. Rust mengelola API, konfigurasi, proses, dan observabilitas. `whisper-rs` memakai `whisper.cpp` untuk transkripsi. `ort` menjalankan Silero VAD dalam format ONNX. |
| P0 | Indonesia dan Inggris dengan model multilingual. WAV PCM menjadi format minimum. Format atau parameter yang digunakan pemanggil lama mengikuti temuan audit kontrak migrasi. |
| P0 | Native build, artefak yang dapat dipindah, health checks, pengujian instalasi dan inferensi offline, kontrak API, serta prosedur pilot dan rollback. |
| P1 | Evaluasi Linux ARM64, Windows ARM64, akselerasi GPU termasuk Metal, installer grafis, layanan OS yang terdaftar otomatis, serta model STT alternatif. Setiap penambahan target memerlukan bukti instalasi dan inferensi tersendiri. |
| Di luar ruang lingkup rilis awal | Streaming real-time, diarization, PDFium, OCR, dan penggantian seluruh `supports-go`. |

ONNX Runtime menangani VAD. `whisper.cpp` menggunakan model Whisper yang kompatibel dengan format modelnya sendiri. Versi kedua runtime dan kedua model dicatat terpisah. [Dokumentasi Silero VAD](https://github.com/snakers4/silero-vad) · [Dokumentasi model whisper.cpp](https://github.com/ggml-org/whisper.cpp/blob/master/models/README.md)

## 4. Kebutuhan fungsional dan acceptance criteria

| ID | Kebutuhan | Kriteria penerimaan |
|---|---|---|
| FR-01 | Menjalankan executable dan mendiagnosis lingkungan. Sediakan operasi `serve`, `doctor`, dan `--version`, atau entry point setara yang berlaku di repositori. | `doctor` melaporkan target, lokasi aset, runtime dan versi model serta kecocokannya. Program tetap berjalan dari direktori kerja berbeda dan path yang berisi spasi serta karakter Unicode. |
| FR-02 | Menyediakan pemeriksaan liveness dan readiness melalui endpoint yang mengikuti konvensi proyek. | Proses merespons liveness saat berjalan. Readiness mengembalikan `503` sampai model dan backend siap, lalu `200`. Dependensi rusak menghasilkan diagnosis yang dapat ditindaklanjuti. Jika executable gagal sebelum API aktif, pemeriksaan atau prosedur startup tetap menunjukkan penyebab melalui exit code dan stderr. |
| FR-03 | Mempertahankan kontrak STT untuk pemanggil yang sudah aktif. | Uji kontrak memverifikasi metode, path, auth, input, default, status HTTP, bentuk respons, bahasa, timestamp, dan error yang diandalkan pemanggil. Baseline diambil dari OpenAPI dan contoh panggilan aktual. Perubahan kontrak yang diperlukan memiliki versi atau adapter migrasi yang disepakati sebelum pilot. |
| FR-04 | Menormalisasi WAV PCM yang sehat ke mono 16 kHz untuk inferensi dan menjalankan VAD. | Fixture mencakup mono 16 kHz, stereo 44,1 kHz, dan WAV PCM 48 kHz. Setelah VAD, timestamp diukur pada garis waktu audio asli dan tetap urut serta berada dalam durasi audio. Fixture berisi jeda panjang membuktikan offset segmen tetap benar. |
| FR-05 | Menghasilkan transkripsi bahasa Indonesia dan Inggris. | Fixture berlabel menghasilkan transkrip dengan segmen. Audio hening memberi hasil tanpa ucapan sesuai kontrak. Audio rusak atau format yang belum didukung memberi error yang konsisten. Pengujian menjalankan `whisper.cpp` dan VAD ONNX sungguhan dengan model rilis. |
| FR-06 | Membatasi beban dan menangani penghentian pekerjaan. | File terlalu besar, durasi berlebih, antrean penuh, timeout, dan klien terputus diuji. Pekerjaan berhenti di titik pembatalan yang didukung backend. Slot tetap tercatat hingga kerja native berakhir. File sementara dibersihkan dan layanan dapat memproses permintaan sehat berikutnya. |
| FR-07 | Menjalankan inferensi sepenuhnya lokal setelah paket dan model tersedia. | Startup dan uji HTTP dengan jaringan keluar diblokir lulus pada semua target. Audio dan transkrip hanya melalui jalur yang dibutuhkan untuk request dan respons. Log default memuat metadata operasional tanpa isi audio atau transkrip. |
| FR-08 | Menyediakan model sebagai paket pendamping yang terikat ke versi layanan. | Manifest mencatat nama, versi, format, checksum, dan sumber model. `doctor` membedakan model hilang, rusak, atau tidak kompatibel. Paket layanan dan model dapat dipindahkan bersama ke host yang tidak terhubung ke internet. |

**Usulan batas awal untuk pilot.** Maksimum 100 MiB per request dan 30 menit durasi audio, dengan batas yang tercapai lebih dulu berlaku. Mulai dengan dua pekerjaan aktif per proses dan antrean empat pekerjaan. Batas thread per pekerjaan, timeout, alamat bind, port, dan direktori model dapat dikonfigurasi. Hasil uji beban menentukan nilai yang dipakai pada konfigurasi rilis. Untuk instalasi lokal baru, bind default ke loopback. Instalasi yang melayani aplikasi dari host lain mengikuti autentikasi dan kontrol akses ESAS yang berlaku.

## 5. Target platform dan distribusi

| Prioritas | Platform | Rust target | Runner native usulan | Lingkungan penerimaan | Paket |
|---|---|---|---|---|---|
| P0 | Windows x64 | `x86_64-pc-windows-msvc` | `windows-2025` | Windows 11 x64 25H2, instalasi bersih tanpa Visual Studio | `.zip` berisi `.exe` dan DLL yang dibutuhkan |
| P0 | Linux x64 | `x86_64-unknown-linux-gnu` | `ubuntu-22.04` | Ubuntu 22.04 x64, uji tambahan di Ubuntu 24.04 x64 | `.tar.gz` berisi ELF dan `.so` yang dibutuhkan |
| P0 | macOS Apple Silicon | `aarch64-apple-darwin` | `macos-15` | macOS 15, Apple Silicon native | `.tar.gz` internal berisi executable dan `.dylib` yang dibutuhkan |
| P0 | macOS Intel, bergantung pada validasi runtime | `x86_64-apple-darwin` | `macos-15-intel` | macOS 15, Intel native | `.tar.gz` internal berisi executable dan `.dylib` yang dibutuhkan |
| P1 | Linux ARM64 | `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | Ubuntu 24.04 ARM64 | `.tar.gz` setelah validasi target |

Versi OS dalam tabel adalah baseline produk yang diusulkan. GitHub Actions menguji build dan smoke test pada runner. Uji penerimaan menggunakan host atau VM target terpisah karena image runner sudah memiliki banyak dependensi. Windows Server, distribusi Linux lain, dan rilis OS tambahan memerlukan hasil uji tersendiri sebelum tercantum sebagai platform yang didukung. [Rust target support](https://doc.rust-lang.org/stable/rustc/platform-support.html) · [GitHub-hosted runners](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)

### 5.1 Build native dan dependensi

- Kunci Rust toolchain, `Cargo.lock`, versi `ort` dan ONNX Runtime, serta `whisper-rs` dan revisi `whisper.cpp` yang dibawanya. Catat compiler C/C++, CMake, LLVM/libclang jika diperlukan, SDK, dan fitur build di manifest atau laporan build. Bangun dengan `cargo build --release --locked --target <target>` pada host dengan OS dan arsitektur yang sesuai.
- Gunakan `ort` dengan ONNX Runtime CPU yang versi C API-nya kompatibel dan dipaketkan secara eksplisit. Resolusi library relatif terhadap executable atau lokasi paket yang terkonfigurasi. `download-binaries` dan `copy-dylibs` dapat membantu build pengembangan setelah fitur dan ketersediaan artefak per target diverifikasi. Packaging rilis menyusun direktori staging dan memverifikasi binary serta library yang benar-benar diperlukan. [Fitur `ort`](https://docs.rs/crate/ort/latest/features) · [Build `whisper-rs`](https://docs.rs/crate/whisper-rs/latest)
- Microsoft menghentikan distribusi binary macOS x86_64 mulai ONNX Runtime 1.24.1. Untuk target Intel, jadwalkan spike di awal untuk membangun runtime CPU dari source yang dikunci versinya, menguji kecocokan C API dengan `ort`, dan mengeksekusi inferensi Silero dari arsip pada Mac Intel. Catat biaya pemeliharaan build ini. Jika jalur Intel belum terbukti, rilis empat platform berstatus NO-GO sampai Product Owner menyetujui perubahan scope atau engineering memperbaikinya. [Catatan rilis ONNX Runtime 1.24.1](https://github.com/microsoft/onnxruntime/releases/tag/v1.24.1) · [Build ONNX Runtime untuk inferensi](https://onnxruntime.ai/docs/build/inferencing#macos)
- Di Windows, tempatkan DLL paket sesuai resolusi loader dan validasi prasyarat Microsoft Visual C++ Redistributable yang sesuai. Jika pilihan runtime memerlukan redistributable, dokumentasikan pemasangan resminya dan uji bahwa host yang belum memiliki prasyarat menerima diagnosis yang jelas. [Persyaratan ONNX Runtime](https://onnxruntime.ai/docs/install/) · [Distribusi Visual C++](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files)
- Di Linux, verifikasi simbol glibc dan C++ serta resolusi `.so` pada distro minimum. Atur path library relatif seperti `$ORIGIN` jika dibutuhkan oleh proses linking. Di macOS, validasi `deployment target`, arsitektur Mach-O, dan resolusi library seperti `@loader_path` atau `@rpath`. Periksa dependency tree, termasuk dependensi transitif, di folder staging dan saat tes dari arsip yang diekstrak.
- Audit flag CPU dari kedua library native. Tetapkan minimum fitur CPU berdasarkan artefak yang benar-benar diuji dan cantumkan pada panduan operasi. Hindari optimisasi yang tanpa sengaja mengikat artefak ke CPU milik runner.
- Cross-compilation dengan `cross`, `cargo-zigbuild` atau `cargo-xwin` dapat dievaluasi setelah matriks native lulus. Artefak dari jalur tersebut memperoleh dukungan setelah lulus tes pada OS dan arsitektur target. [Rust Windows MSVC](https://doc.rust-lang.org/rustc/platform-support/windows-msvc.html) · [Rust Apple Darwin](https://doc.rust-lang.org/rustc/platform-support/apple-darwin.html)

### 5.2 Isi paket

Nama arsip mengikuti `esas-supports-rust-<versi>-<target>.<ekstensi>`. Paket berisi executable, library native yang dimuat, contoh konfigurasi, petunjuk pemasangan dan diagnostik, manifest dependensi, dan pemberitahuan lisensi. Host pengguna menjalankan paket tanpa Python, Cargo, CMake, atau compiler. Lampirkan `SHA256SUMS` untuk arsip layanan dan paket model, beserta SBOM yang mencakup dependensi Rust dan library native yang disertakan. Manifest memetakan versi layanan dan commit ke target, versi runtime, checksum komponen, serta model yang kompatibel.

Rilis awal ditujukan untuk distribusi internal. Jika distribusi eksternal masuk lingkup rilis, siapkan kanal dan format paket yang sesuai, penandatanganan Windows serta Developer ID dan notarization untuk macOS. Jalankan ulang pengujian dari bentuk paket yang akhirnya dibagikan. [Panduan notarization Apple](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)

## 6. Ukuran keberhasilan

Angka di bawah adalah target awal untuk pilot. Bekukan perangkat referensi, korpus, versi model, jumlah thread, dan metode pengukuran sebelum membaca hasil perbandingan.

| ID | Ukuran | Target penerimaan |
|---|---|---|
| NFR-01 | Portabilitas | Empat dari empat target P0 menjalankan `doctor`, startup, readiness, dan satu transkripsi nyata dari arsip final di mesin target bersih. Integrasi lokal diuji dengan internet diblokir. |
| NFR-02 | Kualitas | Ukur Word Error Rate (WER) pada audio berlabel Indonesia dan Inggris secara terpisah. WER usulan maksimal 3 poin persentase di atas baseline layanan aktif per bahasa, di korpus dan aturan normalisasi teks yang sama. Catat versi model dan konfigurasi kedua mesin. |
| NFR-03 | Kecepatan | Target awal p95 *real-time factor* ≤ 1,0 pada konkurensi satu, dihitung dari selang pengiriman request hingga respons HTTP selesai dibagi durasi audio. Ukur setelah warm-up dan laporkan cold start tersendiri. Catat CPU, RAM, konfigurasi thread dan model. |
| NFR-04 | Sumber daya | Target awal peak RSS ≤ 2 GiB per proses saat dua pekerjaan aktif, dengan model rilis dan fixture yang ditetapkan. Di Windows gunakan peak working set dan catat metriknya. Lampirkan p95 latensi dan tingkat keberhasilan untuk beban dua pekerjaan. |
| NFR-05 | Integritas dan privasi | Checksum paket cocok, versi runtime dan model teridentifikasi, tidak ada koneksi keluar saat inferensi, log bebas dari muatan audio dan transkrip, dan diagnosis membedakan model rusak dari library yang gagal dimuat. |

Gunakan sedikitnya 20 klip berlabel per bahasa untuk pilot, mencakup ucapan bersih, bising, dan jeda. Simpan fixture sintetis atau berizin. Bandingkan Rust dan layanan aktif pada host yang sama jika baseline tersedia di host tersebut. Jika baseline hanya tersedia di lingkungan tertentu, kerjakan perbandingan kualitas dengan fixture yang sama di lingkungan itu dan laporkan performa tiap host secara terpisah. Penggantian layanan menunggu bukti kualitas baseline di korpus yang disepakati.

## 7. GitHub Actions dan bukti rilis

| Pemicu | Langkah | Bukti yang dihasilkan |
|---|---|---|
| Pull request dan push ke branch utama | Lint, unit test, contract test, dan build matrix native P0. Jalankan integrasi VAD dan STT dengan WAV nyata. | Ringkasan per target berisi commit, tahap yang sedang berjalan, durasi, status, dan tautan log pada kegagalan. |
| Tag kandidat rilis | Build dari commit terkunci, siapkan paket, verifikasi dependensi, dan jalankan smoke test dari arsip yang sudah diekstrak. | Empat artefak, checksum, manifest, SBOM, hasil uji audio fixture, serta status otomatis per platform. |
| Verifikasi rilis | Gunakan arsip kandidat yang sama pada host bersih, uji ulang integrasi ESAS, tinjau benchmark, dan jalankan latihan rollback. | Matriks penerimaan per platform dengan checksum kandidat. Kandidat internal disetujui setelah semua P0 lulus. Publikasi eksternal mengikuti keputusan kanal distribusi. |

Matriks menggunakan `fail-fast: false` untuk memperoleh hasil keempat target sekalipun satu job gagal. Ringkasan CI membedakan hasil build, pengujian, packaging, dan smoke test. Artefak yang sama dipakai untuk seluruh verifikasi kandidat. Catat pemakaian runner sesuai kuota repositori dan akun. Runner standar untuk repo publik dapat gratis, sementara repo privat mengikuti kuota dan tarif akun. [GitHub Actions billing and usage](https://docs.github.com/en/actions/concepts/billing-and-usage)

## 8. Tahapan dan keputusan rilis

| Tahap | Keluaran | Syarat lanjut |
|---|---|---|
| 1. Baseline | Kontrak STT aktif, pemanggil yang terinventarisasi, korpus berlabel, baseline kualitas, dan spike runtime per target. Mulai dari build ONNX Runtime untuk Mac Intel dan cek kompatibilitas Linux di distro minimum. | Arsitektur CPU lokal layak di empat target. Perbedaan kontrak mempunyai rencana migrasi. |
| 2. Implementasi runtime | API STT, Whisper, Silero VAD, konfigurasi, `doctor`, readiness, dan pengendalian beban. | Jalur HTTP lulus dengan model nyata, input valid, audio hening, file rusak, dan hasil timestamp yang bisa diverifikasi. |
| 3. Distribusi | Matriks CI, empat arsip rilis, panduan operasi, checksum, SBOM, dan bukti instalasi bersih. | Empat target P0 lulus dan hasil benchmark tercatat. |
| 4. Pilot dan cutover | Jalankan Rust pada satu host pilot dengan pengalihan konfigurasi pemanggil yang dapat dikembalikan. | Integrasi ESAS lulus dan rollback berhasil mengembalikan panggilan STT ke layanan lama. |

**GO** diberikan untuk kandidat yang memenuhi seluruh acceptance criteria P0, portabilitas, ukuran keberhasilan yang telah dibekukan, dan uji rollback. **NO-GO** berlaku jika satu target wajib gagal, kontrak pemanggil rusak, kualitas meleset dari batas yang disepakati, paket tidak dapat diverifikasi, atau prosedur rollback belum terbukti. Versi layanan lama dipertahankan selama pilot. Rollback mengembalikan alamat backend di konfigurasi pemanggil dan diverifikasi dengan panggilan kesehatan serta satu transkripsi.

## 9. Keputusan yang perlu dikunci sebelum pilot

| Keputusan | Default usulan | Bukti atau pemilik |
|---|---|---|
| Kontrak STT dan layanan baseline | Pertahankan jalur STT aktif yang ditemukan saat audit. | Engineering memverifikasi OpenAPI, versi layanan, dan pemanggil ESAS. |
| Model rilis dan minimum CPU | Whisper multilingual dan Silero ONNX yang dipin versinya, menggunakan profil CPU. | Engineering menguji kecocokan, lisensi distribusi, WER, latensi, RAM, dan instruksi CPU minimum. |
| Platform dan kanal distribusi | Empat target P0 untuk distribusi internal. Linux ARM64 dievaluasi setelah pilot. | Product Owner dan tim rilis mengonfirmasi inventaris host, format paket, serta dukungan Mac Intel setelah hasil spike tersedia. |
| Ambang pilot dan konfigurasi beban | Batas awal di FR-06 dan target NFR-02 hingga NFR-04. | Product Owner, engineering, dan operasi menetapkan angka final berdasarkan ukuran kebutuhan dan perangkat referensi. |
