# Windows PowerShell 5.1 needs a UTF-8 BOM to parse this file's Spanish text.
# package.ps1 — compila y empaqueta ALEJA Tool en un zip para distribuir.
#
# Uso (en Windows, desde la raíz del repo):
#   .\package.ps1
#
# Compila primero (cargo build --release; build.rs descarga
# los assets la primera vez) y luego empaqueta. Produce ALEJA-Tool.zip junto al script, con:
#   aleja-tool.exe
#   libusb-1.0.dll   (para rusb: el transporte MTK por filtro libusb-win32)
#   mtk-da\...         (81 archivos: da\ + payloads\)
#   qualcomm-firehose\... (84 loaders Firehose)
#   platform-tools\... (adb.exe, fastboot.exe + 2 DLLs)
#   libimobiledevice\... (motor iPhone: base 8 ejecutables + 6 DLLs;
#     opcional: si la carpeta no está tras compilar, revisa el aviso
#     de build.rs; el tool avisa al usar las operaciones iPhone; build.rs
#     prepara el motor de apps automáticamente. El motor
#     extendido —idevicerestore, irecovery y sus DLLs— se pone
#     a mano en assets\libimobiledevice (ver docs/iphone-engine.md)
# El zip se crea con 7z si está instalado (se busca en PATH y en
# C:\Program Files\7-Zip\7z.exe y C:\Program Files (x86)\7-Zip\7z.exe);
# si no hay 7z, con Compress-Archive.
#
# El .exe busca esas carpetas junto a él; sin ellas no arrancan
# los flujos que las necesitan (el error dice qué fichero y
# dónde se buscó). Los .ok de build.rs no van en el zip.
# La DLL es libusb 1.0.30 (LGPL 2.1), de
# https://github.com/libusb/libusb/releases/tag/v1.0.30
# (MinGW64/dll/libusb-1.0.dll del 7z oficial).

param(
    [string]$OutZip = "ALEJA-Tool.zip"
)

$ErrorActionPreference = "Stop"
$root = $PSScriptRoot

# MSVC/lib.exe puede fallar al reutilizar temporales de C:\Temp.
# Usar un TMP/TEMP aislado por ejecución reduce bloqueos compartidos.
$buildTemp = Join-Path $env:LOCALAPPDATA ("AlejaBuildTemp\" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force $buildTemp | Out-Null
$env:TMP = $buildTemp
$env:TEMP = $buildTemp
$env:TMPDIR = $buildTemp
$env:CARGO_BUILD_JOBS = "1"
trap {
    Remove-Item -Recurse -Force $buildTemp -ErrorAction SilentlyContinue
    throw $_
}

function Import-MsvcEnvironment {
    if ($env:VCINSTALLDIR -and $env:INCLUDE -and $env:LIB) {
        return
    }

    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) {
        throw "No se encontró vswhere.exe; instala Visual Studio Build Tools con C++ x64 o abre su Developer Command Prompt."
    }

    $vsInstall = & $vswhere -latest -products "*" -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath |
        Select-Object -First 1
    if ($LASTEXITCODE -ne 0 -or -not $vsInstall) {
        throw "No se encontró MSVC x64. Instala el componente C++ Build Tools de Visual Studio."
    }

    $vcvars = Join-Path $vsInstall "VC\Auxiliary\Build\vcvars64.bat"
    if (-not (Test-Path $vcvars)) {
        throw "No se encontró el inicializador de MSVC: $vcvars"
    }

    Write-Host "Inicializando MSVC x64..."
    $environment = & $env:ComSpec /d /c ('call "' + $vcvars + '" >nul && set')
    if ($LASTEXITCODE -ne 0) {
        throw "No se pudo inicializar el entorno de MSVC."
    }
    foreach ($line in $environment) {
        $separator = $line.IndexOf("=")
        if ($separator -gt 0) {
            [Environment]::SetEnvironmentVariable(
                $line.Substring(0, $separator),
                $line.Substring($separator + 1),
                "Process"
            )
        }
    }
    if (-not $env:INCLUDE -or -not $env:LIB) {
        throw "MSVC se inició sin INCLUDE o LIB; revisa la instalación de C++ Build Tools y Windows SDK."
    }
}

