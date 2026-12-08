#!/usr/bin/env python3
"""Ambil klip berlabel Indonesia dan Inggris dari FLEURS (CC-BY 4.0) untuk evaluasi pilot.

Arsip dibaca secara streaming dan berhenti setelah jumlah klip terpenuhi.
Hasil: <out>/<id>.wav dan <out>/corpus.tsv (file, bahasa, teks rujukan).

  fetch_corpus.py [--per-language 20] [--out corpus]
"""

import argparse
import tarfile
import urllib.request
from pathlib import Path

REVISION = "70bb2e84b976b7e960aa89f1c648e09c59f894dd"
BASE = f"https://huggingface.co/datasets/google/fleurs/resolve/{REVISION}/data"
CONFIGS = {"id": "id_id", "en": "en_us"}


def labels(config: str) -> dict[str, tuple[str, str]]:
    """nama file -> (id kalimat, teks rujukan mentah)."""
    with urllib.request.urlopen(f"{BASE}/{config}/dev.tsv", timeout=120) as response:
        text = response.read().decode("utf-8")
    rows = (line.split("\t") for line in text.splitlines())
    return {r[1]: (r[0], r[2]) for r in rows if len(r) > 2}


def fetch(language: str, config: str, count: int, out: Path) -> list[str]:
    known = labels(config)
    lines: list[str] = []
    sentences: set[str] = set()
    with urllib.request.urlopen(f"{BASE}/{config}/audio/dev.tar.gz", timeout=120) as response:
        with tarfile.open(fileobj=response, mode="r|gz") as archive:
            for member in archive:
                name = member.name.rsplit("/", 1)[-1]
                if not member.isfile() or name not in known:
                    continue
                sentence, reference = known[name]
                if sentence in sentences:
                    continue
                sentences.add(sentence)
                target = f"{language}-{len(lines) + 1:02d}.wav"
                (out / target).write_bytes(archive.extractfile(member).read())
                lines.append(f"{target}\t{language}\t{reference}\tfleurs/{config}/dev/{name}")
                if len(lines) == count:
                    break
    if len(lines) < count:
        raise SystemExit(f"hanya {len(lines)} klip tersedia untuk {language}")
    print(f"{language}: {count} klip")
    return lines


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--per-language", type=int, default=20)
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent.parent / "corpus")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    lines = [line for language, config in CONFIGS.items() for line in fetch(language, config, args.per_language, args.out)]
    (args.out / "corpus.tsv").write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
