# ALEJA Tool — herramienta de desbloqueo y gestión de móviles

Rust, solo Windows. Detección y vigilancia USB, ADB con autenticación
RSA y servicios (shell, sync), Fastboot, Samsung MTP y Download
(Odin), bypass FRP Samsung por comandos AT, Qualcomm EDL (Sahara +
Firehose), Spreadtrum (FDL) y MediaTek BROM/Preloader, con lectura
de información del equipo por modo.

Código en inglés, comentarios en español. Compila: `cargo check` y
`cargo build` pasan (cargo 1.100.0, verificado 2026-11-17) con 250
avisos de código muerto (helpers `pub` sin usar todavía, no errores);
la prueba de arranque genera la clave RSA y arranca el watcher. En
Windows sigue pendiente `cargo build` y la prueba con un equipo real.

## Requisitos

- Windows 10/11, Rust **1.87 o superior** (lo exige rsa 0.10.0).
- Driver **WinUSB** en el equipo para reclamar la interfaz (con el
  driver MTP o el de Samsung en modo normal, `claim_interface`
  falla). Con Zadig se puede asignar WinUSB al dispositivo.
- Un solo cliente a la vez: si `adb.exe` (o el servidor ADB) tiene el
  equipo abierto, la reclamación falla con *Busy*; antes hay que
  cerrar el otro cliente (`adb kill-server`).
- ADB por `adb.exe` embebido: el `build.rs` descarga el zip oficial
  de platform-tools de Google y embebe `adb.exe`, `fastboot.exe`,
  `AdbWinApi.dll` y `AdbWinUsbApi.dll` (nunca van al repositorio); en
  ejecución se extraen junto al `.exe` o a `%LOCALAPPDATA%\ALEJA Tool\platform-tools`
  y son la vía principal de ADB, con el USB propio de respaldo y
  recuperación automática (`kill-server`/`start-server` sin pasos
  manuales). Licencia: `adb`/`fastboot` son componentes Apache 2.0
  de AOSP, pero los términos del SDK (§3.4) prohíben redistribuir el
  SDK mientras §3.5 remite a la licencia de cada componente — zona
  gris, por eso el repo solo guarda fuentes y el build descarga los
  binarios. El panel "Test ADB" (menú ADB/Fastboot) compara los 7
  métodos de ADB en el PC (USB propio, adb.exe embebido/instalado,
  kill-server/start-server, cliente 5037, fastboot, driver).

## Arranque (Windows)

El binario es de subsistema GUI en Windows (`#![cfg_attr(windows,
windows_subsystem = "windows")]` en `src/main.rs`):

- **Doble clic desde el Explorador** → abre la GUI directamente
  (no hay consola padre a la que anexarse).
- **Desde una terminal** (`cmd` / PowerShell, sin argumentos) →
  se anexa a esa consola (`AttachConsole`) y sale el menú de
  consola de siempre. Ojo: un binario de subsistema GUI lanzado
  desde cmd no bloquea el prompt (cmd vuelve enseguida); el menú
  sigue funcionando en la consola anexada.
- **`aleja-tool.exe --gui`** → GUI directa, sin consola.
- **`aleja-tool.exe --frp`** → modo consola FRP Samsung por AT;
  si no hay consola padre, crea una ventana de consola nueva
  (`AllocConsole`) y sigue con el flujo.
- **`aleja-tool.exe --watch`** → modo automático; igual que
  `--frp`, con consola nueva si no la hay.

En Linux el arranque es el de siempre (el binario es de consola
y el código de `AttachConsole` no se compila).

## Compilar y probar

```powershell
cargo build
cargo run
```

`src/main.rs` es el `main()` de ejemplo: lista lo conectado,
carga o genera la clave RSA del host y abre el menú interactivo
de consola (`src/menu.rs`, selección con flechas y Enter con
`dialoguer`, Esc para cancelar o salir). Opciones: listar
dispositivos, información del equipo, shell ADB (v1 y v2 con
exit code), listar `/sdcard` por sync (v2 si el equipo lo
anuncia, si no v1), Fastboot `getvar`, MTP (almacenamientos y
raíz), volcar el PIT, flashear `.lz4` (passthrough LZ4 si el
equipo lo anuncia, si no descompresión en el host), handshake
Sahara, versión Spreadtrum, listar particiones y borrar zona
Spreadtrum, BROM (handshake + chip info + ME ID, por USB o por
puerto serie COM), subir DA y leer flash info (con GPT o PMT),
FRP Samsung por AT, FRP TalkBack/Chrome (Android 14/15),
dry-run, y vigilar conexiones (el modo automático de antes).
Cada operación pide el equipo con las flechas si hace falta; si
algo falla se imprime el error y se vuelve al menú.

