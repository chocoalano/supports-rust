#!/bin/bash
# Pasang .deb di runner Ubuntu, jalankan alur lengkap lewat systemd pengguna, lalu hapus.
#   check_deb.sh <folder berisi .deb> <panel ber-password uji>   (ESAS_PASSWORD = password uji)
set -eo pipefail

trap 'echo "::error title=Pasang .deb gagal::baris $LINENO: $BASH_COMMAND"' ERR

sudo apt-get update -qq
sudo apt-get install -y -qq xvfb "./$(ls "$1"/*.deb)" > apt.log 2>&1 || {
  echo "::error title=apt gagal::$(tail -n 20 apt.log | sed 's/%/%25/g' | awk '{printf "%s%%0A", $0}')"
  exit 1
}

# Runner tidak punya sesi login: linger menyalakan systemd milik pengguna.
sudo loginctl enable-linger "$(id -un)"
export XDG_RUNTIME_DIR="/run/user/$(id -u)"
for _ in $(seq 30); do
  systemctl --user show-environment > /dev/null 2>&1 && break
  sleep 1
done

sudo install -m 0755 "$2" /opt/esas-supports/esas-panel-uji

xvfb-run -a python3 scripts/check_install.py \
  --panel /opt/esas-supports/esas-panel \
  --control /opt/esas-supports/esas-panel-uji \
  --config "$HOME/.config/esas-supports/esas.env" \
  --window

sudo rm /opt/esas-supports/esas-panel-uji
sudo apt-get remove -y -qq esas-supports > /dev/null
test ! -e /opt/esas-supports/esas-supports
rm -rf "$HOME/.config/esas-supports"
