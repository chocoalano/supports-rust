# Kontrak STT: audit terhadap layanan lama

Baseline: `supports-go` (`internal/httpapi/speech.go`) dan
`contract/openapi-python-speech.json`. Diaudit 8 Desember 2026.

## Pemanggil yang ditemukan

Di folder `esas/`, satu-satunya klien adalah
`tenancy-app/app/Support/Hrms/Ai/SpeechApiClient.php`. Method `transcribe()` belum dipanggil
dari `app/` maupun `routes/`. Pemanggil di luar folder itu belum diperiksa.

Klien memakai **satu** `SPEECH_API_URL` untuk transkripsi, `synthesize`, `voices`, dan
`capabilities`. Layanan Rust menyediakan keempatnya, tetapi suara TTS-nya berbeda: sebelum
mengganti alamat itu, periksa id suara yang dikirim pemanggil (lihat
[pilot-rollback.md](pilot-rollback.md)).

## Yang sama

| Hal | Perilaku |
|---|---|
| Rute | `POST /api/v1/speech/transcribe`, `GET .../capabilities`, `.../ready`, `.../voices`, `GET /api/v1/health` |
| Auth | `X-API-Key` (`FSA_API_KEYS=label:key,...`), rate limit per key + `X-Tenant` |
| Input | `multipart/form-data`: `audio`, `language`, `include_segments`; field lain ditolak |
| Respons | `text`, `duration_seconds`, `language`, `language_probability`, `segments`, `processing_ms` |
| Error | `{"error":{"code","message","details"}}`; validasi form `{"detail":[...]}` |
| Kode | `unauthorized`, `rate_limited`, `invalid_request`, `language_not_supported`, `unsupported_media_type`, `payload_too_large`, `invalid_upload`, `audio_decode_failed`, `audio_too_long`, `busy`, `speech_timeout`, `stt_disabled`, `speech_engine_unavailable`, `tts_disabled` |
| Bahasa | diminta, atau default, atau dideteksi; `language_probability` hanya saat dideteksi |
| VAD | ambang 0,5, jeda minimum 2 detik, bantalan 400 ms |

## Yang berbeda (perlu disepakati sebelum pilot, FR-03)

| Hal | Layanan lama | Rust |
|---|---|---|
| Format | wav, flac, ogg, webm, mp4, mp3, aac | **hanya WAV**; lainnya `415` atau `422 invalid_upload` |
| `supported_containers` | tujuh nama | `["wav"]` |
| Batas default | 25 MiB, 5 menit, 1 aktif, antrean 16 | 100 MiB, 30 menit, 2 aktif, antrean 4 |
| `FSA_STT_ENABLED` default | `false` | `true` |
| `stt.provider` | `faster_whisper` | `whisper_cpp` |
| Model | faster-whisper small (CTranslate2) | Whisper small ggml; **transkrip tidak akan identik** |
| Segmen | whisper atas ucapan yang digabung | tiap potongan ucapan ditranskripsi sendiri, segmen tidak melintasi jeda >= 2 detik |
| TTS | penyedia dan suara layanan lama | Supertonic 3 lokal; suara `default`, `id_male`, `id_female`; bentuk permintaan sama (`text`, `voice`, `rate`, `volume` -> MP3), teks maksimal 3000 karakter |
| `model_incompatible`, `loading`, `cpu_not_supported` | tidak ada | `details.reason` baru pada `speech_engine_unavailable` |
| `GET /health` `model` | nama mesin wajah | nama model Whisper |
| CORS, `HEAD` -> 405 | ada | tidak disediakan |
| `/docs`, `/openapi.json` | dibuat otomatis | Swagger UI tertanam untuk semua rute; bisa dimatikan (`FSA_DOCS_ENABLED=false`) |

## Rute tambahan: chatbot (tidak ada di layanan lama)

Auth, rate limit, dan bentuk error sama dengan rute STT.

| Rute | Masukan | Respons |
|---|---|---|
| `POST /api/v1/kb/ingest` | JSON `{title, text, source?, category?}`, atau `multipart/form-data` berisi berkas `.md`/`.txt` dan field `category?` | `{documents: [{id, title, source, category, words, chunks, created_at}]}` |
| `GET /api/v1/kb/list` | - | `{documents, total}` |
| `DELETE /api/v1/kb/{id}` | - | `{deleted}`; `404 not_found` |
| `POST /api/v1/chat` | `{message, session_id?, stream?, speak?, voice?}`, atau form dengan `audio` | `{answer, found, session_id, sources: [{id, title, source, chunk, score}]}` |