Atajos sin menú: `cargo run -- --frp` salta directo al flujo FRP
de Samsung por AT (el equipo debe estar ya en modo módem con su
puerto AT expuesto; entra `*#0*#` en el marcador de emergencia
cuando se pida), `cargo run -- --gui` abre la interfaz gráfica y
`cargo run -- --watch` salta directo al modo automático: vigila y
prueba cada equipo al conectar (ADB con shell y sync, MTP,
Download, EDL, Spreadtrum y MTK con DA si hay un fichero
`MTK_AllInOne_DA.bin` en el directorio actual). En Windows,
`--frp` y `--watch` crean una consola nueva si no se lanzaron
desde una terminal (ver Arranque).
Cada sonda imprime además la información del equipo leída en
ese modo (modelo, serie, versiones).

## Estructura (src/)

57 ficheros `.rs`, 33.945 líneas (2026-11-18, tras la reorganización de módulos + Xiaomi v1).

```text
src/
├── main.rs            # binario: lista lo conectado, clave RSA, menú / --frp / --watch
├── menu.rs            # menú de consola (dialoguer)
├── core/              # compartido: usb_monitor, bulk_channel, device_info, gpt, pmt, dry_run
├── adb/               # mod.rs (ADB + shell v2), auth.rs (clave RSA), sync.rs (sync v1), sync2.rs (sync v2)
├── fastboot/          # mod.rs (descubrimiento + watcher), protocol.rs (conexión y bucle de comandos), commands.rs (getvar, flash, erase)
├── samsung/           # mod.rs (re-exports), mtp.rs, odin.rs, frp/ (mod.rs = AT, frp14.rs = TalkBack/Chrome 14/15), transport.rs
├── qualcomm/          # mod.rs (re-exports + consts EDL), sahara.rs, firehose.rs, transport.rs
├── spreadtrum/        # mod.rs (re-exports), protocol.rs (HDLC, checksums, BSL, SpdError), transport.rs (apertura bulk + CDC), commands.rs (SpdSession)
├── mtk/               # mod.rs (BROM + BromTransport/BromProto), brom_serial.rs (BROM por COM), da/ (mod.rs, parser.rs, legacy.rs, xflash.rs, xml.rs, flash_info.rs, seccfg.rs, seccfg_v3.rs, sej.rs, emi.rs, sej_ext.rs, extensions.rs)
├── xiaomi/            # mod.rs (detección VID 0x2717), bootloader.rs (oem device-info, getvar anti, entrada a EDL)
└── gui/               # mod.rs, app.rs, panels_*.rs
```

Cada protocolo vive en su carpeta; lo compartido entre dos partes de un
mismo protocolo vive en el `mod.rs` de la carpeta o en un `transport.rs`
propio, nunca duplicado.

## Módulos

