# Pruebas con dispositivos reales — ALEJA Tool

Lista completa preparada 2026-11-22 (America/Havana).
**Nada de lo que está aquí se da por verificado hasta probarlo en un equipo real.**
`cargo check` 0 errores y los tests (586/586) solo verifican la lógica, nunca el
hardware. Estado del código: main en eb8a7164 (2026-11-25). Cada prueba indica equipo, modo, qué demuestra y su riesgo.
Un solo cambio por prueba, y anotar el resultado (modelo, serie, modo,
parche mensual, qué se hizo, qué respondió el equipo).

## Equipos

| Equipo | Para qué sirve | Estado |
|---|---|---|
| **SM-A505G** (Galaxy A50, Exynos 9610) | FRP / ADB / MTP / info por módem | Equipo de laboratorio |
| **SM-A125U1** (Galaxy A12, MTK6765, firmware A125U1UES8CWL1) | Odin/Download y MTK (BROM/DA) | Equipo de laboratorio |
| **Samsung Galaxy A36 (SM-A366U)** | — | **Teléfono personal: NO es equipo de pruebas, nunca** |
| **Motorola moto g - 2025** | — | Es suyo (confirmado 2026-11-22), pero **no está confirmado como equipo de pruebas**; si lo usa para algo, que lo diga él primero |

> El A505G es Exynos y el A125U1 es MTK6765. No se intercambian: lo de
> FRP/ADB va al A505G y lo de Odin/MTK va al A125U1.

## Reglas anti-brick (valen para todas)

1. **Solo lectura primero.** Antes de escribir, todas las lecturas del procedimiento.
2. **Dry-run antes de escribir.** Toda escritura/borrado tiene dry-run: correrlo
   primero, leer el plan y comprobar dirección, tamaño y partición.
3. **Copia de seguridad antes de escribir en una partición.** Volcarla entera
   a fichero (`modelo_serie_particion_fecha.bin`). Sin copia, no se escribe.
   Si el readback difiere, restaurar los bytes originales.
4. **Nunca borrar/escribir** splloader, uboot, boot, preloader, lk, tee,
   nvram/nvdata, persist, secro, proinfo, salvo que el procedimiento lo pida
   explícitamente. Ante la duda, la partición es crítica.
5. **FRP14: límite de 3 intentos/día por equipo.** Un equipo que falló no se
   insiste: se anota y se deja para otro día.
6. **Un solo cliente USB a la vez.** Cerrar `adb.exe`, SamFw y Odin antes de
   reclamar el puerto (el COM es exclusivo).
7. **Si el equipo deja de responder, no insistir.** Desconectar, esperar,
   volver a conectar y leer el estado. No repetir el comando destructivo.
8. **Batería >50 %**, cable bueno directo al PC, sin hubs dudosos.
9. **Solo tus propios equipos.**

Riesgo: 🟢 **LECTURA** (seguro, no escribe nada) · 🟡 **REINICIO** (reinicia el
equipo, no escribe flash) · 🔴 **DESTRUCTIVO** (escribe o borra: solo equipo
de laboratorio, con copia primero).

---

## 1. Arranque de la app y modelo zip (exe + carpetas)

El código nuevo está **subido a GitHub (commit 93eef512, 2026-11-24)**. Para probar con él, haz pull y compila. El zip es:
`aleja-tool.exe` + `mtk-da/` (11 archivos) + `platform-tools/` (4 archivos).
Ya no hay nada embebido ni carpetas de caché: el programa busca cada archivo
junto al `.exe` y, si no está, en `assets/` del repo, verificando tamaño +
SHA-256. Si falta o cambió, da error nombrando el archivo y los lugares
donde lo buscó.

- [ ] **1.1 Lanzar la GUI desde el zip.** Doble clic al `.exe` con las dos
  carpetas al lado. *Para qué:* comprobar que la app arranca, que el campo
  del DA ya viene lleno con MTK_DA_V5 en disco y que **no crea
  ninguna carpeta de caché** al arrancar. 🟢 LECTURA
- [ ] **1.2 Resolver MTK con la carpeta ausente.** Quitar `mtk-da/` y abrir
  un panel MTK. *Para qué:* comprobar que el error nombra el archivo y los
  dos lugares buscados, en vez de fallar raro. 🟢 LECTURA
- [ ] **1.3 Resolver platform-tools.** Quitar `platform-tools/` y pulsar
  "Leer información" (ADB). *Para qué:* comprobar que el error es claro y
  que, con la carpeta presente, `adb.exe`/`fastboot.exe` corren desde ahí.
  🟢 LECTURA
- [ ] **1.4 Armar el zip con `package.ps1` en tu Windows.** El script nunca
  se ha ejecutado (no hay PowerShell en esta máquina). *Para qué:* comprobar
  que produce `ALEJA-Tool.zip` con `aleja-tool.exe` + `mtk-da/` +
  `platform-tools/`, y que falla claro si falta el `.exe` o algún archivo.
  🟢 LECTURA
- [ ] **1.5 Primera apertura real de los selectores de archivo.** Probar
  "Browse…" en varios sitios (DA y preloader en los 3 paneles MTK, restore
  de seccfg, loader/program/read-out en EDL, FDL1/FDL2/read-out en SPD,
  `.lz4` en Samsung) y "Reset to default DA". *Para qué:* los diálogos no se
  pudieron probar sin pantalla aquí; comprobar que abren, que empiezan en la
  carpeta del campo y que cancelar no cambia nada. 🟢 LECTURA
- [ ] **1.6 Ventanas de confirmación centradas.** Abrir cualquier confirmación
  (FRP, seccfg, MTK erase, EDL, SPD, Samsung). *Para qué:* antes salían en
  la esquina; comprobar que ahora salen centradas en tu pantalla. 🟢 LECTURA
- [ ] **1.7 Probe `--watch`.** Correr el `.exe --watch` con un equipo
  conectado. *Para qué:* comprobar que detecta el modo y usa el DA por
  defecto en disco. 🟢 LECTURA
- [ ] **1.8 Compilar y correr los tests en tu Windows (eb8a7164).** Pull de
  main y `cargo test`. *Para qué:* comprobar que compila sin errores y que
  pasan los **612 tests esperados**. **Los 67 ya están en mtk-assets (da/
  tiene 71, verificados byte a byte) — primera compilación descarga
  ~174,5 MB; no borres `assets/mtk-da/` después.**
- [ ] **1.9 Portada y barra superior (lote 1 del rediseño, b190ae96) +
  navegación por destinos (lote 2, 11687800) + steppers (lote 3, eb8a7164).**
  Abrir la herramienta: arranca en Portada (tarjeta de equipo activo,
  accesos rápidos, salida del último trabajo). Correr un trabajo
  (p. ej. Leer información) y comprobar que la barra muestra
  "Último: … — OK/error/cancelado" y la Portada su salida; activar
  Dry-run y comprobar que el badge DRY-RUN solo sale con él
  activado. Comprobar la barra lateral con 9 destinos (Portada,
  Equipos y diagnóstico, Dispositivos probados, ADB / Fastboot,
  Samsung, Qualcomm (EDL), Spreadtrum, MTK, Xiaomi) y la tira de
  pestañas del destino activo; en Samsung, achicar la ventana a
  ~800–960 px y comprobar que las 9 pestañas envuelven sin
  recortarse y la activa se distingue en ambos temas, y que las
  etiquetas largas de la barra ("Equipos y diagnóstico",
  "Dispositivos probados") no se truncan. Steppers: en el panel de
  flasheo .tar, con un slot con fichero, comprobar que se ve
  "1. Archivos ✓ → 2. Particiones → 3. Plan → 4. Confirmar" y que
  la etapa avanza al inspeccionar y al validar el plan; en la
  limpieza con ceros, comprobar el stepper de 3 etapas y la línea
  de sesión Odin guardada; en la cadena MTK, comprobar el stepper
  de 4 etapas al correr Upload DA. *Para qué:* el ajuste
  vertical del chip en la barra y el envuelto de pestañas solo se
  ven en ejecución real. 🟢 LECTURA

> **SUBIDO en b18bf554 (2026-11-23):** dos lotes. (1) Total de sesión:
> ALEJA anuncia el total descomprimido del plan UNA sola vez al equipo
> con 0x64/0x02 tras enviar el PIT (antes lo anunciaba por partición),
> para que la barra del teléfono siga el flasheo completo; si algún
> .lz4 no trae content size, sigue el anuncio por partición de siempre.
> Una cabecera LZ4 corrupta ya no se traga como "total desconocido":
> devuelve error claro. (2) Reinicio automático: tras un flasheo
> exitoso con trabajo, ALEJA cierra la sesión y envía la orden de
> reinicio (0x67/0x01); sin reinicio tras dry-run, Stop ni fallo, y
> si el cierre falla no se envía el reinicio. Tests esperados
> **524/524**.
  Sin esto no hay prueba de nada de lo nuevo. 🟢 LECTURA

