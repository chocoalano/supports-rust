#!/usr/bin/env python3
"""Susun arsip rilis: staging, periksa dependensi native, manifest, SBOM, lisensi, SHA256SUMS.

  package.py service [--target TRIPLE] [--out dist]   (setelah cargo build --release --locked --target)
  package.py models  [--models models]  [--out dist]
"""

import argparse
import datetime
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOCK = json.loads((ROOT / "deps" / "assets.lock.json").read_text(encoding="utf-8"))
NAME = "esas-supports-rust"

# Pustaka yang boleh diharapkan ada di OS target. Selain ini harus ikut dipaketkan.
ALLOWED = {
    "apple": [r"^/usr/lib/", r"^/System/Library/"],
    "linux": [r"^(linux-vdso|ld-linux-x86-64)\.so", r"^lib(c|m|dl|pthread|rt|gcc_s|stdc\+\+)\.so\.\d+$"],
    "windows": [
        r"^(kernel32|advapi32|ntdll|ws2_32|bcrypt|bcryptprimitives|userenv|ole32|oleaut32|shell32|user32|dbghelp|setupapi|dxgi|d3d12)\.dll$",
        r"^api-ms-win-.*\.dll$",
        # Microsoft Visual C++ Redistributable 2015-2022 x64 (diperiksa oleh periksa-prasyarat.ps1)
        r"^(vcruntime140|vcruntime140_1|msvcp140|msvcp140_1)\.dll$",
    ],
}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def run(*command: str) -> str:
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout


def first_line(*command: str) -> str | None:
    try:
        return run(*command).splitlines()[0].strip()
    except (OSError, subprocess.CalledProcessError, IndexError):
        return None


def version() -> str:
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    return re.search(r'^version = "([^"]+)"', text, re.M).group(1)


def commit() -> str:
    return os.environ.get("GITHUB_SHA") or first_line("git", "-C", str(ROOT), "rev-parse", "HEAD") or "unknown"


def family(target: str) -> str:
    if "apple" in target:
        return "apple"
    return "windows" if "windows" in target else "linux"


def dumpbin() -> str:
    found = shutil.which("dumpbin")
    if found:
        return found
    vswhere = Path(os.environ.get("ProgramFiles(x86)", "")) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    out = run(str(vswhere), "-latest", "-find", r"VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe")
    return out.splitlines()[0]


def dependencies(binary: Path, target: str) -> list[str]:
    kind = family(target)
    if kind == "apple":
        lines = run("otool", "-L", str(binary)).splitlines()[1:]
        names = [line.split()[0] for line in lines if line.strip()]
        # Baris pertama dylib adalah identitasnya sendiri.
        return [n for n in names if Path(n).name.split(".")[0] != binary.name.split(".")[0]]
    if kind == "linux":
        out = run("readelf", "-d", str(binary))
        return re.findall(r"\(NEEDED\).*\[(.+?)\]", out)
    out = run(dumpbin(), "/nologo", "/dependents", str(binary))
    return [line.strip().lower() for line in out.splitlines() if line.strip().lower().endswith(".dll") and line.startswith("    ")]


def check_binary(binary: Path, target: str) -> dict:
    """Gagal bila ada dependensi di luar OS dasar, atau arsitektur tidak cocok."""
    report: dict = {}
    deps = dependencies(binary, target)
    unexpected = [d for d in deps if not any(re.search(p, d) for p in ALLOWED[family(target)])]
    if unexpected:
        sys.exit(f"{binary.name} bergantung pada pustaka yang tidak dipaketkan: {unexpected}")
    report["dependencies"] = deps
    if family(target) == "apple":
        arch = run("lipo", "-archs", str(binary)).strip()
        expected = "arm64" if target.startswith("aarch64") else "x86_64"
        if arch != expected:
            sys.exit(f"{binary.name}: arsitektur {arch}, seharusnya {expected}")
        load = run("otool", "-l", str(binary))
        minimum = re.search(r"LC_BUILD_VERSION.*?minos (\S+)", load, re.S)
        report["minimum_os"] = minimum.group(1) if minimum else None
    if family(target) == "linux":
        symbols = run("objdump", "-T", str(binary))
        for label, pattern in (("glibc", r"GLIBC_(\d+(?:\.\d+)+)"), ("glibcxx", r"GLIBCXX_(\d+(?:\.\d+)+)")):
            found = re.findall(pattern, symbols)
            if found:
                report[f"max_{label}"] = max(found, key=lambda v: tuple(map(int, v.split("."))))
    return report