| Archivo | Qué hace | Estado |
|---|---|---|
| `core/usb_monitor.rs` | Detección USB, listado VID/PID, detección de modo (`DeviceMode`), watcher general, `open_with_retry()`. | Listo. Detección por VID/PID ampliada: EDL (0x05c6:0x9006/0x9008/0x900e/0x901d/0x90db), BROM y Preloader MTK (varios PIDs de mtkclient), Download Samsung (7 PIDs de odin4), Spreadtrum (0x1782:0x4d00). |
| `core/bulk_channel.rs` | Transporte bulk compartido y ÚNICA apertura en 4 pasos (2026-11-17): `open()` para ADB/Fastboot, `open_interface()` para cualquier clase/subclase/protocolo, `open_interface_matching()` / `open_interface_matching_any_bulk()`, `write_empty()`, `read_exact_skip_empty()` y `out_max_packet_size`. MTP/Odin (`samsung/transport.rs`) y EDL (`qualcomm/transport.rs`) ya la usan; `MtkChannel` está eliminado (ver Deuda técnica). | Listo. |
| `adb/mod.rs` | Solo ADB: detección, watcher filtrado, handshake CNXN, autenticación RSA con reintento, servicios con `AdbStream` (`shell()`, `exec_out()`, `open_service()`). Shell v2 (2026-11-17): `shell_v2()` / `shell_v2_with_timeout()` / `open_shell_v2()` sobre el servicio `shell,v2,raw:<cmd>`, con `ShellV2Result` (stdout y stderr separados, `exit_code: Option<u8>`); exige que el equipo anuncie la feature `shell_v2` (Android 7.0/API 24 o superior). | Listo. |
| `adb/auth.rs` | Clave RSA del host (`%USERPROFILE%\.android\adbkey`): carga/genera, firma el token AUTH (RSASSA-PKCS1-v1_5 + SHA-1), clave pública en formato Android de 524 bytes. | Listo. |
| `adb/sync.rs` | Protocolo sync v1 sobre `open_service("sync:")`: `SyncClient` con `list_dir`, `stat`, `recv`/`recv_to_writer`, `send` (con mtime) y `quit`. Dry-run 2026-11-17: `send`/`send_with_mtime`/`send_with_timeout` validan y anotan el plan sin escribir; lecturas sin guarda. | Listo. Sync v2 vive en `adb/sync2.rs` (fila siguiente). |
| `adb/sync2.rs` | Protocolo sync v2 (2026-11-17): `SyncClientV2` con `stat`, `list_dir`, `recv`/`recv_to_writer`, `send` y `quit` sobre el mismo servicio `sync:`; registros de 64 bits (`sync_stat_v2`/`sync_dent_v2`, 72/76 bytes), así que ya no hay tope de 4 GiB ni de 2038. Cada operación exige su feature del CNXN (`stat_v2`, `ls_v2`, `sendrecv_v2`) y falla con error claro si el equipo no la anuncia. Compresión brotli/lz4/zstd rechazada con error explícito (sin codecs en el proyecto); dry-run en `send` como en v1. Opt-in: v1 sigue siendo el comportamiento por defecto. | Listo, sin probar en hardware: verificado contra AOSP (`file_sync_protocol.h`, `file_sync_client.cpp`, `SERVICES.TXT`). |
| `core/device_info.rs` | Información del equipo (solo lectura), un lector por modo: ADB (`getprop`), Fastboot (`getvar`), MTP (device info), Download/Odin (PIT), EDL (HELLO Sahara), Spreadtrum (versión), MTK BROM (chip info, ME ID) y AT (`CGMI/CGMM/CGMR/CGSN`, único con IMEI). | Listo, sin probar en hardware: resultados parciales con avisos por campo. |
| `fastboot/` | Solo Fastboot: detección, watcher filtrado, comandos ASCII y `getvar`; `flash()` y `erase()` nuevos (2026-11-17, con dry-run: validan nombre/tamaño y `max-download-size`, anotan el plan sin mandar nada; `flash()` sube por `download:` en trozos de 64 KiB y espera 120 s el OKAY final). | Listo, sin probar en hardware: `command()` genérico no tiene guarda (también sirve para lecturas). |
| `samsung/` | MTP completo (`MtpSession`: device info, storages, listar objetos, bajar/subir/borrar) y Download/Odin (`OdinSession`: handshake, PIT, flasheo por slices, flasheo LZ4 con `flash_lz4()` — descompresión en el host — y `flash_lz4_compressed()` — passthrough, LOKE descomprime, 2026-11-17: `Lz4Flash` 0x66/0x05, `Lz4Slice` 0x66/0x06, `Lz4End` 0x66/0x07, gate por el bit 0x8000 de la sesión, bloques de 1 MiB como máximo, límite 30 MiB sobre el tamaño descomprimido; `accepts_lz4_passthrough()` decide si el frame vale — content size presente, bloque máximo 1 MiB, bloques independientes, sin checksum de bloque ni dict id — y si no, se usa `flash_lz4()`; dry-run en `flash()`/`flash_lz4()`/`flash_lz4_compressed()`/`send_pit()`). | Listo, con huecos: sin `dump_device_info`, sin `GetPartialObject`; el passthrough LZ4 está verificado contra samloader-rs, no contra un LOKE real. |
| `samsung/frp/mod.rs` | Bypass FRP Samsung: comandos AT por el puerto módem serie (`FrpAtSession`: sondeo `*#0*#`, secuencia que activa ADB) y bypass manual por ADB con comandos de settings (`run_manual_frp_bypass`). | Listo, sin probar en hardware: probado por los autores originales en Android 13; sin cambio de modo USB (el equipo debe estar ya en modo módem) y sin `frp.bin`. |
| `samsung/frp/frp14.rs` | FRP Samsung Android 14/15 (TalkBack → Chrome): guía de 10 pasos con estado (`Frp14Guide`, 8 pasos manuales en el teléfono + diagnóstico go/no-go si el equipo está parcheado), sonda de versión por ADB (`probe_android_version`), mitad ADB reutilizando `run_manual_frp_bypass` de frp/mod.rs (`run_frp14_adb_bypass`), apertura de Chrome por ADB con URL validada y verificación de flags tras el reinicio (`verify_setup_flags`); límite de 3 intentos/día por equipo (`Frp14AttemptLog`). | Listo, sin probar en hardware: las tasas de éxito de la fuente (90%+ en frp-freedom) son afirmaciones sin verificar y chocan con pruebas que dan el método clásico por parcheado en Android 12+; no descarga ni recomienda APKs de terceros. |
| `qualcomm/` | EDL: Sahara (`SaharaSession`: hello, subida del loader, chip id) y Firehose (`FirehoseSession`: configure, program, read, erase, patch, GPT; dry-run 2026-11-17 en `program()`/`erase()`/`patch()`/`set_bootable()`/`power_reset()`, validando contra GPT — en dry-run sigue leyendo el GPT para validar, sin mandar nada que escriba). | Listo, con huecos: un solo loader, sin multi-imagen, sin Memory Debug, sin imágenes sparse. |
| `src/spreadtrum/` | Unisoc/SPD: HDLC, handshake, subida FDL1/FDL2, `read_flash`, `write_flash` (con dry-run, 2026-11-17), `reset`, `erase()` (2026-11-17: `BSL_CMD_ERASE_FLASH` 0x0A, dirección + tamaño BE, ACK, timeout 30 s, dry-run) y `partition_list()` (2026-11-17: `BSL_CMD_READ_PARTITION` 0x2D sin parámetros, respuesta `BSL_REP_READ_PARTITION` 0xBA, timeout 15 s, solo lectura). Corrección 2026-11-17: `BSL_REP_READ_FLASH` es 0x93, no 0x82 (0x82 es `BSL_REP_INVALID_CMD`), verificado en `spd_cmd.h` de spreadtrum_flash (commit 3d05825). | Listo, sin probar en hardware: los tamaños de `partition_list()` a veces vienen en sectores de 4K, no en bytes — contrastar con la GPT antes de fiarse. |
| `xiaomi/` | Xiaomi / Redmi / POCO v1 (2026-11-18): detección por VID 0x2717 (`is_xiaomi_device` / `is_xiaomi`, cableado en `core/usb_monitor.rs::is_known_android`), estado del bootloader por Fastboot (`oem device-info` parseado — `XiaomiBootloaderInfo` — y `getvar anti`) y entrada a EDL (`adb reboot edl`, `fastboot oem edl`; en EDL manda `qualcomm/`). Sin probar en hardware. El desbloqueo con cuenta Mi queda FUERA de alcance: es de servidor (autenticación con Xiaomi), no hay protocolo local. | Listo, sin probar en hardware: `oem device-info` se lee por INFO (nuevo `FastbootConnection::command_with_info()`), no por el OKAY. |
| `mtk/mod.rs` | BROM/Preloader: handshake (`A0 0A 50 05`), HW code, target config, ME ID, `send_da` y `jump_da`, con `into_channel()` que entrega el `BulkChannel` al DA (ya no existe `MtkChannel`). Protocolo compartido por USB y serie: trait `BromTransport` + `BromProto` con `HandshakeConfig` (2026-11-17); `BromSession` es una cáscara fina sobre el protocolo. `set_command_echo()` cambia el eco de comandos a mano (por defecto: eco en Preloader, sin eco en BROM). | Parcial: sin SLA/DAA (claves del OEM); el protocolo DA vive en `mtk/da/`. |
| `mtk/brom_serial.rs` | BROM/Preloader por puerto COM (2026-11-17): `BromSerialSession` + `SerialChannel`, 115200 8N1 sin control de flujo, sin RTS/DTR; descubrimiento por puntuación con `find_mediatek_serial_ports()` (VID 0x0e8d +2, PID BROM +2, umbral ≥ 2, nunca el primer puerto) y apertura con `open()` / `open_named()` / `open_named_unchecked()`. Mismo protocolo que por USB (`BromTransport`): handshake sync `A0 0A 50 05`, 20 ms/byte, reinicio al byte 0 si el eco falla, pausa 0,1 s, 100 intentos, trozos de 512 B. | Listo, sin probar en hardware: la capa DA aún no acepta el canal serie tras `jump_da()`; duda abierta: el BROM no ecoa comandos según este proyecto (verificado en MT6789/da-boot) — si falla con "command echo mismatch", probar `set_command_echo(true)`. |
| `mtk/da/` | Protocolo DA: parser del fichero DA (V3/V4 por SoC y regiones), `DaSession` legacy V3 (setup por SoC, `boot_to_da2` por brom_send, checksums BE u16, readback tras escribir, `read_flash_info` con límites de escritura y `write_partition` por nombre, flujo DRAM 0xBC3 con `send_setup_with_dram` y extracción de EMI; `start()` lee y valida la fase DA1 completa — sync 0xC0 → `nand_info` BE u32 → contador NAND BE u16 con tope 16 + IDs → `emmc_info` BE u32 → 4 IDs eMMC BE u32 → ACK host 0x5A → 3 bytes de info (versión mayor/menor/BBID) — y guarda el resultado en el campo público `da1_info: Option<Da1FlashInfo>` con el tipo deducido: NAND si algún ID NAND ≠ 0, si no eMMC si el primer ID eMMC ≠ 0, si no NOR; `read_pmt()` 0xA5, `write_partition_pmt()` / `read_partition_pmt()` y `write_partition_any()` / `read_partition_any()` — GPT primero, PMT si no hay GPT o falta el nombre), `XFlashSession` V5 (packet lengths separados, SHUTDOWN, set/get_usb_speed, `get_storage_info`, `read_partition`/`write_partition` por nombre, `sej_aes`, `boot_extensions()`) y `XmlSession` V6 (ACK de 4 bytes, drenaje de logs, `get_hw_info`, `write_partition`, `sej_aes`, `boot_extensions()`). | Parcial: quedan SLA/DAA y la magia DA (0x99886622 vs 0x22668899); el layout de `SejParams` y el nombre `CMD:EXT-SEJ` no están verificados en el cable. |
| `mtk/da/seccfg.rs` | Escritor de seccfg V4 (punto 10 de §13.6): `parse_seccfg` (magias, versión 4, tamaño 60, hash verificado con Sha = SHA-256 directo y SW = AES-256-CBC con clave fija), `read_seccfg` y `write_seccfg` (con sesión: verifican también las variantes HW por el motor SEJ, `parse_seccfg_with_session` / `build_seccfg_bytes_with_session` / `verify_hash_with_session`), `build_seccfg_bytes` (puro, solo Sha/SW) y `write_seccfg` (no-op si ya está en el estado, dry-run, escritura por `write_partition` con límites y readback, relectura y restauración si el readback difiere). Variantes por transporte (`parse_seccfg_with_transport` / `build_seccfg_bytes_with_transport` / `verify_hash_with_transport`, 2026-11-17): el hash HW también se verifica por XFlash/XML a través de la extensión `sej_aes`. | Listo, sin probar en hardware: solo se exponen como objetivo bloquear (1) y desbloquear (3). |
| `mtk/da/seccfg_v3.rs` | Lector/escritor de seccfg V3 (punto 10 de §13.6, el otro formato): cabecera "AND_SECCFG_v", 0x1860 bytes, interior cifrado de 0x1830 bytes (attr + enc_len: bloquear = DEFAULT + 0x01000000, desbloquear = UNLOCK + 0x07F20000), `detect_seccfg_format` (V3 por prefijo, V4 por magia 0x4D4D4D4D), detección del algoritmo SW → HwV4 → Hw → HwV3 (mismo SW del host y mismo motor SEJ en multi-bloque que V4), `read_seccfg_v3` y `write_seccfg_v3` con las mismas defensas que V4 (no-op por reglas de transición de mtkclient `create`, dry-run, readback + restauración). Variantes por transporte (`parse_seccfg_v3_with_transport` / `build_seccfg_v3_bytes_with_transport`, 2026-11-17): el interior HW también se descifra/cifra por XFlash/XML a través de la extensión `sej_aes`. | Listo, sin probar en hardware: hacc y Penumbra no cubren V3 (única fuente: mtkclient `seccfg.py`); no se escriben registros OTP (los flujos V3 no los leen); solo se exponen como objetivo bloquear y desbloquear. |
| `mtk/da/sej.rs` | Driver del motor SEJ/HACC por registros (DA legacy, `read_reg32`/`write_reg32_live`): verifica y crea hashes HW de seccfg (V2 = legacy + XOR, V3 = init no-legacy, V4 = init legacy; tabla de bases por hw_code de mtkclient, 68 SoCs; si el motor no marca listo tras 20 lecturas, error en vez de seguir con datos dudosos) y descifra/cifra el interior del seccfg V3 en multi-bloque (`decrypt_multi`/`encrypt_multi`, 0x1830 bytes). | Listo, sin probar en hardware: solo DA legacy; XFlash/XML usan la extensión `sej_aes` (`mtk/da/sej_ext.rs`); las vías HW/HWXOR personalizadas quedan fuera. |
| `mtk/da/emi.rs` | Extracción del blob EMI del preloader (`extract_emi`, verificado contra mtkclient `daconfig.py` `m_extract_emi`: marcador MMM, mlen/siglen, dramsize, `MTK_BLOADER_INFO_v` / `MTK_BIN`) y resultado de la configuración DRAM (`DramConfig`); `dram_match_keys` / `format_dram_id` para buscar el preloader que corresponde al equipo. | Listo, sin probar en hardware: un preloader malformado devuelve `None` en vez de recortar a ciegas. |
| `mtk/da/sej_ext.rs` | Extensión SEJ AES para XFlash/XML (`SejParams` de 12 bytes, `SejKeyId`/`SejKeySize`, `SejExtError`, trait `SejAesTransport`) y verificación de seccfg V4/V3 por XFlash/XML (`read_seccfg_xflash/xml`, `write_seccfg_xflash/xml`, `read_seccfg_v3_xflash/xml`, `write_seccfg_v3_xflash/xml`) con las mismas defensas que en legacy. | Listo, sin probar en hardware: requiere una DA2 con extensiones arrancada (sin ella, error claro); el layout de `SejParams` y el nombre `CMD:EXT-SEJ` se deducen de Penumbra y no están verificados en el cable; por XML solo HwV4 es alcanzable; el framing SEJ de mtkclient (0x0F000B) queda fuera. |
| `core/gpt.rs` | Tabla de particiones GPT (pura, sin I/O): parseo de PGPT/SGPT, CRC32 de cabecera y de entradas, aritmética con checked_*, resolución de particiones por nombre. `parse_gpt_lenient()` (2026-11-17): PGPT solo, sin CRC, hasta 512 entradas ≥ 56 B — mismo conjunto aceptar/rechazar que el parseo viejo de Firehose, que ahora la usa. | Listo, sin probar en hardware: sin reconstrucción ni escritura de GPT. |
| `core/pmt.rs` | Tabla de particiones PMT de MediaTek (2026-11-17, pura, sin I/O): `parse_pmt()` con variantes de entrada 0x60/0x58/0x4C y detección por puntuación (gana la variante con más entradas válidas; empate = error `AmbiguousVariant`); `PmtTable::find()`, `resolve_pmt_partition()` y `revalidate()`. La rama 0x58/0x4C de mtkclient está rota y no se copió. Se lee del equipo con `DaSession::read_pmt()` (0xA5, fase DA2) y se escribe por nombre con `write_partition_pmt()` / `read_partition_pmt()` o `write_partition_any()` / `read_partition_any()` (GPT primero, PMT si no hay GPT o falta el nombre). | Listo, sin probar en hardware: 9 tests unitarios; la variante real de cada equipo solo se confirma leyéndola del hardware. |
| `mtk/da/extensions.rs` | Extensiones DA (2026-11-17): `boot_extensions()` en `XFlashSession` (boot_to_da2 → `ExtAck` 0x0F0000 → 3 paquetes seguidos DeviceCtrl + `ExtSetupDaCtx` 0x0F0001 + `DaCtx` de 8 campos → `extensions_booted`) y en `XmlSession` (`CMD:EXT-ACK` → descarga → `CMD:EXT-DA-CTX` + `CMD:END`). `XFlashExtension` / `XmlExtension` (binarios `da_x.bin` / `da_xml.bin`, NO incluidos: son de Penumbra/mtk-payloads, AGPL), `XFlashDaCtx` (8 campos: sej_base, tzcc_base, da2_base, da2_size, write/read_pkt_len, storage_type, usb_log) y `XmlDaCtx` (sej_base, tzcc_base, ssr_base, da2_base, da2_size, storage, usb_log). `DaExtError::BinaryMissing` si falta el binario. mtkclient usa OTRO binario e ids (0x0F0001/0x0F000B, carga 0x4FFF0000), incompatible con este framing; rechazado explícitamente. | Listo, sin probar en hardware: 11 tests unitarios; falta el binario, el analizador binario de DA2, las tablas tzcc/ssr/uart por SoC (en 0), extloader + re-firmado DA1 (solo DAs ≥ finales 2023). Qué comprobar primero en hardware: orden de los 8 campos `DaCtx` + layout 12 B de `SejParams`; nombres `CMD:EXT-ACK` / `CMD:EXT-DA-CTX` / `CMD:EXT-SEJ`; intercambio `ExtAck` (variante Penumbra sin status vs mtkclient con status); `ExtSetupDaCtx` sin status (variante mtkclient con status si falla). |
| `src/main.rs` | Ejemplo: lista lo conectado, carga la clave RSA y despacha al menú (`src/menu.rs`), a `--frp` o a `--watch`. Arranque en Windows (2026-11-18): subsistema GUI, doble clic → GUI directa, desde terminal → menú de consola (`AttachConsole` + reapertura de `CONIN$`/`CONOUT$`), `--frp`/`--watch` crean consola si no la hay (`AllocConsole`). El modo automático (`watch_mode`) lista, vigila y prueba cada modo al conectar. | Listo. |
| `src/menu.rs` | Menú interactivo de consola con flechas y Enter (`dialoguer`): 13 operaciones + salir; solo pregunta, elige y despacha a los módulos. | Listo, sin probar en hardware. |