## 2. Monitoreo USB y barra de puerto

- [ ] **2.1 Listar dispositivos USB.** "Refrescar" en el panel de dispositivos.
  *Para qué:* comprobar que detecta y clasifica **solo teléfonos** (ADB,
  Fastboot, MTP, Download, EDL, SPD, BROM/Preloader, módem AT). 🟢 LECTURA
- [ ] **2.2 Leer información del equipo por modo.** "Leer información" con el
  equipo en cada modo (ADB, Fastboot, MTP, Download, EDL, SPD, BROM,
  módem AT). *Para qué:* comprobar que muestra solo lo que realmente leyó,
  sin campos en blanco ni "-". 🟢 LECTURA
- [ ] **2.3 Barra superior "Puerto:".** Probar el desplegable (Automático por
  defecto + puertos Samsung con nombre amistoso de Windows) y que si el
  puerto desaparece vuelve a Automático. *Para qué:* comprobar que la etiqueta
  muestra el nombre real en tu PC (p. ej. el "#4"). 🟢 LECTURA
- [ ] **2.4 La selección sobrevive al reinicio.** Leer el PIT, reiniciar a
  Download y comprobar que el puerto sigue seleccionado (SelectionMemory,
  TTL 60 s). *Para qué:* esto era el "No device selected" ×11 de antes.
  🟢 LECTURA
- [ ] **2.5 Respuesta corta o corrupta del equipo.** Si algún equipo responde
  datos truncados, la herramienta debe devolver un error, no cerrarse.
  *Para qué:* comprobar en la práctica el endurecimiento anti-pánico (0
  `unwrap`/`expect` en producción). Solo se observa si ocurre. 🟢 LECTURA

## 3. ADB / Fastboot (solo por `adb.exe` / `fastboot.exe`)

El ADB/Fastboot USB propio se eliminó: todo va por CLI. El módulo ADB es
solo reboot e info.

- [ ] **3.1 ADB: leer información.** Con el equipo en ADB. *Para qué:*
  comprobar que la info completa llega (modelo, serie, versión). 🟢 LECTURA
- [ ] **3.2 ADB: reiniciar en los 5 modos.** System, Download, Recovery,
  Bootloader y PowerOff, uno por uno. *Para qué:* comprobar que cada botón
  reinicia al destino correcto. 🟡 REINICIO
- [ ] **3.3 Fastboot: reiniciar en los 5 modos.** System, Bootloader, Recovery,
  EDL y PowerOff. *Para qué:* lo mismo que 3.2, por fastboot. 🟡 REINICIO
- [ ] **3.4 Fastboot: leer información.** Con el equipo en Fastboot. *Para qué:*
  comprobar que `getvar` interno devuelve la info. 🟢 LECTURA
- [ ] **3.5 Recuperación automática del servidor ADB.** Matar el servidor
  (`adb kill-server`) o desconectar con la app abierta y pedir una acción
  ADB. *Para qué:* comprobar que el kill/start es automático por debajo, sin
  hacerlo a mano. 🟢 LECTURA
- [ ] **3.6 Autenticación RSA.** Conectar un equipo sin autorizar y pulsar
  Allow en el teléfono. *Para qué:* comprobar que la clave de
  `%USERPROFILE%\.android\adbkey` autentica y no se queda colgado. 🟢 LECTURA
- [ ] **3.7 APK manager: instalar un APK.** Panel "APK: instalar APK/XAPK"
  (o consola "APK: instalar APK/XAPK"): crear un listado, agregar un .apk
  y "Instalar lista" con un equipo en ADB. *Para qué:* comprobar que instala
  con `adb install -r` y que el listado queda guardado. 🟢 ESCRITURA
- [ ] **3.8 APK manager: instalar un XAPK con splits y OBB.** Agregar un
  .xapk real (base + splits + .obb) e instalarlo. *Para qué:* comprobar que
  `install-multiple -r` instala base+splits y que cada OBB queda en
  `/sdcard/Android/obb/<paquete>/`. 🟢 ESCRITURA
- [ ] **3.9 APK manager: persistencia de listados.** Cerrar la herramienta y
  volver a abrirla. *Para qué:* comprobar que los listados y sus entradas
  siguen ahí (apk-manager.json junto al .exe) y que un JSON corrupto avisa
  sin borrar el fichero. 🟢 LECTURA

## 4. Samsung: información por el módem AT

La info rica (IMEI, CSC, versiones AP/BL/CP, estado FRP) **no sale del MTP**,
sale del módem Samsung por AT. El `GetDeviceInfo` de MTP (0x1001) solo da
fabricante, modelo, versión y serie.

- [ ] **4.1 Leer la información rica por el módem.** Con el Samsung encendido
  en modo normal. *Para qué:* comprobar IMEI, CSC, AP/BL/CP y FRP leídos por
  AT. 🟢 LECTURA
- [ ] **4.2 Probar `AT+IMEINUM` a mano en el COM del módem.** SamFw lee el IMEI
  por el módem pero nuestro `AT+CGSN` no responde. *Para qué:* si `AT+IMEINUM`
  responde, es el comando que falta en el lector de info. 🟢 LECTURA
- [ ] **4.3 Confirmar que en Download los comandos AT no contestan.** Con el
  equipo en Download, intentar leer por AT. *Para qué:* confirmar que en ese
  modo solo corre el protocolo Odin por el serie, sin WinUSB. 🟢 LECTURA

## 5. Samsung: MTP

- [ ] **5.1 Listar la raíz MTP.** "List MTP root" con el equipo en MTP.
  *Para qué:* comprobar storages y objetos listados contra el Explorador de
  Windows. **Bloqueado:** hoy falla sin WinUSB; hace falta Zadig para asignar
  WinUSB al equipo. Es decisión tuya, no está hecho. 🟢 LECTURA
- [ ] **5.2 `GetDeviceInfo` (0x1001).** *Para qué:* confirmar que solo devuelve
  fabricante, modelo, versión y serie (la corrección del 2026-11-18). 🟢 LECTURA
- [ ] **5.3 Re-probar la lectura MTP tras el arreglo de IIDs (b3bec8f3).**
  *Para qué:* en 2026-11-22 falló con E_NOINTERFACE por dos IIDs copiados
  mal a mano; ya están corregidos. Comprobar que ahora lee la info del
  equipo por WPD. 🟢 LECTURA

## 6. Samsung: Download / Odin (por puerto serie)

Transporte serie primero (115200 8N1), fallback a USB. Handshake ODIN→LOKE.
**No existe borrado por partición en el protocolo Odin verificado**: el único
borrado real es NandErase 0x64/0x07 solo para userdata. Lo demás es cero-fill
(no es un borrado real: el bootloader decide qué particiones acepta).

- [ ] **6.1 Volcar el PIT por serie.** En el **A125U1** en Download. *Para
  qué:* comprobar handshake, sesión y el PIT real (55 entradas: frp id=24,
  1 MiB; persistent id=31, 512 KiB; userdata id=50). Verificado 2026-11-20;
  repetir rápido con el build actual. 🟢 LECTURA
- [ ] **6.2 Respaldar el archivo PIT.** "Download / Odin: backup PIT file".
  *Para qué:* comprobar que el respaldo automático del PIT se guarda en
  disco. 🟢 LECTURA
- [ ] **6.3 Flashear `.lz4` crudo.** Primero dry-run, luego de verdad, en una
  partición **no crítica**, con copia antes y readback después. *Para qué:*
  comprobar el flasheo por serie con imagen descomprimida en el host.
  🔴 DESTRUCTIVO
- [ ] **6.4 Flashear `.lz4` por passthrough.** Solo si `accepts_lz4_passthrough()`
  es `true` (content size presente, bloques ≤1 MiB, independientes, sin
  checksum ni dict id). *Para qué:* comprobar que el LOKE acepta 0x66/0x05,
  0x66/0x06 y 0x66/0x07 y deja los mismos bytes que 6.3. 🔴 DESTRUCTIVO
