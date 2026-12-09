#!/usr/bin/env python3
"""Smoke test dari arsip yang diekstrak: --version, doctor, readiness, transkripsi, chatbot, suara, dan kuis nyata.

Arsip diekstrak ke folder berisi spasi dan karakter Unicode, dan layanan dijalankan dari
direktori kerja lain.

  smoke.py --archive dist/esas-supports-rust-<v>-<target>.tar.gz \\
           --models dist/esas-supports-rust-models-<v>.tar.gz [--llm-from models] [--offline] [--report r.json]

--offline: macOS memakai sandbox-exec, Windows memakai aturan firewall (butuh admin dan
Windows Firewall aktif).
Linux: jalankan seluruh skrip di dalam `unshare -n`; skrip memastikan jaringan benar terblokir.
"""

import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import uuid
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KEY = "smoke-key"
# fixture -> (bahasa, kata yang harus terdengar)
CASES = {
    "id-16k.wav": ("id", ["orang", "rumah", "mobil", "cedera"]),
    "id-44k-stereo.wav": ("id", ["orang", "rumah", "mobil", "cedera"]),
    "en-48k.wav": ("en", ["call", "someone", "miles", "satellite"]),
}
# Aturan dipisah per arah: `(allow network* (local ip ...))` juga meloloskan koneksi keluar.
SANDBOX = (
    "(version 1)(allow default)(deny network*)"
    '(allow network-bind (local ip "localhost:*"))'
    '(allow network-inbound (local ip "localhost:*"))'
    '(allow network-outbound (remote ip "localhost:*"))'
)
# Keluar 3 hanya bila sandbox sendiri yang menolak (EPERM), bukan karena jaringan mati.
SANDBOX_PROBE = """
import socket, sys
try:
    socket.create_connection(("1.1.1.1", 443), 5)
except PermissionError:
    sys.exit(3)
"""


def extract(archive: Path, into: Path) -> None:
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            z.extractall(into)
    else:
        with tarfile.open(archive) as t:
            t.extractall(into, filter="data")


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def request(url: str, data: bytes | None = None, headers: dict | None = None, method: str | None = None) -> tuple[int, dict]:
    # Tanpa proxy: hanya loopback.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(urllib.request.Request(url, data=data, headers=headers or {}, method=method), timeout=600) as r:
            return r.status, json.load(r)
    except urllib.error.HTTPError as e:
        return e.code, json.load(e)


def multipart(path: Path, fields: dict) -> tuple[bytes, dict]:
    boundary = uuid.uuid4().hex
    parts = [f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in fields.items()]
    parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="audio"; filename="{path.name}"\r\nContent-Type: audio/wav\r\n\r\n'.encode())
    parts += [path.read_bytes(), f"\r\n--{boundary}--\r\n".encode()]
    return b"".join(parts), {"Content-Type": f"multipart/form-data; boundary={boundary}", "X-API-Key": KEY}


def chatbot(base: str, key: str) -> dict:
    """Unggah dokumen, tanya hal yang ada dan tidak ada di dalamnya, lalu hapus dokumennya."""
    auth = {"X-API-Key": key}
    deadline = time.monotonic() + 300
    while True:
        status, listed = request(f"{base}/kb/list", headers=auth)
        if status == 200:
            break
        reason = listed.get("error", {}).get("details", {}).get("reason")
        check(reason == "loading" and time.monotonic() < deadline, f"chatbot tidak siap: HTTP {status} {listed}")
        time.sleep(0.5)

    boundary = uuid.uuid4().hex
    files = {
        "pengembalian.md": "# Pengembalian dana\n\nPengembalian dana diproses paling lambat 7 hari kerja setelah barang kami terima.",
        "jam-layanan.md": "# Jam layanan\n\nLayanan pelanggan buka Senin sampai Jumat pukul 08.00 sampai 17.00 WIB.",
    }
    body = "".join(
        f'--{boundary}\r\nContent-Disposition: form-data; name="files"; filename="{name}"\r\nContent-Type: text/markdown\r\n\r\n{text}\r\n'
        for name, text in files.items()
    )
    status, stored = request(f"{base}/kb/ingest", f"{body}--{boundary}--\r\n".encode(), {**auth, "Content-Type": f"multipart/form-data; boundary={boundary}"})
    check(status == 200 and len(stored["documents"]) == 2, f"ingest: HTTP {status} {stored}")

    def ask(message: str) -> dict:
        status, answer = request(f"{base}/chat", json.dumps({"message": message}).encode(), {**auth, "Content-Type": "application/json"})
        check(status == 200, f"chat: HTTP {status} {answer}")
        return answer

    began = time.monotonic()
    known = ask("Berapa lama pengembalian dana diproses?")
    # Jawaban pertama termasuk waktu memuat model bahasa.
    seconds = round(time.monotonic() - began, 2)
    check(known["found"] and known["sources"][0]["source"] == "pengembalian.md", f"chat tidak memakai dokumen: {known}")
    check("7" in known["answer"] or "tujuh" in known["answer"].lower(), f"jawaban tidak sesuai dokumen: {known['answer']}")
    unknown = ask("Bagaimana cara menanam padi di sawah tadah hujan?")
    check(not unknown["found"], f"pertanyaan di luar dokumen ikut dijawab: {unknown}")

    for document in stored["documents"]:
        status, answer = request(f"{base}/kb/{document['id']}", headers=auth, method="DELETE")
        check(status == 200, f"hapus dokumen: HTTP {status} {answer}")
    return {"first_answer_seconds": seconds, "answer": known["answer"], "not_found_answer": unknown["answer"]}


