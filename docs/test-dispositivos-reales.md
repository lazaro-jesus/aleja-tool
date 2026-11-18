# Pruebas con dispositivos reales

> **NADA de lo que describe este documento está verificado más allá de
> inspección del código + compilación + tests unitarios.** Ningún
> procedimiento de aquí se ha probado contra un teléfono real. La
> verificación real es la prueba con hardware en el Windows de Lachi,
> con sus propios equipos, uno por uno y anotando el resultado.
> Cada procedimiento indica qué observar y cuándo parar. Si algo se
> desvía de lo esperado, se para, se anota y no se insiste.

Fecha: 2026-11-17. Estado del código: 39 ficheros `.rs`, 27.831 líneas.

## 0. Reglas anti-brick generales (valen para todos los procedimientos)

1. **Solo lectura primero.** Antes de escribir nada en un equipo, hacer
   todas las lecturas del procedimiento (info del equipo, listado de
   particiones, volcado de la partición objetivo) y comprobar que los
   valores cuadran con lo esperado.
2. **Dry-run antes de escribir.** Toda operación de escritura o borrado
   tiene guarda de dry-run (`set_dry_run(true)`): correrla primero en
   dry-run, leer el plan anotado y comprobar que la dirección, el
   tamaño y la partición son los correctos. Desactivar el dry-run es
   la confirmación explícita de escribir de verdad.
3. **Copia de seguridad de los bytes originales.** Antes de escribir en
   una partición, volcarla entera a un fichero (`read_partition` /
   `read_flash`) y guardarla con nombre `modelo_serie_particion_fecha.bin`.
   Sin copia, no se escribe. Si el readback tras escribir difiere, se
   restauran los bytes originales (los escritores de seccfg ya lo hacen
   solos; en los demás caminos, restaurar a mano con la copia).
4. **Nunca borrar ni escribir splloader / uboot / boot ni particiones
   críticas** (preloader, lk, tee, nvram/nvdata, persist, secro,
   proinfo, frp en modo escritura salvo que el procedimiento lo pida
   explícitamente). Ante la duda, la partición es crítica.
5. **Límite de 3 intentos/día por equipo en FRP14** (`Frp14AttemptLog`).
   Un equipo que ya falló no se insiste: se anota y se deja para otro día.
6. **Un solo cambio por prueba y anotar el resultado.** Modelo, serie,
   IMEI, modo, versión de Android / parche mensual, qué se hizo, qué
   respondió el equipo, éxito o fracaso. Sin registro no hay
   reproducibilidad: es lo mismo que probar a ciegas dos veces.
7. **Un solo cliente USB a la vez.** Cerrar `adb.exe` / el servidor ADB
   (`adb kill-server`) antes de reclamar la interfaz, o la reclamación
   falla con *Busy*. Driver WinUSB en el equipo cuando el procedimiento
   lo exige (con Zadig); con el driver MTP o el de Samsung en modo
   normal, `claim_interface` falla.
8. **Si el equipo deja de responder, no insistir.** Desconectar, esperar,
   volver a conectar y leer el estado. No mandar el mismo comando
   destructivo dos veces "por si acaso". Ante un fallo a mitad de
   escritura, dejar el equipo en un estado conocido (reboot normal /
   `finish`) en vez de abandonarlo a mitad.
9. **Batería cargada** (más del 50 %) y cable USB bueno, directo al PC,
   sin hubs dudosos. Una desconexión a mitad de un flasheo es la forma
   más tonta de brickear un equipo.

## Cómo usar este documento

- Cada procedimiento tiene: **equipo necesario**, **pasos**, **qué
  observar**, **éxito / fracaso** y **qué NO hacer**.
- Los pasos que dicen "por función" se refieren a funciones reales de
  `src/` (verificadas contra el código 2026-11-17). Las etiquetas del
  menú de consola no se citan: el menú se está reescribiendo en
  paralelo; en la práctica se llega a cada operación por su función.
- Orden recomendado: primero todo lo de solo lectura (§1, §11, §8.1,
  §9.1, §10.1), luego FRP (§2, §3), luego transportes de escritura
  reversibles (§4 Odin, §7 Spreadtrum, §6 EDL) y por último lo de MTK
  (§5), que es donde está el mayor riesgo.

