#!/usr/bin/env python3
"""Susun arsip rilis: staging, periksa dependensi native, manifest, SBOM, lisensi, SHA256SUMS.

  package.py service [--target TRIPLE] [--out dist]   (setelah cargo build --release --locked --target)
  package.py models  [--models models]  [--out dist] [--with-llm]
  package.py installer [--target TRIPLE] [--vc-redist vc_redist.x64.exe] [--with-llm]
      Windows: setup.exe (Inno Setup), macOS: .dmg, Linux: .deb. Berisi layanan,
      jendela kontrol, runtime, dan model; butuh build `-p esas-supports-rust -p esas-panel`.

Model bahasa chatbot (Qwen, 2,7 GB) TIDAK ikut paket kecuali `--with-llm`: GGUF tidak bisa
dimampatkan dan satu berkas GitHub Release dibatasi di bawah 2 GiB. `manifest.json` tetap
memuatnya, sehingga chatbot melapor `model_not_provisioned` sampai operator menjalankan
`pasang-model-bahasa.sh` / `.ps1` (ikut paket; URL, ukuran, dan SHA-256 diambil dari
`deps/assets.lock.json`).
"""

import argparse
import datetime
import hashlib
import json
import os
import plistlib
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
        # Dipakai jendela kontrol; bagian dari Windows.
        r"^(gdi32|dwmapi|uxtheme|imm32|opengl32|comctl32|comdlg32|shlwapi|propsys|oleacc|uiautomationcore|combase|winmm|d3dcompiler_47)\.dll$",
        # Bagian dari Windows: penghitung CPU/RAM (pdh, psapi, powrprof) dan crate `windows`.
        r"^(pdh|psapi|powrprof|rpcrt4|d2d1|dwrite)\.dll$",
        # Microsoft Visual C++ Redistributable 2015-2022 x64 (diperiksa oleh periksa-prasyarat.ps1)
        r"^(vcruntime140|vcruntime140_1|msvcp140|msvcp140_1)\.dll$",
    ],
}

# Tambahan khusus llama-server: pustaka sistem yang dimintanya di tiap OS.
# libssl/libgomp di Linux dinyatakan sebagai Depends pada paket .deb.
LLAMA_ALLOWED = {
    "apple": [],
    "linux": [r"^lib(ssl|crypto)\.so\.3$", r"^libgomp\.so\.1$"],
    "windows": [r"^crypt32\.dll$"],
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


def check_binary(binary: Path, target: str, allowed: list[str] | None = None) -> dict:
    """Gagal bila ada dependensi di luar OS dasar, atau arsitektur tidak cocok."""
    report: dict = {}
    deps = dependencies(binary, target)
    patterns = ALLOWED[family(target)] + (allowed or [])
    unexpected = [d for d in deps if not any(re.search(p, d) for p in patterns)]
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


def llama_files(target: str) -> list[Path]:
    """llama-server dan pustakanya, tanpa berkas lisensi."""
    folder = ROOT / "vendor" / "llama" / target
    server = folder / ("llama-server.exe" if family(target) == "windows" else "llama-server")
    if not server.is_file():
        sys.exit(f"belum ada: {server} (jalankan fetch_assets.py runtime)")
    return [p for p in sorted(folder.iterdir()) if not p.name.startswith("LICENSE")]


def check_llama(folder: Path, target: str) -> dict:
    """Setiap pustaka yang diminta harus ada di OS atau ikut di folder yang sama."""
    names = [p.name for p in sorted(folder.iterdir())]
    local = "|".join(re.escape(n.lower() if family(target) == "windows" else n) for n in names)
    # macOS menunjuk pustaka sefolder lewat @rpath.
    prefix = "@rpath/" if family(target) == "apple" else ""
    allowed = LLAMA_ALLOWED[family(target)] + [f"^{prefix}({local})$"]
    return {f"llama/{n}": check_binary(folder / n, target, allowed) for n in names}


def cargo_packages(target: str, programs: tuple[str, ...] = (NAME,)) -> list[dict]:
    """Crate yang masuk ke binary atau build-nya untuk target ini (tanpa dev-dependencies)."""
    meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target, "--manifest-path", str(ROOT / "Cargo.toml")))
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    roots = {p["id"] for p in meta["packages"] if p["name"] in programs and p["source"] is None}
    seen, queue = set(), list(roots)
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        for dep in nodes[current]["deps"]:
            if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]):
                queue.append(dep["pkg"])
    packages = [p for p in meta["packages"] if p["id"] in seen and p["id"] not in roots]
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
    # Arsip Windows llama.cpp tidak membawa lisensinya, jadi salinannya ada di repo.
    shutil.copy(ROOT / "packaging" / "llama.cpp-LICENSE", licenses / "llama.cpp-LICENSE")
    for item in sorted((ROOT / "vendor" / "llama" / runtime_dir.name).glob("LICENSE-*")):
        shutil.copy(item, licenses / item.name)
    # LAME (pembuat MP3) ada di dalam crate-nya, di subfolder yang tidak dipindai di bawah.
    for package in packages:
        if package["name"] == "mp3lame-sys":
            for item in Path(package["manifest_path"]).parent.glob("lame-*/COPYING"):
                shutil.copy(item, licenses / "LAME-COPYING")
    notices = []
    for package in packages:
        folder = Path(package["manifest_path"]).parent
        notices.append(f"{'=' * 70}\n{package['name']} {package['version']} - {package.get('license') or 'lihat berkas'}\n")
        for item in sorted(folder.iterdir()):
            if item.is_file() and item.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
                notices.append(item.read_text(encoding="utf-8", errors="replace"))
    (licenses / "rust-crates.txt").write_text("\n".join(notices), encoding="utf-8")