Import-MsvcEnvironment
$env:AWS_LC_SYS_C_STD = "11"
$env:AWS_LC_SYS_C_STD_x86_64_pc_windows_msvc = "11"
Remove-Item Env:AWS_LC_SYS_NO_ASM -ErrorAction SilentlyContinue
Remove-Item Env:AWS_LC_SYS_NO_ASM_x86_64_pc_windows_msvc -ErrorAction SilentlyContinue
Set-Location $root

# Compila primero: el zip sale del build recién hecho.
# --cap-lints allow quita los warnings del build (cargo --quiet no los
# quita); los errores siguen saliendo. Solo afecta a este crate.
Write-Host "Compilando: cargo rustc --release --bin aleja-tool -- --cap-lints allow ..."
cargo rustc --release --bin aleja-tool -- --cap-lints allow
if ($LASTEXITCODE -ne 0) {
    throw "La compilación falló (cargo rustc terminó con $LASTEXITCODE)"
}

$exe = Join-Path $root "target\release\aleja-tool.exe"
$libusbDll = Join-Path $root "assets\libusb\libusb-1.0.dll"
$mtkDir = Join-Path $root "assets\mtk-da"
$qcomDir = Join-Path $root "assets\qualcomm-firehose"
$ptDir = Join-Path $root "assets\platform-tools"
$iphoneDir = Join-Path $root "assets\libimobiledevice"
$huaweiDir = Join-Path $root "assets\huawei-bootloaders"

if (-not (Test-Path $exe)) {
    throw "No está el ejecutable: $exe (compila primero: cargo build --release)"
}
if (-not (Test-Path $libusbDll)) {
    throw "No está libusb-1.0.dll: $libusbDll (bájala de https://github.com/libusb/libusb/releases/download/v1.0.30/libusb-1.0.30.7z, MinGW64/dll/libusb-1.0.dll)"
}
if (-not (Test-Path $mtkDir)) {
    throw "No está la carpeta MTK: $mtkDir (la descarga build.rs en la primera compilación)"
}
if (-not (Test-Path $qcomDir)) {
    throw "No está la carpeta de loaders Qualcomm: $qcomDir (la descarga build.rs en la primera compilación, si el repo qualcomm-loaders existe)"
}
if (-not (Test-Path $ptDir)) {
    throw "No está la carpeta platform-tools: $ptDir (la descarga build.rs en la primera compilación)"
}
# Motor base iPhone: OPCIONAL y sin conteo fijo (el motor
# extendido no existe como unidad descargable todavía, así
# que el número de ficheros varía). Si falta, el zip sale
# sin él y el tool avisa al usar las operaciones iPhone.
if (-not (Test-Path $iphoneDir)) {
    Write-Host "Aviso: no se preparó la carpeta libimobiledevice: $iphoneDir (revisa el aviso de build.rs) — el zip saldrá sin las operaciones iPhone"
}
# Bootloaders Huawei: OPCIONAL y sin conteo fijo (los aporta
# el usuario: manifest.xml + imágenes). Si falta, el zip sale
# sin él y el tool avisa al usar las operaciones Huawei.
if (-not (Test-Path $huaweiDir)) {
    Write-Host "Aviso: no está la carpeta huawei-bootloaders: $huaweiDir (la aporta el usuario) — el zip saldrá sin las operaciones Huawei"
}

$mtkFiles = Get-ChildItem -Recurse -File $mtkDir | Where-Object { $_.Name -ne ".ok" }
if ($mtkFiles.Count -ne 81) {
    throw "mtk-da/ trae $($mtkFiles.Count) ficheros, se esperaban 81 — borra assets\mtk-da y recompila para que build.rs los vuelva a bajar"
}
$qcomFiles = Get-ChildItem -Recurse -File $qcomDir | Where-Object { $_.Name -ne ".ok" }
if ($qcomFiles.Count -ne 84) {
    throw "qualcomm-firehose/ trae $($qcomFiles.Count) ficheros, se esperaban 84 — borra assets\qualcomm-firehose y recompila para que build.rs los vuelva a bajar"
}
$ptFiles = Get-ChildItem -Recurse -File $ptDir | Where-Object { $_.Name -ne ".ok" }
if ($ptFiles.Count -ne 4) {
    throw "platform-tools/ trae $($ptFiles.Count) ficheros, se esperaban 4 — borra assets\platform-tools y recompila"
}