## Dependencias (últimas estables verificadas en crates.io)

| Crate | Versión | Para qué |
|---|---|---|
| nusb | 0.2.9 | USB (`watch_devices`, bulk) |
| futures-lite | 2.6.1 | `block_on` del watcher |
| rsa | 0.10.0 | Firma AUTH (features `pkcs1v15`, `sha1`) |
| sha1 | 0.11.0 | Solo la firma del token AUTH |
| base64 | 0.23.1 | Clave pública Android |
| rand | 0.10.4 | `SysRng` para generar la clave RSA (rand 0.10 renombró `OsRng` a `SysRng`; `rand_core` ya no es dependencia directa, solo transitiva de `rsa` y `rand`) |
| dialoguer | 0.12.0 | Menú de consola: selección con flechas (`Select`) y texto (`Input`) |
| num-bigint | 0.5.1 | `rr = (2^2048)² mod n` de la clave pública |
| serialport | 4.10.1 | Puerto serie COM (`samsung/frp/mod.rs`; sin default-features: `libudev` es solo de Linux) |
| sha2 | 0.11.1 | SHA-256 del hash de seccfg (`mtk/da/seccfg.rs`; ya estaba en `Cargo.lock` como transitiva de `rsa`) |
| aes | 0.9.4 | AES-256 por bloques para el algoritmo SW de seccfg (`mtk/da/seccfg.rs`; el CBC se hace a mano, sin padding; resuelto a 0.9.4 en `Cargo.lock` desde la compilación SEJ) |
| lz4_flex | 0.14 | Descompresión de frames LZ4 para el flasheo Odin (`samsung/odin.rs`, feature `frame`; 0.14.0 es la última estable verificada en lib.rs/Vulert 2026-11-17 — no existe 0.14.2; ya está en `Cargo.lock`) |
| windows-sys | 0.61 | APIs de consola de Windows (`AttachConsole` / `AllocConsole` / `SetStdHandle`, `src/main.rs`, solo `cfg(windows)`; 0.61.2 es la última estable, crates.io 2026-11-18; features `Win32_System_Console` + `Win32_Foundation`) |