---

## 1. MTP — listado (solo lectura)

**Equipo necesario:** Samsung (o cualquier Android) encendido en modo
MTP (VID 0x04e8 PID 0x6860 en el Samsung probado), cable USB, WinUSB
asignado al dispositivo si `claim_interface` falla con el driver MTP.

**Pasos:**

1. Conectar el equipo en MTP y comprobar que Windows lo ve.
2. Abrir la sesión con `MtpSession::open_first(session_id)` (o
   `open()` con el `DeviceInfo` y un session_id).
3. Leer `storages()` y anotar los almacenamientos (interno / SD).
4. Listar la raíz con `list_objects()` y un par de carpetas.
5. Leer la info de un objeto con `object_info()` y bajar un fichero
   pequeño de prueba con `get_object()` (un fichero propio, no del sistema).

**Qué observar:** que la detección clasifique el equipo como MTP y no
como Download (el PID 0x6860 está en las dos listas; manda la interfaz
de clase 0x06). Que los storages y los objetos listados coincidan con
lo que muestra el Explorador de Windows.

**Éxito:** storages listados, raíz listada, `get_object()` devuelve los
mismos bytes que el fichero original.
**Fracaso:** el equipo se clasifica como Download (regresión del
arreglo 2026-11-17); `claim_interface` falla (driver: falta WinUSB);
listado vacío con el Explorador mostrando contenido.

**Qué NO hacer:** no usar `send_object()` ni `delete_object()` en esta
primera prueba; no borrar nada del equipo.

---

## 2. FRP por AT — Samsung en modo módem

**Equipo necesario:** Samsung con FRP activo, en modo módem con el
puerto AT expuesto (interfaz CDC módem; en la prueba real anterior
apareció como COM149). Cable USB. El equipo debe estar ya en modo
módem: la herramienta no cambia el modo USB.

**Pasos:**

1. Anotar modelo, serie e IMEI antes de empezar.
2. Entrar `*#0*#` en el marcador de emergencia cuando se pida
   (sondeo `FrpAtSession::probe_test_mode()`).
3. Abrir el puerto con `FrpAtSession::open()` (detección por VID
   0x04e8 / descripción; nunca el primer puerto) o `open_named()`
   con el COM concreto si la detección no lo encuentra.
4. Sondear con `AT+KSTRINGB=0,3` y anotar la respuesta.
5. Ejecutar `enable_adb()`: secuencia `AT+DUMPCTRL`, `AT+DEBUGLVC`,
   `AT+SWATD`, `AT+ACTIVATE` y anotar cada `AtResult`.
6. Si aparece la interfaz ADB (en la prueba real apareció como
   interfaz ff:42:01), comprobar con `adb devices` y seguir con
   `run_manual_frp_bypass()` (comandos de `settings` por ADB).
7. Verificar que el asistente de configuración ya no pide la cuenta
   anterior.

**Qué observar:** en la prueba real anterior, `DUMPCTRL=1,0` no
respondió y el `+ACTIVATE:0,OK` llegó tarde (más de 0,8 s, dentro de
la lectura del comando siguiente). La ventana de lectura ya se amplió
a 3 s (arreglo 2026-11-17): comprobar que ahora ningún paso se marca
FAIL falso por llegar tarde. `AT+CGMI/CGMM/CGMR/CGSN` pueden no
responder en este módem: anotarlo, no es el criterio de éxito.

**Éxito:** `enable_adb()` con todos los pasos OK y ADB visible en
`adb devices`; el bypass manual completa los `settings` sin error.
**Fracaso:** "Acceso denegado" al abrir el puerto (ocupado por otro
programa: cerrar el otro cliente); `DUMPCTRL` sin respuesta en las
dos pasadas; ADB no aparece tras la secuencia.

**Qué NO hacer:** no usar `frp.bin`, no escribir flash, no probar en
un equipo que no sea propio. Si el puerto está ocupado, no forzar la
apertura: averiguar qué lo tiene abierto.

---

## 3. FRP14 — TalkBack → Chrome (Android 14/15)