def native_components(target: str, packages: list[dict]) -> list[dict]:
    """Pustaka dan program non-Rust yang ikut dikirim."""
    library = ROOT / "vendor" / "onnxruntime" / target / LOCK["onnxruntime"]["targets"][target]["install_as"]
    server = next(p for p in llama_files(target) if p.stem == "llama-server")
    _, whisper_version = whisper_source(packages)
    crate = {p["name"]: p["version"] for p in packages}
    mit = [{"license": {"id": "MIT"}}]
    return [
        {"type": "library", "name": "onnxruntime", "version": LOCK["onnxruntime"]["version"], "licenses": mit, "hashes": [{"alg": "SHA-256", "content": sha256(library)}]},
        {"type": "library", "name": "whisper.cpp", "version": whisper_version, "licenses": mit, "description": f"ditautkan statis lewat whisper-rs-sys {crate['whisper-rs-sys']} (termasuk ggml)"},
        {"type": "application", "name": "llama.cpp", "version": LOCK["llama_cpp"]["version"], "licenses": mit, "hashes": [{"alg": "SHA-256", "content": sha256(server)}], "description": "llama-server, dijalankan sebagai proses terpisah untuk jawaban chatbot"},
        {"type": "library", "name": "lame", "version": "4.0", "licenses": [{"license": {"id": "LGPL-2.0-or-later"}}], "description": f"pembuat MP3, ditautkan statis lewat mp3lame-sys {crate['mp3lame-sys']}"},
    ]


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


# GitHub Release menolak berkas sebesar ini atau lebih.
MAX_RELEASE_FILE = 2 * 1024**3


def check_size(path: Path) -> None:
    size = path.stat().st_size
    if size >= MAX_RELEASE_FILE:
        sys.exit(f"{path.name} berukuran {size / 1024**3:.2f} GiB, di atas batas 2 GiB GitHub Release; "
                 "pisahkan modelnya dari installer")


def record_sum(path: Path) -> None:
    check_size(path)
    sums = path.parent / "SHA256SUMS"
    lines = sums.read_text(encoding="utf-8").splitlines() if sums.is_file() else []
    lines = [line for line in lines if not line.endswith(f"  {path.name}")]
    lines.append(f"{sha256(path)}  {path.name}")
    sums.write_text("\n".join(sorted(lines, key=lambda l: l.split("  ", 1)[1])) + "\n", encoding="utf-8", newline="\n")


LLM_SCRIPTS = {"sh": "pasang-model-bahasa.sh", "ps1": "pasang-model-bahasa.ps1"}