- [ ] **6.5 Borrar userdata (NandErase) + reinicio automático.** En el
  **A125U1**, con copia de lo importante antes. *Para qué:* comprobar que
  0x64/0x07 borra y el equipo reinicia solo al asistente de configuración.
  🔴 DESTRUCTIVO
  **RESULTADO 2026-11-23 ~21:42 EST (A115F, COM6, build b18bf554): Erase
  OK (device erase sector size: 11814912). La orden de reinicio NO se pudo
  enviar** ("The reboot command could not be sent; the erase already
  succeeded, reboot the phone by hand") — el equipo dejó de contestar por
  COM6 al final, mismo patrón que el reinicio tras el flasheo (error 31).
  El borrado en sí salió bien; reiniciar a mano (Vol- + Power).
- [ ] **6.6 Cero-fill de persistent.** En el **A125U1**, con copia antes
  (tienes `persistent.bin` de 512 KiB, 455 bytes no cero, contenido opaco).
  *Para qué:* frp ya se probó y el bootloader lo rechaza ("[frp] partition
  is not allowed download", LOKE error -1, verificado 2026-11-20); persistent
  **nunca se intentó** y su estado es desconocido. 🔴 DESTRUCTIVO
- [ ] **6.7 Leer PIT, reiniciar a Download y listar particiones.** El flujo
  completo en un solo job. *Para qué:* comprobar que la selección sobrevive
  al hueco del reinicio y las 55 particiones se listan con userdata no
  seleccionable. 🟢 LECTURA
- [ ] **6.8 Flasheo normal de firmware por serie.** Con un firmware Samsung y
  su PIT. *Para qué:* comprobar el flasheo completo por COM, no solo
  particiones sueltas. 🔴 DESTRUCTIVO
- [ ] **6.9 Flashear `frp-persistent-zero.tar` con Odin real.** El `.tar` ya
  está creado (persistent.img en ceros primero, frp.img en ceros segundo).
  *Para qué:* comprobar el resultado en el **A125U1**; se espera el mismo
  rechazo en frp que en 6.6. Anotar el resultado, que sigue pendiente.
  🔴 DESTRUCTIVO
- [ ] **6.10 Botón "Reboot to Download" desde Download.** En el **A125U1**
  en Download (panel Download/Odin, acción 10 de consola Samsung).
  *Para qué:* comprobar que 0x67/0x02 reinicia a Download sin salir del
  modo. 🟡 REINICIO
- [ ] **6.11 Leer información en Download sin reiniciar ni leer el PIT.**
  Con el equipo en Download, "Leer información". *Para qué:* comprobar que
  la lectura ya no reinicia el equipo ni devuelve la lista de particiones
  (info y PIT son dos funciones distintas). 🟢 LECTURA
- [ ] **6.12 Flasheo de firmware con checkboxes (f64af73d).** Con el firmware
  que estás bajando. Primero dry-run, luego de verdad. *Para qué:* comprobar
  que el panel lista las particiones con checkbox bajo cada slot, que
  desmarcar boot.img lo salta de verdad (y sale en el informe como
  "deselected"), y que el aviso AVB aparece al desmarcar boot/vbmeta.
  Probar también desmarcar la imagen USERDATA con el borrado encendido:
  no se flashea la imagen pero el NandErase final sigue borrando.
  **En 8521c480 la ventana de confirmación ya NO lista las particiones**:
  solo los ficheros por slot, el borrado y los avisos (a petición de
  Lachi, 2026-11-23).
  **En 30f9e851 (2026-11-23) el panel se rediseñó** como el de la
  captura que mandó Lachi: fila "Autocompletar" (elegir un fichero
  rellena los 5 slots desde su carpeta; la carpeta es el conjunto,
  los slots sin fichero se vacían), checkbox por slot (desactivado
  = excluido del plan), casillas Reboot (ON por defecto), Check MD5
  (OFF) y NAND erase (OFF, antes "Borrar datos del usuario", con la
  repartición con el .pit incluida como siempre), botones FLASH y
  Clear. Probar: Autocompletar con la carpeta del firmware, un slot
  desactivado, Reboot OFF (flashea y hay que reiniciar a mano) y
  Check MD5 ON (verifica los .tar.md5 antes de flashear; la GUI se
  congela unos segundos con un AP grande, es el hilo de UI).
  **En 24f2e36c la ventana cambió**: cada slot (BL/AP/CP...) es un
  desplegable con sus particiones y la lista tiene scroll, para que
  los botones "Flash for real"/"Cancel" se vean siempre. Comprobar
  que la ventana cabe en pantalla y que plegar un slot funciona.
  **En 74e3e9b5 se arregló el fallo que impedía abrir la sesión
  por COM6** (la DVIF partida rompía el handshake LOKE) y el
  equipo ya se auto-selecciona / se elige desde la barra lateral.
  **RESULTADO 2026-11-23 13:15 UTC (build d0d41c44, log
  aleja-tool-2026-11-23_13-15-12.txt): ¡EL FLASHEO FUNCIONA!**
  Handshake OK (protocolo v3 por COM6, sin error LOKE), PIT
  backup guardado, 16 particiones flasheadas (BL completo + boot
  + dtbo + recovery). super.img.lz4 (2,5 GB) NO terminó: Lachi
  pulsó Stop durante su flasheo (la barra del teléfono había
  completado y la herramienta no mostraba nada, por eso paró el
  job) y el job cerró con `USB error: A device attached to the
  system is not functioning. (os error 31)`. super quedó parcial:
  reflashear super completo (el BL está intacto, Download debe
  seguir funcionando). Secundario: CP/modem.bin nunca se flashea
  — el PIT no tiene partición llamada 'modem.bin' (ver su nombre
  real en el PIT).
  **En 8dc96a82: barra de progreso (panel + log cada 5%) y Stop
  por trozo (cancelación limpia por trozo; el informe ya no
  muestra FAILED al parar).** Para el reintento del super: la
  barra muestra el progreso real; si hay que parar, el Stop
  funciona y el informe dice qué quedó flasheado.
  **RESULTADO 2026-11-23 ~20:40 EST (build con barra de progreso,
  log pegado en el chat): ¡FLASHEO COMPLETO! 23 particiones OK**
  (BL 13 + boot + dtbo + recovery + super + vbmeta + metadata +
  cache + omr + prism + optics). **super.img.lz4 llegó al 100%
  (2,37 GB / 2,37 GB), total 100%.** CP/modem.bin sigue sin
  flashearse (no hay partición 'modem.bin' en el PIT). El
  teléfono NO reinició al terminar: es por diseño — el flasheo
  solo cierra la sesión (0x67/0x00, sin reinicio) y el informe
  dice "Flash OK. Reboot the phone by hand to apply the change."
  Hay que reiniciarlo a mano (Vol- + Power). La barra del
  teléfono no mostró progreso: ALEJA anunciaba el total al equipo
  por partición (set_total_bytes con el tamaño descomprimido de
  cada partición), no el total de la sesión, así que la barra del
  teléfono era por partición y no reflejaba el flasheo completo.
  **En b18bf554 ALEJA anuncia el total de la sesión UNA sola vez
  (0x64/0x02 con el total descomprimido del plan, tras el PIT):**
  en el próximo flasheo, mirar si la barra del teléfono sigue el
  flasheo completo, incluido el super.
  **REINICIO AUTOMÁTICO (SUBIDO en b18bf554, 2026-11-23): tras un
  a mano": cierra la sesión (0x67/0x00) y envía la orden de
  reinicio (0x67/0x01) — el informe dice "Reboot order sent to
  the phone" (la orden se envió; que el teléfono reinicie se ve
  en el equipo, la herramienta no lo afirma).** La decisión vive
  en un solo sitio (`should_reboot_after_flash`): solo con éxito
  real y al menos una partición, el PIT o el borrado ejecutado;
  un informe vacío (todo saltado) NO reinicia. Sin reinicio tras
  dry-run, cancelación (Stop) o fallo. Si el cierre falla, no se
  envía el reinicio (bug real arreglado en `finish()`). En el
  próximo flasheo, comprobar en hardware: (1) el teléfono
  reinicia solo tras un éxito; (2) NO reinicia tras dry-run,
  Stop ni fallo; (3) el paso "reiniciar a mano" queda obsoleto.
  Tests: 524 en total (514 del lote del total de sesión + 10
  nuevos: 7 de la decisión + 3 del orden/errores de finish).
  **RESULTADO 2026-11-23 ~21:36 EST (A115F, COM6, build b18bf554, log
  pegado en el chat): flasheo completo OTRA VEZ — 23 particiones, super
  100%, total 100%. Session total anunciado UNA vez: 4.417.595.972 bytes
  (descomprimido). PERO la orden de reinicio FALLÓ: "Flash OK, but the
  reboot order failed: USB error: A device attached to the system is not
  functioning. (os error 31)" — el cierre 0x67/0x00 pasó y el envío de
  0x67/0x01 falló porque el equipo deja de contestar por COM6 al final de
  la operación larga. El teléfono NO reinició solo: reiniciar a mano.
  Pendiente: qué mostró la barra del teléfono (decide si el total
  anunciado debe ser descomprimido, como ahora, o comprimido como odin4).
  **VERIFICADO 2026-11-23 ~21:48 EST por Lachi: la barra del teléfono
  salió e hizo bien el progreso — el total descomprimido es el correcto,
  se queda así. También reinició** (pese a la orden de reinicio fallida:
  el teléfono reinició por su cuenta o a mano). **NO ARRANCÓ
  (~21:57 EST): se quedó en el logo tras el flasheo completo + borrado.**
  Sospecha de Lachi: problema físico (memoria o procesador). Antes de
  darlo por hardware: probar recovery (Vol+ + Power) con factory reset
  desde ahí, y un reflasheo con borrado ON (con el .pit del CSC).
  Cosmético: el total del progreso baja 100%→96% tras el super
  (finish_partition cuenta la partición terminada dos veces hasta que
  empieza la siguiente) y la línea 100% de OPTICS sale duplicada.
  **ARREGLADO en 8c950850 (2026-11-23): el snapshot ya no vuelve a sumar
  la partición terminada (campo current_partition_finished) y GUI/consola
  no registran dos veces la misma línea 100%. Tests: 525 (1 nuevo de
  regresión).**
  **En 05451547 (2026-11-23) la ventana de confirmación ya NO lista los
  ficheros por slot** (a petición de Lachi): solo opciones y avisos.
  **En 2dc004d9 (2026-11-24) los desplegables de particiones van en línea
  bajo la fila de su propio slot** (a petición de Lachi): comprobar que
  cada desplegable sale pegado a su fichero y no en una sección aparte.
  **RESULTADO 2026-11-23 ~22:33 EST (A115F, COM6, build 30f9e851, log
  aleja-tool-2026-11-24_03-33-22.txt): el reflasheo con NAND erase ON
  (repartition) FALLÓ al enviar el PIT: "LOKE error on command 0x65/0x03:
  0" y la pantalla mostró "SECURE CHECK FAIL : PIT". NO se escribió nada
  (0 particiones) — el PIT del teléfono sigue intacto. CAUSA: send_pit
  mandaba 0x65/0x02 con el tamaño y 0x65/0x03 con el tamaño, copiado del
  volcado; la SUBIDA usa 0x65/0x01 con el tamaño y 0x65/0x02 con el
  tamaño (odin4 odin_send_pit). ARREGLADO en 78b861c7 (2026-11-24, +1
  test de regresión, 535 tests). PENDIENTE: reintentar la repartition en
  el A115F con el fix; si tras ella sigue en logo fijo sin recovery, es
  la eMMC.
  **RESULTADO reintento 2026-11-23 ~22:49 EST (log
  aleja-tool-2026-11-24_03-49-52.txt): FALLÓ en un paso nuevo — 0x65/0x01
  contestó 12288 (el tamaño del PIT actual del teléfono) y el chequeo
  exigía 0. Arreglo: los 3 pasos aceptan cualquier valor no negativo
  (odin_fail_check). Revisiones antes del push (pedidas por Lachi):
  Gemini confirmó secuencia y chequeo; DeepSeek confirmó secuencia y
  chequeo y pidió trocear la escritura del PIT en trozos de 1024 B (un
  solo write puede superar el límite bulk en algunos drivers USB).
  APLICADO en bbe75622 (trozos de 1024 B, ACK una sola vez al final, +
  Stop antes de empezar; test con PIT de 9 entradas, 1216 B). Detallito
  de Autocompletar en 93eef512: los slots sin fichero quedan desmarcados
  (USERDATA ya no queda marcado vacío). 536 tests. PENDIENTE: reintentar
  la repartition con este build.
  **RESULTADO reintento 2026-11-23 ~23:04 EST (log
  aleja-tool-2026-11-24_04-04-43.txt, build 93eef512): FALLÓ en un
  paso nuevo — \"short read: got 0 of 8 bytes\": el teléfono se quedó
  mudo (0 bytes en 3 s) en algún punto de send_pit, y el log NO dice
  en cuál (0x65/0x00, 0x65/0x01, ACK de los datos o 0x65/0x02 dan el
  mismo mensaje). 0 particiones, PIT intacto. Diferencia contra el
  intento 03:33 UTC (un solo write → ACK recibido): el troceado en
  1024 B. ARREGLO PENDIENTE DE REVISIÓN (Gemini + DeepSeek, regla de
  Lachi): volver a UN SOLO write (odin4-exacto) + cada paso de send_pit
  nombra su error (pit_step_error), +1 test (el error debe decir
  \"send_pit data ACK\"). 537 tests, cargo check + check --tests 0
  errores. PENDIENTE: revisión de los dos, push, y reintentar la
  repartition; el próximo log dirá el paso exacto si vuelve a fallar.
  **REVISIÓN (Gemini + DeepSeek, 2026-11-23 23:11–23:13 EST): los dos
  confirman el revert.** Gemini: el troceado mete flushes intermedios
  que desincronizan el framing; aceptó la refutación del chequeo de
  Stop tras el write (no hay escenario donde abortar entre datos y
  0x65/0x02 sea más seguro). DeepSeek REFUTÓ su propio consejo de
  trocear: en CDC-ACM el flush por llamada bloquea hasta vaciar el
  FIFO y puede pasarse de los 3 s; 11.364 B está muy por debajo de
  cualquier límite bulk (los reales aparecen a partir de 64 KB).
  Aplicado además: ACK del PIT a 5 s solo en ese paso + parse_pit con
  nombre + 2 tests más (539 tests). No aplicado (DeepSeek, opcional):
  log del valor del ACK — odin.rs no loguea por diseño, el log lo
  llevan los llamadores. **SUBIDO en aca28f95 (2026-11-24, 1 fichero:
  odin.rs). PENDIENTE: reintentar la repartition con este build.
  **RESULTADO reintento #4 2026-11-23 ~23:17 EST (log
  aleja-tool-2026-11-24_04-17-05.txt, build aca28f95): FALLÓ en el
  write único — "send_pit PIT data (single write): USB error: The
  I/O operation has been aborted ... (os error 995)". El nombre del
  paso FUNCIONÓ: 0x65/0x00 y 0x65/0x01 contestaron bien y el fallo
  está exactamente en la escritura de los datos. El 995 es un aborto
  del SO/driver (típico: el equipo se cae del USB o se cierra el
  handle mientras escribía), no un rechazo del teléfono. 0
  particiones, PIT intacto. PENDIENTE: mirar si el teléfono sigue
  en Download y si COM6 sigue presente (cable/puerto); si se cayó
  el USB, volver a entrar en Download y reintentar.**
  **En 239f3a5a (2026-11-24) Re-partition y NAND erase van SEPARADOS**
  (decisión de Lachi, 2026-11-23 23:30 EST: "Sí, sepáralos"): antes
  una sola casilla controlaba repartición, imagen USERDATA y
  NandErase; ahora "Re-partition" manda solo el .pit del CSC (0x65)
  y "NAND erase" manda solo la imagen USERDATA + NandErase 0x64/0x07
  al final. El fallo del PIT es SOLO del send_pit: **Lachi confirmó
  2026-11-24 00:22 CDT que con NAND erase desmarcado flashea
  normal** — el flasheo 0x66 y el USB están bien. **Nuevo modo de
  reintento: Re-partition ON + NAND erase OFF** (repartición sin
  borrado). **El teléfono SIGUE en Download** (foto 2026-11-24
  00:21 CDT, sin SECURE CHECK FAIL tras el 995 — el aborto fue del
  lado del PC). PENDIENTE: reintento #5 con ese modo; si la
  repartition sale y sigue en logo fijo sin recovery, es la eMMC.
  También pendiente el cruce con Odin3 oficial (repartition con el
  .pit del CSC) para decidir si es el teléfono o ALEJA.
  **En 30b706bc (2026-11-24) el panel tiene colores por línea en el
  registro** (fallo rojo, éxito verde, aviso amarillo, omitido gris)
  **y ayuda contextual** (tooltips en las 4 opciones + Autocompletar;
  el párrafo largo de NAND erase plegado en "Help: what each option
  does"; aviso rojo siempre visible: NAND erase borra todos los
  datos y no se puede deshacer). Comprobar en la próxima apertura
  del panel: colores, tooltips y que el aviso rojo se ve sin abrir
  la ayuda.
  🔴 DESTRUCTIVO (el flasheo real)
- [ ] **6.13 Desactivar/restaurar actualizaciones Samsung por ADB
  (c05c80ea).** En un Samsung real por ADB. *Para qué:* comprobar que
  `pm uninstall -k --user 0` quita soagent y wssyncmldm, y que restaurar
  los vuelve a poner con `pm install-existing`. 🟢 LECTURA
- [ ] **6.14 Leer la información en Download con DVIF (sin sesión).** Con
  el equipo en Download, mandar "DVIF" (4 bytes) y leer la cadena
  `@#MODEL=...;VER=...;DID=...;RAND=...=@#`. *Para qué:* AndroidUtility
  saca TODA la info del equipo así, antes del handshake ODIN (captura
  real 2026-11-23, A115F). Si funciona en el A125U1, ALEJA puede dar la
  info en Download sin AT y sin sesión. Probar primero por USB y luego
  por COM. **IMPLEMENTADO en 477426f2** (probe fail-soft de 500 ms antes
  del ODIN + campos en "Leer información"): queda la prueba en hardware. 🟢 LECTURA
- [ ] **6.15 Exportar scatter MTK desde el PIT del CSC (13c25b3).** En el
  panel de flasheo Samsung por tar, con un CSC y un BL en sus slots:
  botón "Exportar scatter" y abrir el .txt en SP Flash Tool. *Para qué:*
  comprobar que SP Flash Tool carga el scatter (direcciones y tamaños
  del PIT, preloader primero como SYS0) y que las particiones coinciden
  con la GPT leída por DA. Si el BL no trae preloader.img, el mensaje
  lo avisa. En UFS, revisar la región del preloader (sale EMMC_BOOT_1;
  la cabecera del scatter avisa). 🟢 LECTURA

## 7. FRP Samsung

- [ ] **7.1 FRP por AT "Enable ADB (MTP)" con la confirmación manual de
  `*#0*#`.** En el **A505G** con FRP activo. *Para qué:* el bypass funcionó
  3× (2026-11-18), pero el flujo cambió con la fusión: ahora hay una
  confirmación manual de `*#0*#` y los reportes dicen UNCONFIRMED en vez de
  éxito. Hay que re-probar el flujo **como quedó**, no el de antes.
  🔴 DESTRUCTIVO (cambia props del sistema; reversible con factory reset)

  > **RESULTADO 2026-11-24 15:56 UTC (G986U):** el bypass FUNCIONÓ en
  > un SM-G986U (Galaxy S20 Ultra 5G, Snapdragon 865 "kona", Android
  > 11, parche 2021-01-01, CSC XAA, G986USQU1CTLB): el log 15-55-27
  > dio 3× "Access is denied" (puerto ocupado), un minuto después en
  > COM263 el test mode no se confirmó por el probe (AT+KSTRINGB
  > FAIL) pero se siguió con la confirmación manual; ronda 1 con
  > "Access is denied" al reabrir COM263, pero ADB apareció igual;
  > todos los settings OK y Settings abierto; reboot no confirmado
  > (exit 255) — queda el reset manual en el equipo. **CONFIRMADO
  > por Lachi 2026-11-24: el FRP quedó quitado tras el reset manual
  > — AGREGADO a Tested Devices en 13c25b3.**
  > **RESULTADO 2026-11-26 17:45 UTC (J327T1):** el bypass FUNCIONÓ en
  > un SM-J327T1 (Galaxy J3 Prime, Exynos 7570, Android 7.0, parche
  > 2019-08-01, CSC TMK, J327T1UVS4ASH2): el primer intento no encontró
  > puerto módem; en COM269 el test mode no se confirmó por el probe
  > (AT+KSTRINGB FAIL) pero se siguió con la confirmación manual;
  > ronda 1 con "Access is denied" y COM269 perdido al re-enumerar,
  > pero ADB apareció igual; todos los settings OK y Settings abierto;
  > reboot no confirmado (exit 255) — queda el reset manual en el
  > equipo. **CONFIRMADO por Lachi 2026-11-28: el FRP quedó quitado
  > tras el reset manual — AGREGADO a Tested Devices en 1a8d39e1.**
  > **RESULTADO 2026-11-23 22:13 UTC (A205G, no A505G):** el bypass
  > FUNCIONÓ en un SM-A205G (Galaxy A20, Android 9, Exynos 7885,
  > A205GUBU4ASK2, parche 2019-11-01, CSC TPA): test mode no confirmado
  > por el probe, ronda 1 con "Access is denied" al reabrir COM262,
  > pero ADB apareció igual; todos los settings OK y Settings abierto;
  > reboot no confirmado (exit 255) — queda el reset manual en el
  > equipo. **CONFIRMADO por Lachi 2026-11-28: el FRP quedó quitado
  > tras el reset manual — AGREGADO a Tested Devices.**
  > **RESULTADO 2026-11-23 20:24 UTC (A042M, Android 13, MT6765):** FALLÓ — 10/10 rondas sin ADB; AT+DEBUGLVC=0,5
  > responde OK con "+CME Error:PACM(AP),PROTECTED_NO_TOK"; la info por AT
  > no se pudo leer.
- [ ] **7.2 Botón "FRP (ADB)".** Tras 7.1, con ADB ya visible. *Para qué:*
  comprobar que el bypass por ADB completa los `settings` y el asistente ya
  no pide la cuenta anterior. 🔴 DESTRUCTIVO
- [ ] **7.3 FRP14 TalkBack → Chrome (Android 14/15).** Guía de 10 pasos en el
  **A505G** (o Samsung Android 14/15 con FRP). *Para qué:* comprobar si el
  equipo deja llegar a Chrome (paso 2, go/no-go, antes de perder tiempo) y
  si el bypass por ADB confirma los flags tras el reinicio. Límite de 3
  intentos/día por equipo. 🔴 DESTRUCTIVO
- [ ] **7.4 Sondeo del módem.** `AT+KSTRINGB=0,3` y detección del puerto por
  VID 0x04e8. *Para qué:* comprobar que el sondeo responde y el puerto
  correcto se abre (nunca el primero a ciegas). 🟢 LECTURA
- [ ] **7.5 Modo consola `--frp`.** *Para qué:* comprobar que el flujo AT
  funciona también desde consola, no solo desde la GUI. 🔴 DESTRUCTIVO
- [ ] **7.6 Borrado FRP por PIT alias en Download (método MTK 2026, EFT
  Pro Method 5).** En el **A125U1** en Download. *Origen:* log público
  de EFT Pro 5.6.9 (GsmZone, SM-A156U1, MT6789, A156U1UEU3BXG8,
  2026-11-28): el PIT modificado reescribe la entrada `userdata` para
  que apunte a los bloques de `persistent` (blkStart 112640, 128
  bloques) y luego a los de `frp` (blkStart 63232, 256 bloques); por
  cada objetivo, SetPit ×3 + NandErase 100/7 (0x64/0x07) ×2; el teléfono
  cree borrar `userdata` y borra `persistent` y `frp`; reinicio y FRP
  quitado (6 s según el log). *Para qué:* comprobar si el alias burla
  el "[frp] partition is not allowed download" que ALEJA chocó con el
  cero-fill (2026-11-20, LOKE error en 0x66/0x03). Las direcciones salen
  del PIT real del equipo (leerlo primero; 101 entradas en el A156U1);
  la userdata real no se toca. *Pasos (todo en UNA sesión, sin reinicios
  a Download en el medio):* 1) leer y respaldar el PIT; 2) PIT
  modificado con `userdata` → bloques de `persistent`, mandar PIT
  (SetPit) y NandErase 100/7 sobre `userdata`, intercalados SetPit,
  erase, SetPit, erase, SetPit; 3) lo mismo con `userdata` → bloques de
  `frp`; 4) reinicio normal y reset manual, confirmar FRP quitado. El
  log NO restaura el PIT original ni reinicia a Download entre pasos —
  verificar tras el reinicio que el PIT del teléfono sigue intacto
  (leerlo de nuevo y comparar). 🔴 DESTRUCTIVO (borra frp y persistent;
  el PIT se respalda, pero por Odin no hay lectura de esas particiones
  para respaldarlas antes).
  > **Nota de Lachi 2026-11-29 (revisada):** al ver que el log no
  > reinicia a Download en el medio, puede que este sea el método nuevo
  > MTK 2026, el que usa DFT Pro (el log es MT6789, el grupo V6/2026).
  > Matiz: EFT sí reinicia al final (6 s) y DFT Pro no reinicia siquiera
  > (~1 s); el reinicio final puede ser solo un paso de EFT. La captura
  > USBPcap (§14) sigue pendiente para confirmar si DFT Pro usa este
  > alias o un comando directo distinto.