**Equipo necesario:** Samsung con Android 14/15 y FRP activo, modelo y
parche mensual anotados (el resultado depende de ambos, no de una
cifra global). Sin PC para la primera mitad; con PC y ADB para la
segunda.

**Pasos:**

1. Seguir la guía de 10 pasos `Frp14Guide` (`talkback_chrome_steps()`):
   8 pasos manuales en el teléfono (activar TalkBack, recorrer su
   menú, llegar a Chrome) y 2 de la herramienta.
2. **Paso 2, diagnóstico go/no-go, antes de perder tiempo:** comprobar
   si el equipo deja llegar a Chrome. Si está parcheado, parar aquí.
3. Si se llega a Chrome, seguir los pasos manuales (descargar/instalar
   el APK, `*#0*#` opcional, activar depuración USB,
   restablecimiento final).
4. Con ADB ya disponible, `probe_android_version()` para confirmar
   14/15, `run_frp14_adb_bypass()` (reutiliza `run_manual_frp_bypass`)
   y `verify_setup_flags()` tras el reinicio.
5. Registrar el intento en `Frp14AttemptLog`.

**Qué observar:** las tasas de éxito publicadas se contradicen
(frp-freedom afirma 90 %+; otras fuentes dan el camino clásico por
parcheado en Android 12+ y One UI 5.0+). Lo que vale es el resultado
en este modelo y este parche: anotar ambos. Si Chrome no se abre o el
visor es restringido, el método está parcheado en este equipo.

**Éxito:** se llega a Chrome, ADB se activa y `verify_setup_flags()`
confirma los flags tras el reinicio.
**Fracaso:** diagnóstico go/no-go negativo (parcheado); Chrome no se
abre; el APK no se instala. En ese caso, parar: no buscar otro APK.

**Qué NO hacer:** no descargar ni instalar APKs de terceros que la
herramienta no recomiende (riesgo de malware, lo advierte la propia
fuente); no superar los 3 intentos/día por equipo; no automatizar
pulsaciones ni voz (imposible sin ADB previo, y ADB previo es justo
lo que el bloqueo impide). La vía oficial (recuperación de cuenta
Google/Samsung con prueba de compra) sigue siendo la segura.

---

## 4. Odin — crudo, LZ4 en el host y LZ4 passthrough

**Equipo necesario:** Samsung en modo Download (Odin), cable USB,
WinUSB, un firmware Samsung con su PIT y un `.img.lz4` (frame LZ4,
magic 0x184D2204). Partición objetivo no crítica para la primera
prueba (p. ej. una partición pequeña de datos, nunca bootloader).

**Pasos:**

1. Abrir la sesión Odin y volcar el PIT (`parse_pit()`); anotar la
   partición objetivo, su offset y su capacidad.
2. **Solo lectura:** leer la partición objetivo y guardarla como copia
   de seguridad (§0.3).
3. **Crudo:** `flash()` con la imagen descomprimida, primero en
   dry-run (validar encaje en la partición PIT) y luego de verdad.
4. **LZ4 en el host:** `flash_lz4()` con el `.img.lz4`, primero en
   dry-run. Comprobar que el tamaño descomprimido validado contra la
   cabecera y contra la capacidad PIT coincide con el esperado.
5. **LZ4 passthrough:** comprobar `accepts_lz4_passthrough()` sobre el
   frame (content size presente, bloque máximo 1 MiB, bloques
   independientes, sin checksum de bloque ni dict id). Si es `true`,
   `flash_lz4_compressed()` primero en dry-run (sin descomprimir) y
   luego de verdad. Si es `false`, no insistir: usar `flash_lz4()`.
6. Tras cada flasheo, leer de vuelta la partición y comparar con lo
   escrito (hash o comparación de bytes).

**Qué observar:** el passthrough es lo nuevo sin probar contra un LOKE
real (solo verificado contra samloader-rs): que el equipo anuncie el
bit 0x8000 en la sesión (0x64/0x00), que acepte el `Lz4Flash`
0x66/0x05, los `Lz4Slice` 0x66/0x06 y el `Lz4End` 0x66/0x07 con el
tamaño descomprimido, y que el equipo arranque después. Comparar el
resultado del passthrough con el de `flash_lz4()` en la misma
partición: deben dejar los mismos bytes.

