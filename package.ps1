# package.ps1 — empaqueta ALEJA Tool en un zip para distribuir.
#
# Uso (en Windows, desde la raíz del repo, tras compilar):
#   cargo build --release --target x86_64-pc-windows-gnu
#   .\package.ps1
#
# Produce ALEJA-Tool.zip junto al script, con:
#   aleja-tool.exe
#   mtk-da\...         (11 archivos: da\ + payloads\)
#   platform-tools\... (adb.exe, fastboot.exe + 2 DLLs)
#
# El .exe busca esas carpetas junto a él; sin ellas no arrancan
# los flujos que las necesitan (el error dice qué fichero y
# dónde se buscó). Los .ok de build.rs no van en el zip.

param(
    [string]$OutZip = "ALEJA-Tool.zip"
)

$ErrorActionPreference = "Stop"

$root = $PSScriptRoot
$exe = Join-Path $root "target\x86_64-pc-windows-gnu\release\aleja-tool.exe"
$mtkDir = Join-Path $root "assets\mtk-da"
$ptDir = Join-Path $root "assets\platform-tools"

if (-not (Test-Path $exe)) {
    throw "No está el ejecutable: $exe (compila primero: cargo build --release --target x86_64-pc-windows-gnu)"
}
if (-not (Test-Path $mtkDir)) {
    throw "No está la carpeta MTK: $mtkDir (la descarga build.rs en la primera compilación)"
}
if (-not (Test-Path $ptDir)) {
    throw "No está la carpeta platform-tools: $ptDir (la descarga build.rs en la primera compilación)"
}

$mtkFiles = Get-ChildItem -Recurse -File $mtkDir | Where-Object { $_.Name -ne ".ok" }
if ($mtkFiles.Count -ne 11) {
    throw "mtk-da/ trae $($mtkFiles.Count) ficheros, se esperaban 11 — borra assets\mtk-da y recompila para que build.rs los vuelva a bajar"
}
$ptFiles = Get-ChildItem -Recurse -File $ptDir | Where-Object { $_.Name -ne ".ok" }
if ($ptFiles.Count -ne 4) {
    throw "platform-tools/ trae $($ptFiles.Count) ficheros, se esperaban 4 — borra assets\platform-tools y recompila"
}

$stage = Join-Path $env:TEMP "ALEJA-Tool-package"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item -Path $exe -Destination (Join-Path $stage "aleja-tool.exe")
Copy-Item -Recurse -Path $mtkDir -Destination (Join-Path $stage "mtk-da")
Copy-Item -Recurse -Path $ptDir -Destination (Join-Path $stage "platform-tools")
Remove-Item -Path (Join-Path $stage "mtk-da\.ok") -ErrorAction SilentlyContinue
Remove-Item -Path (Join-Path $stage "platform-tools\.ok") -ErrorAction SilentlyContinue

$outPath = Join-Path $root $OutZip
if (Test-Path $outPath) { Remove-Item -Force $outPath }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $outPath
Remove-Item -Recurse -Force $stage

$zip = Get-Item $outPath
Write-Host "Listo: $outPath ($([math]::Round($zip.Length / 1MB, 1)) MB)"
Write-Host "Contenido: aleja-tool.exe + mtk-da/ (11 archivos) + platform-tools/ (4 archivos)"