## 8. Qualcomm EDL (Sahara + Firehose)

Equipo necesario: Qualcomm en EDL (VID 0x05c6) + loader Firehose correcto
para el SoC. **No tienes un Qualcomm de laboratorio definido todavía**; sin
equipo + loader no se puede probar nada de esta sección.

- [ ] **8.1 Handshake Sahara.** *Para qué:* comprobar hello, subida del loader
  y lectura del chip id (Sahara 2.0/3.0). 🟢 LECTURA
- [ ] **8.2 Leer la GPT (parseo lenient).** *Para qué:* comprobar que la GPT
  real se lee con las particiones esperadas y que el lenient no se salta
  entradas con first_lba 0. 🟢 LECTURA
- [ ] **8.3 Leer una partición pequeña.** *Para qué:* comprobar `read_partition`
  y que para userdata se usa `read_raw_sectors()` (no cargar la partición
  entera en RAM). 🟢 LECTURA
- [ ] **8.4 Programar una partición no crítica.** Dry-run primero, luego de
  verdad, con copia antes y readback después. *Para qué:* comprobar
  `program()` con validación contra la GPT. 🔴 DESTRUCTIVO
- [ ] **8.5 Borrar una partición no crítica.** Dry-run primero, luego de
  verdad. *Para qué:* comprobar `erase()` con validación contra la GPT.
  🔴 DESTRUCTIVO