def llm_entries() -> list[dict]:
    return [m for m in LOCK["models"]["release"] if m["role"] == "llm"]


def bundled(models_list: list[dict], with_llm: bool) -> list[dict]:
    """Model yang ikut paket. Model bahasa hanya bila diminta, dan hanya yang pertama (bawaan)."""
    first = next((m for m in models_list if m["role"] == "llm"), None)
    return [m for m in models_list if m["role"] != "llm" or (with_llm and m is first)]


def llm_aliases(entries: list[dict]) -> dict[str, list[str]]:
    """Nama pilihan tiap model: nama lengkap, dan bagian namanya yang unik (`4b`)."""
    parts = [m["name"].lower().split("-") for m in entries]
    result = {}
    for entry, own in zip(entries, parts):
        others = {p for other in parts if other is not own for p in other}
        result[entry["name"]] = [entry["name"], *(p for p in own if p not in others)]
    return result


def llm_cases(entries: list[dict], kind: str) -> str:
    """Cabang pemilihan model untuk templat `sh` atau `ps1`."""
    aliases = llm_aliases(entries)
    lines = []
    for entry in entries:
        names = aliases[entry["name"]]
        if kind == "sh":
            lines.append(
                f"  {'|'.join(names)}) NAME=\"{entry['name']}\"; FILE=\"{entry['file']}\"; "
                f"URL=\"{entry['source']}\"; SIZE=\"{entry['size']}\"; SHA256=\"{entry['sha256']}\" ;;"
            )
        else:
            lines.append(
                f"    {{ @({', '.join(chr(34) + n + chr(34) for n in names)}) -contains $_ }} {{ "
                f"$Name = \"{entry['name']}\"; $File = \"{entry['file']}\"; $Url = \"{entry['source']}\"; "
                f"$Size = [int64]\"{entry['size']}\"; $Sha256 = \"{entry['sha256']}\" }}"
            )
    return "\n".join(lines)


def write_llm_script(folder: Path, target: str) -> None:
    """Skrip pemasang model bahasa, dibuat dari daftar kunci supaya URL dan SHA-256 tidak bisa melenceng."""
    entries = llm_entries()
    kind = "ps1" if family(target) == "windows" else "sh"
    template = (ROOT / "packaging" / LLM_SCRIPTS[kind]).read_text(encoding="utf-8")
    aliases = llm_aliases(entries)
    short = [names[-1] if len(names) > 1 else names[0] for names in aliases.values()]
    for key, value in {"@CASES@": llm_cases(entries, kind), "@DEFAULT@": short[0], "@CHOICES@": ", ".join(short)}.items():
        template = template.replace(key, value)
    destination = folder / LLM_SCRIPTS[kind]
    destination.parent.mkdir(parents=True, exist_ok=True)
    # `sh` dan PowerShell membaca LF; Windows PowerShell 5 butuh BOM untuk UTF-8.
    destination.write_text(template, encoding="utf-8-sig" if kind == "ps1" else "utf-8", newline="\n")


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
    (stage / "llama").mkdir()
    for item in llama_files(target):
        shutil.copy2(item, stage / "llama" / item.name)
    shutil.copy(ROOT / "packaging" / "esas.env.example", stage / "esas.env.example")
    shutil.copy(ROOT / "packaging" / "BACA-DULU.md", stage / "BACA-DULU.md")
    write_llm_script(stage, target)
    if family(target) == "windows":
        shutil.copy(ROOT / "packaging" / "periksa-prasyarat.ps1", stage / "periksa-prasyarat.ps1")

    packages = cargo_packages(target)
    _, whisper_version = whisper_source(packages)
    checks = {
        binary.name: check_binary(stage / binary.name, target),
        entry["install_as"]: check_binary(stage / entry["install_as"], target),
        **check_llama(stage / "llama", target),
    }
    write_licenses(stage, runtime_dir, packages)
    crate = {p["name"]: p["version"] for p in packages}
    (stage / "sbom.cdx.json").write_text(json.dumps(sbom(packages, native_components(target, packages)), indent=2) + "\n", encoding="utf-8")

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
            "fastembed": crate["fastembed"],
            "llama_cpp": LOCK["llama_cpp"]["version"],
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


