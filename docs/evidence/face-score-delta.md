# Bukti: selisih skor wajah Go (OpenCV) vs Rust (ONNX Runtime)

Tanggal: 2026-12-09. Uji: `tests/face_lfw.rs`, rekaman: `tests/fixtures/face_lfw_golden.json`.
Diukur ulang di repo ini (`esas-supports-rust`, `face/verify-image`) pada hari yang sama dengan hasil
yang sama: maks 0.0331, 1 keputusan beda, 4 beda deteksi (lihat bagian terakhir).

## Cara mengukur

Layanan Go (`supports-go/bin/fsa-face`, OpenCV `FaceDetectorYN` + `FaceRecognizerSF`) dijalankan
**sekali** oleh perekam Rust, dan jawabannya di-commit. Sesudah itu uji hanya membaca rekaman dan
menjalankan mesin Rust (`image` + `ort`) atas masukan yang sama, tanpa Go.

Perintah perekaman (dijalankan sekali; butuh Go hidup). Perekamnya ada di
`../supports-vision-rust/examples/record_face_golden.rs` dan tidak dibawa ke repo ini; rekamannya sudah
di-commit, jadi uji di sini tidak membutuhkannya:

```text
LFW_DIR=~/.cache/esas-fsa-testdata/lfw GO_FACE_URL=http://127.0.0.1:18731 GO_API_KEY=recordkey \
  cargo run --example record_face_golden -- --out tests/fixtures/face_lfw_golden.json
```

Perintah uji (tanpa Go):

```text
LFW_DIR=~/.cache/esas-fsa-testdata/lfw FSA_TEST_MODEL_DIR=<supports-go/models/face atau models/face> \
FSA_ORT_LIBRARY=<libonnxruntime.dylib 1.23.2> cargo test --test face_lfw -- --nocapture
```

- Percobaan: 194 (183 dijawab 200, 11 ditolak identik di kedua sisi).
  - 120 LFW (seed 7; genap genuine, ganjil impostor).
  - 26 `near_threshold`: disaring dari kolam 2000 percobaan LFW (seed 13) yang skor Go-nya dalam
    ±0.08 dari ambang 0.35.
  - 48 masukan di luar jangkauan LFW 250 px: sisi >1000 dan >2400 px, EXIF, JPEG progresif,
    kroma 4:4:4 dan 4:2:2, grayscale, PNG (alfa), WebP lossless, BMP, GIF, dua wajah, wajah
    kecil/perbatasan, rujukan kosong, tangkapan sampah, 4 dan 6 rujukan.
- Versi: ort `=2.0.0-rc.11` dengan ONNX Runtime 1.23.2; Go go1.27.4 darwin/arm64, layanan 0.1.0
  (`yunet-2023mar+sface-2021dec`); dekoder JPEG Rust zune-jpeg (crate `image` 0.25) lawan
  libjpeg-turbo.

## Hasil

| ukuran | maks | rata-rata | p95 |
|---|---|---|---|
| &#124;Δ skor&#124; (semua 183 jawaban 200) | **0.0331** | 0.0023 | 0.0058 |
| &#124;Δ skor&#124; kelas `lfw` (120) | 0.0148 | 0.0024 | 0.0058 |
| &#124;Δ kemiripan pasangan&#124; | 0.0882 | 0.0025 | – |
| &#124;Δ `face_pixels`&#124; | 2 px | 0.13 px | – |

`TOLERANCE` = 0.035 (maks terukur 0.0331 dibulatkan ke atas ke kelipatan 0.005), jauh di bawah
batas henti 0.05. `PAIR_TOLERANCE` = 0.09 (maks terukur 0.0882). Selisih terbesar ada pada kelas
`near_threshold`; asalnya perbedaan dekoder JPEG yang menggeser kotak wajah beberapa piksel, dan
dengan PNG berpiksel sama kotak serta skornya identik.

## Keputusan yang beda: 1 dari 194

- `near-818`: Go `no_match` (0.3291, tepat di bawah batas bawah pita `inconclusive` 0.33) →
  Rust `inconclusive` (0.3622). Kotak wajah tangkapan berbeda 5 px (tinggi 143 vs 138). Tidak ada
  pembalikan langsung `match` ↔ `no_match`. Pergeseran ini terdaftar satu per satu di
  `ALLOWED_DECISION_FLIPS`; pergeseran lain gagal.

## Beda deteksi (4), terdaftar satu per satu di `ALLOWED_DETECTION_DIFFS`

- `x-mixed_refs-1`: wajah palsu ke-2 punya skor deteksi 0.8499 (Rust) lawan ≥ 0.85 (Go) terhadap
  `FSA_MIN_DET_SCORE` 0.85, sehingga `faces_found` dan `warnings` berbeda. Dengan PNG berpiksel
  sama keduanya identik di kedua sisi.
- `near-517` (`skip_reason`): Go menandai rujukan 2 `multiple_faces_largest_used`, Rust hanya melihat satu
  wajah (wajah ke-2 di perbatasan `FSA_MIN_DET_SCORE`). `near-818` (`matched_references` 1 vs 2):
  skor satu rujukan melewati 0.35 bersama pergeseran kotak pada keputusan di atas.

Status, kode galat, dan `skip_reason` per rujukan sama pada semua percobaan lain.

## Kesimpulan

Selisih skor sepenuhnya dalam kelas selisih dekoder JPEG, tanpa cacat di mesin Rust. Mesin Rust
cukup setara dengan Go untuk dipakai pada ambang bawaan; pembeli perlu tahu bahwa foto yang skornya
dalam ±0.04 dari batas pita bisa memberi keputusan yang bergeser ke `inconclusive`.
