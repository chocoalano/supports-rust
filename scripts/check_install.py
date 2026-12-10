#!/usr/bin/env python3
"""Uji aplikasi yang sudah terpasang, lewat jendela kontrol dalam mode terminal.

  check_install.py --panel <path esas-panel> --config <path esas.env> [--control <panel uji>]

belum menyala -> start -> Swagger -> transkripsi nyata -> chatbot tanpa model bahasa -> log pemakaian -> restart -> stop
(-> buka jendela bila --window). `--config` adalah berkas yang dibuat panel; API key dan port
dibaca dari sana. Installer tidak membawa model bahasa, jadi chatbot harus mengatakannya;
jawaban chatbot yang nyata diuji smoke.py.

Start, stop, dan restart meminta password, dibaca panel dari ESAS_PASSWORD. Password asli
tidak ada di repositori, jadi CI membangun panel kedua dengan password uji (`--control`)
yang diletakkan di sebelah panel terpasang; panel terpasang harus menolak password uji itu.
"""

import argparse
import os
import socket
import subprocess
import time
import urllib.request
from pathlib import Path

from smoke import annotate, check, multipart, request, without_language_model

ROOT = Path(__file__).resolve().parent.parent


def settings(config: Path) -> dict[str, str]:
    lines = config.read_text(encoding="utf-8").splitlines()
    return dict(line.split("=", 1) for line in lines if "=" in line and not line.startswith("#"))


def service_log(config: Path) -> str:
    try:
        return Path(settings(config)["FSA_LOG_FILE"]).read_text(encoding="utf-8", errors="replace")[-1500:]
    except (OSError, KeyError):
        return "(log layanan tidak ada)"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--panel", type=Path, required=True)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--control", type=Path, help="panel ber-password uji untuk start/stop/restart")
    parser.add_argument("--window", action="store_true", help="pastikan jendela kontrol bisa dibuka (butuh layar atau xvfb)")
    args = parser.parse_args()
    log: list[str] = []

    def panel(command: str, expect: int = 0, program: Path | None = None) -> str:
        program = program or args.control or args.panel
        began = time.monotonic()
        result = subprocess.run([str(program), command], capture_output=True, text=True, errors="replace",
                                stdin=subprocess.DEVNULL, timeout=600)
        said = (result.stdout + result.stderr).strip()
        log.append(f"{command}: exit {result.returncode} dalam {time.monotonic() - began:.1f} dtk {said}")
        print(log[-1], flush=True)
        check((result.returncode == 0) == (expect == 0), f"`{command}` keluar {result.returncode}: {said}")
        return said

    try:
        panel("--version", program=args.panel)
        # Pemasangan tidak boleh menyalakan layanan sendiri.
        panel("status", expect=1, program=args.panel)
        if args.control:
            said = panel("start", expect=1, program=args.panel)
            check("Password salah" in said, f"panel terpasang menerima password uji: {said}")
        panel("start")
        values = settings(args.config)
        key = values["FSA_API_KEYS"].split(":", 1)[1]
        port = int(values["FSA_LISTEN_ADDR"].rsplit(":", 1)[1])
        base = f"http://127.0.0.1:{port}"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(f"{base}/docs/", timeout=60) as r:
            check(r.status == 200 and b"swagger-ui" in r.read(), "halaman Swagger tidak ada")
        status, spec = request(f"{base}/openapi.json")
        check(status == 200 and "/api/v1/speech/transcribe" in spec["paths"], "openapi.json tidak sah")
        body, headers = multipart(ROOT / "tests" / "fixtures" / "id-16k.wav", {"language": "id"})
        headers["X-API-Key"] = key
        status, answer = request(f"{base}/api/v1/speech/transcribe", body, headers)
        check(status == 200 and "rumah" in answer["text"].lower(), f"transkripsi: HTTP {status} {answer}")
        print("chatbot:", without_language_model(f"{base}/api/v1", key))
        usage = Path(values["FSA_LOG_FILE"]).with_name("penggunaan.csv")
        deadline = time.monotonic() + 30
        while not (usage.is_file() and len(usage.read_text(encoding="utf-8").splitlines()) >= 2):
            check(time.monotonic() < deadline, f"log pemakaian tidak terisi: {usage}")
            time.sleep(1)
        print("pemakaian:", usage.read_text(encoding="utf-8").splitlines()[-1])
        panel("restart")
        panel("status")
        panel("stop")
        deadline = time.monotonic() + 30
        while True:
            with socket.socket() as s:
                if s.connect_ex(("127.0.0.1", port)) != 0:
                    break
            check(time.monotonic() < deadline, "port masih terbuka sesudah stop")
            time.sleep(0.5)
        panel("status", expect=1)
        if args.window:
            window = subprocess.Popen([str(args.panel)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            try:
                said, _ = window.communicate(timeout=20)
                raise AssertionError(f"jendela tertutup sendiri (exit {window.returncode}): {said.decode(errors='replace')[-1500:]}")
            except subprocess.TimeoutExpired:
                print("jendela: masih terbuka setelah 20 dtk")
                window.kill()
                window.communicate()
    except BaseException as e:
        if os.environ.get("GITHUB_ACTIONS"):
            annotate(f"{type(e).__name__}: {e}\n" + "\n".join(log) + f"\n{service_log(args.config)}")
        else:
            print(service_log(args.config))
        raise
    print("INSTALASI LULUS")


if __name__ == "__main__":
    main()
