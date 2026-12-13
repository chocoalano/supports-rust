#!/bin/sh
# Menjalankan ESAS Supports dari kode sumber (macOS dan Linux).
#
#   sh scripts/jalankan.sh            # jalankan layanan (Ctrl+C untuk berhenti)
#   sh scripts/jalankan.sh doctor     # periksa kelengkapan saja
#
# Yang belum ada (runtime, model, binary, esas.env) disiapkan otomatis.
# Variabel FSA_* yang sudah diset di terminal mengalahkan bawaan di bawah.
# ESAS_DIR mengganti folder tempat esas.env dan basis pengetahuan.
set -eu

PERINTAH=${1:-serve}
case $PERINTAH in
    serve | doctor) ;;
    *) echo "pemakaian: sh scripts/jalankan.sh [serve|doctor]" >&2; exit 2 ;;
esac

cd "$(dirname "$0")/.."
R=$PWD

case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) HOST=aarch64-apple-darwin; LIB=dylib; D="$HOME/Library/Application Support/ESAS Supports" ;;
    Darwin-x86_64) HOST=x86_64-apple-darwin; LIB=dylib; D="$HOME/Library/Application Support/ESAS Supports" ;;
    Linux-x86_64) HOST=x86_64-unknown-linux-gnu; LIB=so; D="$HOME/.config/esas-supports" ;;
    *) echo "sistem ini belum didukung script; lihat README.md" >&2; exit 1 ;;
esac
D=${ESAS_DIR:-$D}

export FSA_MODEL_DIR="${FSA_MODEL_DIR:-$R/models}"
export FSA_ORT_LIBRARY="${FSA_ORT_LIBRARY:-$R/vendor/onnxruntime/$HOST/lib/libonnxruntime.$LIB}"
export FSA_LLM_SERVER="${FSA_LLM_SERVER:-$R/vendor/llama/$HOST/llama-server}"
export FSA_KB_DIR="${FSA_KB_DIR:-$D/kb}"
if [ "$HOST" = aarch64-apple-darwin ]; then
    # Apple Silicon: pakai GPU, dan thread sebanyak inti performa.
    export FSA_CHAT_GPU="${FSA_CHAT_GPU:-true}"
    export FSA_CHAT_THREADS="${FSA_CHAT_THREADS:-$(sysctl -n hw.perflevel0.physicalcpu)}"
fi

# Python 3.10+ hanya dibutuhkan bila ada yang harus diunduh.
cari_python() {
    for p in python3.13 python3.12 python3.11 python3.10 python3; do
        if command -v "$p" >/dev/null 2>&1 &&
            "$p" -c 'import sys; sys.exit(sys.version_info < (3, 10))'; then
            echo "$p"
            return
        fi
    done
    echo "butuh Python 3.10 atau lebih baru" >&2
    return 1
}

if [ ! -f "$FSA_ORT_LIBRARY" ] || [ ! -x "$FSA_LLM_SERVER" ]; then
    PY=$(cari_python)
    "$PY" scripts/fetch_assets.py runtime
fi
if [ ! -f "$FSA_MODEL_DIR/manifest.json" ] || ! ls "$FSA_MODEL_DIR"/*.gguf >/dev/null 2>&1; then
    PY=$(cari_python)
    "$PY" scripts/fetch_assets.py models
fi

# Konfigurasi baru: API key acak, hanya bisa diakses dari komputer ini.
if [ ! -f "$D/esas.env" ]; then
    mkdir -p "$D"
    KEY=$(openssl rand -hex 32)
    (
        umask 077
        sed -e "s/^FSA_API_KEYS=.*/FSA_API_KEYS=dev:$KEY/" \
            -e "s/^FSA_LISTEN_ADDR=.*/FSA_LISTEN_ADDR=127.0.0.1:8002/" \
            packaging/esas.env.example >"$D/esas.env"
    )
    echo "konfigurasi baru dibuat: $D/esas.env (API key ada di baris FSA_API_KEYS, tanpa 'dev:')"
fi

if [ "$PERINTAH" = serve ] && command -v lsof >/dev/null 2>&1; then
    ALAMAT=${FSA_LISTEN_ADDR:-$(sed -n 's/^FSA_LISTEN_ADDR=//p' "$D/esas.env" | tail -n 1)}
    PORT=${ALAMAT##*:}
    PORT=${PORT:-8002}
    if PID=$(lsof -nP -t -iTCP:"$PORT" -sTCP:LISTEN); then
        echo "port $PORT sudah dipakai (PID $PID), kemungkinan layanan sudah jalan." >&2
        echo "buka http://127.0.0.1:$PORT/docs/ atau hentikan dulu dengan: kill $PID" >&2
        exit 1
    fi
fi

exec cargo run --release --locked -- --config "$D/esas.env" "$PERINTAH"
