# Memasang model bahasa chatbot. Model ini tidak ikut installer karena ukurannya lebih dari
# batas 2 GiB satu berkas GitHub Release.
#
#   powershell -ExecutionPolicy Bypass -File pasang-model-bahasa.ps1 [-Model 2b] [-Dir <folder-models>]
#
# Pilihan -Model: @CHOICES@. Bawaan: @DEFAULT@. Model yang dipasang dipakai layanan bila
# FSA_CHAT_MODEL menyebutnya (atau bila itu model pertama di manifest).
#
# Folder bawaan: `models` di sebelah skrip ini (C:\Program Files\ESAS Supports\models), jadi
# jalankan PowerShell sebagai Administrator. $env:ESAS_LLM_URL mengganti alamat unduhan
# (misalnya cermin internal); ukuran dan SHA-256 tetap diperiksa, dan layanan memeriksanya lagi
# setiap kali memuat model.
param([string]$Model = "@DEFAULT@", [string]$Dir = (Join-Path $PSScriptRoot "models"))

$ErrorActionPreference = "Stop"
# Tanpa ini Invoke-WebRequest menggambar progres dan berkas 2,7 GB terunduh belasan kali lebih lambat.
$ProgressPreference = "SilentlyContinue"

function Fail($message) { Write-Host "GAGAL: $message"; exit 1 }

switch ($Model.ToLower()) {
@CASES@
    default { Fail "model tidak dikenal: $Model (pilihan: @CHOICES@)" }
}
if ($env:ESAS_LLM_URL) { $Url = $env:ESAS_LLM_URL }

$Dest = Join-Path $Dir $File
$Part = "$Dest.part"

function Verified($path) {
    (Test-Path $path) -and ((Get-Item $path).Length -eq $Size) -and
        ((Get-FileHash -Algorithm SHA256 $path).Hash.ToLower() -eq $Sha256)
}

if (-not (Test-Path $Dir -PathType Container)) { Fail "folder model tidak ada: $Dir" }

if (Verified $Dest) {
    Write-Host "Model bahasa sudah terpasang dan sah: $Dest"
    exit 0
}

Write-Host "Mengunduh ${Name}: $File ($Size byte) dari $Url"
try {
    Invoke-WebRequest -Uri $Url -OutFile $Part -UseBasicParsing
} catch {
    Remove-Item -Force $Part -ErrorAction SilentlyContinue
    Fail "unduhan gagal: $($_.Exception.Message). Bila 'Access denied', jalankan sebagai Administrator."
}

if ((Get-Item $Part).Length -ne $Size) {
    $got = (Get-Item $Part).Length
    Remove-Item -Force $Part
    Fail "ukuran tidak cocok (diterima $got, seharusnya $Size); ulangi"
}
if ((Get-FileHash -Algorithm SHA256 $Part).Hash.ToLower() -ne $Sha256) {
    Remove-Item -Force $Part
    Fail "SHA-256 tidak cocok; berkas dihapus, ulangi"
}

Move-Item -Force $Part $Dest
Write-Host "Terpasang: $Dest"
Write-Host "Mulai ulang layanan; chatbot memuat model saat pertanyaan pertama."
Write-Host "Bila ini bukan model pertama di manifest, isi FSA_CHAT_MODEL=$Name di esas.env."
