# Memeriksa Microsoft Visual C++ Redistributable sebelum menjalankan layanan.
$missing = @("vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll") |
    Where-Object { -not (Test-Path (Join-Path $env:SystemRoot "System32\$_")) }
if ($missing) {
    Write-Host "PRASYARAT BELUM ADA: $($missing -join ', ')"
    Write-Host "Pasang Microsoft Visual C++ Redistributable 2015-2022 (x64):"
    Write-Host "  https://aka.ms/vs/17/release/vc_redist.x64.exe"
    exit 1
}
Write-Host "Prasyarat Visual C++ tersedia. Menjalankan doctor..."
& (Join-Path $PSScriptRoot "esas-supports.exe") doctor
exit $LASTEXITCODE