- Ingest: UTF-8, 1 MB per berkas, 100 berkas dan 20 MB per permintaan, semua atau tidak sama
  sekali. Judul diambil dari heading `# ` pertama, atau nama berkas. `source` yang sama
  mengganti dokumen lama.
- Chat: `message` 1 sampai 2000 karakter; `session_id` 1 sampai 64 karakter `[A-Za-z0-9._-]`.
  Riwayat 4 tanya-jawab yang terjawab, per label API key, di memori, hangus setelah 30 menit.
- Streaming (`stream: true` atau `Accept: text/event-stream`): event `meta`
  `{session_id, found, sources}`, `token` `{text}`, `done` `{answer, found}`, `error`
  `{code, message}`. Nilai `found` di `done` yang berlaku: model bisa menyatakan informasi
  tidak ada walau dokumen mirip ditemukan.
- Pencarian: dokumen dipotong 300-400 kata (overlap 50), tiga potongan paling mirip (cosine)
  diberikan ke model. Skor di bawah `FSA_CHAT_THRESHOLD` (default 0,82) menghasilkan jawaban
  baku tanpa memanggil model bahasa.
- Kode error: `invalid_request` (422), `payload_too_large` (413), `unsupported_media_type`
  (415), `generation_failed` (502), `chat_disabled`, `chat_unavailable`, `busy` (503).
- `category`: `cs` (bawaan), `pelatihan`, atau `panduan`. Chat hanya membaca `cs`. `source`
  yang sama hanya mengganti dokumen pada kategori yang sama.

## Rute tambahan: suara pada percakapan

Berlaku untuk `chat`, `trainer/ask`, `trainer/guide`, `trainer/quiz*`, `trainer/roleplay*`.

- Masukan suara: `multipart/form-data` dengan `audio` (WAV) dan `language?`, pengganti
  `message`. Respons menambah `transcript`. Hening: `422 no_speech`.
- `speak: true` (`voice?`): respons menambah `audio: {mime: "audio/mpeg", base64}` dari teks
  `answer`; bila gagal, `audio_error` dan teksnya tetap dikirim. Pada streaming, tiap kalimat
  menjadi event `audio` `{index, mime, base64}`.

## Rute tambahan: pelatih (`/api/v1/trainer`)

| Rute | Masukan | Respons |
|---|---|---|
| `POST ask` | seperti `chat` | seperti `chat`, dari dokumen `pelatihan` |
| `POST guide` | `{message, session_id?}` | `{session_id, answer, found, done, step, total, title}` |
| `GET questions`, `POST questions` | `{question, answer, document_id?, category?}` | `{questions, total}` / satu soal `{id, document_id, category, question, answer, quote, approved}` |
| `POST questions/generate` | `{document_id, chunk?}` | `{document_id, chunk, chunks, questions}` (belum disetujui) |
| `PUT questions/{id}`, `DELETE questions/{id}` | `{question?, answer?, approved?}` | soal / `{deleted}` |
| `POST quiz` | `{category?, document_id?, count?}` | `{session_id, answer, question, number, total}`; `422 no_questions` |
| `POST quiz/{id}/answer` | `{message}` | `{session_id, answer, correct, reference_answer, question, number, total, done, score, review?}` |
| `POST roleplay` | `{document_id?, count?}` | `{session_id, answer, number, total}`; `422 no_questions` |
| `POST roleplay/{id}/reply` | `{message}` | `{session_id, answer, sesuai_sop, sopan, reference_answer, number, total, done}` |
| `POST roleplay/{id}/finish` | - | `{session_id, answer, replies, total, sesuai_sop, sopan, turns}` |
| `GET`/`POST corrections`, `DELETE corrections/{id}` | `{question, answer}` | `{corrections, total}` / `{id, question, answer, created_at}` / `{deleted}` |
| `GET`/`DELETE unanswered` | - | `{questions: [{question, times, last_asked}], total, enabled}` / `{cleared}` |

Sesi panduan, kuis, dan latihan: per label API key, di memori, hangus setelah 30 menit; sesi
tidak dikenal menjawab `404 not_found`. Model yang gagal menilai menjawab
`502 generation_failed` dan sesinya tidak maju.
