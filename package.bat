@echo off
rem package.bat - compila y empaqueta ALEJA Tool en un zip para distribuir.
rem Uso (en Windows, desde la raiz del repo):
rem   package.bat
rem Compila primero (cargo build --release --target
rem x86_64-pc-windows-gnu; build.rs descarga los assets la primera
rem vez) y luego empaqueta. Produce ALEJA-Tool.zip junto al script, con:
rem   aleja-tool.exe
rem   libusb-1.0.dll   (para rusb: el transporte MTK por filtro libusb-win32)
rem   mtk-da\...         (11 archivos: da\ + payloads\)
rem   platform-tools\... (adb.exe, fastboot.exe + 2 DLLs)
rem El .exe busca esas carpetas junto a el; sin ellas no arrancan
rem los flujos que las necesitan (el error dice que fichero y
rem donde se busco). Los .ok de build.rs no van en el zip.
rem La DLL es libusb 1.0.30 (LGPL 2.1), de
rem https://github.com/libusb/libusb/releases/tag/v1.0.30
rem (MinGW64/dll/libusb-1.0.dll del 7z oficial).
rem Equivalente en cmd de package.ps1; mantener ambos sincronizados.

setlocal EnableDelayedExpansion

rem Compila primero: el zip sale del build recien hecho.
rem El build cruzado a GNU necesita el target instalado; si falta, se instala solo.
rustup target list --installed 2>nul | findstr /C:"x86_64-pc-windows-gnu" >nul
if errorlevel 1 (
  echo Instalando el target x86_64-pc-windows-gnu con rustup target add ...
  rustup target add x86_64-pc-windows-gnu
  if errorlevel 1 (
    echo No se pudo instalar el target x86_64-pc-windows-gnu
    exit /b 1
  )
)
echo Compilando: cargo build --release --target x86_64-pc-windows-gnu ...
cargo build --release --target x86_64-pc-windows-gnu
if errorlevel 1 (
  echo La compilacion fallo
  exit /b 1
)

set "ROOT=%~dp0"
set "EXE=%ROOT%target\x86_64-pc-windows-gnu\release\aleja-tool.exe"
set "LIBUSB=%ROOT%assets\libusb\libusb-1.0.dll"
set "MTKDIR=%ROOT%assets\mtk-da"
set "PTDIR=%ROOT%assets\platform-tools"

if not exist "%EXE%" (
  echo No esta el ejecutable: %EXE% (compila primero: cargo build --release --target x86_64-pc-windows-gnu)
  exit /b 1
)
if not exist "%LIBUSB%" (
  echo No esta libusb-1.0.dll: %LIBUSB% (bajala de https://github.com/libusb/libusb/releases/download/v1.0.30/libusb-1.0.30.7z, MinGW64/dll/libusb-1.0.dll)
  exit /b 1
)
if not exist "%MTKDIR%" (
  echo No esta la carpeta MTK: %MTKDIR% (la descarga build.rs en la primera compilacion)
  exit /b 1
)
if not exist "%PTDIR%" (
  echo No esta la carpeta platform-tools: %PTDIR% (la descarga build.rs en la primera compilacion)
  exit /b 1
)

set MTKCOUNT=0
for /R "%MTKDIR%" %%F in (*) do (
  if /I not "%%~nxF"==".ok" set /A MTKCOUNT+=1
)
if not "%MTKCOUNT%"=="11" (
  echo mtk-da/ trae %MTKCOUNT% ficheros, se esperaban 11 - borra assets\mtk-da y recompila para que build.rs los vuelva a bajar
  exit /b 1
)
set PTCOUNT=0
for /R "%PTDIR%" %%F in (*) do (
  if /I not "%%~nxF"==".ok" set /A PTCOUNT+=1
)
if not "%PTCOUNT%"=="4" (
  echo platform-tools/ trae %PTCOUNT% ficheros, se esperaban 4 - borra assets\platform-tools y recompila
  exit /b 1
)

set "STAGE=%TEMP%\ALEJA-Tool-package"
if exist "%STAGE%" rmdir /S /Q "%STAGE%"
mkdir "%STAGE%"
copy /Y "%EXE%" "%STAGE%\aleja-tool.exe" >nul
copy /Y "%LIBUSB%" "%STAGE%\libusb-1.0.dll" >nul
xcopy /E /I /Y "%MTKDIR%" "%STAGE%\mtk-da" >nul
xcopy /E /I /Y "%PTDIR%" "%STAGE%\platform-tools" >nul
if exist "%STAGE%\mtk-da\.ok" del "%STAGE%\mtk-da\.ok"
if exist "%STAGE%\platform-tools\.ok" del "%STAGE%\platform-tools\.ok"

set "OUTZIP=%ROOT%ALEJA-Tool.zip"
if exist "%OUTZIP%" del "%OUTZIP%"
powershell -NoProfile -Command "Compress-Archive -Path '%STAGE%\*' -DestinationPath '%OUTZIP%'"
if errorlevel 1 (
  echo No se pudo crear el zip con Compress-Archive
  exit /b 1
)
rmdir /S /Q "%STAGE%"

for %%F in ("%OUTZIP%") do set ZSIZE=%%~zF
echo Listo: %OUTZIP% (%ZSIZE% bytes)
echo Contenido: aleja-tool.exe + libusb-1.0.dll + mtk-da/ (11 archivos) + platform-tools/ (4 archivos)