# Directorio temporal único por ejecución (sufijo aleatorio):
# cada empaquetado usa su propio directorio y al final limpia
# solo lo que creó esta ejecución (nunca borra un directorio
# de otro empaquetado en curso ni datos previos).
$stage = Join-Path $env:TEMP ("ALEJA-Tool-package-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
Write-Host "Directorio temporal: $stage"
New-Item -ItemType Directory -Force $stage | Out-Null
# Copiar el .exe y los assets al staging (con error si falla
# alguna copia: un zip sin ficheros no sirve).
Copy-Item -Path $exe -Destination (Join-Path $stage "aleja-tool.exe") -ErrorAction Stop
Copy-Item -Path $libusbDll -Destination (Join-Path $stage "libusb-1.0.dll") -ErrorAction Stop
Copy-Item -Recurse -Path $mtkDir -Destination (Join-Path $stage "mtk-da") -ErrorAction Stop
Copy-Item -Recurse -Path $qcomDir -Destination (Join-Path $stage "qualcomm-firehose") -ErrorAction Stop
Copy-Item -Recurse -Path $ptDir -Destination (Join-Path $stage "platform-tools") -ErrorAction Stop
if (Test-Path $iphoneDir) {
    Copy-Item -Recurse -Path $iphoneDir -Destination (Join-Path $stage "libimobiledevice") -ErrorAction Stop
}
if (Test-Path $huaweiDir) {
    Copy-Item -Recurse -Path $huaweiDir -Destination (Join-Path $stage "huawei-bootloaders") -ErrorAction Stop
}
Remove-Item -Path (Join-Path $stage "mtk-da\.ok") -ErrorAction SilentlyContinue
Remove-Item -Path (Join-Path $stage "qualcomm-firehose\.ok") -ErrorAction SilentlyContinue
Remove-Item -Path (Join-Path $stage "platform-tools\.ok") -ErrorAction SilentlyContinue
Remove-Item -Path (Join-Path $stage "libimobiledevice\.ok") -ErrorAction SilentlyContinue

$outPath = Join-Path $root $OutZip
if (Test-Path $outPath) { Remove-Item -Force $outPath }
# Zip con 7z si está instalado (más fiable que Compress-Archive);
# se busca en PATH y en la ruta por defecto de instalación.
# Si no hay 7z, Compress-Archive como antes.
$sevenZipPath = $null
$sevenZipCmd = Get-Command 7z -ErrorAction SilentlyContinue
if ($sevenZipCmd) { $sevenZipPath = $sevenZipCmd.Source }
if (-not $sevenZipPath) {
    $sevenZipDefault = "C:\Program Files\7-Zip\7z.exe"
    if (Test-Path $sevenZipDefault) { $sevenZipPath = $sevenZipDefault }
}
if (-not $sevenZipPath) {
    $sevenZipDefault86 = "C:\Program Files (x86)\7-Zip\7z.exe"
    if (Test-Path $sevenZipDefault86) { $sevenZipPath = $sevenZipDefault86 }
}
if ($sevenZipPath) {
    Write-Host "Empaquetando con 7z ..."
    & $sevenZipPath a -tzip $outPath (Join-Path $stage "*") | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "7z terminó con $LASTEXITCODE y no creó el zip"
    }
} else {
    Write-Host "7z no encontrado; empaquetando con Compress-Archive ..."
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $outPath
}
Remove-Item -Recurse -Force $stage
Remove-Item -Recurse -Force $buildTemp -ErrorAction SilentlyContinue

$zip = Get-Item $outPath
Write-Host "Listo: $outPath ($([math]::Round($zip.Length / 1MB, 1)) MB)"
Write-Host "Contenido: aleja-tool.exe + libusb-1.0.dll + mtk-da/ (81 archivos) + qualcomm-firehose/ (84 archivos) + platform-tools/ (4 archivos) + libimobiledevice/ (motor iPhone, apps si se descargaron) + huawei-bootloaders/ (si estaba)"
