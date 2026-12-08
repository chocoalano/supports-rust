# Kontrak STT: audit terhadap layanan lama

Baseline: `supports-go` (`internal/httpapi/speech.go`) dan
`contract/openapi-python-speech.json`. Diaudit 8 Desember 2026.

## Pemanggil yang ditemukan

Di folder `esas/`, satu-satunya klien adalah
`tenancy-app/app/Support/Hrms/Ai/SpeechApiClient.php`. Method `transcribe()` belum dipanggil
dari `app/` maupun `routes/`. Pemanggil di luar folder itu belum diperiksa.

Klien memakai **satu** `SPEECH_API_URL` untuk transkripsi, `synthesize`, `voices`, dan
`capabilities`. Layanan Rust hanya STT, sehingga cutover tidak boleh sekadar mengganti
alamat itu bila TTS dipakai (lihat [pilot-rollback.md](pilot-rollback.md)).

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
| TTS | tersedia | `503 tts_disabled` |
| `model_incompatible`, `loading`, `cpu_not_supported` | tidak ada | `details.reason` baru pada `speech_engine_unavailable` |
| `GET /health` `model` | nama mesin wajah | nama model Whisper |
| CORS, `/docs`, `/openapi.json`, `HEAD` -> 405 | ada | tidak disediakan |
