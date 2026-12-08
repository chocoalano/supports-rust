#!/usr/bin/env python3
"""Unduh ONNX Runtime, llama.cpp, dan model rilis sesuai deps/assets.lock.json, diverifikasi SHA-256.

Dipakai di mesin build/CI (bukan di host pengguna).

  fetch_assets.py runtime [--target TRIPLE] [--out vendor/onnxruntime]
      (llama-server diletakkan di vendor/llama/TRIPLE)
  fetch_assets.py models [--out models]
"""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOCK = json.loads((ROOT / "deps" / "assets.lock.json").read_text(encoding="utf-8"))


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def download(url: str, expected: str, dest: Path) -> None:
    if dest.is_file() and sha256(dest) == expected:
        return
    print(f"mengunduh {url}", flush=True)
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_name(dest.name + ".part")
    with urllib.request.urlopen(url, timeout=120) as response, part.open("wb") as out:
        shutil.copyfileobj(response, out, 1 << 20)
    actual = sha256(part)
    if actual != expected:
        part.unlink()
        sys.exit(f"checksum tidak cocok untuk {dest.name}: {actual}")
    part.replace(dest)


def host_target() -> str:
    out = subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True).stdout
    return next(line.split()[1] for line in out.splitlines() if line.startswith("host:"))


def runtime(target: str, out: Path) -> None:
    entry = LOCK["onnxruntime"]["targets"].get(target)
    if entry is None:
        sys.exit(f"target tidak ada di assets.lock.json: {target}")
    archive = out / "downloads" / entry["url"].rsplit("/", 1)[1]
    download(entry["url"], entry["sha256"], archive)

    dest = out / target / entry["install_as"]
    dest.parent.mkdir(parents=True, exist_ok=True)
    member = entry["library"]
    wanted = {member, "./" + member}
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            name = next(n for n in z.namelist() if n in wanted)
            dest.write_bytes(z.read(name))
    else:
        with tarfile.open(archive) as t:
            info = next(m for m in t.getmembers() if m.name in wanted and m.isfile())
            dest.write_bytes(t.extractfile(info).read())
    dest.chmod(0o755)

    # Lisensi runtime ikut dibawa ke paket.
    top = member.split("/", 1)[0]
    for name in ("LICENSE", "ThirdPartyNotices.txt"):
        extract_member(archive, f"{top}/{name}", out / target / "licenses" / f"onnxruntime-{name}")
    print(f"ONNX Runtime {LOCK['onnxruntime']['version']} -> {dest}")


def extract_member(archive: Path, member: str, dest: Path) -> None:
    wanted = {member, "./" + member}
    dest.parent.mkdir(parents=True, exist_ok=True)
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            for name in z.namelist():
                if name in wanted:
                    dest.write_bytes(z.read(name))
    else:
        with tarfile.open(archive) as t:
            for info in t.getmembers():
                if info.name in wanted and info.isfile():
                    dest.write_bytes(t.extractfile(info).read())


def llama_wanted(name: str, is_link: bool) -> bool:
    """Hanya `llama-server`, pustaka yang dimintanya, dan lisensinya."""
    if name in ("llama-server", "llama-server.exe") or name.startswith("LICENSE"):
        return True
    # `-impl` lain milik alat baris perintah yang tidak dipakai.
    if "-impl." in name and not name.removeprefix("lib").startswith("llama-server-impl."):
        return False
    if name.endswith(".dll"):
        return True
    # Nama yang diminta pemuat pustaka: libx.so.1 atau libx.1.dylib (biasanya symlink) ...
    if re.fullmatch(r"lib[^.]+(\.so\.\d+|\.\d+\.dylib)", name):
        return True
    # ... serta pustaka tanpa nomor versi. Symlink tanpa versi hanya dipakai saat menautkan.
    return not is_link and bool(re.fullmatch(r"lib[^.]+\.(so|dylib)", name))


def llama(target: str, out: Path) -> None:
    entry = LOCK["llama_cpp"]["targets"].get(target)
    if entry is None:
        sys.exit(f"target tidak ada di assets.lock.json: {target}")
    archive = out / "downloads" / entry["url"].rsplit("/", 1)[1]
    download(entry["url"], entry["sha256"], archive)
    dest = out / target
    shutil.rmtree(dest, ignore_errors=True)
    dest.mkdir(parents=True)
    # Hanya nama berkas yang dipakai, jadi isi arsip tidak bisa menulis ke luar folder.
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            for member in z.namelist():
                name = member.rsplit("/", 1)[-1]
                if name and llama_wanted(name, False):
                    (dest / name).write_bytes(z.read(member))
    else:
        with tarfile.open(archive) as t:
            members = {m.name.rsplit("/", 1)[-1]: m for m in t.getmembers() if m.isfile() or m.issym()}
            for name, member in members.items():
                if not llama_wanted(name, member.issym()):
                    continue
                # Symlink disalin sebagai berkas biasa: zip dan installer tidak perlu symlink.
                for _ in range(8):
                    if not member.issym():
                        break
                    member = members[member.linkname]
                (dest / name).write_bytes(t.extractfile(member).read())
    server = dest / ("llama-server.exe" if "windows" in target else "llama-server")
    if not server.is_file():
        sys.exit(f"{server.name} tidak ada di {archive.name}")
    server.chmod(0o755)
    print(f"llama.cpp {LOCK['llama_cpp']['version']} -> {dest}")


def models(out: Path) -> None:
    version = next(
        line.split('"')[1]
        for line in (ROOT / "Cargo.toml").read_text(encoding="utf-8").splitlines()
        if line.startswith("version")
    )
    entries = LOCK["models"]["release"]
    for model in entries:
        download(model["source"], model["sha256"], out / model["file"])
    manifest = {
        "schema": 1,
        "compatible_service": ".".join(version.split(".")[:2]),
        "models": entries,
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"model rilis -> {out}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=["runtime", "models"])
    parser.add_argument("--target")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.what == "runtime":
        target = args.target or host_target()
        runtime(target, args.out or ROOT / "vendor" / "onnxruntime")
        llama(target, ROOT / "vendor" / "llama")
    else:
        models(args.out or ROOT / "models")


if __name__ == "__main__":
    main()
