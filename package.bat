@echo off
rem package.bat - compila y empaqueta ALEJA Tool en un zip para distribuir.
rem Uso (en Windows, desde la raiz del repo):
rem   package.bat
rem Compila primero (cargo build --release; build.rs descarga
rem los assets la primera vez) y luego empaqueta. Produce ALEJA-Tool.zip junto al script, con:
rem   aleja-tool.exe
rem   libusb-1.0.dll   (para rusb: el transporte MTK por filtro libusb-win32)
rem   mtk-da\...         (81 archivos: da\ + payloads\)
rem   qualcomm-firehose\... (84 loaders Firehose)
rem   platform-tools\... (adb.exe, fastboot.exe + 2 DLLs)
rem   libimobiledevice\... (motor iPhone: base 8 ejecutables + 6 DLLs;
rem     opcional: si la carpeta no esta tras compilar, revisa el aviso
rem     de build.rs; el tool avisa al usar las operaciones iPhone; build.rs
rem     prepara el motor de apps automáticamente. El motor
rem     extendido -idevicerestore, irecovery y sus DLLs- se
rem     pone a mano en assets\libimobiledevice (ver docs/iphone-engine.md)
rem   huawei-bootloaders\... (bootloaders Huawei de board
rem     software que aporta el usuario: manifest.xml +
rem     imagenes; opcional: si la carpeta no esta, el zip
rem     sale sin ella y el tool avisa al usar Huawei)
rem El zip se crea con 7z si esta instalado (se busca en PATH y en
rem C:\Program Files\7-Zip\7z.exe); si no hay 7z, con Compress-Archive.
rem El .exe busca esas carpetas junto a el; sin ellas no arrancan
rem los flujos que las necesitan (el error dice que fichero y
rem donde se busco). Los .ok de build.rs no van en el zip.
rem La DLL es libusb 1.0.30 (LGPL 2.1), de
rem https://github.com/libusb/libusb/releases/tag/v1.0.30
rem (MinGW64/dll/libusb-1.0.dll del 7z oficial).
rem Equivalente en cmd de package.ps1; mantener ambos sincronizados.

setlocal EnableDelayedExpansion

set "ROOT=%~dp0"
call :init_msvc
if errorlevel 1 exit /b 1
cd /d "%ROOT%" || (echo No se pudo entrar al repositorio: %ROOT% & exit /b 1)

rem MSVC/lib.exe puede fallar al reutilizar temporales de C:\Temp.
rem Aislar TMP/TEMP por ejecucion evita archivos .tmp bloqueados y
rem una compilacion serial evita que varios build scripts crean temporales
rem de archivo simultaneamente en instalaciones sensibles.
set "BUILD_TEMP=%LOCALAPPDATA%\AlejaBuildTemp\%RANDOM%%RANDOM%"
mkdir "%BUILD_TEMP%" >nul 2>&1 || (echo No se pudo crear el directorio temporal: %BUILD_TEMP% & exit /b 1)
set "TMP=%BUILD_TEMP%"
set "TEMP=%BUILD_TEMP%"
set "TMPDIR=%BUILD_TEMP%"
set "CARGO_BUILD_JOBS=1"

rem aws-lc-sys necesita C11 para stdalign_check.c en MSVC.
rem AWS_LC_SYS_NO_ASM no es compatible con el perfil release.
set "AWS_LC_SYS_C_STD=11"
set "AWS_LC_SYS_C_STD_x86_64_pc_windows_msvc=11"
set "AWS_LC_SYS_NO_ASM="
set "AWS_LC_SYS_NO_ASM_x86_64_pc_windows_msvc="

rem Compila primero: el zip sale del build recien hecho.
rem --cap-lints allow quita los warnings del build (cargo --quiet no los
rem quita); los errores siguen saliendo. Solo afecta a este crate.
echo Compilando: cargo rustc --release --bin aleja-tool -- --cap-lints allow ...
cargo rustc --release --bin aleja-tool -- --cap-lints allow
if errorlevel 1 (
  echo La compilacion fallo
  rmdir /S /Q "%BUILD_TEMP%" >nul 2>&1
  exit /b 1
)

set "EXE=%ROOT%target\release\aleja-tool.exe"
set "LIBUSB=%ROOT%assets\libusb\libusb-1.0.dll"
set "MTKDIR=%ROOT%assets\mtk-da"
set "QCOMDIR=%ROOT%assets\qualcomm-firehose"
set "PTDIR=%ROOT%assets\platform-tools"
set "IPHONEDIR=%ROOT%assets\libimobiledevice"
set "HUAWEIDIR=%ROOT%assets\huawei-bootloaders"

if not exist "%EXE%" (
  echo No esta el ejecutable: %EXE% - compila primero con cargo build --release
  exit /b 1
)
if not exist "%LIBUSB%" (
  echo No esta libusb-1.0.dll: %LIBUSB% - bajala de https://github.com/libusb/libusb/releases/download/v1.0.30/libusb-1.0.30.7z y extrae MinGW64/dll/libusb-1.0.dll
  exit /b 1
)
if not exist "%MTKDIR%" (
  echo No esta la carpeta MTK: %MTKDIR% - build.rs la descarga en la primera compilacion
  exit /b 1
)
if not exist "%QCOMDIR%" (
  echo No esta la carpeta de loaders Qualcomm: %QCOMDIR% - build.rs la descarga en la primera compilacion, si el repo qualcomm-loaders existe
  exit /b 1
)
if not exist "%PTDIR%" (
  echo No esta la carpeta platform-tools: %PTDIR% - build.rs la descarga en la primera compilacion
  exit /b 1
)
rem Motor base iPhone: OPCIONAL y sin conteo fijo (el motor
rem extendido no existe como unidad descargable todavia, asi
rem que el numero de ficheros varia). Si falta, el zip sale
rem sin el y el tool avisa al usar las operaciones iPhone.
if not exist "%IPHONEDIR%" (
  echo Aviso: no se preparo la carpeta libimobiledevice: %IPHONEDIR% - revisa el aviso de build.rs; el zip saldra sin las operaciones iPhone
)

set MTKCOUNT=0
for /R "%MTKDIR%" %%F in (*) do (
  if /I not "%%~nxF"==".ok" set /A MTKCOUNT+=1
)
if not "%MTKCOUNT%"=="81" (
  echo mtk-da/ trae %MTKCOUNT% ficheros, se esperaban 81 - borra assets\mtk-da y recompila para que build.rs los vuelva a bajar
  exit /b 1
)
set QCOMCOUNT=0
for /R "%QCOMDIR%" %%F in (*) do (
  if /I not "%%~nxF"==".ok" set /A QCOMCOUNT+=1
)
if not "%QCOMCOUNT%"=="84" (
  echo qualcomm-firehose/ trae %QCOMCOUNT% ficheros, se esperaban 84 - borra assets\qualcomm-firehose y recompila para que build.rs los vuelva a bajar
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

rem Directorio temporal unico por ejecucion (sufijo aleatorio):
rem cada empaquetado usa su propio directorio y al final limpia
rem solo lo que creo esta ejecucion (nunca borra un directorio
rem de otro empaquetado en curso ni datos previos).
set "STAGE=%TEMP%\ALEJA-Tool-package-%RANDOM%%RANDOM%"
echo Directorio temporal: %STAGE%
mkdir "%STAGE%" || (echo No se pudo crear el directorio temporal: %STAGE% & exit /b 1)
copy /Y "%EXE%" "%STAGE%\aleja-tool.exe" >nul || (echo No se pudo copiar el ejecutable a %STAGE% & exit /b 1)
copy /Y "%LIBUSB%" "%STAGE%\libusb-1.0.dll" >nul || (echo No se pudo copiar libusb-1.0.dll a %STAGE% & exit /b 1)
xcopy /E /I /Y "%MTKDIR%" "%STAGE%\mtk-da" >nul || (echo No se pudo copiar mtk-da a %STAGE% & exit /b 1)
xcopy /E /I /Y "%QCOMDIR%" "%STAGE%\qualcomm-firehose" >nul || (echo No se pudo copiar qualcomm-firehose a %STAGE% & exit /b 1)
xcopy /E /I /Y "%PTDIR%" "%STAGE%\platform-tools" >nul || (echo No se pudo copiar platform-tools a %STAGE% & exit /b 1)
if exist "%IPHONEDIR%" xcopy /E /I /Y "%IPHONEDIR%" "%STAGE%\libimobiledevice" >nul || (echo No se pudo copiar libimobiledevice a %STAGE% & exit /b 1)
if exist "%HUAWEIDIR%" xcopy /E /I /Y "%HUAWEIDIR%" "%STAGE%\huawei-bootloaders" >nul || (echo No se pudo copiar huawei-bootloaders a %STAGE% & exit /b 1)
if exist "%STAGE%\mtk-da\.ok" del "%STAGE%\mtk-da\.ok"
if exist "%STAGE%\qualcomm-firehose\.ok" del "%STAGE%\qualcomm-firehose\.ok"
if exist "%STAGE%\platform-tools\.ok" del "%STAGE%\platform-tools\.ok"
if exist "%STAGE%\libimobiledevice\.ok" del "%STAGE%\libimobiledevice\.ok"

set "OUTZIP=%ROOT%ALEJA-Tool.zip"
if exist "%OUTZIP%" del "%OUTZIP%"
rem Zip con 7z si esta instalado (mas fiable que Compress-Archive);
rem se busca en PATH y en la ruta por defecto de instalacion.
rem Si no hay 7z, Compress-Archive como antes.
set "SEVENZIP="
for /f "delims=" %%Z in ('where 7z 2^>nul') do set "SEVENZIP=%%Z"
if not defined SEVENZIP if exist "C:\Program Files\7-Zip\7z.exe" set "SEVENZIP=C:\Program Files\7-Zip\7z.exe"
if not defined SEVENZIP if exist "C:\Program Files (x86)\7-Zip\7z.exe" set "SEVENZIP=C:\Program Files (x86)\7-Zip\7z.exe"
if defined SEVENZIP (
  echo Empaquetando con 7z ...
  "%SEVENZIP%" a -tzip "%OUTZIP%" "%STAGE%\*" >nul
  if errorlevel 1 (
    echo 7z no pudo crear el zip
    exit /b 1
  )
) else (
  echo 7z no encontrado; empaquetando con Compress-Archive ...
  powershell -NoProfile -Command "Compress-Archive -Path '%STAGE%\*' -DestinationPath '%OUTZIP%'"
  if errorlevel 1 (
    echo No se pudo crear el zip con Compress-Archive
    exit /b 1
  )
)
rmdir /S /Q "%STAGE%"
rmdir /S /Q "%BUILD_TEMP%" >nul 2>&1

for %%F in ("%OUTZIP%") do set ZSIZE=%%~zF
echo Listo: %OUTZIP% (%ZSIZE% bytes)
echo Contenido: aleja-tool.exe + libusb-1.0.dll + mtk-da/ (81 archivos) + qualcomm-firehose/ (84 archivos) + platform-tools/ (4 archivos) + libimobiledevice/ (si estaba, apps si se descargaron) + huawei-bootloaders/ (si estaba)
exit /b 0

:init_msvc
if defined VCINSTALLDIR if defined INCLUDE if defined LIB exit /b 0

set "VSWHERE_DIR=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer"
set "VSWHERE=%VSWHERE_DIR%\vswhere.exe"
if not exist "%VSWHERE%" goto msvc_missing_vswhere

set "VSINSTALL="
set "PATH=%VSWHERE_DIR%;%PATH%"
for /f "usebackq tokens=*" %%I in (`vswhere.exe -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSINSTALL=%%I"
if not defined VSINSTALL goto msvc_missing_install

set "VCVARS=%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat"
if not exist "%VCVARS%" goto msvc_missing_vcvars

echo Inicializando MSVC x64...
call "%VCVARS%" >nul
if errorlevel 1 goto msvc_init_failed
if not defined INCLUDE goto msvc_missing_include
if not defined LIB goto msvc_missing_lib
exit /b 0

:msvc_missing_vswhere
echo No se encontro vswhere.exe; instala Visual Studio Build Tools con C++ x64 o abre su Developer Command Prompt.
exit /b 1

:msvc_missing_install
echo No se encontro MSVC x64. Instala el componente C++ Build Tools de Visual Studio.
exit /b 1

:msvc_missing_vcvars
echo No se encontro el inicializador de MSVC: %VCVARS%
exit /b 1

:msvc_init_failed
echo No se pudo inicializar el entorno de MSVC.
exit /b 1

:msvc_missing_include
echo MSVC se inicio sin INCLUDE; revisa la instalacion de C++ Build Tools y Windows SDK.
exit /b 1

:msvc_missing_lib
echo MSVC se inicio sin LIB; revisa la instalacion de C++ Build Tools y Windows SDK.
exit /b 1