**Éxito:** readback idéntico a lo escrito en los tres caminos; el
equipo arranca tras el passthrough.
**Fracaso:** `accepts_lz4_passthrough()` en `false` (frame no apto:
usar el host); el LOKE rechaza el 0x66/0x05 (sin bit 0x8000: usar el
host); readback distinto (restaurar la copia y parar).

**Qué NO hacer:** no flashear bootloader, PIT ni particiones críticas
en la primera prueba; no mandar un frame LZ4 sin content size por
passthrough; no truncar en silencio si el descomprimido no cabe en
la partición (la herramienta lo rechaza: hacerle caso).

---

## 5. MediaTek — DA legacy, PMT, DRAM y seccfg

### 5.1 BROM USB y DA legacy: start, info, lectura y escritura

**Equipo necesario:** MediaTek en modo BROM/Preloader, con su DA
firmada correcta para el SoC (sin ella el BROM la rechaza), el
preloader correspondiente si hace falta EMI, cable USB, WinUSB.

**Pasos:**

1. Conectar en BROM y hacer el handshake (`BromSession`: sync
   `A0 0A 50 05`); leer `chip_info()` y `me_id()` y anotar el hw_code.
2. Subir la DA1 con `send_da()` y saltar con `jump_da()`.
3. `DaSession::start()`: comprobar que lee y valida la fase DA1
   completa (sync 0xC0 → nand_info → IDs NAND → emmc_info → 4 IDs
   eMMC → ACK 0x5A → 3 bytes de info) y anotar `da1_info`
   (tipo deducido NAND/eMMC/NOR, nº de IDs) y `info` (versión y BBID).
   **Comprobar primero:** que el tipo deducido coincida con el flash
   real del equipo.
4. `send_setup()` con el hw_code y el flash_type de `da1_info`;
   comprobar `expect_soc_ok()` (0xC1).
5. `boot_to_da2()` con la DA2 y `read_flash_info()`; anotar el tamaño
   real del flash.
6. **Solo lectura:** `read_flash()` de una partición pequeña y
   `read_partition_any()` por nombre; comparar con la GPT/PMT.
7. **PMT:** `read_pmt()` y anotar la variante detectada (0x60/0x58/0x4C)
   y las entradas; contrastar con la GPT cuando la haya.
8. **Escritura (solo después de 6–7 y con copia):** dry-run de
   `write_partition_any()` sobre una partición no crítica, luego
   escritura real con readback.

**Qué observar:** si `start()` falla, mirar en qué byte de la fase
DA1 se quedó (antes el bug era leer solo 3 bytes y desalinearse).
Si el tipo deducido es NOR y el equipo es eMMC (o al revés), parar:
el setup iría con valores por defecto incorrectos.

**Éxito:** fase DA1 completa y validada, `SOC_OK`, DA2 en marcha,
`read_flash_info()` con tamaño creíble, PMT con variante y entradas
que cuadran con la GPT.
**Fracaso:** timeout en la fase DA1 (canal desalineado); tipo de flash
deducido incorrecto; `read_pmt()` con variante ambigua
(`AmbiguousVariant`) o sin entradas válidas.

**Qué NO hacer:** no subir una DA de otro SoC; no escribir por
dirección cruda sin resolver antes la partición (GPT/PMT); no
escribir preloader/lk sin comprobar la cabecera; no seguir si el
setup devuelve errorcode ≠ 0.

### 5.2 DRAM (error 0xBC3)

**Equipo necesario:** un equipo que devuelva el errorcode 0xBC3 en el
setup y un preloader conocido bueno del que extraer el EMI.

**Pasos:**

1. Llegar al setup (`send_setup()`) y confirmar el error 0xBC3.
2. Extraer el EMI del preloader con `extract_emi()` y comprobar
   `dram_match_keys()` / `format_dram_id()`.
3. `send_setup_with_dram()` con el blob EMI.
4. Comprobar que la DA2 arranca y que `read_flash_info()` responde.