def without_language_model(base: str, key: str) -> dict:
    """Paket rilis tidak membawa model bahasa: chatbot harus mengatakannya, sisanya tetap jalan."""
    auth = {"X-API-Key": key}
    deadline = time.monotonic() + 300
    while True:
        status, answer = request(f"{base}/kb/list", headers=auth)
        reason = answer.get("error", {}).get("details", {}).get("reason")
        if reason != "loading" or time.monotonic() > deadline:
            break
        time.sleep(0.5)
    check(status == 503 and reason == "model_not_provisioned", f"chatbot tanpa model bahasa: HTTP {status} {answer}")
    status, answer = request(f"{base}/chat", json.dumps({"message": "halo"}).encode(), {**auth, "Content-Type": "application/json"})
    check(status == 503 and answer["error"]["details"]["reason"] == "model_not_provisioned", f"/chat: HTTP {status} {answer}")
    return {"skipped": "model bahasa tidak dipasang (sengaja)", "reason": reason}


def speech(base: str, key: str) -> dict:
    """Teks menjadi MP3 dengan mesin suara asli."""
    body = json.dumps({"text": "Paket Anda tiba pukul 14.00.", "voice": "id_female"}).encode()
    headers = {"X-API-Key": key, "Content-Type": "application/json"}
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    deadline = time.monotonic() + 300
    while True:
        began = time.monotonic()
        try:
            with opener.open(urllib.request.Request(f"{base}/speech/synthesize", data=body, headers=headers), timeout=600) as r:
                kind, audio = r.headers["Content-Type"], r.read()
                break
        except urllib.error.HTTPError as e:
            answer = json.load(e)
            reason = answer.get("error", {}).get("details", {}).get("reason")
            check(reason == "loading" and time.monotonic() < deadline, f"suara tidak siap: HTTP {e.code} {answer}")
            time.sleep(0.5)
    mp3 = audio[:3] == b"ID3" or (len(audio) > 2 and audio[0] == 0xFF and audio[1] & 0xE0 == 0xE0)
    check(kind == "audio/mpeg" and mp3 and len(audio) > 4000, f"bukan MP3: {kind}, {len(audio)} byte")
    return {"seconds": round(time.monotonic() - began, 2), "bytes": len(audio)}


def quiz(base: str, key: str) -> dict:
    """Dua soal: satu dinilai tanpa model, satu oleh model bahasa asli dengan keluaran terstruktur."""
    headers = {"X-API-Key": key, "Content-Type": "application/json"}

    def post(path: str, body: dict) -> dict:
        status, answer = request(f"{base}/{path}", json.dumps(body).encode(), headers)
        check(status == 200, f"{path}: HTTP {status} {answer}")
        return answer

    answers = {"Berapa lama pengembalian dana diproses?": ("7 hari kerja", "7 hari kerja"), "Boleh retur tanpa nota?": ("Tidak boleh.", "dilarang")}
    written = [post("trainer/questions", {"question": q, "answer": a}) for q, (a, _) in answers.items()]
    current = post("trainer/quiz", {})
    session = current["session_id"]
    verdicts = {}
    while True:
        question = current["question"]
        marked = post(f"trainer/quiz/{session}/answer", {"message": answers[question][1]})
        check(isinstance(marked["correct"], bool), f"kuis tanpa nilai: {marked}")
        verdicts[question] = marked["correct"]
        if marked["done"]:
            break
        current = marked
    check(len(verdicts) == 2 and verdicts["Berapa lama pengembalian dana diproses?"], f"nilai kuis salah: {verdicts}")
    for question in written:
        status, answer = request(f"{base}/trainer/questions/{question['id']}", headers={"X-API-Key": key}, method="DELETE")
        check(status == 200, f"hapus soal: HTTP {status} {answer}")
    return verdicts