## 9. Spreadtrum (Unisoc)

Equipo necesario: Unisoc en descarga (VID 0x1782 PID 0x4d00) + FDL1/FDL2 de
su `.pac`. **Tampoco tienes un SPD de laboratorio definido todavía.**

- [ ] **9.1 Pedir la versión.** *Para qué:* comprobar la conexión y `version()`.
  🟢 LECTURA
- [ ] **9.2 Subir FDL1/FDL2.** *Para qué:* comprobar que los loaders suben a
  RAM (no escribe flash). 🟢 LECTURA
- [ ] **9.3 Listar particiones.** *Para qué:* comprobar la tabla y el engaño
  conocido: a veces los tamaños vienen en sectores de 4K, no en bytes.
  Contrastar con la GPT o el `.pac` antes de fiarse. 🟢 LECTURA
- [ ] **9.4 Leer flash de una partición pequeña.** *Para qué:* comprobar
  `read_flash()` y comparar con lo esperado. 🟢 LECTURA
- [ ] **9.5 Borrar un rango no crítico.** Dry-run primero, luego de verdad,
  con copia antes; comprobar ACK dentro de 30 s y releer el rango (debe leer
  borrado, no basura). *Para qué:* comprobar que `erase()` no toca fuera del
  rango pedido. 🔴 DESTRUCTIVO