**Qué observar:** un EMI incorrecto es DRAM mal configurada y riesgo
de brick en la siguiente escritura: si el flujo devuelve error (byte
distinto de ACK tras ENABLE_DRAM, `dramlength` que no cabe, marcador
MMM malformado), parar y probar otro candidato de preloader, no forzar
el mismo.

**Éxito:** tras 0xBC3 + EMI, la DA2 arranca y lee flash.
**Fracaso:** cualquier error del flujo DRAM: probar otro preloader;
si ninguno vale, parar.

**Qué NO hacer:** no escribir nada en flash hasta que la DRAM esté
confirmada buena (lectura correcta de `read_flash_info()`).

### 5.3 seccfg V4 y V3 — legacy

**Equipo necesario:** MediaTek con DA legacy en marcha (§5.1) y
partición seccfg localizada (GPT o PMT). Copia de seguridad
obligatoria (§0.3): volcar la partición seccfg antes de tocarla.

**Pasos:**

1. Leer la partición con `read_partition_any()` y detectar el formato
   con `detect_seccfg_format()` (V3 por prefijo "AND_SECCFG_v", V4
   por magia 0x4D4D4D4D).
2. **V4:** `parse_seccfg()` + `verify_hash_with_session()` (Sha, SW y
   HW por el motor SEJ). **V3:** `parse_seccfg_v3()` con detección
   SW → HwV4 → Hw → HwV3. Anotar qué algoritmo verifica el hash
   guardado: si ninguno coincide, **no se escribe nada**.
3. Dry-run de `write_seccfg()` / `write_seccfg_v3()` hacia el estado
   objetivo (bloquear = 1, desbloquear = 3). Comprobar el no-op: si
   ya está en el estado objetivo, no debe escribirse nada.
4. Escritura real solo con el hash verificado y el estado distinto.
   Leer de vuelta y comparar; si el readback difiere, la herramienta
   restaura los bytes originales: comprobar que la partición quedó
   como antes.

**Qué observar:** qué algoritmo verificó (Sha/SW/Hw) y si el motor SEJ
respondió (si no marca listo tras 20 lecturas, la herramienta rechaza
sin escribir: hacerle caso). En V3, que el interior descifrado tenga
attr + enc_len coherentes con bloquear/desbloquear.

**Éxito:** hash verificado antes de escribir, no-op cuando ya estaba
en el estado, readback idéntico a lo escrito, y el equipo sigue
arrancando con el estado nuevo.
**Fracaso:** ningún algoritmo verifica el hash (parar, no escribir);
motor SEJ sin responder (parar); readback distinto (restaurar y parar).

**Qué NO hacer:** no escribir un seccfg no verificable; no tocar los
registros OTP (los flujos V3 no los leen); no exponer otros objetivos
que bloquear (1) y desbloquear (3). Un seccfg corrupto puede dejar el
equipo sin arrancar: la copia de seguridad es lo que lo salva.

### 5.4 seccfg V4 y V3 — XFlash/XML vía boot_extensions

**Equipo necesario:** lo mismo que §5.3, pero con DA2 XFlash (V5) o XML
(V6), **más el binario de extensiones** `da_x.bin` / `da_xml.bin`
(de Penumbra/mtk-payloads, AGPL, NO incluido en el proyecto: hay que
conseguirlo aparte y comprobar que su licencia permite el uso que se
le va a dar). Sin binario no hay prueba posible de este apartado.

**Pasos:**

1. Arrancar la DA2 XFlash o XML y leer `get_storage_info()` /
   `get_hw_info()`.
2. `boot_extensions()` con el binario y el contexto (`XFlashDaCtx` /
   `XmlDaCtx` con `for_hw_code()` si el hw_code tiene base SEJ
   conocida). **Comprobar primero, en orden:** (a) orden de los 8
   campos `DaCtx` + layout de 12 B de `SejParams`; (b) nombres
   `CMD:EXT-ACK` / `CMD:EXT-DA-CTX` / `CMD:EXT-SEJ`; (c) intercambio
   `ExtAck` (variante Penumbra sin status vs mtkclient con status);
   (d) `ExtSetupDaCtx` sin status (variante mtkclient con status si
   falla). Anotar qué variante responde el equipo en cada paso.
