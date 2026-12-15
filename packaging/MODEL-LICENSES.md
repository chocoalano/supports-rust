# Lisensi model

| Model | Sumber | Lisensi |
|---|---|---|
| Whisper small multilingual (format ggml) | https://huggingface.co/ggerganov/whisper.cpp (bobot asli: OpenAI Whisper) | MIT |
| Silero VAD v6.2.1 (ONNX) | https://github.com/snakers4/silero-vad | MIT |
| multilingual-e5-small int8 (ONNX, embedding chatbot) | https://huggingface.co/Xenova/multilingual-e5-small (bobot asli: intfloat/multilingual-e5-small) | MIT |
| Qwen3.5-4B Q4_K_M (GGUF, jawaban chatbot) | https://huggingface.co/unsloth/Qwen3.5-4B-GGUF (bobot asli: Qwen/Qwen3.5-4B) | Apache-2.0 |
| Qwen3.5-2B Q4_K_M (GGUF, pilihan lebih ringan lewat `FSA_CHAT_MODEL=2b`) | https://huggingface.co/unsloth/Qwen3.5-2B-GGUF (bobot asli: Qwen/Qwen3.5-2B) | Apache-2.0 |
| YuNet 2023mar (ONNX, deteksi wajah) dan SFace 2021dec (ONNX, kemiripan wajah), dari https://github.com/opencv/opencv_zoo | MIT (YuNet), Apache-2.0 (SFace); syarat data latihnya belum terverifikasi untuk pemakaian komersial |
| Supertonic 3 int8 (ONNX, text-to-speech) | https://huggingface.co/csukuangfj2/sherpa-onnx-supertonic-3-tts-int8-2026-05-11 dan konfigurasi serta gaya suara dari https://huggingface.co/Supertone/supertonic-3 | OpenRAIL-M |

**OpenRAIL-M** membatasi pemakaian (antara lain dilarang meniru orang tanpa izin, menipu, atau
menyesatkan) dan mewajibkan audio hasilnya diberi tahu sebagai buatan mesin. Pembatasan itu
ikut berlaku bagi siapa pun yang menerima model ini. Teks lengkap:
https://huggingface.co/Supertone/supertonic-3/blob/main/LICENSE

MP3 dibuat dengan **LAME** (LGPL-2.0 atau lebih baru, lewat crate `mp3lame-encoder` yang
berlisensi LGPL-3.0), ditautkan statis ke program. Teks lisensinya ada di
`licenses/LAME-COPYING`; kode sumber untuk menautkan ulang ada di repositori aplikasi.

Lisensi llama.cpp (program `llama-server` yang menjalankan Qwen) ada di `licenses/`.

Versi, ukuran, dan SHA-256 tercatat di `manifest.json`. Tinjauan legal untuk distribusi
tetap diperlukan (PRD bagian 9).