- [ ] **9.6 Escribir flash en un rango no crítico (nuevo panel, be3685f0).**
  Dry-run primero, luego de verdad: comprobar que el backup `<fichero>.bak`
  se guarda ANTES de escribir, que la escritura completa, y que el readback
  coincide. Si el FDL es de feature phone (SC6531E), probar con el checkbox
  de ignorar 0xA4; en cualquier otro chip 0xA4 debe dar error. *Para qué:*
  comprobar que `write_flash()` ya tiene flujo real (antes no tenía ningún
  llamador) y que el backup + readback funcionan. 🔴 DESTRUCTIVO

## 10. MTK (BROM / DA) — en fases, sin saltar

Fases: 1) solo lectura, 2) dry-run, 3) erase FRP, 4) unlock, 5) erase
userdata, 6) relock al final. Equipo candidato: **A125U1 (MT6765)**.
DA por defecto: MTK_DA_V5 (selector automático por chip desde 0559dc6c;
antes era la AllInOne de Oppo). Los 4 DA empiezan por
`MTK_DOWNLOAD_AGENT` con magic **0x99886622** (resuelto, M1).
**Los jobs de borrado respaldan la partición ENTERA antes (userdata
multi-GB, en streaming, sin límite de tamaño): comprobar espacio libre en
disco antes.**

### 10.A Solo lectura

- [ ] **10.1 BROM por USB: handshake + chip info + ME ID.** *Para qué:*
  comprobar sync `A0 0A 50 05`, `hw_code()`, `chip_info()`, `me_id()` y
  `target_config()`. 🟢 LECTURA
- [ ] **10.2 BROM por COM ("MediaTek USB Port").** *Para qué:* comprobar la
  detección por puntuación (VID 0x0e8d, PID BROM, descripción), el handshake
  por serie y que hw_code/chip_info/ME ID coinciden con los de USB.
  ✅ Resuelto 2026-11-23: el BROM SÍ ecoa cada comando (verificado por
  COM23 en el A125U1: handshake + chip info + target config + ME ID +
  SOC ID). 🟢 LECTURA
- [ ] **10.3 Subir DA + leer flash info + GPT/PMT.** *Para qué:* comprobar
  `send_da()` + `jump_da()`, la fase DA1 completa (sync 0xC0 → nand_info →
  IDs → emmc_info → ACK 0x5A), `send_setup()` con SOC_OK, `boot_to_da2()` y
  `read_flash_info()` con tamaño creíble; que el tipo de flash deducido
  coincida con el real; y que la GPT (o PMT, variante 0x60/0x58/0x4C) liste
  las particiones esperadas. 🟢 LECTURA
- [ ] **10.4 Leer una partición por nombre.** *Para qué:* comprobar
  `read_partition_any()` por GPT/PMT y comparar con lo esperado. 🟢 LECTURA
- [ ] **10.5 DRAM (error 0xBC3) + EMI del preloader.** Solo si un equipo
  devuelve 0xBC3 en el setup. *Para qué:* comprobar `extract_emi()`,
  `dram_match_keys()` y `send_setup_with_dram()`; un EMI incorrecto es DRAM
  mal configurada y riesgo de brick: si falla, probar otro preloader, no
  forzar. 🟢 LECTURA
- [ ] **10.6 Leer seccfg (V3/V4 + estado de bloqueo).** Con DA legacy en marcha
  y la partición localizada. *Para qué:* comprobar `detect_seccfg_format()`
  (V3 por "AND_SECCFG_v", V4 por magia 0x4D4D4D4D) y la verificación del hash
  (Sha/SW/Hw por el motor SEJ). Si ningún algoritmo verifica el hash, **no
  se escribe nada**. 🟢 LECTURA
- [ ] **10.7 Backup de seccfg a fichero.** *Para qué:* comprobar que el backup
  se guarda en disco con sidecar JSON, SHA-256, y que rechaza sobrescribir
  un backup existente. 🟢 LECTURA

### 10.A2 Nuevas pruebas (2026-11-23, commits 82f07f69 y 0559dc6c)

- [ ] **10.A2.1 read32 por BROM (COM23, A125U1).** *Para qué:* comprobar el
  read32 arreglado en 82f07f69 (eco de dirección y cantidad + status antes
  y después de los datos, como mtkclient): leer un registro conocido y
  que el valor coincida. Si el status sale distinto de 0 pero pequeño,
  anotarlo (mtkclient acepta <= 0xFF). Desbloquea leer el preloader desde
  BROM (dump_preloader desde SRAM). 🟢 LECTURA
- [ ] **10.A2.2 Subir DA por serie + leer flash info + GPT.** *Para qué:*
  primera prueba real del DA por serie (selector automático: MT6765 → V5
  XFlash): Upload DA, `get_storage_info`, GPT con las 53 particiones, y
  que el CID/producto/tamaños legibles de a7e8d7e4 salgan bien. Ojo: si el
  DA ecoa los bytes escritos, las lecturas fallan con status mismatch
  (ruidoso, no corrupción silenciosa). Probar **con y sin** el preloader
  CXJ2 (preloader.img ya extraído). 🟢 LECTURA
  **RESULTADO 2026-11-24 05:20 UTC (log aleja-tool-2026-11-24_05-20-27-7626515e.txt, build con el arreglo DA1 24f2e36c, por USB [0e8d:0003]): el 0x1d15 SE FUE** — la cabecera del SEND_DA pasó, los datos subieron y el checksum coincidió. Fallo nuevo al final: **"SEND_DA final status error: 0x7017" = DAA_Security_Error** (mtkclient): el BROM verificó la firma de la DA1 y la rechazó; el MTK_DA_V5 genérico no lo acepta este A125U1 con DAA activo. **xiaomi_9 TAMBIÉN 0x7017** (captura 2026-11-24 01:06 EST, mismo Read partitions por USB): segundo DA rechazado. **El AllInOne de UMT TAMBIÉN 0x7017** (log aleja-tool-2026-11-24_06-05-37.txt, DA C:\UMTool\UltimateMTK2\DA\MTK_AllInOne_DA.bin): tercer DA rechazado. Conclusión: no es el fichero — el BROM rechaza cualquier DA por la vía normal con DAA activo; UMT solo pasa porque corre su exploit primero. PENDIENTE: probar V6 y oppo_2 (rápidos, pero el patrón dice que darán lo mismo); si ninguno pasa, la vía es el bypass DAA (kamakiri) o la DA OEM de Samsung, que ALEJA no tiene aún.
  **NUEVO INTENTO — SEND_AUTH (SUBIDO en d3445ada, 2026-11-24):** `send_auth` (0xE2) antes de `send_da`, con campo "Auth file" en el panel MTK y pregunta en consola; puerta DAA por target_config (fail-open deliberado si no se lee). Auth a probar: `auth_sv5.auth` (2.256 B, cabecera MMM + FILE_INFO). **Riesgo abierto: el eco de la longitud no está confirmado en el MT6765 — si el send_auth falla justo tras la longitud, el arreglo es escribirla sin eco (una línea, marcada como TODO en el código).** Si el auth es aceptado (status 0), la DA1 debería pasar y la cadena sigue a DA2 + flash info + GPT.
  **INTENTO 2026-11-24 09:25 UTC (log aleja-tool-2026-11-24_09-25-16.txt, MTK Read partitions por USB BROM, DA V5): 0x7017 OTRA VEZ, pero el auth NO se envió — el log no trae ninguna línea de send_auth** (ni "auth accepted" ni error de lectura): o el campo Auth quedó vacío, o el build no era d3445ada. No es una prueba del auth; hay que repetir con el campo relleno.
  **INTENTO 2026-11-24 09:30 UTC (log aleja-tool-2026-11-24_09-30-35.txt, 2 intentos): EL AUTH FUE ACEPTADO — "auth accepted (SEND_AUTH OK)" en los dos intentos.** El 0x7017 se fue. Fallo nuevo: `send_da failed: command echo mismatch: sent 0xd7, got 0x1e` (intento 1) y `got 0x1d` (intento 2) — el BROM no ecoa el 0xD7 tras el auth; valores distintos cada vez, huele a desincronización (bytes sobrantes del intercambio del auth) o a que tras el auth el BROM manda un status en vez del eco. Pendiente: comparar la secuencia exacta con mtkclient (mtk_preloader.py send_auth/send_da) y corregir el paso entre auth y DA.
  **ARREGLO SUBIDO en 714b6af9 (2026-11-24):** send_auth ahora lee el status intermedio (antes de subir) y la palabra CRC (tras ZLP + 35 ms), como mtkclient — las 2 lecturas que faltaban y desalineaban 4 bytes el flujo. Gemini y DeepSeek APROBARON. 559 tests. **Pendiente: repetir Read partitions con el auth en el A125U1** — si el eco del 0xD7 ya sale bien, la DA1 debería pasar.
  **INTENTO 2026-11-24 09:51 UTC (log aleja-tool-2026-11-24_09-51-50.txt): 0x7017 OTRA VEZ, pero el auth TAMPOCO se envió — el log no trae línea de send_auth** (campo vacío o build anterior a d3445ada). El arreglo del eco sigue sin probarse en hardware. Ojo: el campo Auth se vacía al reiniciar la herramienta, hay que volver a elegir el fichero en cada lanzamiento.
  **MISMO LOG REENVIADO con 2 intentos más (aleja-tool-2026-11-24_09-51-50-f6e81102.txt): el auth SÍ se envió y los dos fallan `send_auth failed: auth error: SEND_AUTH failed with status 0x7009`.** El arreglo del eco funciona (intercambio completo, status final real, sin desalinearse) y revela que el "auth accepted" de las 09:30 era un FALSO POSITIVO: el código viejo leía el status intermedio (0x0000) como final. 0x7009 = error brom_scmd_send_auth de SP Flash Tool (fichero auth no válido; no está en el error.py de mtkclient): el BROM del A125U1 rechaza el auth_sv5.auth. El auth NO va a mtk-assets (decisión 03:51 EST). Candidato: xunhu.auth (MDC Optima, 2.256 B, SHA distinto).
  **Confirmado por Lachi 2026-11-24 05:07 EST: el 2º intento usó el xunhu.auth — LOS DOS AUTH CONOCIDOS ESTÁN RECHAZADOS (auth_sv5.auth y xunhu.auth, ambos 0x7009).** Quedan 7 .auth distintos en la colección (auth_sv5-umbrage, auth_lancelot [=selene], tecno, MT6762 vivo, REALME_MT6789, sv6 Pacman, sv6 PacmanPro) — enviados en auth-candidatos.zip; probar primero el auth_sv5-umbrage.
  **ANÁLISIS test1.pcapng 2026-11-24 (informe hidden_files/test1-analisis-auth-da-20261124.md): AndroidUtility NO mandó auth (ningún 0xE2) — no hay fichero que extraer. La DA1 es la xiaomi_9 (longitud exacta 216.440, prefijo 97,75 % idéntico): ya la tiene Lachi; no probar V6/oppo_2/otras DA1. Longitud verificada vs mtkclient: AndroidUtility manda la DA1 sin firma (216.440); ALEJA y mtkclient la mandan con firma (216.696) — no es el problema. Bloqueo = auth; quedan los 7 candidatos.**