3. Solo con `extensions_booted` en `true`, `sej_aes()` de prueba con
   datos conocidos (cifrar y descifrar de vuelta).
4. Después, `write_seccfg_xflash()` / `write_seccfg_xml()` (V4) o
   `write_seccfg_v3_xflash()` / `write_seccfg_v3_xml()` (V3), con las
   mismas defensas que en legacy (§5.3): verificar hash, no-op,
   dry-run, readback + restauración.

**Qué observar:** si `boot_extensions()` falla, en qué paso
(ExtAck, ExtSetupDaCtx, descarga) y con qué error; si la extensión
contesta con status cuando el código espera que no lo haya (o al
revés), anotar la variante exacta: es el dato que falta para
corregir el framing. Por XML solo HwV4 es alcanzable: un seccfg con
interior Hw o HwV3 no se puede verificar por esa vía.

**Éxito:** extensiones arrancadas, `sej_aes()` reversible, seccfg
escrito con readback correcto.
**Fracaso:** `BinaryMissing` (falta el binario: conseguirlo primero);
ExtAck sin respuesta o con status inesperado (anotar la variante y
parar); `sej_aes()` que no revierte (parar, no escribir seccfg).

**Qué NO hacer:** no usar el binario de mtkclient (ids 0x0F0001/
0x0F000B, carga 0x4FFF0000) con este framing: es incompatible y está
rechazado explícitamente. No escribir seccfg por XFlash/XML sin
`extensions_booted`.

---

## 6. Qualcomm EDL — Sahara + Firehose (GPT lenient)

**Equipo necesario:** Qualcomm en modo EDL (VID 0x05c6, PIDs
0x9006/0x9008/0x900e/0x901d/0x90db), loader Firehose correcto para el
SoC (`prog_emmc_firehose_XXXX.mbn/.elf`), cable USB, WinUSB.

**Pasos:**

1. Handshake Sahara (`SaharaSession::hello_handshake()`), subir el loader y
   leer el chip id. Anotar el modo (Sahara 2.0/3.0).
2. `FirehoseSession::start()` y leer la GPT con el parseo lenient
   (`parse_gpt_lenient()`): anotar nº de entradas y si alguna
   partición esperada falta o sale con first_lba 0 (el lenient no
   salta esas entradas, a diferencia del estricto).
3. **Solo lectura:** `read_partition()` de una partición pequeña;
   para userdata usar `read_raw_sectors()` (no cargar la partición
   entera en RAM).
4. **Escritura (solo después de 2–3 y con copia):** dry-run de
   `program()` / `erase()` / `patch()` sobre una partición no
   crítica (validan contra la GPT), luego escritura real con
   readback.

**Qué observar:** que la GPT lenient acepte la tabla real del equipo
(la misma que aceptaba el parseo viejo de Firehose) y que las
particiones resueltas por nombre coincidan con las del loader
oficial. Si el lenient acepta una tabla que el estricto rechaza
(CRC mal), anotarlo: es el caso que justifica el lenient, pero
también el que más cuidado exige antes de escribir.

**Éxito:** Sahara OK, loader aceptado, GPT leída con las particiones
esperadas, readback idéntico tras programar.
**Fracaso:** loader rechazado (loader de otro SoC: parar); GPT sin
particiones esperadas (no escribir por nombre); `program()` que
falla la validación contra GPT (hacerle caso).

**Qué NO hacer:** no programar sin leer antes la GPT; no usar
`read_partition()` con userdata o super (enormes: usar
`read_raw_sectors()`); no mandar XML destructivo por `send_xml()`
a mano (no tiene guarda de dry-run).

---

## 7. Spreadtrum — partition_list, read_flash, erase

**Equipo necesario:** Unisoc/SPD en modo descarga (VID 0x1782 PID
0x4d00), FDL1/FDL2 del `.pac` del equipo, cable USB.

**Pasos:**