def models(source: Path, out: Path, with_llm: bool = False) -> None:
    manifest = json.loads((source / "manifest.json").read_text(encoding="utf-8"))
    included = bundled(manifest["models"], with_llm)
    for model in included:
        if sha256(source / model["file"]) != model["sha256"]:
            sys.exit(f"checksum model tidak cocok: {model['file']}")
    result = out / f"{NAME}-models-{version()}.tar.gz"
    with tarfile.open(result, "w:gz", compresslevel=1) as t:
        # Manifest-nya utuh (memuat model bahasa) walau berkasnya tidak ikut.
        for name in ["manifest.json", *(m["file"] for m in included)]:
            t.add(source / name, arcname=f"models/{name}")
        t.add(ROOT / "packaging" / "MODEL-LICENSES.md", arcname="models/MODEL-LICENSES.md")
    record_sum(result)
    print(result)


def installer_payload(folder: Path, panel_folder: Path, target: str, source_models: Path, with_llm: bool = False) -> None:
    """Isi folder program: layanan, runtime, llama-server, model, lisensi; jendela kontrol di `panel_folder`."""
    exe = ".exe" if family(target) == "windows" else ""
    release = ROOT / "target" / target / "release"
    entry = LOCK["onnxruntime"]["targets"][target]
    runtime_dir = ROOT / "vendor" / "onnxruntime" / target
    copies = [
        (release / f"esas-supports{exe}", folder / f"esas-supports{exe}"),
        (release / f"esas-panel{exe}", panel_folder / f"esas-panel{exe}"),
        (runtime_dir / entry["install_as"], folder / entry["install_as"]),
    ]
    models_manifest = json.loads((source_models / "manifest.json").read_text(encoding="utf-8"))
    included = bundled(models_manifest["models"], with_llm)
    for model in included:
        if sha256(source_models / model["file"]) != model["sha256"]:
            sys.exit(f"checksum model tidak cocok: {model['file']}")
    for name in ["manifest.json", *(m["file"] for m in included)]:
        copies.append((source_models / name, folder / "models" / name))
    copies.append((ROOT / "packaging" / "MODEL-LICENSES.md", folder / "models" / "MODEL-LICENSES.md"))
    copies.extend((item, folder / "llama" / item.name) for item in llama_files(target))
    for source, destination in copies:
        if not source.is_file():
            sys.exit(f"belum ada: {source}")
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    for _, destination in copies[:3]:
        check_binary(destination, target)
    check_llama(folder / "llama", target)
    write_llm_script(folder, target)
    packages = cargo_packages(target, (NAME, "esas-panel"))
    write_licenses(folder, runtime_dir, packages)
    (folder / "sbom.cdx.json").write_text(json.dumps(sbom(packages, native_components(target, packages)), indent=2) + "\n", encoding="utf-8")


WINDOWS_GENERATED = ROOT / "packaging" / "windows" / "generated"


def windows_downloads(with_llm: bool) -> list[dict]:
    """Model yang diunduh installer Windows: yang tidak ikut paket (model bahasa bawaan, model wajah).

    `dest` relatif terhadap folder program. Model bahasa pilihan (2b) tidak diunduh paksa;
    operator memasangnya sendiri dengan `pasang-model-bahasa.ps1`."""
    items = []
    llm = next(iter(llm_entries()), None)
    if llm and not with_llm:
        items.append({"url": llm["source"], "file": llm["file"], "sha256": llm["sha256"], "size": llm["size"], "dest": "models"})
    for face in LOCK["face_models"]["files"]:
        items.append({"url": face["source"], "file": face["file"], "sha256": face["sha256"], "size": face["size"], "dest": "models\\face"})
    return items


def pascal(text: str) -> str:
    return "'" + text.replace("'", "''") + "'"