## Notas por módulo

- **ADB:** SHA-1 está roto como hash general, pero el protocolo ADB
  exige exactamente esa firma para el token AUTH; no se usa para
  nada más. `shell()` es shell v1: mezcla stdout y stderr y no
  devuelve exit code (añade `; echo EXIT:$?`). Un solo stream a la
  vez por conexión.
- **Sync:** v1 solo tiene archivos > 4 GiB y fechas tras 2038 que no caben en sus u32; v2 (`adb/sync2.rs`) los cubre con registros de 64 bits, pero exige que el equipo anuncie `stat_v2`/`ls_v2`/`sendrecv_v2`. Si una transferencia falla a la mitad, el stream queda a medias: `quit()` y reabrir.
- **Samsung:** la clave pública Odin y el PIT salen de samloader-rs;
  donde el doc de odin4 y el código discrepan, manda el código y
  queda marcado en comentarios. El reset USB antes del handshake no
  se puede hacer (nusb no lo soporta en Windows).
- **Qualcomm:** el loader Firehose es específico de cada SoC
  (`prog_emmc_firehose_XXXX.mbn/.elf`). `read_partition()` carga la
  partición entera en RAM; para userdata usa `read_raw_sectors()`.
  Duda abierta: si nusb acepta un OUT de longitud cero para el ZLP.