1. Conectar y subir FDL1/FDL2; leer la versión (`version()`).
2. `partition_list()`: anotar la tabla completa (nombre, tamaño).
   **Comprobar primero:** contrastar cada tamaño con la GPT o con
   el `.pac` — trampa conocida: a veces vienen en sectores de 4K,
   no en bytes. Si salen sospechosamente pequeños o no múltiplos
   de 1024, no fiarse de la tabla.
3. `read_flash()` de una partición pequeña y comparar con lo esperado.
4. **Borrado (solo después de 2–3 y con copia):** dry-run de
   `erase(address, size)` sobre un rango no crítico, luego borrado
   real; comprobar que el ACK llega dentro de los 30 s y releer el
   rango (debe leer borrado, no basura).

**Qué observar:** que `partition_list()` devuelva la tabla real (antes
devolvía `Unsupported`); que los tamaños cuadren en bytes; que el
`erase()` no toque fuera del rango pedido.

**Éxito:** tabla de particiones con tamaños en bytes que cuadran con
el `.pac`, lectura correcta, borrado limitado al rango pedido.
**Fracaso:** tamaños en sectores 4K (anotar y no usar la tabla para
calcular direcciones); respuesta distinta de 0xBA a `READ_PARTITION`;
ACK de borrado fuera de los 30 s.

**Qué NO hacer:** no borrar sin haber leído antes la tabla y la
copia; no borrar splloader/uboot/boot ni particiones críticas; no
asumir que el tamaño de `partition_list()` está en bytes.

---

## 8. BROM USB y BROM por COM

### 8.1 BROM por USB

**Equipo necesario:** MediaTek en modo BROM/Preloader por USB, cable
USB, WinUSB.

**Pasos:**

1. Detectar el equipo (`detect_mode`) y abrir `BromSession`.
2. Handshake, `hw_code()`, `chip_info()`, `me_id()`, `target_config()`.
3. `send_da()` + `jump_da()` y seguir en §5.1.

**Qué observar:** que el handshake complete al primer intento y que
el hw_code coincida con el esperado para el modelo.

**Éxito / fracaso:** handshake OK y chip info legible; si el BROM no
responde, probar otro cable/puerto USB antes de tocar el código.

### 8.2 BROM por COM ("MediaTek USB Port")

**Equipo necesario:** MediaTek que exponga el puerto serie "MediaTek
USB Port" (driver VCOM instalado en Windows), cable USB. Es el camino
nuevo: sin probar en hardware.

**Pasos:**

