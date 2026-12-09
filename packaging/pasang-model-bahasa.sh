#!/bin/sh
# Memasang model bahasa chatbot. Model ini tidak ikut installer karena ukurannya lebih dari
# batas 2 GiB satu berkas GitHub Release.
#
#   sh pasang-model-bahasa.sh [folder-models]
#   ESAS_LLM=2b sh pasang-model-bahasa.sh [folder-models]
#
# Pilihan model (ESAS_LLM): @CHOICES@. Bawaan: @DEFAULT@. Model yang dipasang dipakai
# layanan bila FSA_CHAT_MODEL menyebutnya (atau bila itu model pertama di manifest).
#
# Folder bawaan: `models` di sebelah skrip ini. Di Linux (/opt) dan macOS (/Applications)
# folder itu milik root, jadi jalankan dengan sudo bila perlu. Unduhan bisa dilanjutkan bila
# terputus. ESAS_LLM_URL mengganti alamat unduhan (misalnya cermin internal); ukuran dan
# SHA-256 tetap diperiksa, dan layanan memeriksanya lagi setiap kali memuat model.
set -eu

fail() { echo "GAGAL: $*" >&2; exit 1; }

CHOICE="${ESAS_LLM:-@DEFAULT@}"
case "$CHOICE" in
@CASES@
  *) fail "model tidak dikenal: $CHOICE (pilihan: @CHOICES@)" ;;
esac
URL="${ESAS_LLM_URL:-$URL}"

HERE="$(cd "$(dirname "$0")" && pwd)"
DIR="${1:-$HERE/models}"
DEST="$DIR/$FILE"
PART="$DEST.part"

size_of() { wc -c < "$1" | tr -d ' '; }

sha_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  else fail "sha256sum atau shasum tidak ditemukan"
  fi
}

verified() { [ -f "$1" ] && [ "$(size_of "$1")" = "$SIZE" ] && [ "$(sha_of "$1")" = "$SHA256" ]; }

[ -d "$DIR" ] || fail "folder model tidak ada: $DIR"
[ -w "$DIR" ] || fail "folder model tidak bisa ditulis: $DIR (coba dengan sudo)"
command -v curl >/dev/null 2>&1 || fail "curl tidak ditemukan"

if verified "$DEST"; then
  echo "Model bahasa sudah terpasang dan sah: $DEST"
  exit 0
fi

echo "Mengunduh $NAME: $FILE ($SIZE byte) dari $URL"
# Berkas sementara yang sudah lengkap tidak diminta lagi (curl -C akan menjawab 416).
if [ ! -f "$PART" ] || [ "$(size_of "$PART")" != "$SIZE" ]; then
  curl -fL --retry 5 --retry-delay 5 -C - -o "$PART" "$URL" || fail "unduhan gagal; jalankan lagi untuk melanjutkan"
fi

[ "$(size_of "$PART")" = "$SIZE" ] || fail "ukuran tidak cocok (diterima $(size_of "$PART"), seharusnya $SIZE); hapus $PART dan ulangi"
[ "$(sha_of "$PART")" = "$SHA256" ] || { rm -f "$PART"; fail "SHA-256 tidak cocok; berkas dihapus, ulangi"; }

mv "$PART" "$DEST"
echo "Terpasang: $DEST"
echo "Mulai ulang layanan; chatbot memuat model saat pertanyaan pertama."
echo "Bila ini bukan model pertama di manifest, isi FSA_CHAT_MODEL=$NAME di esas.env."
