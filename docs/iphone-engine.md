# Motor iPhone (libimobiledevice) — ALEJA Tool

El módulo `src/iphone/` habla con el iPhone a través de
ejecutables externos, con el mismo patrón que
platform-tools para ADB/Fastboot: los binarios viven en
`libimobiledevice/` junto al `.exe` (o en la carpeta
`assets/libimobiledevice/` del repo) y se buscan en este
orden: carpeta junto al `.exe` → `PATH` → `C:\msys64\ucrt64\bin`.

## Qué hace el motor

- `ideviceinfo` — información del equipo en modo normal
  (requiere equipo confiado).
- `idevice_id -l` — lista de UDIDs conectados.
- `ideviceenterrecovery` — entrar a Recovery desde modo
  normal.
- `irecovery -q` — consulta de Recovery/DFU; `-n`
  reinicia a modo normal. No se exponen comandos iBoot
  arbitrarios ni envío de ficheros.
- `idevicerestore` — actualizar (preserva datos) o borrar
  todo (`-e`) con un IPSW firmado por Apple; ambas acciones
  requieren confirmación en la GUI antes de escribir.
- `idevicediagnostics` — batería (IORegistry
  AppleSmartBattery, respaldo GasGauge), reinicio y
  apagado.
- `ideviceinfo -q com.apple.disk_usage` — almacenamiento
  (capacidad total, libre y reservado).
- `idevicescreenshot` — captura de pantalla (PNG en
  iOS 9+); requiere la Developer Disk Image montada, si
  no el servicio screenshotr no existe y el comando falla
  (ver «Diagnóstico y batería + captura» abajo).
- `ideviceinstaller` — listar apps instaladas, instalar
  y actualizar con un .ipa firmado y desinstalar por
  bundle id (ver «Apps» abajo). Solo .ipa firmado: iOS
  rechaza el paquete sin firma válida para el equipo.
- `idevicesyslog` — log en vivo (streaming línea a línea
  hasta que el usuario lo para; filtro por proceso `-p`,
  exclusión `-e`, `-q` para los procesos ruidosos
  habituales). Sin límite de tiempo.
- `idevicecrashreport` — bajar los crash reports del
  equipo a una carpeta local (copia con `-k`: sin ella
  los MUEVE, borrándolos del equipo; `-e` extrae el
  `.crash` legible). El tool usa siempre `-k -e`.
- `idevicebackup2` — copia de seguridad local: crear
  backup (incremental o `--full`), listar las copias
  de una carpeta, ver detalles (`info`) y restaurar con
  confirmación (ver «Backup y restore local» abajo).
  La contraseña de un backup cifrado va por la variable
  BACKUP_PASSWORD, nunca por argv.

Sin bypass de passcode, Activation Lock/iCloud, MDM ni
desbloqueo de operadora: este motor no burla ninguna
seguridad de Apple (ver `src/iphone/mod.rs`).

## Fuentes (prebuilt, verificadas 2026-12-06)

### A — jrjr/libimobiledevice-windows (motor base)

- Repo: https://github.com/jrjr/libimobiledevice-windows
- Licencia: LGPL-2.1. Rebuilds semanales.
- Versión fijada: **v20261206-74585f8**
- URL: https://github.com/jrjr/libimobiledevice-windows/releases/download/v20261206-74585f8/libimobile-suite-latest_w64.zip
- Tamaño: 8.361.754 B
- SHA-256: `66118d7a2bc991dfa1a978b89f7ea1df92d775df83e41cd9ac8d23c078283de9`
- El zip trae 45 ficheros planos (sin carpeta interior).
  De ellos el tool usa 14 (motor base):
  - Ejecutables: `ideviceinfo.exe`, `idevice_id.exe`,
    `ideviceenterrecovery.exe`, `idevicediagnostics.exe`,
    `idevicescreenshot.exe`, `idevicesyslog.exe`,
    `idevicecrashreport.exe`, `idevicebackup2.exe`.
  - DLLs: `libimobiledevice-1.0.dll`,
    `libplist-2.0.dll`, `libimobiledevice-glue-1.0.dll`,
    `libssl-4-x64.dll`, `libcrypto-4-x64.dll`,
    `libusbmuxd-2.0.dll`.
  - `libtatsu.dll` también viene en el zip, pero
    pertenece al grupo extendido (la carga
    `idevicerestore` en runtime para TSS).