1. Con el equipo en BROM, listar los puertos COM y ejecutar
   `find_mediatek_serial_ports()`: anotar qué puertos puntúan ≥ 2 y
   con qué (VID 0x0e8d +2, PID BROM +2, descripción "MediaTek"/"USB
   Port"/"VCOM"/"Preloader"/"BROM" +1 cada pista).
2. `BromSerialSession::open()` (mejor candidato) o `open_named()`
   con el COM concreto; comprobar 115200 8N1 sin control de flujo.
3. Handshake por serie (sync `A0 0A 50 05`, 20 ms/byte, 100 intentos)
   y `hw_code()` / `chip_info()` / `me_id()` por serie.
4. Comparar los valores con los obtenidos por USB (§8.1) en el mismo
   equipo: deben coincidir.

**Qué observar:** duda abierta — el BROM no ecoa comandos según este
proyecto (verificado en MT6789/da-boot): si el handshake falla con
"command echo mismatch", probar `set_command_echo(true)` y anotar si
con eco sí funciona. También anotar si el puerto que puntúa más es el
correcto o si hay que elegirlo a mano.

**Éxito:** handshake por COM, mismo hw_code/chip_info/ME ID que por USB.
**Fracaso:** ningún puerto puntúa ≥ 2 (el VCOM no se detecta: abrir
con `open_named_unchecked()` y el COM a mano); eco de comandos
distinto del esperado (probar el flag y anotar).

**Qué NO hacer:** no mandar `send_da()` por serie hasta que el
handshake y la lectura de chip info funcionen: la capa DA aún no
acepta el canal serie tras `jump_da()`, así que el flujo completo por
COM no existe todavía. No elegir "el primer puerto" a ciegas: la
detección es por puntuación por ese motivo.

---

## 9. ADB — sync v2 y shell v2

**Equipo necesario:** Android con depuración USB activa, cable USB.
Para shell v2 y sync v2 hace falta Android 7.0/API 24 o superior y
que el equipo anuncie las features; para el caso negativo, un equipo
viejo sin ellas.

**Pasos:**

1. Conectar por ADB (autenticación RSA: pulsar Allow en el equipo,
   30 s) y comprobar `adb devices`.
2. **Shell v2:** `shell_v2("id")` y anotar stdout, stderr y exit code.
   Probar `shell_v2("ls /sdcard")` y un comando que falle
   (`shell_v2("false")` o inexistente) para comprobar que stderr y
   el exit code distinto de 0 llegan separados.
3. **Sync v2:** `SyncClientV2::open()`, `stat("/sdcard")`,
   `list_dir("/sdcard")` y comparar con `ls` por shell. `recv()` de
   un fichero pequeño y `send()` de ida y vuelta: subir un fichero
   de prueba, bajarlo y comparar los bytes.
4. **Caso negativo:** en el equipo viejo, comprobar que cada operación
   v2 falla con el error claro ("device does not advertise …") y no
   con un cuelgue, y que la v1 sigue funcionando.
5. **Compresión:** pedir brotli/lz4/zstd y comprobar el rechazo
   explícito (sin codecs, no hay fallback silencioso).

**Qué observar:** que `shell_v2()` devuelva stdout y stderr separados
y el exit code real (la v1 los mezcla y no devuelve exit code). Que
`stat()` v2 devuelva tamaños > 4 GiB sin truncar (probar con un
fichero grande si lo hay) y fechas correctas.

**Éxito:** shell v2 con exit 0 y stderr separado; sync v2 con
listado, stat y round-trip idéntico; equipo viejo con error claro.
**Fracaso:** el equipo anuncia `shell_v2` pero no responde al
servicio (anotar la versión de Android y el parche); `send` v2 que
deja el stream a medias (hacer `quit()` y reabrir, como en v1).

**Qué NO hacer:** no usar `send()` v2 para subir ficheros del sistema
en la primera prueba (solo ficheros de prueba en `/sdcard`); no
probar compresión esperando que funcione: está rechazada por diseño.

---

## 10. Resumen: qué tiene que aportar Lachi

Lo que falta para ejecutar este documento no está en el código: lo
tiene que poner Lachi, equipo por equipo.

| Procedimiento | Equipo concreto que falta por definir |
|---|---|
| §1 MTP | Samsung en MTP (modelo/serie); el de la prueba anterior era VID 0x04e8 PID 0x6860, serie "KEY0AU38" — confirmar si es el mismo |
| §2 FRP AT | Samsung con FRP, en modo módem (COM del módem; antes COM149); modelo, Android (13 o el que sea) y parche |
| §3 FRP14 | Samsung Android 14/15 con FRP; modelo y parche mensual exactos (el resultado depende de ellos) |
| §4 Odin | Samsung en Download + firmware con PIT y un `.img.lz4` concreto; partición no crítica elegida para la primera prueba |
| §5.1 DA legacy | MediaTek en BROM + su DA firmada correcta para el SoC + preloader si hace falta EMI; hw_code esperado |
| §5.2 DRAM | Equipo que devuelva 0xBC3 + preloader conocido bueno |
| §5.3/§5.4 seccfg | Equipo MTK con seccfg V4 o V3 (¿cuál?); para XFlash/XML, el binario `da_x.bin` / `da_xml.bin` conseguido aparte |
| §6 EDL | Qualcomm en EDL + loader Firehose correcto para el SoC |
| §7 Spreadtrum | Unisoc en descarga + FDL1/FDL2 de su `.pac` |
| §8.2 BROM COM | MediaTek que exponga "MediaTek USB Port" + driver VCOM instalado |
| §9 ADB v2 | Android ≥ 7 con depuración USB; opcionalmente un equipo viejo sin las features para el caso negativo |

Además: el PC Windows con Rust y la herramienta compilada, Zadig para
WinUSB donde haga falta, y un cuaderno (o fichero) de registro por
equipo con modelo, serie, IMEI, modo, versión/parche, qué se probó y
qué respondió el equipo.
