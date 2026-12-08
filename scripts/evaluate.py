#!/usr/bin/env python3
"""Ukur WER, real-time factor, latensi p95, tingkat keberhasilan, dan peak RSS (NFR-02..04).

Bekerja terhadap layanan mana pun dengan kontrak POST /api/v1/speech/transcribe, jadi
layanan lama dan layanan Rust diukur dengan korpus dan normalisasi teks yang sama.

  FSA_EVAL_API_KEY=... evaluate.py --url http://127.0.0.1:8002 [--corpus corpus/corpus.tsv]
                                   [--concurrency 1] [--pid PID] [--report hasil.json]

Normalisasi teks: NFKC, huruf kecil, pemisah ribuan pada angka dihapus, tanda baca dibuang.
Angka yang ditulis sebagai kata tidak disamakan dengan digit.
"""

import argparse
import json
import math
import os
import platform
import re
import subprocess
import sys
import threading
import time
import unicodedata
import urllib.error
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def normalise(text: str) -> list[str]:
    text = unicodedata.normalize("NFKC", text).lower()
    text = re.sub(r"(?<=\d)[.,](?=\d{3}\b)", "", text)
    text = re.sub(r"[^\w\s]", " ", text)
    return text.replace("_", " ").split()


def edit_distance(reference: list[str], heard: list[str]) -> int:
    row = list(range(len(heard) + 1))
    for i, word in enumerate(reference, 1):
        previous, row[0] = row[0], i
        for j, other in enumerate(heard, 1):
            previous, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, previous + (word != other))
    return row[-1]


def percentile(values: list[float], fraction: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(0, math.ceil(fraction * len(ordered)) - 1)]


def transcribe(url: str, key: str, path: Path, language: str) -> tuple[int, dict, float]:
    boundary = uuid.uuid4().hex
    body = b"".join([
        f'--{boundary}\r\nContent-Disposition: form-data; name="language"\r\n\r\n{language}\r\n'.encode(),
        f'--{boundary}\r\nContent-Disposition: form-data; name="audio"; filename="{path.name}"\r\nContent-Type: audio/wav\r\n\r\n'.encode(),
        path.read_bytes(),
        f"\r\n--{boundary}--\r\n".encode(),
    ])
    request = urllib.request.Request(f"{url}/api/v1/speech/transcribe", data=body, headers={"Content-Type": f"multipart/form-data; boundary={boundary}", "X-API-Key": key})
    started = time.monotonic()
    try:
        with urllib.request.urlopen(request, timeout=3600) as response:
            return response.status, json.load(response), time.monotonic() - started
    except urllib.error.HTTPError as e:
        return e.code, json.load(e), time.monotonic() - started


class PeakMemory(threading.Thread):
    """RSS (Linux/macOS) atau peak working set (Windows) proses layanan."""

    def __init__(self, pid: int):
        super().__init__(daemon=True)
        self.pid, self.peak_mib, self.done = pid, 0.0, threading.Event()
        self.metric = "peak working set" if os.name == "nt" else "RSS (sampel tiap 100 ms)"

    def read(self) -> float:
        if os.name == "nt":
            out = subprocess.run(["powershell", "-NoProfile", "-Command", f"(Get-Process -Id {self.pid}).PeakWorkingSet64"], capture_output=True, text=True)
            return int(out.stdout.strip() or 0) / 1048576
        out = subprocess.run(["ps", "-o", "rss=", "-p", str(self.pid)], capture_output=True, text=True)
        return int(out.stdout.strip() or 0) / 1024

    def run(self) -> None:
        while not self.done.wait(0.1):
            self.peak_mib = max(self.peak_mib, self.read())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--url", required=True)
    parser.add_argument("--corpus", type=Path, default=ROOT / "corpus" / "corpus.tsv")
    parser.add_argument("--concurrency", type=int, default=1)
    parser.add_argument("--pid", type=int)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    key = os.environ.get("FSA_EVAL_API_KEY") or sys.exit("set FSA_EVAL_API_KEY")

    clips = [line.split("\t")[:3] for line in args.corpus.read_text(encoding="utf-8").splitlines() if line.strip()]
    folder = args.corpus.parent

    # Permintaan pertama dilaporkan terpisah (cold start / warm-up).
    status, _, cold = transcribe(args.url, key, folder / clips[0][0], clips[0][1])
    if status != 200:
        sys.exit(f"warm-up gagal: HTTP {status}")

    memory = PeakMemory(args.pid) if args.pid else None
    if memory:
        memory.start()
    with ThreadPoolExecutor(args.concurrency) as pool:
        results = list(pool.map(lambda c: (c, transcribe(args.url, key, folder / c[0], c[1])), clips))
    if memory:
        memory.done.set()
        memory.join()

    languages: dict = {}
    for (name, language, reference), (status, answer, elapsed) in results:
        bucket = languages.setdefault(language, {"clips": 0, "failed": 0, "errors": 0, "words": 0, "latency": [], "rtf": []})
        bucket["clips"] += 1
        words = normalise(reference)
        if status != 200:
            bucket["failed"] += 1
            bucket["errors"] += len(words)
            bucket["words"] += len(words)
            continue
        bucket["errors"] += edit_distance(words, normalise(answer["text"]))
        bucket["words"] += len(words)
        bucket["latency"].append(elapsed)
        bucket["rtf"].append(elapsed / answer["duration_seconds"])

    report = {
        "url": args.url,
        "host": {"system": platform.platform(), "cpu": platform.processor() or platform.machine(), "logical_cpus": os.cpu_count()},
        "concurrency": args.concurrency,
        "cold_request_seconds": round(cold, 2),
        "languages": {
            language: {
                "clips": b["clips"],
                "success_rate": round(1 - b["failed"] / b["clips"], 4),
                "wer_percent": round(100 * b["errors"] / b["words"], 2),
                "latency_p95_seconds": round(percentile(b["latency"], 0.95) or 0, 2),
                "rtf_p50": round(percentile(b["rtf"], 0.5) or 0, 3),
                "rtf_p95": round(percentile(b["rtf"], 0.95) or 0, 3),
            }
            for language, b in languages.items()
        },
    }
    if memory:
        report["memory"] = {"metric": memory.metric, "peak_mib": round(memory.peak_mib)}
    text = json.dumps(report, indent=2)
    print(text)
    if args.report:
        args.report.write_text(text + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