- **Spreadtrum:** FDL1/FDL2 y sus direcciones salen del `.pac` del
  equipo. Sin FDL firmados no se ejecuta código en el BootROM.
- **MTK:** sin el DA firmado correcto para el SoC, el BROM lo
  rechaza; SLA/DAA necesitan claves del OEM. El puerto COM
  ("MediaTek USB Port") está implementado desde 2026-11-17
  (`mtk/brom_serial.rs`: 115200 8N1, `BromSerialSession` con el
  mismo protocolo que por USB), pero la capa DA aún no acepta el
  canal serie tras `jump_da()` — el DA solo toma `BulkChannel`.
  El protocolo DA vive en `mtk/da/`: tras `jump_da`,
  `DaSession` (legacy), `XFlashSession` (V5) o `XmlSession` (V6).
  El setup DA1 y el salto a la DA2 de XFlash están implementados
  con los IDs verificados en mtkclient y Penumbra; quedan sin
  verificar el setup y el salto de la DA1 legacy.

## Deuda técnica (para la próxima vuelta)

- Consolidación de transportes (hecho 2026-11-17): `BulkChannel::open_interface()` es ahora la única apertura en 4 pasos (`bulk_channel.rs`: `open_matching`, `open_interface_matching`, `open_interface_matching_any_bulk`, `write_empty`, `read_exact_skip_empty`, `out_max_packet_size`). `MtkChannel` está eliminado: `BromSession` guarda el `BulkChannel` y `into_channel()` lo entrega tal cual; la capa DA toma `BulkChannel`. MTP/Odin (`samsung/transport.rs`) y EDL (`qualcomm/transport.rs`) están unificados sobre ella, y Firehose usa `core/gpt.rs::parse_gpt_lenient()`. Quedan fuera con motivo: `src/spreadtrum/` (control transfer `SET_CONTROL_LINE_STATE`, reclama la interfaz 0 como fallback, errores `SpdError`) y `mtk/brom_serial.rs` (COM, no USB).
- `src/spreadtrum/` usaba `Device::control_out(...)` con argumentos
  posicionales: corregido en esta revisión a
  `Interface::control_out(ControlOut { ... })` tras reclamar la
  interfaz, verificado contra docs.rs nusb 0.2.9 (en Windows,
  `Device::control_out` no está soportado).
- `adb-module-explained.md` explica el módulo ADB en detalle; los
  demás módulos se documentan en sus propias cabeceras.
- `docs/test-dispositivos-reales.md` recoge los procedimientos de
  prueba con hardware real (qué probar primero en cada módulo,
  criterios de éxito/fracaso y reglas anti-brick); nada de lo
  entregado en 2026-11-17 está verificado más allá de inspección +
  compilación + tests unitarios.