def write_windows_downloads(items: list[dict]) -> None:
    """Tiga berkas sisipan untuk esas.iss, dibuat dari deps/assets.lock.json supaya URL, ukuran, dan
    SHA-256 tidak bisa melenceng dari yang dipakai layanan."""
    WINDOWS_GENERATED.mkdir(parents=True, exist_ok=True)
    # Pernyataan lisensi wajah diambil dari kode layanan, supaya yang ditulis installer persis yang diminta layanan.
    ack = re.search(r'LICENSE_ACK: &str =\s*"([^"]+)"', (ROOT / "src" / "face" / "models.rs").read_text(encoding="utf-8"))
    if not ack:
        sys.exit("LICENSE_ACK tidak ditemukan di src/face/models.rs")
    (WINDOWS_GENERATED / "models-define.inc").write_text(
        f"#define ModelBytes {sum(i['size'] for i in items)}\n#define FaceAck \"{ack.group(1)}\"\n", encoding="utf-8")
    files = [
        f'Source: "{{tmp}}\\{i["file"]}"; DestDir: "{{app}}\\{i["dest"]}"; Flags: external ignoreversion skipifsourcedoesntexist'
        for i in items
    ]
    (WINDOWS_GENERATED / "models-files.inc").write_text("\n".join(files) + "\n", encoding="utf-8")

    def needed(i: dict) -> str:
        return f"not ModelValid(Dir + {pascal(chr(92) + i['dest'] + chr(92) + i['file'])}, {pascal(i['sha256'])})"

    add = [f"  if {needed(i)} then\n  begin\n    Page.Add({pascal(i['url'])}, {pascal(i['file'])}, {pascal(i['sha256'])});\n    Result := Result + 1;\n  end;" for i in items]
    silent = [f"  if {needed(i)} then\n    DownloadTemporaryFile({pascal(i['url'])}, {pascal(i['file'])}, {pascal(i['sha256'])}, nil);" for i in items]
    code = (
        "// Dibuat oleh scripts/package.py; jangan diubah tangan.\n"
        "function AddModelDownloads(Page: TDownloadWizardPage): Integer;\n"
        "var\n  Dir: String;\nbegin\n  Dir := WizardDirValue;\n  Result := 0;\n"
        + "\n".join(add) + "\nend;\n\n"
        "procedure DownloadModelsSilently;\n"
        "var\n  Dir: String;\nbegin\n  Dir := WizardDirValue;\n"
        + "\n".join(silent) + "\nend;\n"
    )
    (WINDOWS_GENERATED / "models-code.inc").write_text(code, encoding="utf-8")


def windows_installer(stage: Path, out: Path, target: str, source_models: Path, vc_redist: Path | None, with_llm: bool) -> Path:
    if not vc_redist or not vc_redist.is_file():
        sys.exit("--vc-redist wajib diisi di Windows (Microsoft Visual C++ Redistributable x64)")
    installed = stage / "app"
    installer_payload(installed, installed, target, source_models, with_llm)
    write_windows_downloads(windows_downloads(with_llm))
    program_files = Path(os.environ.get("ProgramFiles(x86)", ""))
    compiler = shutil.which("iscc") or str(program_files / "Inno Setup 6" / "ISCC.exe")
    name = f"esas-supports-{version()}-windows-x64-setup"
    subprocess.run(
        [compiler, "/Qp", f"/DVersion={version()}", f"/DStage={installed.resolve()}", f"/DVcRedist={vc_redist.resolve()}",
         f"/DOutDir={out.resolve()}", f"/DOutName={name}", str(ROOT / "packaging" / "windows" / "esas.iss")],
        check=True,
    )
    return out / f"{name}.exe"