- [ ] **10.A2.3 DA info en el panel (CID, producto, tamaños).** *Para qué:*
  comprobar que la info del DA se ve legible: eMMC 29,12 GB (área de
  usuario), BOOT1/BOOT2 4 MB, RPMB 16 MB, CID y nombre de producto
  (esperado: Samsung, producto DX68MB según la tabla EMI del preloader).
  🟢 LECTURA

### 10.B Dry-run (nunca escribe)

- [ ] **10.8 Dry-run de escritura de seccfg.** Hacia bloquear o desbloquear.
  *Para qué:* comprobar que el plan cuadra y que el no-op funciona (si ya
  está en el estado objetivo, no debe escribirse nada). 🟢 LECTURA
- [ ] **10.9 Dry-run de erase FRP.** *Para qué:* comprobar que el plan
  (dirección, tamaño, partición) cuadra antes de borrar de verdad. 🟢 LECTURA

### 10.C Escritura y borrado de verdad

- [ ] **10.10 Restaurar seccfg desde fichero.** Con el backup de 10.7.
  *Para qué:* comprobar que la restauración deja la partición como estaba.
  🔴 DESTRUCTIVO
- [ ] **10.11 Escribir seccfg (unlock) de verdad + readback + `fastboot getvar
  unlocked`.** Solo con el hash verificado y el estado distinto. *Para qué:*
  comprobar la escritura con readback (si difiere, la herramienta restaura
  los bytes originales) y que el equipo sigue arrancando desbloqueado.
  **Decidido 2026-11-22 (método Penumbra):** sin dm-verity (OFF), seccfg V4
  es el único camino, fastboot solo para verificar con `getvar unlocked`.
  Pendiente: ¿qué equipo? y ¿está probada la recuperación por BROM
  en ese equipo? 🔴 DESTRUCTIVO
- [ ] **10.12 Borrar FRP de verdad (DA legacy, FORMAT_CMD 0xD4).** Con el
  backup completo de la partición primero. *Para qué:* comprobar el borrado,
  el spot-check de 4 KiB y que el equipo arranca. 🔴 DESTRUCTIVO
- [ ] **10.13 Borrar userdata de verdad.** Con el backup completo en streaming
  primero (multi-GB, sin límite: comprobar espacio libre). *Para qué:*
  comprobar el borrado y el reinicio automático al asistente de
  configuración. 🔴 DESTRUCTIVO
- [ ] **10.14 Borrar cualquier otra partición.** Solo una no crítica, con
  copia antes. *Para qué:* comprobar `erase_partition_any()` por GPT/PMT.
  🔴 DESTRUCTIVO
- [ ] **10.15 Relock al final.** Solo con tu visto bueno explícito. *Para
  qué:* comprobar el relock. **Decidido 2026-11-22:** restaura el backup
  exacto primero; Default=1 de respaldo (el relock por V4 escribe
  Default=1, nunca Lock=4; Lock=4 solo para igualar a Penumbra.)
  🔴 DESTRUCTIVO
- [ ] **10.16 Panel hub "MTK: procedimientos".** Abrir el panel, elegir el
  A125U1 en el selector de catálogo y comprobar que DA/preloader se
  pre-rellenan. *Para qué:* comprobar el hub nuevo y que el EMI sale del
  preloader, no de un fichero aparte. 🟢 LECTURA
- [ ] **10.17 Tres modos de borrado: Wipe FRP / Wipe data / Wipe FRP and
  data.** Con el plan en pantalla (modo + backup por partición + aviso de
  factory reset si va userdata). *Para qué:* comprobar la ventana de
  confirmación y el job en dos fases en una sola sesión (primero copia de
  todas las particiones del plan; si una falla no se borra nada; luego
  borrado FRP primero, userdata la última, con spot-check por partición).
  Wipe data = userdata solamente por ahora. 🔴 DESTRUCTIVO
- [ ] **10.18 Submenú Partition manager en consola.** Menú MTK (ahora 6
  acciones): Partition manager → List / Wipe FRP / Wipe data / Wipe FRP
  and data / Erase one partition by name / Restore backup. *Para qué:*
  comprobar el submenú nuevo y que la cadena pide dispositivo + preloader
  y usa el EMI del preloader. Los wipes, con dry-run primero. 🟢 LECTURA
- [ ] **10.19 Prioridad COM > rusb en la detección MTK (f0559ec9).** Con el
  A125U1 en BROM con driver VCOM (COM23) + filtro libusb-win32 instalado.
  *Para qué:* comprobar que la herramienta ya no intenta el open por rusb
  (antes: "Access denied") y deriva al flujo BROM por COM. 🟢 LECTURA

> **No hay UI para seccfg por XFlash (V5) / XML (V6) todavía**: los accesos
> (`boot_extensions`, `write_seccfg_xflash/xml`) están listos pero ningún
> panel los pide, y falta el analizador DA2 que resuelve la tabla de
> punteros. No se puede probar ese camino hasta cablearlo. Los binarios
> `da_x.bin` / `da_xml.bin` correctos (Penumbra, de mtk-payloads) ya están
> en `mtk-da/payloads/`; los de GSM_RK (estilo mtkclient) **no sirven** y
> están en cuarentena.

## 11. Xiaomi

Equipo necesario: Xiaomi con bootloader y Fastboot/ADB. **Sin equipo Xiaomi
de laboratorio definido todavía.**

- [ ] **11.1 Leer estado del bootloader (`oem device-info`).** *Para qué:*
  comprobar el estado de bloqueo. 🟢 LECTURA
- [ ] **11.2 Leer anti-rollback (`getvar anti`).** *Para qué:* comprobar el
  valor anti-rollback. 🟢 LECTURA