def cargo_packages(target: str) -> list[dict]:
    """Crate yang masuk ke binary atau build-nya untuk target ini (tanpa dev-dependencies)."""
    meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target, "--manifest-path", str(ROOT / "Cargo.toml")))
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, queue = set(), [meta["resolve"]["root"]]
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        for dep in nodes[current]["deps"]:
            if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]):
                queue.append(dep["pkg"])
    packages = [p for p in meta["packages"] if p["id"] in seen and p["id"] != meta["resolve"]["root"]]
    return sorted(packages, key=lambda p: (p["name"], p["version"]))


def whisper_source(packages: list[dict]) -> tuple[Path, str]:
    sys_crate = next(p for p in packages if p["name"] == "whisper-rs-sys")
    source = Path(sys_crate["manifest_path"]).parent / "whisper.cpp"
    cmake = (source / "CMakeLists.txt").read_text(encoding="utf-8")
    return source, re.search(r'project\("whisper\.cpp" VERSION ([0-9.]+)\)', cmake).group(1)


def write_licenses(stage: Path, runtime_dir: Path, packages: list[dict]) -> None:
    licenses = stage / "licenses"
    licenses.mkdir()
    source, _ = whisper_source(packages)
    shutil.copy(source / "LICENSE", licenses / "whisper.cpp-LICENSE")
    for item in sorted((runtime_dir / "licenses").glob("*")):
        shutil.copy(item, licenses / item.name)
    notices = []
    for package in packages:
        folder = Path(package["manifest_path"]).parent
        notices.append(f"{'=' * 70}\n{package['name']} {package['version']} - {package.get('license') or 'lihat berkas'}\n")
        for item in sorted(folder.iterdir()):
            if item.is_file() and item.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
                notices.append(item.read_text(encoding="utf-8", errors="replace"))
    (licenses / "rust-crates.txt").write_text("\n".join(notices), encoding="utf-8")


def sbom(packages: list[dict], native: list[dict]) -> dict:
    components = [
        {
            "type": "library",
            "name": p["name"],
            "version": p["version"],
            "purl": f"pkg:cargo/{p['name']}@{p['version']}",
            **({"licenses": [{"expression": p["license"].replace("/", " OR ")}]} if p.get("license") else {}),
        }
        for p in packages
    ]
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {"component": {"type": "application", "name": NAME, "version": version()}},
        "components": native + components,
    }


def archive(stage: Path, out: Path, target: str) -> Path:
    if family(target) == "windows":
        result = out / f"{stage.name}.zip"
        with zipfile.ZipFile(result, "w", zipfile.ZIP_DEFLATED) as z:
            for item in sorted(stage.rglob("*")):
                if item.is_file():
                    z.write(item, f"{stage.name}/{item.relative_to(stage).as_posix()}")
        return result
    result = out / f"{stage.name}.tar.gz"
    with tarfile.open(result, "w:gz") as t:
        t.add(stage, arcname=stage.name)
    return result


def record_sum(path: Path) -> None:
    sums = path.parent / "SHA256SUMS"
    lines = sums.read_text(encoding="utf-8").splitlines() if sums.is_file() else []
    lines = [line for line in lines if not line.endswith(f"  {path.name}")]
    lines.append(f"{sha256(path)}  {path.name}")
    sums.write_text("\n".join(sorted(lines, key=lambda l: l.split("  ", 1)[1])) + "\n", encoding="utf-8", newline="\n")


