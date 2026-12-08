# Fixture audio

Potongan dari dataset [FLEURS](https://huggingface.co/datasets/google/fleurs) (Google),
lisensi **CC-BY 4.0**, revisi `70bb2e84b976b7e960aa89f1c648e09c59f894dd`, split `dev`.
Diubah format/sample rate/jumlah kanal dengan FFmpeg.

| File | Asal | Isi rujukan |
|---|---|---|
| `id-16k.wav`, `id-44k-stereo.wav` | `id_id` (klip `id-03` dari `scripts/fetch_corpus.py`) | Walau ada tiga orang di dalam rumah yang ditabrak mobil, tak satu pun yang cedera. |
| `en-16k.wav`, `en-48k.wav` | `en_us` (klip `en-01`) | When you call someone who is thousands of miles away, you are using a satellite. |