- `build.rs` descarga este zip (fail-soft: solo un
  `cargo:warning`, nunca rompe la compilación) y copia
  los 14 ficheros base a `assets/libimobiledevice/`.

### B — Paquetes MSYS2 UCRT64 (motor extendido)

El zip jrjr NO trae `idevicerestore` ni `irecovery`.
Vienen de MSYS2 (https://repo.msys2.org/mingw/ucrt64/),
14 ficheros:

| Fichero | Paquete MSYS2 |
|---|---|
| `idevicerestore.exe` (renombrado desde `x86_64-w64-mingw32-idevicerestore.exe`) | `mingw-w64-ucrt-x86_64-idevicerestore-1.0.0-6` |
| `ideviceinstaller.exe` | `mingw-w64-ucrt-x86_64-ideviceinstaller-1.1.1-2` |
| `irecovery.exe`, `libirecovery-1.0.dll` | `mingw-w64-ucrt-x86_64-libirecovery-1.4.0-1` |
| `libcurl-4.dll` | `mingw-w64-ucrt-x86_64-curl-8.23.0-3` |
| `libngtcp2-16.dll`, `libngtcp2_crypto_ossl-0.dll` | `mingw-w64-ucrt-x86_64-ngtcp2-1.18.0-1` |
| `libz-1.dll` | `mingw-w64-ucrt-x86_64-zlib-1.4-2` |
| `libzip.dll` | `mingw-w64-ucrt-x86_64-libzip-1.12.1-1` |
| `libbz2-1.dll` | `mingw-w64-ucrt-x86_64-bzip2-1.0.8-4` |
| `liblzma-5.dll` | `mingw-w64-ucrt-x86_64-xz-5.8.5-1` |
| `libreadline8.dll` | `mingw-w64-ucrt-x86_64-readline-8.3.003-1` |
| `libtermcap-0.dll` | `mingw-w64-ucrt-x86_64-termcap-1.3.1-8` |
| `libssl-3-x64.dll`, `libcrypto-3-x64.dll` | `mingw-w64-ucrt-x86_64-openssl-3.6.5-1` |

Los paquetes son `.pkg.tar.zst` (tar con zstd): en
Linux se extraen con el módulo `zstandard` de Python
(`python3 -m pip install zstandard`) y `tar`; en
Windows con `pacman -S` en MSYS2 UCRT64 o con
`tar -I zstd -xf`.

`build.rs` descarga y verifica automáticamente los paquetes
necesarios para la gestión de apps (`ideviceinstaller`,
`libzip`, `bzip2`, `xz` y `zlib`) y extrae solo estos ficheros:
`ideviceinstaller.exe`, `libzip.dll`, `libbz2-1.dll`,
`liblzma-5.dll` y `zlib1.dll`. Las versiones, tamaños y SHA-256
de los paquetes y archivos están fijados en `build.rs`. Si la
descarga falla, la compilación continúa con un aviso y el panel
indica qué archivos faltan. Los demás paquetes del motor
extendido (`idevicerestore` y `irecovery`) siguen siendo
opcionales y se ponen a mano en `assets/libimobiledevice/`
(o junto al `.exe`).

## Motor completo: 60 ficheros

45 del zip jrjr + 14 de MSYS2 + 1 de MSYS2
(ideviceinstaller) = 60 ficheros. El motor completo
verificado (con tamaños y SHA-256 por fichero) está en
`~/workspace/user/files/iphone-engine/`
(`files/` + `manifest.json` + `iphone-engine.zip`,
12.400.702 B) para publicarlo como repo aparte (como
`qualcomm-loaders` / `mtk-assets`): la creación del repo
es por la web de GitHub y la subida de binarios por el
formulario web, en tandas de 28.

## Diagnóstico y batería + captura (lote 1, 2026-12-10)

Fuentes verificadas contra el código de libimobiledevice
(rama 1.4.0, cgit.libimobiledevice.org), no contra el
estudio web. Los dos CLIs vienen en el zip jrjr (motor
base, sin MSYS2): `idevicediagnostics.exe` solo enlaza
`libimobiledevice-1.0.dll` y `libplist-2.0.dll`;
`idevicescreenshot.exe` solo `libimobiledevice-1.0.dll`
(verificado con objdump sobre el zip v20261206-74585f8),
así que no añaden DLLs nuevas.

- Batería: `idevicediagnostics ioregentry
  AppleSmartBattery` (en iPhone 7 y anteriores la entrada
  es `AppleARMPMUCharger`; respaldo: `diagnostics
  GasGauge`). Las tres consultas devuelven un plist XML.
  Claves: `CurrentCapacity` (o `BatteryCurrentCapacity`),
  `DesignCapacity`, `MaxCapacity` (o
  `AppleRawMaxCapacity` / `NominalChargeCapacity`),
  `CycleCount`, `Temperature` (centésimas de °C:
  2730 → 27.3 °C), `Voltage` (mV), `InstantAmperage`
  (mA, negativo al descargar), `IsCharging`,
  `FullyCharged`, `ExternalConnected`. Salud % =
  MaxCapacity / DesignCapacity × 100. El parseo del plist
  es mínimo y propio (`src/iphone/diagnostics.rs`): solo
  escalares `<integer>` / `<real>` / `<true/>` /
  `<false/>` / `<string>`, sin dependencia nueva.
- Almacenamiento: `ideviceinfo -q com.apple.disk_usage`
  (dominio listado en `tools/ideviceinfo.c`): claves
  `TotalDiskCapacity`, `TotalDataCapacity`,
  `TotalDataAvailable`, `AmountDataAvailable`,
  `AmountDataReserved`, `TotalSystemCapacity`,
  `TotalSystemAvailable` (bytes). Caveat: en iOS 17 los
  valores de libre que reporta el equipo no coinciden con
  los que muestra Ajustes (libimobiledevice#1572); el tool
  muestra `TotalDataAvailable` y `AmountDataAvailable` los
  dos, sin inventar una fórmula.
- Reinicio/apagado: `idevicediagnostics restart` /
  `shutdown`. El éxito se confirma con la frase que
  imprime el CLI («Restarting device.» / «Shutting down
  device.»); sin ella, error aunque el proceso termine
  con código 0.
- Captura: `idevicescreenshot [RUTA.png]` (PNG en iOS 9+,
  TIFF en anteriores; si la ruta no tiene extensión se usa
  como prefijo con fecha). Requiere la Developer Disk
  Image montada: sin ella el servicio screenshotr no está
  disponible y el comando falla. El tool verifica además
  que el fichero guardado exista y tenga cabecera PNG o
  TIFF válida; si no, error claro con la pista de la DDI.
  En iOS 17+ la DDI se monta con el modo desarrollador
  (ver lote de modo desarrollador/DDI, pendiente).

## Apps (lote 2, 2026-12-10)

Fuentes verificadas contra el código de ideviceinstaller
1.1.1 (paquete MSYS2
`mingw-w64-ucrt-x86_64-ideviceinstaller-1.1.1-2`,
src/ideviceinstaller.c) y contra el binario (strings +
objdump). El CLI de 1.1.1 es el de banderas cortas
(`-l`/`-i`/`-U`/`-g`), NO el de subcomandos (`list`,
`install`, `uninstall`) de las versiones 1.3.0+.

- Paquete: `mingw-w64-ucrt-x86_64-ideviceinstaller-1.1.1-2`
  (MSYS2 UCRT64, GPL-2.0-or-later). Ejecutable:
  81.407 B, SHA-256
  `b2c4e0ffe4964b14eb806dfa313478b7aa5f86a49c75e1eade0a953f2fba23bd`.
  Cierre verificado con objdump: `libimobiledevice-1.0.dll`,
  `libplist-2.0.dll` (base) y `libzip.dll` (extendido, ya
  estaba por idevicerestore); el resto son DLLs del
  sistema (KERNEL32, UCRT). No añade DLLs nuevas.
  Va al grupo de apps (ver `src/iphone/assets.rs`):
  `ideviceinstaller.exe` + `libzip.dll` tienen que estar
  presentes; sin ellos el panel lo dice claro.
- Listar: `ideviceinstaller -l -o
  list_user|list_system|list_all` (por defecto, usuario).
  Imprime la cabecera `CFBundleIdentifier,
  CFBundleVersion, CFBundleDisplayName` y una línea por
  app: `<bundle-id>` + `, "<versión>"` (solo si la app
  expone CFBundleVersion) + `, "<nombre>"` (si no hay
  nombre, el bundle id). El parseo está en
  `src/iphone/apps.rs`.
- Instalar: `ideviceinstaller -i <ipa>`. El propio CLI
  abre el .ipa como ZIP, lee `Payload/*.app/Info.plist`
  (exige CFBundleExecutable y CFBundleIdentifier; el
  .sinf de `SC_Info/` es opcional: si falta solo avisa),
  lo sube por AFC a PublicStaging y llama a
  installation_proxy. Imprime `Copying '...' to device...
  DONE.`, `Installing '<bundle-id>'` y progreso
  `Install: <estado> (<n>%)` hasta `Install: Complete`.
  El tool valida antes el .ipa en el host (existe, ZIP
  con `Payload/*.app/Info.plist`); el Info.plist suele
  ser binario (bplist00) y el parser mínimo de plist
  solo lee XML, así que el bundle id lo da el registro
  del CLI, no el host.
- Actualizar: `ideviceinstaller -g <ipa>` (mismo flujo,
  `Upgrading` / `Upgrade: Complete`).
- Desinstalar: `ideviceinstaller -U <bundle-id>` (con
  confirmación en GUI y consola: la app y sus datos se
  borran). Éxito: `Uninstall: Complete`.
- En los tres casos el éxito se confirma con la frase
  `...: Complete`; si algo falla, el CLI escribe
  `ERROR: ...` por stderr y sale con código 128.
- Solo .ipa firmado: iOS rechaza instalar un paquete
  sin firma válida para el equipo (perfil de desarrollo
  o ad hoc con su UDID). No hay sideload de apps sin
  firmar ni tiendas alternativas.
- Caveat: en libimobiledevice hay un bug conocido por
  el que la transferencia de apps grandes puede abortar
  por timeout; si una instalación grande falla a mitad,
  reintentarlo con el equipo despierto y el cable directo.
- Timeout de instalar/actualizar: 10 min; listar y
  desinstalar: 30 s (ver `cli.rs`).

## Log en vivo + crash reports (lote 3, 2026-12-10)

Fuentes verificadas contra el código de libimobiledevice
(rama 1.4.0, `tools/idevicesyslog.c` y
`tools/idevicecrashreport.c`), no contra el estudio web.
Los dos CLIs vienen en el zip jrjr (motor base, sin
MSYS2) y no añaden DLLs nuevas (verificado con objdump
sobre el zip v20261206-74585f8; tamaños y SHA-256 en
`src/iphone/assets.rs`).

- Log en vivo: `idevicesyslog [OPCIONES]` vuelca el
  syslog del equipo a stdout hasta que se mata el
  proceso. Opciones: `-u UDID`, `-p PROCESO` (prefijo
  del nombre del proceso; varios separados por `|`;
  un número es un PID), `-e PROCESO` (excluye, misma
  sintaxis; incompatible con `-p`), `-q` (excluye la
  lista de procesos ruidosos habituales: SpringBoard,
  CommCenter, kernel, etc.), `--syslog-relay`,
  `pidlist`. El tool expone proceso, exclusión, `-q`
  y un filtro de texto propio (subcadena, sin
  mayúsculas: el CLI no filtra por texto).
- Formato de línea: `Mmm dd HH:MM:SS <equipo>
  <proceso>[<pid>] <Nivel>: <mensaje>` (la marca de
  tiempo ocupa 16 caracteres, con espacios en las
  posiciones 3, 6 y 15); niveles `<Notice>:`,
  `<Error>:`, `<Warning>:`, `<Debug>:`. Líneas de
  menos de 16 caracteres se imprimen tal cual. La
  salida va coloreada (ANSI) cuando hay terminal; el
  tool quita los códigos ANSI al parsear (`strip_ansi`
  en `src/iphone/syslog.rs`, con el parser mínimo de
  línea: marca, equipo, proceso, pid, nivel y mensaje).
- El streaming no acumula: `run_streaming` se partió
  en un núcleo (`run_streaming_inner`, con timeout
  opcional y `max_lines` opcional) que retransmite
  línea a línea sin guardarlas; el log en vivo corre
  sin límite de tiempo y con `max_lines` opcional
  (volcar N líneas), y el llamador guarda las líneas
  donde tocan (salida del panel / registro de
  consola). Parar con Stop (GUI) o Ctrl-C (consola)
  mata al hijo por la cancelación global.
- Crash reports: `idevicecrashreport [OPCIONES]
  DIRECTORIO` mueve los informes del equipo a una
  carpeta local. Opciones: `-u UDID`, `-e` (extrae el
  `description` de cada `.plist` a un `.crash`
  aparte), `-k` (copia sin borrar del equipo; sin
  `-k` los MUEVE), `-f NOMBRE` (subcadena sensible a
  mayúsculas sobre la ruta del equipo), `--remove-all`
  (borra todos los logs del equipo: el tool NO lo
  expone nunca). El tool usa siempre `-k -e`: bajar
  reportes no borra nada del equipo.
- Por cada fichero imprime `Copy: <nombre>` (con
  `-k`) o `Move: <nombre>` (sin ella), relativo a la
  carpeta destino. Sin reportes sale con código 0 y
  sin error. La carpeta destino tiene que existir: el
  CLI falla si no existe (el tool la crea antes con
  `create_dir_all`). La copia es recursiva (el equipo
  guarda los informes en subcarpetas por tipo); el
  sufijo `.synced` se quita y `:` se guarda como `-`
  en Windows. Timeout: 5 min.
- El listado de lo bajado (`list_crash_files` en
  `src/iphone/crash.rs`) recorre la carpeta recursivo
  y reconoce `.crash` (extraído, legible) y `.plist`
  (crudo del equipo), ordenados por nombre.

## Backup y restore local (lote 4, 2026-12-10)

Fuentes verificadas contra el binario del zip jrjr
v20261206-74585f8 (strings + objdump) y el manual de
idevicebackup2 (libimobiledevice 1.4.0). El CLI viene
en el zip jrjr (motor base, sin MSYS2) y no añade
DLLs nuevas (verificado con objdump: solo
`libimobiledevice-1.0`, `libimobiledevice-glue-1.0` y
`libplist-2.0`; tamaño 250.028 B, SHA-256
`4e33cd70eb7286c406518471fcf64912ded608e5491a05789034402e6fba7696`).

- Crear backup: `idevicebackup2 [-u UDID] backup
  [--full] <carpeta>`. Sin `--full` es incremental
  sobre la copia anterior del mismo equipo. La copia
  queda en `<carpeta>/<UDID>/` (Info.plist,
  Manifest.plist, Status.plist). La carpeta raíz tiene
  que existir (si no, `ERROR: Backup directory "..."
  does not exist!`); el tool la crea antes con
  `create_dir_all`. Progreso por stderr: `Receiving
  <fichero> <n>% (<x> / <y>)`; al terminar imprime
  `Backup Successful.` (o `Backup Aborted.` /
  `Backup Failed (Error Code N).`). El tool exige la
  frase de éxito aunque el proceso termine con código
  0. Timeout: 30 min.
- Restaurar: `idevicebackup2 [-u UDID] restore
  [--system] [--settings] [--copy] [--remove]
  [--skip-apps] <carpeta>`. Restaura la última copia
  correcta del equipo: exige Status.plist con
  SnapshotState `finished` (si no, `ERROR: Cannot
  ensure we restore from a successful backup.
  Aborting.`). Progreso `Sending ...`; al terminar
  `Restore Successful.` (o `Restore Aborted.` /
  `Restore Failed (Error Code N).`). El equipo se
  reinicia al terminar (el tool no expone
  `--no-reboot`). El restore nunca se lanza sin
  confirmación explícita del usuario (GUI y consola).
- Contraseña: si el backup está cifrado, el restore la
  exige. El tool lo comprueba en el host ANTES de
  lanzar nada (lee `IsEncrypted` del Info.plist de
  `<carpeta>/<UDID>/`) y la pasa por la variable de
  entorno BACKUP_PASSWORD, nunca por argv (el manual
  desaconseja `--password`: se ve en la lista de
  procesos). La contraseña de cifrado es la del equipo
  (se activa con `encryption on`); este lote no la
  cambia ni la quita.
- Detalles: `idevicebackup2 info <carpeta>` lee el
  Info.plist y muestra Device Name, Product Version,
  Product Type, Serial Number, Target Identifier,
  Unique Identifier, Last Backup Date, Build Version
  y si está cifrado. El listado de copias locales
  (`list_local_backups` en `src/iphone/backup.rs`) no
  necesita el equipo: recorre la carpeta raíz y cada
  subcarpeta con Info.plist + Manifest.plist es una
  copia, con su tamaño y su fecha (la más reciente
  primero).
- `list`: ficheros de la última copia en CSV (una fila
  por fichero); el parseo es genérico (campos
  entrecomillados con comas dentro).

## Archivos y fotos por AFC (lote 5, 2026-12-10)

No hay CLI AFC estándar en Windows (libimobiledevice no
trae `ideviceafc`; en Linux/macOS el acceso es por
`ifuse`, que en Windows exigiría WinFSP, un instalador
externo). Decisión: **cliente AFC en Rust con el crate
`idevice` 0.1.68** (jkcoxson, MIT, Rust puro: usbmuxd +
lockdown + TLS + AFC, sin C ni FFI). Alternativas
descartadas: portar a mano usbmuxd + lockdown + pairing
+ TLS + AFC desde pymobiledevice3 (no cabe en un lote) y
envolver la DLL C con libloading (duplica lo que el crate
ya hace). El crate compila para x86_64-pc-windows-gnu
con cripto en Rust puro (feature `rustcrypto`: sin ring
ni aws-lc en el árbol, verificado en la sonda
/tmp/idevice-probe). Pin exacto `=0.1.68`: el autor avisa
de breaking changes hasta 0.2.0.

- Flujo: `UsbmuxdConnection::default()` (en Windows es
  TCP 127.0.0.1:27015, Apple Mobile Device Service, igual
  que los CLIs) → `get_device(udid)` o el único conectado
  → `to_provider(addr, "ALEJA Tool")` → `AfcClient::connect`
  (lockdown + `start_service("com.apple.afc")`; el registro
  de pairing lo entrega el propio usbmuxd). Todo en un
  runtime tokio current-thread por operación, con
  `block_on` desde el código síncrono (ver `afc.rs`).
- Raíz: `/var/mobile/Media` (fotos en `/DCIM`, música en
  `/iTunes_Control/Music`). Las rutas remotas se
  normalizan y `..` se rechaza: nada sale de la raíz.
- Listar: `list_dir` + `get_file_info` por entrada
  (`st_ifmt`: `S_IFDIR` / `S_IFREG` / `S_IFLNK`; si la
  info de una entrada falla, sale igual como fichero sin
  tamaño ni fecha). Orden: directorios primero, luego por
  nombre sin distinguir mayúsculas. Espacio:
  `get_device_info` (total/libre).
- Bajar: `open` en `RdOnly`, trozos de 1 MiB con
  cancelación entre ellos, progreso (bajados, total);
  escribe en `<destino>.part` y renombra al terminar (si
  falla o se para, no queda un fichero a medias). Subir:
  `open` en `WrOnly` (crea o trunca), trozos de 1 MiB;
  si el destino termina en `/`, se le añade el nombre del
  fichero local. La GUI y consola confirman la ruta y
  avisan que un destino existente se reemplaza. Timeout de
  transferencia: 30 min.
- Contenedores de apps: House Arrest
  (`com.apple.mobile.house_arrest`):
  `vend_documents(bundle_id)` devuelve un `AfcClient`
  sobre Documents; mismo listado y bajada que Media.
- Errores honestos (ver `map_idevice_error`): equipo
  bloqueado → desbloquear; sin pairing → confiar en el
  ordenador; sin AMDS → el aviso de instalación; sin
  equipo → usbmuxd. Borrar solo ficheros o directorios
  vacíos, y solo lo pide el llamador con confirmación
  (GUI/consola); el módulo no confirma nada.
- Miniaturas de fotos: NO en este lote (las fotos son
  HEIC/JPEG y el visor exigiría decodificar en la GUI);
  queda como trabajo aparte.
- Sin teléfono en la VM: la bajada/subida real solo se
  puede probar en hardware (pendiente, como los lotes
  1–4); los tests cubren las partes puras (rutas,
  orden, errores).

## Informe de verificación (lote 6, 2026-12-10)

Último lote de la serie estilo 3uTools. Reúne en un solo
documento Markdown lo que ALEJA ya sabe comprobar del
equipo, sin duplicar lógica: `src/iphone/report.rs`
agrega los datos y los renderiza; `cli::generate_report`
llama a las APIs que ya existen (`device_info`,
`battery_info`, `storage_info`, `list_apps` de usuario y
`list_local_backups`) y construye el informe con lo que
cada una devolvió o con su error.

- Secciones: equipo (modelo, iOS, activación), batería
  (salud, ciclos), almacenamiento, apps instaladas de
  usuario, copias de seguridad locales de ese equipo y
  estado del motor (base, extendido, apps, Apple Mobile
  Device Support).
- Avisos (el informe no inventa datos): cada comprobación
  que no se puede leer queda como aviso con su motivo
  (sin equipo, sin batería, sin almacenamiento, sin
  apps); además avisa si la activación no es «Activated»,
  si la salud de la batería baja del 80 %, si el espacio
  libre para datos baja del 10 % de la capacidad total,
  si no hay copia local en la carpeta indicada y si falta
  parte del motor o el requisito de Apple. El resumen dice
  «TODO CORRECTO» solo si no hay ningún aviso.
- Fecha de generación en UTC (`core::file_log::
  format_display_timestamp`, sin dependencias nuevas).
- GUI: panel «iPhone: informe» (generar, ver y guardar
  en .md). Consola: «iPhone: informe de verificación»
  (imprime el informe y pregunta si se guarda).
- Sin teléfono en la VM: la generación real solo se puede
  probar en hardware; los tests cubren el render con
  datos falsos y la generación sin equipo (avisos).

ALEJA no implementa checkm8, payloads, ramdisk personalizado,
acceso SSH al ramdisk ni bypass de passcode, Activation Lock,
MDM u operador. El restore solo usa los componentes firmados
por Apple mediante `idevicerestore`.

## Cierre de dependencias (verificado con objdump)

- `ideviceinfo.exe` → libimobiledevice-1.0,
  libplist-2.0.
- `idevice_id.exe`, `ideviceenterrecovery.exe` →
  libimobiledevice-1.0.
- `idevicediagnostics.exe` → libimobiledevice-1.0,
  libplist-2.0. `idevicescreenshot.exe` →
  libimobiledevice-1.0.
- `ideviceinstaller.exe` → libimobiledevice-1.0,
  libplist-2.0, libzip.
- `idevicesyslog.exe`, `idevicecrashreport.exe` →
  libimobiledevice-1.0, libimobiledevice-glue-1.0,
  libplist-2.0.
- `idevicebackup2.exe` → libimobiledevice-1.0,
  libimobiledevice-glue-1.0, libplist-2.0.
- `libimobiledevice-1.0.dll` → glue, plist, ssl-4,
  usbmuxd-2.0. `libusbmuxd-2.0.dll` → glue, plist.
- `idevicerestore.exe` → libcurl-4, libirecovery-1.0,
  libz-1, libzip (+ base).
- `libcurl-4.dll` → libngtcp2-16,
  libngtcp2_crypto_ossl-0, libz-1 (+ DLLs del bundle
  jrjr: brotlidec, idn2, nghttp2/3, psl, ssh2, ssl-4,
  zstd).
- `libzip.dll` → libbz2-1, liblzma-5, zlib1 (del zip
  jrjr). `irecovery.exe` → libirecovery-1.0,
  libreadline8. `libreadline8.dll` → libtermcap-0.
- `libtatsu.dll` la carga `idevicerestore` en runtime
  (TSS).

## Quirk: OpenSSL 3 y 4 a la vez

`libngtcp2_crypto_ossl-0.dll` enlaza `libssl-3-x64.dll`
(OpenSSL 3) mientras el resto del stack usa OpenSSL 4
(`libssl-4-x64.dll`): el paquete ngtcp2 no se recompiló
tras la transición a OpenSSL 4 en MSYS2. Hay que
distribuir ambas majors lado a lado.

## Requisito previo de Apple (NO se empaqueta)

libimobiledevice en Windows no tiene usbmuxd propio
usable: necesita **Apple Mobile Device Support**
(driver `usbaapl64.inf` en
`C:\Program Files\Common Files\Apple\Mobile Device Support\Drivers\`,
servicio en `127.0.0.1:27015`). Instalación:

```
winget install --id Apple.AppleMobileDeviceSupport -e
```

(o la app Apple Devices de Microsoft Store; se
desaconseja el iTunes de Microsoft Store). El teléfono
tiene que estar desbloqueado y haber pulsado «Confiar
en este ordenador». AMDS / usbaapl64 / Apple Devices /
iTunes son privativos de Apple: **nunca se empaquetan**;
el tool solo detecta si están (`apple_mobile_device_status()`)
y guía.

Lo mismo para el IPSW: nunca se empaqueta; lo descarga
el usuario (solo IPSW firmado por Apple para el modelo
exacto; sin downgrade más allá de la versión firmada).

## Override del tamaño declarado del cryptex

`IDEVICERESTORE_CRYPTEX_SIZE_MIB` es una opción del
parche de 3SENN sobre `idevicerestore` (solo existe en
su fork, sobre el commit 60192e9; NO está en el
upstream). Mecanismo: en una actualización con poco
espacio libre, el restore falla en `install_splat` con
«Failed preallocation due to space» porque APFS se niega
a reservar más del ~84 % del espacio libre y el
preflight de `restored` no tiene en cuenta ese límite.
Declarar un tamaño MAYOR hace que el preflight reporte
poco espacio, se ejecute la limpieza y la reserva real
quepa. Verificado en Windows: iPhone 12 mini, iOS
27.2.1, MSYS2 UCRT64 build 60192e9 + parche,
`IDEVICERESTORE_CRYPTEX_SIZE_MIB=5642` → «Status:
Restore Finished», datos intactos.

- Tamaño sugerido sin registro de un intento fallido:
  real + 748 MiB.
- Con registro: `real + (ContainerFreeSpace −
  SpaceNeededForRestore) + 150` MiB.
- La confirmación se lee del registro:
  `Declaring Cryptex1,SystemOSSize as <N> MiB (real size <M> MiB)`.
- **El binario MSYS2 1.0.0-6 NO tiene el parche: la
  variable se ignora en silencio.** Para que el override
  surta efecto hay que compilar `idevicerestore` desde
  fuente con el parche de 3SENN (solo toca
  `src/restore.c`). Pendiente como trabajo aparte.

## Caveats conocidos

- **iPhone 14+ con IPSW de iOS 27**: libtatsu 1.0.5
  elige el componente de firmware equivocado
  («Unable to fetch Yonkers ticket»); hace falta
  libtatsu compilado desde fuente (corrección en el
  commit `cdbca26`, posterior a 1.0.5).
- **Fase DFU por libusb en Windows**: no está
  establecido de forma concluyente si `irecovery` /
  `idevicerestore` funcionan en DFU con solo AMDS
  instalado o hace falta un binding WinUSB para los PID
  de Recovery/DFU. El éxito de 3SENN en Windows usó el
  servicio de la app Apple Devices y `irecovery -q`
  funcionó. Pendiente de prueba en hardware real.
- USB: VID Apple 0x05ac. Normal 0x12a8 (variantes
  0x12aa, 0x12ab). Recovery 0x1281 (también 0x1280).
  DFU 0x1227 (desde el iPhone 3GS).
- `idevice` (crate Rust 0.1.68) y `rusty_libimobiledevice`
  (FFI) no dan restore/Recovery/DFU en
  x86_64-pc-windows-gnu hoy: el CLI empaquetado es la
  única vía completa (ver `src/iphone/mod.rs`).

## Licencias

Todo el stack libimobiledevice es redistribuible con
cumplimiento: LGPL-2.1 (libimobiledevice, libplist,
libusbmuxd, libirecovery, libtatsu, glue), LGPL-3.0-only
(idevicerestore según MSYS2), parche 3SENN
LGPL-2.1-or-later, herramientas/docs 3SENN CC0.
Enlazado dinámico (DLLs junto al ejecutable): incluir
los textos de licencia y el enlace/fuente.