def mac_installer(stage: Path, out: Path, target: str, source_models: Path, with_llm: bool) -> Path:
    app = stage / "dmg" / "ESAS Supports.app"
    contents = app / "Contents"
    service_dir = contents / "Resources" / "service"
    installer_payload(service_dir, contents / "MacOS", target, source_models, with_llm)
    info = {
        "CFBundleName": "ESAS Supports",
        "CFBundleIdentifier": "com.esas.supports.panel",
        "CFBundleExecutable": "esas-panel",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version(),
        "CFBundleVersion": version(),
        "LSMinimumSystemVersion": "15.0",
        "NSHighResolutionCapable": True,
    }
    with (contents / "Info.plist").open("wb") as f:
        plistlib.dump(info, f)
    # Tanda tangan ad-hoc (bukan Developer ID): wajib agar binary arm64 mau dijalankan.
    entry = LOCK["onnxruntime"]["targets"][target]
    llama = sorted((service_dir / "llama").iterdir())
    for item in (service_dir / entry["install_as"], *llama, service_dir / "esas-supports", app):
        subprocess.run(["codesign", "--force", "--sign", "-", str(item)], check=True)
    (stage / "dmg" / "Applications").symlink_to("/Applications")
    arch = "arm64" if target.startswith("aarch64") else "intel"
    result = out / f"esas-supports-{version()}-macos-{arch}.dmg"
    subprocess.run(
        ["hdiutil", "create", "-quiet", "-ov", "-volname", "ESAS Supports", "-srcfolder", str(stage / "dmg"),
         "-format", "UDZO", "-imagekey", "zlib-level=1", str(result)],
        check=True,
    )
    return result


def linux_installer(stage: Path, out: Path, target: str, source_models: Path, with_llm: bool) -> Path:
    root = stage / "root"
    installed = root / "opt" / "esas-supports"
    installer_payload(installed, installed, target, source_models, with_llm)
    (root / "usr" / "bin").mkdir(parents=True)
    (root / "usr" / "bin" / "esas-panel").symlink_to("/opt/esas-supports/esas-panel")
    desktop = root / "usr" / "share" / "applications" / "esas-supports.desktop"
    desktop.parent.mkdir(parents=True)
    shutil.copy(ROOT / "packaging" / "linux" / "esas-supports.desktop", desktop)
    size = sum(p.stat().st_size for p in root.rglob("*") if p.is_file() and not p.is_symlink()) // 1024
    control = (ROOT / "packaging" / "linux" / "control").read_text(encoding="utf-8")
    (root / "DEBIAN").mkdir()
    (root / "DEBIAN" / "control").write_text(control.replace("@VERSION@", version()).replace("@SIZE@", str(size)), encoding="utf-8")
    for item in [root, *root.rglob("*")]:
        if not item.is_symlink():
            executable = item.is_dir() or item.name in ("esas-panel", "esas-supports", "llama-server")
            item.chmod(0o755 if executable else 0o644)
    result = out / f"esas-supports_{version()}_amd64.deb"
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zgzip", "-z1", "--build", str(root), str(result)], check=True)
    return result


def installer(target: str, out: Path, source_models: Path, vc_redist: Path | None, with_llm: bool = False) -> None:
    stage = out / "staging" / f"installer-{target}"
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir(parents=True)
    kind = family(target)
    if kind == "windows":
        result = windows_installer(stage, out, target, source_models, vc_redist, with_llm)
    elif kind == "apple":
        result = mac_installer(stage, out, target, source_models, with_llm)
    else:
        result = linux_installer(stage, out, target, source_models, with_llm)
    record_sum(result)
    shutil.rmtree(stage, ignore_errors=True)
    print(result)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=["service", "models", "installer"])
    parser.add_argument("--vc-redist", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--models", type=Path, default=ROOT / "models")
    parser.add_argument("--with-llm", action="store_true", help="sertakan model bahasa (untuk paket internal; melewati batas 2 GiB GitHub)")
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.what == "models":
        models(args.models, args.out, args.with_llm)
    else:
        host = next(line.split()[1] for line in run("rustc", "-vV").splitlines() if line.startswith("host:"))
        if args.what == "installer":
            installer(args.target or host, args.out, args.models, args.vc_redist, args.with_llm)
        else:
            service(args.target or host, args.out)


if __name__ == "__main__":
    try:
        main()
    except BaseException as e:
        # Di GitHub Actions, sebabnya juga terbaca tanpa membuka log.
        if os.environ.get("GITHUB_ACTIONS") and str(e) not in ("", "0"):
            message = f"{type(e).__name__}: {e}"[-3500:].replace("%", "%25").replace("\r", "").replace("\n", "%0A")
            print(f"::error title=Paket gagal::{message}", flush=True)
        raise