def service(target: str, out: Path) -> None:
    exe = ".exe" if family(target) == "windows" else ""
    binary = ROOT / "target" / target / "release" / f"esas-supports{exe}"
    entry = LOCK["onnxruntime"]["targets"][target]
    runtime_dir = ROOT / "vendor" / "onnxruntime" / target
    library = runtime_dir / entry["install_as"]
    for needed in (binary, library):
        if not needed.is_file():
            sys.exit(f"belum ada: {needed}")

    stage = out / "staging" / f"{NAME}-{version()}-{target}"
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir(parents=True)
    shutil.copy2(binary, stage / binary.name)
    (stage / entry["install_as"]).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(library, stage / entry["install_as"])
    shutil.copy(ROOT / "packaging" / "esas.env.example", stage / "esas.env.example")
    shutil.copy(ROOT / "packaging" / "BACA-DULU.md", stage / "BACA-DULU.md")
    if family(target) == "windows":
        shutil.copy(ROOT / "packaging" / "periksa-prasyarat.ps1", stage / "periksa-prasyarat.ps1")

    packages = cargo_packages(target)
    _, whisper_version = whisper_source(packages)
    checks = {
        binary.name: check_binary(stage / binary.name, target),
        entry["install_as"]: check_binary(stage / entry["install_as"], target),
    }
    write_licenses(stage, runtime_dir, packages)
    crate = {p["name"]: p["version"] for p in packages}
    native = [
        {"type": "library", "name": "onnxruntime", "version": LOCK["onnxruntime"]["version"], "licenses": [{"license": {"id": "MIT"}}], "hashes": [{"alg": "SHA-256", "content": sha256(library)}]},
        {"type": "library", "name": "whisper.cpp", "version": whisper_version, "licenses": [{"license": {"id": "MIT"}}], "description": f"ditautkan statis lewat whisper-rs-sys {crate['whisper-rs-sys']} (termasuk ggml)"},
    ]
    (stage / "sbom.cdx.json").write_text(json.dumps(sbom(packages, native), indent=2) + "\n", encoding="utf-8")

    manifest = {
        "service": NAME,
        "version": version(),
        "commit": commit(),
        "target": target,
        "built_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "toolchain": {
            "rustc": first_line("rustc", "--version"),
            "cmake": first_line("cmake", "--version"),
            "c_compiler": first_line("cc", "--version"),
        },
        "build_flags": {k: v for k, v in re.findall(r'^(\w+) = "([^"]*)"', (ROOT / ".cargo" / "config.toml").read_text(encoding="utf-8"), re.M)},
        "runtimes": {
            "onnxruntime": LOCK["onnxruntime"]["version"],
            "ort": crate["ort"],
            "whisper_rs": crate["whisper-rs"],
            "whisper_cpp": whisper_version,
        },
        "files": {p.relative_to(stage).as_posix(): sha256(p) for p in sorted(stage.rglob("*")) if p.is_file()},
        "native_checks": checks,
        "compatible_models": [{k: m[k] for k in ("role", "name", "version", "file", "sha256")} for m in LOCK["models"]["release"]],
    }
    (stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    result = archive(stage, out, target)
    record_sum(result)
    # Manifest dan SBOM juga tersedia di samping arsip untuk bukti rilis.
    shutil.copy(stage / "manifest.json", out / f"{stage.name}.manifest.json")
    shutil.copy(stage / "sbom.cdx.json", out / f"{stage.name}.sbom.cdx.json")
    print(result)


def models(source: Path, out: Path) -> None:
    manifest = json.loads((source / "manifest.json").read_text(encoding="utf-8"))
    for model in manifest["models"]:
        if sha256(source / model["file"]) != model["sha256"]:
            sys.exit(f"checksum model tidak cocok: {model['file']}")
    result = out / f"{NAME}-models-{version()}.tar.gz"
    with tarfile.open(result, "w:gz", compresslevel=1) as t:
        for name in ["manifest.json", *(m["file"] for m in manifest["models"])]:
            t.add(source / name, arcname=f"models/{name}")
        t.add(ROOT / "packaging" / "MODEL-LICENSES.md", arcname="models/MODEL-LICENSES.md")
    record_sum(result)
    print(result)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=["service", "models"])
    parser.add_argument("--target")
    parser.add_argument("--models", type=Path, default=ROOT / "models")
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.what == "models":
        models(args.models, args.out)
    else:
        host = next(line.split()[1] for line in run("rustc", "-vV").splitlines() if line.startswith("host:"))
        service(args.target or host, args.out)


if __name__ == "__main__":
    main()