def outbound_is_blocked() -> bool:
    try:
        socket.create_connection(("1.1.1.1", 443), timeout=5).close()
        return False
    except OSError:
        return True


def check(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def powershell(script: str, **variables: str) -> str:
    # Nilai dikirim lewat environment: path berisi spasi dan Unicode tidak perlu dikutip.
    script = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; " + script
    result = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", script], capture_output=True, text=True, errors="replace", env={**os.environ, **variables})
    check(result.returncode == 0, f"powershell: {result.stderr or result.stdout}")
    return result.stdout.strip()


def block_outbound(rule: str, program: Path) -> None:
    powershell("New-NetFirewallRule -DisplayName $env:RULE -Direction Outbound -Action Block -Program $env:PROGRAM | Out-Null", RULE=rule, PROGRAM=str(program))


def reaches_network(curl: Path) -> bool:
    return subprocess.run([str(curl), "--silent", "--max-time", "5", "--output", os.devnull, "http://1.1.1.1/"], capture_output=True).returncode == 0


def block_on_windows(rule: str, programs: list[Path], probe: Path) -> None:
    """Blokir koneksi keluar layanan, setelah terbukti aturan semacam itu benar berlaku."""
    disabled = powershell("(Get-NetFirewallProfile | Where-Object { -not $_.Enabled } | Measure-Object).Count")
    check(disabled == "0", "Windows Firewall mati di sebagian profil: aturan blokir tidak akan berlaku")
    shutil.copy(Path(os.environ["SystemRoot"]) / "System32" / "curl.exe", probe)
    check(reaches_network(probe), "kontrol gagal: jaringan tidak bisa diakses, pemblokiran tidak bisa dibuktikan")
    block_outbound(f"{rule}-uji", probe)
    check(not reaches_network(probe), "aturan firewall tidak memblokir jaringan")
    for program in programs:
        block_outbound(rule, program)


def annotate(message: str) -> None:
    """Anotasi GitHub Actions: sebab kegagalan terbaca tanpa membuka log."""
    escaped = message[-3500:].replace("%", "%25").replace("\r", "").replace("\n", "%0A")
    print(f"::error title=Smoke gagal::{escaped}", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--models", type=Path, required=True)
    parser.add_argument("--llm-from", type=Path, help="folder model sumber; bila diberikan, model bahasanya dipasang seperti operator memasangnya")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    # resolve(): nama pendek 8.3 (RUNNER~1) tidak cocok untuk aturan firewall.
    work = Path(tempfile.mkdtemp(prefix="smoke ")).resolve()
    report: dict = {"archive": args.archive.name, "offline": args.offline, "steps": {}}
    server = None
    firewall = None
    try:
        place = work / "uji paket ünïcode"
        extract(args.archive.resolve(), place)
        (package,) = [p for p in place.iterdir() if p.is_dir()]
        extract(args.models.resolve(), package)
        if args.llm_from:
            manifest = json.loads((package / "models" / "manifest.json").read_text(encoding="utf-8"))
            llm = next(m for m in manifest["models"] if m["role"] == "llm")
            shutil.copy2(args.llm_from.resolve() / llm["file"], package / "models" / llm["file"])
        exe = package / ("esas-supports.exe" if os.name == "nt" else "esas-supports")
        elsewhere = work / "kerja lain"
        elsewhere.mkdir()

        prefix: list[str] = []
        if args.offline:
            if sys.platform == "darwin":
                prefix = ["sandbox-exec", "-p", SANDBOX]
                probe = subprocess.run(prefix + [sys.executable, "-c", SANDBOX_PROBE], capture_output=True)
                check(probe.returncode == 3, "sandbox tidak memblokir jaringan")
            elif os.name == "nt":
                firewall = f"esas-smoke-{uuid.uuid4().hex[:8]}"
                block_on_windows(firewall, [exe, package / "llama" / "llama-server.exe"], place / "uji-jaringan.exe")
            else:
                check(outbound_is_blocked(), "jalankan di dalam `unshare -n`: jaringan keluar masih terbuka")

        env = {k: v for k, v in os.environ.items() if not k.startswith("FSA_")}
        port = free_port()
        env.update(FSA_API_KEYS=f"smoke:{KEY}", FSA_LISTEN_ADDR=f"127.0.0.1:{port}", FSA_STT_ALLOWED_LANGUAGES="id,en",
                   FSA_KB_DIR=str(work / "basis pengetahuan"))

        def command(*arguments: str) -> subprocess.CompletedProcess:
            return subprocess.run(prefix + [str(exe), *arguments], capture_output=True, text=True, encoding="utf-8", env=env, cwd=elsewhere, timeout=600)

        result = command("--version")
        check(result.returncode == 0, f"--version: {result.stderr}")
        report["steps"]["version"] = result.stdout.strip()

        result = command("doctor", "--json")
        check(result.returncode == 0, f"doctor gagal: {result.stdout}\n{result.stderr}")
        report["steps"]["doctor"] = json.loads(result.stdout)

        log = (work / "serve.log").open("w+", encoding="utf-8")
        started = time.monotonic()
        server = subprocess.Popen(prefix + [str(exe), "serve"], stdout=log, stderr=log, env=env, cwd=elsewhere)
        base = f"http://127.0.0.1:{port}/api/v1"
        while True:
            check(server.poll() is None, "serve berhenti sebelum siap")
            check(time.monotonic() - started < 300, "tidak pernah siap")
            try:
                status, _ = request(f"{base}/speech/ready")
                if status == 200:
                    break
            except (urllib.error.URLError, ConnectionError):
                pass
            time.sleep(0.2)
        report["steps"]["ready_seconds"] = round(time.monotonic() - started, 2)
        check(request(f"{base}/health")[0] == 200, "health gagal")

        transcripts = {}
        for name, (language, words) in CASES.items():
            body, headers = multipart(ROOT / "tests" / "fixtures" / name, {"language": language, "include_segments": "true"})
            began = time.monotonic()
            status, answer = request(f"{base}/speech/transcribe", body, headers)
            check(status == 200, f"{name}: HTTP {status} {answer}")
            heard = answer["text"].lower()
            missing = [w for w in words if w not in heard]
            check(len(missing) <= 1, f"{name}: kata tidak terdengar {missing}")
            check(answer["segments"] and answer["segments"][-1]["end"] <= answer["duration_seconds"] + 0.001, f"{name}: segmen tidak sah")
            transcripts[name] = {"seconds": round(time.monotonic() - began, 2), "audio_seconds": answer["duration_seconds"]}
        report["steps"]["transcriptions"] = transcripts
        if args.llm_from:
            report["steps"]["chatbot"] = chatbot(base, KEY)
            report["steps"]["speech"] = speech(base, KEY)
            report["steps"]["quiz"] = quiz(base, KEY)
        else:
            report["steps"]["chatbot"] = without_language_model(base, KEY)
            report["steps"]["speech"] = speech(base, KEY)
            report["steps"]["quiz"] = {"skipped": "membutuhkan model bahasa"}

        log.flush()
        log.seek(0)
        written = log.read().lower()
        for _, (_, words) in CASES.items():
            check(not all(w in written for w in words), "log memuat transkrip")
        check("tadah hujan" not in written, "log memuat pertanyaan pelanggan")
        report["result"] = "lulus"
    except BaseException as e:
        report["result"] = "gagal"
        report["error"] = str(e)
        log_file = work / "serve.log"
        tail = log_file.read_text(encoding="utf-8", errors="replace")[-4000:] if log_file.is_file() else ""
        print(tail, file=sys.stderr)
        if os.environ.get("GITHUB_ACTIONS"):
            annotate(f"{type(e).__name__}: {e}\nlangkah selesai: {list(report['steps'])}\n{tail[-1500:]}")
        raise
    finally:
        if server and server.poll() is None:
            server.terminate()
            server.wait(timeout=60)
        if firewall:
            subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", f"Remove-NetFirewallRule -DisplayName '{firewall}*'"], check=False)
        if args.report:
            args.report.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        shutil.rmtree(work, ignore_errors=True)
    print(json.dumps({k: v for k, v in report["steps"].items() if k != "doctor"}, indent=2))
    print("SMOKE LULUS")


if __name__ == "__main__":
    main()