- [ ] **11.3 Entrar a EDL por ADB y por Fastboot.** *Para qué:* comprobar los
  dos caminos de entrada a EDL. 🟡 REINICIO

## 12. Catálogo Tested Devices

- [ ] **12.1 Cargar y buscar en el catálogo.** Abrir el panel Tested Devices.
  *Para qué:* comprobar que el catálogo carga y la búsqueda por modelo
  funciona (insensible a mayúsculas, por modelo y código). 🟢 LECTURA
- [ ] **12.2 Registro del A505G.** *Para qué:* comprobar que muestra el método
  `samsung_frp_enable_adb_mtp_test_mode` ("Samsung FRP Enable ADB (MTP)
  (Test Mode)") y el resultado registrado. 🟢 LECTURA

---

## 13. Ya verificado en hardware (no hay que repetirlo, salvo re-chequeo rápido)

- [x] **FRP bypass 3× en el A505G** (2026-11-18): bypass por `adb.exe`
  embebido, ADB info completa, kill/start automático. El flujo cambió
  después (confirmación manual `*#0*#` + reporte UNCONFIRMED): re-probar
  como 7.1/7.2.
- [x] **Transporte Odin por serie en el A125U1** (2026-11-20): PIT dump + info
  por COM6, protocolo v2. Handshake con reintentos (a veces "expected LOKE,
  got ''" en el primer intento).
- [x] **Fix de reapertura del puerto verificado** (2026-11-20, 13:23, A125U1):
  la escritura de ceros LLEGÓ al teléfono (set_total_bytes OK, 1 MiB de
  ceros enviados). El bootloader rechazó frp en el commit 0x66/0x03 ("[frp]
  partition is not allowed download", LOKE error -1): nada se escribió en
  frp y el equipo no se reinició. Persistent no se intentó.
- [x] **DFT Pro 9.0.0.0 borró PERSISTENT y FRP en el mismo A125U1**
  (2026-11-20, COM6, firmware A125U1UES8CWL1): la diferencia es el MÉTODO,
  no el modelo. Herramienta de terceros, no la nuestra; su cuenta quedó
  baneada permanentemente ese día.
- [x] **Archivos DA verificados por cabecera** (2026-11-21): los 4 DA empiezan
  por `MTK_DOWNLOAD_AGENT` y traen el magic 0x99886622; los 11 archivos de
  mtk-assets coinciden byte a byte por hash con los locales.
- [x] **Payloads construidos desde la fuente** (2026-11-21, mtk-payloads,
  ARM GNU 13.2): `da_x.bin`, `da_xml.bin` (contenedor PENUMBRAV6P),
  `extloader_v5/v6`, `brom_defuse`, `hakujoudai`, `sla_xml` — verificados
  por round-trip, no en un equipo.
- [x] **Reboot a Download por AT+SUDDLMOD** (2026-11-22, A125U1, COM129):
  `AT+SUDDLMOD=0,0 -> OK` (+SUDDLMOD:0,OK), el teléfono re-enumeró en
  Download (04e8:685d) y la info Odin se leyó bien (protocolo v2, 55
  particiones). Ya no es experimental.

## 14. Bloqueado o esperando tu decisión (no se prueba hasta resolverlo)

- [x] **Push hecho 2026-11-22 (086ab422):** el lote P0 + build.rs + selectores + ventanas centradas + endurecimiento + modelo zip ya están en main (43 archivos). Para probar lo nuevo, haz pull y compila.
- [x] **Unlock MTK (decidido 2026-11-22, método Penumbra):** sin
  dm-verity/critical (OFF); el único camino es seccfg V4, fastboot solo
  para verificar con `getvar unlocked`.
- [x] **Relock MTK (decidido 2026-11-22):** restaura el backup exacto
  primero; Default=1 de respaldo.
- [ ] **¿Qué equipos MTK?** Candidato: A125U1 (MT6765). ¿Está probada la
  recuperación por BROM en el equipo elegido?
- [ ] **Límite de tamaño del backup pre-borrado:** hoy no hay límite (userdata
  multi-GB se respalda entera). ¿Se pone un tope?
- [ ] **Endurecimiento MTK:** ¿completo o solo el mínimo anti-brick? (M2/M4
  hechos en P0; M3/M5 fuera con motivos documentados; M1 resuelto.)
- [ ] **MTP sin WinUSB:** listar MTP (5.1) necesita Zadig/WinUSB. ¿Lo instalas?
- [ ] **Lectura MTP por WPD falló en hardware** (2026-11-22): `WPD
  QueryInterface IPortableDeviceManager` devolvió `E_NOINTERFACE
  (0x80004002)` — el IID definido a mano en el código no es el correcto. El
  camino WPD existe (7490dd33) pero no funciona; el IID está bajo revisión
  contra una copia real del SDK de Windows, no se adivina de memoria.
- [ ] **Captura USBPcap del método de borrado (DFT Pro / TFT / SamFlash):**
  la cuenta DFT Pro está baneada; SamFlash está caído; no descargarás TFT
  ahora. Sin captura no se conoce el comando que DFT Pro manda y nosotros
  no. Plan: TFT primero ("[ODIN] MTK Erase FRP 2024", A12 listado), SamFlash
  v4.1 como alternativa. Sin garantía en CWL1: el método 2023 murió con
  firmware parcheado tras mayo 2024, aunque DFT Pro borró en ese firmware
  en nov 2026. El alias PIT de EFT (7.6) puede ser ese mismo método
  (hipótesis de Lachi 2026-11-29), pero DFT Pro no reinicia siquiera
  (~1 s) mientras EFT sí reinicia al final: la captura sigue siendo
  la vía para confirmar si es el mismo alias o un comando directo distinto.
- [ ] **Wireshark no muestra las interfaces USBPcap en tu PC** (sin resolver):
  probar como administrador, comprobar `USBPcapCMD.exe` en
  `C:\Program Files\USBPcap`, y si hace falta reinstalar la última versión
  y reiniciar. Tu primera captura fue tráfico de la VPN, no USB.
- [ ] **Comandos AT de fsinnes pendientes de tu decisión** (ya adoptados:
  `AT+SWVER`, `AT+SUDDLMOD=0,0` — verificado en hardware 2026-11-22, ver
  §13 — y las sondas `AT+IMEINUM`/`AT+DEVCONINFO` en el lector de info):
  `AT+SYSSCOPE=1,0` primero en la secuencia, `AT+CTSA`, `AT+SVCIFPGM`.
- [ ] **Equipos que faltan por definir:** un Qualcomm en EDL + loader
  Firehose (§8), un Unisoc + FDL1/FDL2 de su `.pac` (§9), un Xiaomi (§11),
  un MTK que devuelva 0xBC3 (§10.5), un Samsung Android 14/15 con FRP (§7.3).
- [ ] **Combination firmware:** sirve para FRP porque activa el ADB, pero
  flashearlo solo NO quita el FRP; no sirve para el método de particiones.

## 15. Lo que NO está en la herramienta (no buscarlo, no probarlo)

- Borrado **por partición en Odin**: el cero-fill directo lo rechaza el
  bootloader ("[frp] partition is not allowed download"), pero el borrado
  por PIT alias (reescribir `userdata` sobre los bloques de `frp` /
  `persistent` + NandErase 0x64/0x07) está verificado por terceros (EFT
  Pro Method 5, A156U1) — ver prueba 7.6. Aún no implementado en ALEJA
  ni probado en nuestro hardware.
- `dump_device_info` 0x69 de Odin: no implementado.
- MTP por API WPD de Windows: implementado (7490dd33) pero **falló en
  hardware** con E_NOINTERFACE (ver §14); no usarlo hasta revisar el IID.
- ADB sync `push()`/`pull()` por CLI: no cableado a ningún panel.
- Seccfg por XFlash/XML con UI: sin cablear (ver §10).
- `send_xml()` destructivo a mano en EDL: sin guarda de dry-run, no usar.
- Método FRP "Enable ADB" por `AT+CAMEAUTO`: **descartado y revertido**,
  no va en la herramienta y no se vuelve a ofrecer (la copia guardada tiene
  dos errores: "sy3" por "sys" y `xxd -R` debe ser `xxd -r`).
- `frp.bin` y `usbswitcher.py`: no se usan.
- FRP en Download por V6 (nov 2026, EFT/UnlockTool/Chimera): solo
  herramientas de pago, sin código público; el A125U1 (MT6765) no está en
  las listas — su vía sigue siendo BROM/preloader.

---
Fuentes: paneles GUI (`src/gui/panels_*.rs`, 33 paneles), menú de consola (`src/menu.rs`,
29 acciones, MTK 6), `docs/test-dispositivos-reales.md` (2026-11-17),
`mtk-test-day-2026-11-21.md`, `~/MEMORY.md`. Estado del código: subido en f0559ec9 (2026-11-22); cargo check 0 errores, test 435/435.
