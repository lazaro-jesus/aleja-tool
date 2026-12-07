# Recursos de aprendizaje: Penumbra y el ecosistema MTK

Notas de estudio a partir de la sección *Learning Resources* del README de
Penumbra (https://github.com/shomykohai/penumbra), leídas el 2026-11-17.
El objetivo es doble: entender el protocolo y los exploits de MediaTek, y
sacar de ahí mejoras concretas para nuestra herramienta (`mediatek.rs`,
`mediatek_da.rs`, `samsung.rs`, `qualcomm.rs`, `spreadtrum.rs`).

Regla de oro que se repite en todo el ecosistema: casi todo aquí es
AGPL-3.0 o GPL-3.0. No se puede copiar código ni enlazar estos crates en
una herramienta cerrada. Lo que sí se puede usar son los hechos del
protocolo (valores, secuencias, layouts), que además aparecen en varias
fuentes independientes. Por eso nuestro proyecto reimplementa los
protocolos con funciones propias.

---

## 1. Documentación de Penumbra (penumbra.itssho.my)

**Qué es:** la documentación del crate Penumbra y de la investigación de
shomykohai sobre dispositivos MediaTek. Cubre el protocolo Download Agent
(DA), sus tres versiones, los exploits y la partición seccfg. Es la
referencia de protocolo más clara que existe en abierto.

**Lecciones clave:**

- **Estructura del fichero DA** (página *Download Agent*): cabecera de
  0x6C bytes — magic `MTK_DOWNLOAD_AGENT` (o `MTK_DA_v6`), ID del fichero
  en 0x20–0x60 (`MTK_AllInOne_DA_v3` en XFlash, `MTK_DA_v6` en XML),
  versión (siempre 4), magic `0x99886622`, nº de SoC en 0x68–0x6C.
  Entradas por SoC de 0xD8 (legacy) o 0xDC (XFlash/XML), magic `DADA`,
  HW code / sub code / HW version, y tabla de regiones de 0x20 bytes
  cada una: offset, longitud (firma incluida), dirección de carga,
  longitud sin firma, longitud de la firma. Esto coincide con nuestro
  `parse_da_file()` y lo valida.
- **DA1 y DA2:** DA1 inicializa la plataforma (PLL, PMIC, storage,
  DRAM) y su único comando relevante es `cmd_boot_to`, que carga la DA2
  con comprobaciones de hash y secure boot. DA2 es un mini-kernel
  multihilo con todos los comandos (leer/escribir/formatear, efuses,
  RPMB, desbloqueo). Antes de 2024, DA2 también tenía `boot_to`, lo que
  permitía cargar DA Extensions con una DA2 parcheada.
- **Seguridad:** DAA verifica la firma de DA1 contra la clave pública de
  los efuses; DA SLA (a partir de V5) exige autenticación RSA tras
  subir la DA2; Kamakiri desactiva temporalmente SLA, DAA y SBC para
  cargar una DA1 parcheada; Carbonara abusa de `boot_to` para
  sobrescribir el hash de DA2.
- **XFlash (V5):** cabecera de 12 bytes — magic `0xFEEEEEEF`, tipo
  (1 = protocol flow, 2 = message), longitud. Comandos mayores en
  0x0001XXXX; `DeviceCtrl` (0x010009) abre el segundo juego de comandos
  (setters 0x02XXXX, getters 0x04XXXX, acciones 0x08XXXX, controles
  0x0EXXXX, extensiones 0x0FXXXX). Flujo: comando u32 LE → status u32
  (0 = éxito) → intercambio de datos → status final. Descarga en chunks
  con ACK 0u32 tras cada chunk. Progress report: `0x40040004` +
  porcentaje, y `0x40040005` + status al terminar. Códigos de error con
  severidad (0x00000000 éxito, 0x40000000 info, 0x80000000 warning,
  0xC0000000 error), dominio << 16 (1 common, 2 security, 3 library,
  4 device/HW, 5 host?, 6 BROM, 7 DA, 8 preloader) y código. Ejemplo:
  `0xC0070004` = error, dominio DA, código 4 (DA hash mismatch).
- **XML (V6):** misma cabecera de 12 bytes, pero el payload es XML.
  Flujo: la DA manda `CMD:START` → el host manda el comando → la DA
  responde `OK\0` o `ERR\0` → intercambio de datos → `CMD:END` → otro
  `CMD:START`. Transferencia con `CMD:DOWNLOAD-FILE` (host → DA) y
  `CMD:UPLOAD-FILE` (DA → host), con el baile de `OK` / `OK@0x`.
  Progress: `CMD:PROGRESS-REPORT`, `OK!PROGRESS@<porcentaje>`,
  `OK!EOT`. Cambio importante: la DA puede pedirle cosas al host
  (liberar memoria, comprobar si un fichero existe, reservar memoria) y
  el host puede negarse; SP Flash Tool es la única que cumple todo.
  Los errores van en el campo `message` de `CMD:END`.
- **DA Extensions:** payloads que se cargan en `0x68000000` (o
  `0x4FFF0000` en equipos con poca memoria, XFlash) y se parchean para
  engancharse a los handlers de DA2. Añaden: lectura/escritura de
  memoria (registros), RPMB, SEJ AES (cripto por hardware) y derivación
  de claves (RPMB y FDE). Requieren una DA2 parcheada (hash check
  desactivado).
- **Seccfg V4:** magic inicial `0x4D4D4D4D`, versión `0x4`, lock state
  `0x1` (bloqueado) / `0x3` (desbloqueado), critical lock `0x1` /
  `0x0`, sboot runtime `0x0`, magic final `0x45454545`, hash SHA-256
  cifrado con SEJ (32 bytes, único por equipo), padding hasta 0x200.
  La moraleja: leer seccfg es fácil, escribirlo no — el hash solo lo
  puede generar el motor SEJ del propio equipo.
- **FAQ (errores que veremos en el taller):** `0x7017` = error BROM,
  falta el fichero de auth; `0x7024` = error Preloader, la DA falló la
  verificación de firma; `0x1D0D` en `send_da` = SLA activo en BROM
  (hace falta auth de pago o un exploit); "No signer available" / "DA
  SLA signature rejected (dummy)" = DA SLA activo. En Windows: WinUSB
  o libusb (Zadig) para el exploit linecode; si no, drivers stock de
  MediaTek.
- **Kamakiri** (página propia, ver sección 5 más abajo en espíritu, pero
  documentada aquí): exploit de BROM de 2019, etc.

**Relevancia para nuestra herramienta:** es la referencia que valida
nuestro `mediatek_da.rs` entero (parser, XFlash, XML). El flujo XML de
subida que teníamos como TODO best-effort está documentado aquí paso a
paso. La tabla de errores XFlash explica los códigos que nuestro
`xflash_error_description()` ya decodifica. La página de seccfg da el
layout exacto para un futuro módulo de lectura de seccfg.

**Fuente:** https://penumbra.itssho.my/

## 2. mtkclient (bkerler/mtkclient, Python, GPL-3.0)

**Qué es:** la herramienta de referencia en Python para flashear y
reparar MediaTek: explotación, lectura/escritura de flash y "cosas
locas". Es la fuente que usamos para verificar casi todas las
constantes de nuestros módulos.

**Lecciones clave:**

- Cubre BROM/Preloader, los tres protocolos DA (V3/V5/V6) y los exploits
  kamakiri, linecode y heapbait/Carbonara. Su `Library/DA/xflash/
  xflash_param.py` es la tabla canónica de comandos XFlash (la que
  confirmó nuestros IDs y el `GET_PACKET_LENGTH = 0x040007`).
- Chips nuevos (MT6781, MT6789, MT6855, MT6886, MT6895, MT6983,
  MT6985/MT8985) usan el protocolo V6 y el bootrom parcheado: no vale
  el modo BROM, hay que usar modo Preloader con `--loader` y un loader
  V6. Si el Preloader está desactivado, se puede reactivar con
  `adb reboot edl`.
- Su `learning_resources.md` apunta a más material: vídeo de mtkclient
  en profundidad, artículos sobre el Preloader de MTK, MOSEC 2022
  (MediAttack, romper la boot chain de MediaTek), la disección del
  exploit de BROM de tinyhack.com, y notas de boot de otros equipos.
- Para entrar en BROM: apagar el equipo, mantener vol+ o vol− + power
  y conectar. Para Preloader: solo conectar, sin botones.

**Relevancia para nuestra herramienta:** es el oráculo contra el que
verificar cada constante nueva antes de codificarla. Su código Python
se lee como especificación del protocolo. Ojo: GPL-3.0, no se puede
copiar ni enlazar; solo aprender de él. Nuestro `mediatek.rs` ya sigue
sus PIDs de BROM/Preloader y sus opcodes.

**Fuente:** https://github.com/bkerler/mtkclient

## 3. moto-experiments (R0rt1z2, MIT)

**Qué es:** experimentos con Motorola MT6768 (G13/G23 `penangf`,
G24 `fogorow`). El autor investigó cómo las herramientas de pago
desbloqueaban bootloaders que mtkclient no podía, y lo averiguó con un
sniffer USB físico (Beagle) haciendo de man-in-the-middle: extrajo la
DA personalizada que usaban esas herramientas.

**Lecciones clave:**

- Metodología: cuando una herramienta cerrada hace algo que la tuya no
  puede, captura el tráfico USB con un sniffer físico y extrae la DA
  que usa. Así se descubren DAs filtradas y comandos no documentados.
- Herramientas del repo: `preloader-relay` (retransmite el tráfico de
  las herramientas de pago para subir la DA extraída), `parse_da`
  (parsea un fichero DA y vuelca SoCs, versión, identificador — el
  análogo directo de nuestro `parse_da_file()`), `parse_sniff` (parsea
  exportaciones CSV del sniffer Beagle para extraer la DA). La carpeta
  `bin/` guarda DAs stock y la DA filtrada.
- Los DAs son propiedad de MediaTek y se usan solo con fines
  educativos (licencia MIT del repo, pero los binarios DA no son del
  autor).

**Relevancia para nuestra herramienta:** `parse_da` es un cross-check
independiente de nuestro parser. La metodología del sniffer es cómo se
verifican en hardware nuestros módulos cuando algo falla (capturar el
tráfico real de SP Flash Tool o mtkclient y compararlo con lo que manda
nuestro código). El concepto `preloader-relay` podría ser un futuro
harness de pruebas: retransmitir tráfico conocido contra nuestro
código.

**Fuente:** https://github.com/R0rt1z2/moto-experiments

## 4. kaeru (R0rt1z2, AGPL-3.0)

**Qué es:** un payload ARMv7 que da ejecución de código arbitrario en
el bootloader Little Kernel (LK) de MediaTek. Dada una imagen de
bootloader, devuelve una versión parcheada con un payload que se
ejecuta durante el arranque.

**Lecciones clave:**

- Casos de uso: depuración avanzada del arranque (hooks en funciones
  del bootloader), comandos fastboot propios, remapear combinaciones de
  botones, quitar el aviso de bootloader desbloqueado.
- Todo es específico por equipo y versión de bootloader: offsets y
  direcciones hay que ajustarlos. El proyecto tiene una wiki con guías
  de portado a nuevos equipos.
- Incluye `libsej`, una librería para el motor de seguridad SEJ/HACC de
  MediaTek (la misma que cifra el hash de seccfg).
- Aviso explícito: se puede brickear el equipo; no es un proyecto para
  principiantes.

**Relevancia para nuestra herramienta:** kaeru trabaja en una capa
distinta (parchea LK, no habla con BROM/DA), así que no es un módulo
directo para nosotros. Pero enseña dos cosas útiles: (1) el patrón de
parcheo por patrones/offsets por equipo, que es el modelo a seguir si
algún día añadimos parcheo de preloader o de LK; (2) `libsej` explica
por qué el hash de seccfg no se puede falsificar por software — el
cifrado lo hace el hardware.

**Fuente:** https://github.com/R0rt1z2/kaeru

## 5. Carbonara (exploit, documentado en Penumbra)

**Qué es:** un exploit de corrupción de memoria que permite cargar
código sin verificar durante la subida del DA, en V5 y V6, burlando
las comprobaciones de firma. Descubierto por shomykohai y R0rt1z2.

**Lecciones clave:**

- Abusa del comando `boot_to` de DA1: ese comando acepta la dirección
  de carga y la longitud de los datos que van a llegar, y las usa sin
  validar. El payload clásico es `a4de2200000000002000000000000000`:
  `a4de22` es `0x22dea4` en little endian (la dirección donde DA1
  guarda el hash de referencia de DA2), `0x20` es la longitud del hash
  SHA-256 (sería `0x14` para SHA-1), y el resto son ceros por empaquetar
  los dos parámetros como u64.
- Secuencia: mandar `boot_to` con ese payload, mandar tu propio hash
  de DA2 (lo sobrescribe en memoria), y luego subir tu DA2 maliciosa
  por el proceso normal: su hash calculado coincide con el plantado y
  la verificación pasa. El primer intento devuelve `DA_HASH_MISMATCH`
  (`0xC0070004`); el hash ya está sobrescrito, así que se reintenta y
  pasa.
- La dirección del hash varía entre versiones de DA, pero se encuentra
  buscando el hash de la DA2 legítima dentro del binario de DA1.
- La vulnerabilidad existe porque `boot_to` acepta cualquier
  dirección, incluso dentro de la memoria de DA1 (típicamente en torno
  a `0x200000`), mientras DA2 carga en `0x40000000`. Además los datos
  se leen del puerto serie a un buffer y se escriben en memoria sin
  comprobar límites.
- El parche de MediaTek: `boot_to` ignora la dirección que manda el
  host y fuerza siempre `0x40000000`. Simple y efectivo.
- Condición: salvo equipo sin fusibles (unfused), hace falta una DA1
  firmada, o DAA la rechaza con `0xC0070004`.
- Comprobación de vulnerabilidad: buscar patrones de bytes en la
  región DA1 (mtkclient lo hace). Equipos anteriores a 2024,
  vulnerables salvo actualización de DA; desde 2024, la mayoría
  parcheados, con excepciones (Motorola G24, Honor 200 Lite).
- Consecuencia del parche: en DAs parcheadas contra Carbonara, las DA
  Extensions pueden no estar disponibles aunque aparezca un exploit
  nuevo, porque el fix endurece `boot_to`.

**Relevancia para nuestra herramienta:** Carbonara es el motivo por el
que nuestro `boot_to_da2` de XFlash importa tanto: es el comando que
carga la DA2 y, en DAs vulnerables, el que permite cargar una DA2
propia. Para implementarlo como exploit haría falta escanear DA1 en
busca del hash (patrones de bytes), no solo mandar el comando. Es un
futuro módulo posible (`carbonara.rs`), de dificultad media, limitado
a DAs anteriores a 2024.

**Fuente:** https://penumbra.itssho.my/Mediatek/Exploits/Carbonara

## 6. mtk-payloads (shomykohai, AGPL-3.0)

**Qué es:** la colección de payloads de shomykohai para Download
Agents de MediaTek: el lado equipo de lo que nuestro host tiene que
saber subir y comandar.

**Lecciones clave:**

- `da_x`: DA Extensions para V5/XFlash.
- `da_xml`: DA Extensions para V6/XML.
- `extloader`: un cargador pequeño que añade el comando `boot_to` y
  carga DA Extensions.
- `brom_defuse`: payload BROM tethered para Legacy y V5 que desactiva
  la seguridad del equipo.
- `hakujoudai`: payload para V6 que explota heapb8 (ver sección 10).
- `sla_xml`: payload pequeño para saltarse DA SLA en DAs V6.
- `libsej`: librería para el motor SEJ (ver kaeru).

**Relevancia para nuestra herramienta:** estos payloads son el lado
opuesto de nuestro código host. Entenderlos nos dice qué debe soportar
nuestro host: subir extensiones con `boot_to` (a `0x68000000`), hablar
los comandos personalizados que registran (`CMD:EXP-CALL-FUNC`,
`CMD:EXP-PATCH-MEM`), y gestionar DA SLA. No hay que reimplementar los
payloads (son binarios ARM que se compilan aparte y son AGPL), pero sí
hay que conocer sus interfaces. Un futuro módulo podría ser el soporte
host de DA Extensions.

**Fuente:** https://github.com/shomykohai/mtk-payloads

## 7. da-boot (mt6572-mainline, Rust, AGPL-3.0)

**Qué es:** un workspace Rust para arrancar binarios sin flashear en
SoCs MediaTek. El análogo en Rust más cercano a nuestra herramienta,
aunque centrado en chips viejos (MT6572 con el mejor soporte, MT6582
y MT6595 probados en un solo equipo cada uno).

**Lecciones clave:**

- Arquitectura modular: crates de host (`da-boot` CLI, `da-patcher`,
  `da-boot-macros` que genera la comunicación con BootROM/Preloader
  con un proc-macro), payloads `no_std` (payload RPC de ayuda, hooking
  en Thumb2, un bump allocator diminuto) y crates mixtos (el protocolo
  compartido host/dispositivo, basado en postcard para el RPC).
- El payload RPC permite al host mantener una sesión viva con el equipo
  (leer/escribir memoria, hooks) en vez de mandar comandos sueltos.
- Usa `hacc` para parsear imágenes y `acon` como base de datos de SoC.
  Los subproyectos viejos se separaron en herramientas propias
  (`simpleport` para serie, `kaiko` para análisis ARM).
- Requiere toolchain nightly, `rust-src` y el target
  `armv7a-none-eabi`; hace falta `llvm-objcopy`.
- Modos de arranque: Preloader (arranca LK o cualquier imagen
  bare-metal en una dirección dada) y LK (engancha LK para no cargar
  boot.img de eMMC; experimental).
- FAQ honesta: "¿Funciona en mi equipo? Si el SoC está soportado,
  quizá. ¿Es estable? Funciona hasta que deja de funcionar."

**Relevancia para nuestra herramienta:** dos ideas aprovechables.
(1) El proc-macro que genera los comandos BROM/Preloader es un modelo
para simplificar nuestro `mediatek.rs` (hoy cada opcode es una función
manual). (2) El payload RPC muestra una dirección futura: una sesión
viva con el equipo tras el DA, en vez de operaciones sueltas. El resto
(payloads bare-metal, ARMv7) queda fuera de nuestro alcance: nuestro
ámbito es el host en Windows, no el código que corre en el equipo. Y
es AGPL, así que nada de copiar.

**Fuente:** https://github.com/mt6572-mainline/da-boot

## 8. fenrir (R0rt1z2, AGPL-3.0, archivado)

**Qué es:** un PoC de exploit de la secure boot chain de MediaTek
(Nothing Phone 2a / CMF Phone 1 y otros). Está archivado y el autor lo
considera deprecado, pero la explicación del fallo vale oro.

**Lecciones clave:**

- El fallo es de lógica, no de memoria: cuando el bootloader está
  desbloqueado (seccfg en unlocked), el Preloader se salta la
  verificación de la sub-partición `bl2_ext`. Pero `bl2_ext` corre en
  EL3 (el mayor privilegio ARM) y es la que verifica todo lo que viene
  después (TEE, GenieZone, LK, kernel). Parcheando `bl2_ext` para que
  `sec_get_vfy_policy()` devuelva siempre 0, toda la cadena de
  confianza se derrumba.
- La partición LK contiene varias sub-particiones: `lk`, `bl2_ext`,
  `aee`, `lk_main_dtb`, `lk_dtbo`.
- El PoC también falsifica el estado de bloqueo para pasar checks de
  integridad fuertes estando desbloqueado. Y se puede comprobar si un
  equipo es vulnerable mirando en un volcado `expdb` el flag
  `img_auth_required` al cargar `bl2_ext` (0 = no verificado).
- Equipos soportados en su día: Nothing Phone 2a/2a Plus, CMF Phone 1,
  Lenovo IdeaTab Pro, Tecno Pova 4/4 Pro/5, Zinwa Q25, Redmi K70E,
  Redmi Turbo 4/5 Max, Redmi Note 11T Pro, Xiaomi 12T. Y un caso peor:
  el Vivo X80 Pro ni siquiera verificaba `bl2_ext` con el bootloader
  bloqueado.
- El autor lo archivó porque es "un framework Python glorificado para
  aplicar parches binarios" y porque se cansó de que otros ganaran
  dinero con su trabajo sin atribución. El trabajo ARM64 equivalente
  (añadir soporte ARM64 a kaeru) existe como PoC pero no lo publicará.

**Relevancia para nuestra herramienta:** explica la relación
seccfg ↔ `bl2_ext` ↔ cadena de confianza, que es el fondo de por qué
desbloquear el bootloader importa más allá del candado. Para nosotros:
(1) un futuro módulo podría leer el flag `img_auth_required` de un
`expdb` para decir si un equipo es vulnerable; (2) la estructura de la
partición LK es útil si algún día parseamos imágenes LK. No es un
módulo directo: fenrir parchea e instala imágenes, y eso ya lo hacen
nuestros comandos de flash.

**Fuente:** https://github.com/R0rt1z2/fenrir

## 9. sprig (R0rt1z2, AGPL-3.0, WIP)

**Qué es:** un reemplazo diminuto de la imagen `bl2_ext` dentro de la
partición LK, para MediaTek ARMv8 modernos. Es la versión "limpia" de
la idea de fenrir.

**Lecciones clave:**

- Corre en contexto EL3 y parchea el Preloader en memoria para
  desactivar los checks de SBC, SLA y DAA. Después salta de vuelta al
  handler de handshake del Preloader, y desde ahí te conectas con
  penumbra o mtkclient y flasheas o vuelcas particiones sin
  restricciones.
- Detalles de plataforma: `bl2_ext` se carga en `0x62F00000`, con su
  propio mblock `system_bl2-ext` de `0x2000000`; el final de su stack
  está en `0x62FD2000`; `VBAR_EL3` en `0x62F02000`; opera todo en
  espacio físico (sin `WITH_KERNEL_VM`); el intercambio de caché está
  desactivado antes de bajar privilegios, así que los parches a la
  memoria del Preloader (en `0x201000`) necesitan mantenimiento de
  caché explícito antes de saltar de vuelta, o el Preloader no los ve.
- Efecto visible: aparecen dos puertos Preloader. El primero
  desaparece en ~2 segundos; el segundo (tras el parcheo) queda unos
  8 segundos para que te conectes con la herramienta de flasheo.
- Limitación: el equipo no arranca normal y queda "brickeado" hasta
  restaurar la imagen LK original, porque el payload no sabe continuar
  el arranque.
- Se inyecta con un script Python en la imagen LK y se flashea con
  mtkclient o penumbra.

**Relevancia para nuestra herramienta:** sprig es la demostración más
clara del patrón "parchear el Preloader en memoria y luego usar una
herramienta DA normal". Para nosotros tiene dos consecuencias
prácticas: (1) si el usuario tiene un equipo con sprig, nuestro
`mediatek.rs` + `mediatek_da.rs` funcionan tal cual, porque SBC/SLA/
DAA ya están desactivados — conviene saberlo para soporte; (2) la
ventana de 8 segundos es una restricción de UX: nuestro watcher tiene
que conectar rápido cuando aparece el segundo puerto Preloader.

**Fuente:** https://github.com/R0rt1z2/sprig

## 10. HeapB8 / "Exploiting MediaTek's Download Agent" (R0rt1z2, blog, 2026-01-30)

**Qué es:** el writeup técnico completo de cómo Chimera explotaba DAs
V6 parcheadas contra Carbonara, y de cómo los autores lo reprodujeron
y lo integraron en Penumbra. Es el documento más denso de toda la
lista y el que más enseña del funcionamiento interno de DA2.

**Lecciones clave:**

- **Contexto:** hay dos modos USB de descarga (BootROM y Preloader).
  MediaTek parcheó la mayoría de las vulnerabilidades del BootROM en
  SoCs nuevos y muchos OEM desactivaron el USBDL de BROM, así que solo
  queda el Preloader. De ahí que todo pase por la DA.
- **Estructura del DA:** cabecera 0x6C, magic `MTK_DOWNLOAD_AGENT` o
  `MTK_DA_v6`, entradas por SoC, regiones 0 (loader), 1 (DA1), 2 (DA2),
  firma al final de cada región. Las DAs V6 pueden correr en ARM64 o
  ARM32 (no THUMB). Para analizarlas en Ghidra: base `0x2000000`
  para DA1 y `0x40000000` para DA2.
- **Seguridad:** SBC (verifica la siguiente etapa de la cadena);
  BROM SLA (el BootROM manda un reto que se firma con clave del OEM;
  rareza de MediaTek: intercambian los exponentes público y privado
  RSA en vez de firmar estándar); DA SLA (desde V5: el host llama a
  `CMD_SECURITY_GET_DEV_FW_INFO`, firma la respuesta y llama a
  `CMD_SECURITY_SET_FLASH_POLICY`; se puede comprobar leyendo la
  propiedad `DA.SLA`); DAA (verifica la firma de DA1 contra la clave
  de efuses; pone el flag `g_da_verified`; `CMD_JUMP_DA` hace assert
  y reinicia si no está puesto).
- **Flujo completo:** handshake → BROM SLA → `CMD_SEND_DA` (0xD7) →
  `CMD_JUMP_DA` (0xD5) → DA1 → `CMD_BOOT_TO` → DA2. Esto es exactamente
  el flujo que implementan `mediatek.rs` y `mediatek_da.rs`.
- **Investigación:** captura USB con sniffer físico Beagle (Chimera
  tiene anti-análisis) y UART para ver qué hace la DA (BROM a 115200
  8N1, todo lo demás a 921600 8N1; los logs se cortan con "Log Turned
  Off" por el flag `g_log_switch`, pero quedan en un buffer en DRAM).
- **El señuelo (XML expansion overflow):** `mxml_escape` tiene un
  buffer fijo de 512 bytes y expande sin comprobar límites: `"` →
  `&quot;` (6 bytes), `&` → `&amp;` (5), `<` → `&lt;` (4), `>` →
  `&gt;` (4). Con 103 `&` se escriben 515 bytes en un buffer de 512.
  El overflow real es de 172 bytes (`strnlen` limita el nombre a 512
  antes de expandir). Pero NO es explotable: por XML no se pueden
  mandar bytes arbitrarios (los nulos los rechaza el parser y los
  especiales se codifican como entidades). Chimera lo usaba como
  distracción.
- **El bug real (USB overflow):** `fp_read_host_file` reserva
  `advertised_size + 4`, pero el bucle de lectura usa `packet_size`
  (0x20000) por chunk y solo para cuando `bytes_received ==
  advertised_size`. Si el host anuncia menos de lo que manda, la DA
  escribe de más. Chimera anuncia `0x13FC` (5116) y manda `0x2410`,
  desbordando `0x10` bytes sobre la cabecera del siguiente chunk. Por
  USB crudo se controlan todos los bytes, nulos incluidos.
- **El heap de DA2:** implementación miniheap de LK (`miniheap.c` en
  ARM64, `heap.c` en ARM32). Base `0x4007F100`, tamaño `0x32000000`
  (800 MB, constante en todas las DAs V6 analizadas). Chunks libres en
  lista doblemente enlazada ordenada por dirección; chunks reservados
  con cabecera `alloc_struct_begin` (ptr, size; magic `'heap'`
  0x68656170 solo en ARM32 o con `LK_DEBUGLEVEL > 1`). Asignación
  first-fit con división de chunks. `free()` lee la cabecera y ejecuta
  `str x9, [x8, #0x10]`: escribe `size` en `ptr + 0x10`. Con `ptr` y
  `size` controlados, eso es un primitivo de escritura arbitraria.
- **El objetivo (DPC):** la estructura Deferred Procedure Call vive en
  `.bss` y su puntero `cb` se llama al final de cada iteración del
  bucle de comandos. Sobrescribiendo `cb` con la dirección del
  shellcode, la DA lo ejecuta sola. Truco: cabecera falsa con
  `ptr = DPC - 0x10` y `size = dirección del shellcode`; al abortar el
  comando, `mxmlDelete` libera el buffer y `free()` hace la escritura.
- **Dar forma al heap:** lo que importa es el tamaño del nodo del
  nombre de fichero al parsear el XML (la longitud antes de escapar),
  no los caracteres especiales. Con un nombre de ~5 KB de `A`s, el nodo
  cae justo después del buffer AIO2. Mucho más simple que el señuelo.
- **Aterrizar el shellcode:** NOP sled de ~10% del heap (~80 MB) y
  apuntar al 95% del sled, alineado a 4 bytes. No hace falta calcular
  la dirección exacta: basta con caer en algún punto del sled.
- **hakujoudai (el payload):** lo primero que hace es reparar el heap
  (recorre la free list y desenlaza las entradas fuera de
  `[heap_base, heap_base + heap_size]`, y limpia el DPC). Luego
  registra comandos propios: `CMD:BOOT-TO` (descarga y ejecuta
  extensiones), `CMD:EXP-CALL-FUNC` (llama a cualquier función — sirve
  para invocar la función de registro y desbloquear todos los comandos
  sin pasar DA SLA) y `CMD:EXP-PATCH-MEM` (escribe datos arbitrarios;
  Penumbra lo usa para parchear checks de seguridad). Al final vuelve
  al bucle de comandos original (`dagent_command_loop2()`), así que la
  DA sigue funcionando normal, con comandos extra.
- **Resolución dinámica de direcciones:** el payload lleva
  placeholders (`0x11111111`, `0x22222222`, `0x33333333`) que el host
  parchea analizando el binario de la DA (registro de comandos, bucle
  de comandos, `theheap`). Nada de direcciones hardcodeadas.
- **Los parches:** CVE-2025-20658 (overflow USB, error de lógica) y
  CVE-2025-20656 (expansión XML, falta de comprobación de límites).
  `mxml_escape` ahora reserva `MAX_FILE_NAME_LEN * 6` y comprueba
  antes de cada escritura; `fp_read_host_file` ahora lee
  `min(restante, package_len)`.

**Relevancia para nuestra herramienta:** es el documento que cierra
nuestro TODO del flujo de subida XML (el bucle `CMD:UPLOAD-FILE` con
`OK` / `OK@0x` está descrito aquí con el detalle que faltaba). También
documenta el comando `CMD:SECURITY-SET-ALLINONE-SIGNATURE`, que
nuestro `XmlSession` todavía no tiene, y los parámetros de heap de DA2
(base y tamaño), útiles si algún día implementamos un módulo de
exploit. Las notas de UART (921600 8N1, `g_log_switch`) sirven para
depurar equipos reales. Y el bug del "anunciado vs. real" es una
advertencia para nuestro propio código: nunca fiarse de los tamaños
que anuncia el equipo sin limitarlos (ya lo hacemos con los topes de
seguridad).

**Fuente:** https://blog.r0rt1z2.com/posts/exploiting-mediatek-datwo/

## 11. hacc (shomykohai, MIT)

**Qué es:** *Humble mediAtek struCt parser with zeroCopy*, un crate
Rust pequeño, `no-std`, para parsear estructuras de datos de MediaTek.
Penumbra abandonó su propio parser de DA para usarlo, y da-boot lo
usa también (venía de su `da-parser`).

**Lecciones clave:**

- Es un parser de estructuras con zero-copy: no copia los datos, los
  interpreta sobre el buffer original. Ideal para ficheros DA,
  preloader y cabeceras de imágenes.
- Es el único recurso de esta lista con licencia permisiva (MIT): se
  puede usar como dependencia sin problemas de licencia, al contrario
  que todo el resto (AGPL/GPL).
- Su existencia confirma que nuestro `parse_da_file()` usa el layout
  correcto: Penumbra y da-boot llegaron a la misma estructura por
  caminos distintos.

**Relevancia para nuestra herramienta:** nuestro parser ya está hecho
y verificado, así que hacc no nos ahorra código hoy. Su valor es doble:
(1) como referencia de cross-check si alguna vez dudamos de un campo
del fichero DA; (2) como dependencia MIT si en el futuro necesitamos
parsear otras estructuras MTK (cabeceras de preloader, imágenes LK)
sin escribir el parser a mano.

**Fuente:** https://github.com/shomykohai/hacc

---

## 12. Lectura del código (segunda pasada, 2026-11-17)

Esta sección es el resultado de leer el código fuente real, no solo
documentación. Los hallazgos corrigen o completan la primera pasada; donde
un hallazgo contradice algo que escribimos antes, se marca como tal.
Regla de licencia: todo lo de aquí son mecanismos descritos con nuestras
palabras; no hay bloques de código copiados. Solo hacc y moto-experiments
son MIT; el resto es GPL/AGPL y se aprende de él, no se copia.

### 12.1 mtkclient (bkerler/mtkclient) — los flujos reales

La primera pasada usó mtkclient solo como oráculo de constantes. Leyendo
`dalegacy_lib.py`, `daconfig.py`, `dalegacy_param.py`, `mtk_daloader.py`,
`xflash_lib.py` y `xml_lib.py` aparecen los flujos completos — y 22
discrepancias con nuestros módulos (listadas en el resumen de trabajo del
proyecto; aquí van las que más pesan).

**Setup legacy DA1 — el hueco se cierra.** `set_stage2_config(hwcode)`
construye el bloque de setup byte a byte: bromver (1 B), blver (1 B),
m_nor_chip BE u16 `0x08`, m_nor_chip_select 1 B `0x00`, m_nand_acccon BE
u32 `0x7007FFFF`, bmtflag (1 B), bmtpartsize BE u32, force_charge 1 B
`0x01` (0x02 = Auto, 0x01 = On), resetkeys 1 B `0x01` (0 para hwcode
0x6583), extclock 1 B `0x02` (EXT_26M), msdc_boot_ch 1 B 0. Extras por
SoC: 0x6592 → is_gpt_solution BE u32 0; 0x6580/0x8163/0x8127 →
slc_percent BE u32 0x1 + blob de 20 bytes `46 46 00…00 FF 00 00 00`
(0xFF en el índice 16, no al principio como se escribió antes);
0x6583/0x6589 → forcedram BE u32 (0/1); 0x8127 → skipdl BE u32 0; 0x6582
→ newcombo BE u32 1. Después: pausa de 350 ms y lectura de 4 bytes BE
(errorcode, 0 = ok). Nuestro `send_setup_raw` sigue tomando un buffer
opaco: este layout permite implementar el setup con una tabla por SoC.

**La DA2 legacy NO se carga con `boot_to`.** El `boot_to` legacy de
mtkclient es un stub vacío (`pass`): ni mtkclient lo implementa. La DA2
se carga con `brom_send`: dirección BE u32 + tamaño BE u32 + packetsize
BE u32 (0x1000), chunks de 4 KB con ACK cada uno, ACK final. Nuestro
`DaSession::boot_to_da2` como stub de error va en la dirección correcta,
pero la implementación debe ser `brom_send`, no un comando `boot_to`; y
el comentario de cabecera de nuestro módulo que dice que la DA1 legacy
"solo tiene cmd_boot_to" queda contradicho por mtkclient.

**Fase de info tras el sync (DA1).** Tras el 0xC0, mtkclient lee info
NAND (BE u32 + nº de IDs BE u16 + IDs) e info eMMC (BE u32 + 4 IDs BE
u32), luego manda ACK y lee 3 bytes (ackval). El tipo de flash se deduce
de qué IDs no son cero. Nuestro `start()` lee solo 3 bytes como
versión/bbid: en DAs que mandan los structs de sondeo, esa lectura puede
desalinear el canal.

**`read_flash_info()` tras la DA2.** Es la fase que nos falta por
completo: info NOR (0x1C), NAND (0x11 + IDs + 9), eMMC (0x5C), SDC
(0x1C), flashconfig (0x26), 4 bytes extra para 0x8127/0x8163/0x8590, y
`PassInfo` de 10 bytes (ack 1 B, m_download_status BE u32, m_boot_style
BE u32, soc_ok 1 B). Éxito si ack == 0x5A o (status & 0xFF) == 0x5A. Sin
esto nuestra herramienta no conoce el tamaño real del flash y no puede
limitar direcciones antes de escribir.

**Checksums legacy: suma, no XOR.** `crc_word(data, chs=0)` = (sum(data)
+ chs) & 0xFFFF — suma aditiva de 16 bits. `sdmmc_write_data` manda el
checksum como BE u16 (no 1 byte). `readflash` lee el checksum BE u16 de
cada paquete y solo lo REGISTRA, no lo verifica. Nuestro módulo: el write
manda 1 byte (suma mod 256) — ancho incorrecto — y el read VERIFICA con
`da_checksum` (XOR de palabras LE u16), un algoritmo distinto al de
mtkclient y arriesgado: si el XOR está mal, cada lectura falla.

**Cabeceras legacy (BE u64, no u32).** READ_CMD (0xD6): opcode + host
byte (0x0C Linux / 0x0B Windows — el nuestro fija 0x0C; siendo una
herramienta solo Windows, debería ser 0x0B) + storage + dirección BE u64
+ longitud BE u64 + packetsize BE u32, y el ACK se lee DESPUÉS de toda
la cabecera (el nuestro espera ACK justo tras el opcode, manda BE u32 y
sin packetsize). WRITE_DATA (0x62): storage + part + BE u64 + BE u64 +
packetsize 0x100000; sin ACK final tras el bucle (el nuestro tiene un
`expect_ack` final de más). FORMAT (0xD4): storage 0x02 + 3 bytes de
flags (0x00 erase, 0x00 validación, 0x00 dirección lógica) + BE u64 +
BE u64; bomba de progreso: ACK, ACK, 4 bytes PROGRESS_INIT, 1 byte de
progreso, mandar ACK; al 100: ACK, ACK. Además `formatflash` llama antes
a `check_usb_cmd` y `sdmmc_switch_part`.

**Detalles de protocolo que teníamos mal.** `switch_partition`: ACK tras
el 0x60 ANTES de mandar el byte de partición, y otro ACK después (dos
ACKs); el nuestro manda el byte inmediatamente, un solo ACK.
`EMMC_Part_User = 0x08`, no 0x00 (nuestro `LEGACY_PART_USER = 0x00` —
revisar). `check_status` (0x72): ACK y luego 1 byte de velocidad (0 =
full, 1 = high, 2 = ultra high); el nuestro descarta ese byte y quedaría
en el canal corrompiendo la siguiente lectura. `finish` (0xD9): ACK,
luego bootmode BE u32 (0 normal, 1 home screen, 2 fastboot), luego ACK;
el nuestro solo hace un ACK. `read_reg32`: valor y LUEGO 1 byte ACK; el
nuestro nunca lee ese ACK (queda en el canal). `read_pmt` (0xA5): tres
variantes de PMT según `partdata[0x48] == 0xFF` — entradas de 0x60 bytes
(nombre 0x40, tamaño LE u64 +0x40, flags LE u64 +0x48, offset LE u64
+0x50) o de 0x58 (64 bits) o 0x4C (32 bits).

**Parser de DA: V3 ≠ V4.** Para entradas 0xD8, region_count está en 0x0E
y las regiones empiezan en 0x10 (hacc V3 y mtkclient old_ldr coinciden);
para 0xDC, en 0x12/0x14. Nuestro `parse_da_file` lee siempre 0x12/0x14
— mal para entradas 0xD8 reales. mtkclient decide el tamaño sondeando
la magia de la segunda entrada, no por el nombre del fichero (nuestra
heurística por `file_id` es más basta). `entry_region_index` por defecto
es 1 en mtkclient (la doc decía "parece ser siempre 0" — discrepancia).
Selección DA1/DA2: region_count == 2 → regiones 0/1; si no, 1/2 (el
nuestro siempre 1/2). DA magic: el nuestro 0x99886622 vs hacc 0x22668899
(invertido por bytes) — solo un fichero DA real lo resuelve.
`DA_MAX_REGIONS` 8 (nuestro) vs 10 (hacc). Preguntas abiertas (no
afirmar sin verificar contra un checkout local): el sondeo de mtkclient
busca los bytes 0xDA 0xDA, no el ASCII "DA"; el dedup de `daconfig`
compara `da.hw_sub_code == da.hw_sub_code` (consigo mismo, siempre
cierto); `read_pmt` lee trozos de 4 bytes con formato "<Q" (8 bytes);
`sdmmc_switch_partition` devuelve `not res < 0` comparando bytes con
int; `set_usb_cmd` usa `is` con enteros; el comentario de `formatflash`
dice "# D6" (debería ser D4) y el de `set_usb_cmd` "# 72" (manda 0x70).

**EMI: extracción del preloader.** Marcador `MMM\x01\x38\x00\x00\x00`,
mlen en +0x20, siglen en +0x2C, datos = data[:mlen-siglen], dramsize =
últimos 4 bytes (si es 0, quitar 0x800 y reintentar), EMI =
data[-dramsize-4:-4]; luego versión "MTK_BLOADER_INFO_v"; si idx == 0 y
XFLASH → versión + datos; si aparece "MTK_BIN" → EMI = datos tras
MTK_BIN+0xC. Selección de DA: por dacode, preferir hw_version <= hwver
del equipo y sw_version <= swver; cargador v6 → modo XML. **El modo DA
lo deciden los capability bits del Preloader** (PL_CAP0_XFLASH_SUPPORT,
bit 0, y blver > 1 → XFLASH), no el fichero DA solo. MT6590: caso
especial (hw_code & 0xFF00 == 0x6500, salvo 0x6580).

**Flujo DRAM legacy (implementado 2026-11-17, `src/mediatek/da/emi.rs`
+ `DaSession::send_setup_with_dram`).** Cuando el setup devuelve el
errorcode 0xBC3, mtkclient `set_stage2_config` (`dalegacy_lib.py`)
hace, en orden: leer 4 bytes extra (se descartan), leer 16 bytes de
`draminfo` (los primeros 9 bytes tal cual y los primeros 9 bytes de
la forma invertida por u32 son las claves con las que busca el
preloader en su carpeta `Loader/Preloader`), leer 4 bytes que deben
ser 0xBC4, leer el contador BE u16 de IDs NAND + esos IDs (se
descartan), mandar ENABLE_DRAM (0xE8) + `emiver` BE u32 (0xFFFFFFFF
si es 0) y leer 1 byte: NACK (0xA5) = "EMI Config not accepted",
ACK (0x5A) = seguir. Envío del EMI por `emiver`: 0x0F–0x15 → leer
`dramlength` BE u32, mandar ACK y (salvo hwcode 0x8127) la longitud
del EMI BE u32, EMI entero; 0x0A/0x0B → leer 16 bytes de info y
`dramlength`, mandar ACK, EMI entero; 0x0C/0x0D → leer `dramlength`,
mandar ACK, EMI recortado a `dramlength` con los 4 primeros bytes
sustituidos por BE u32 0x100; 0x00 → leer `dramlength`, mandar ACK,
EMI recortado a `dramlength` y mandar `dramlength` BE u32; otra
versión → "Unknown emi version". Después: mandar el EMI, leer el
checksum BE u16 (solo se registra), mandar ACK, mandar BE u32
0x80000001 ("Send DRAM config"), leer `M_EXT_RAM_RET` BE u32 (debe
ser 0), `M_EXT_RAM_TYPE` (1 B, 0x02 = HW_RAM_DRAM),
`M_EXT_RAM_CHIP_SELECT` (1 B, 0x00) y `M_EXT_RAM_SIZE` (BE u64);
con `emiver` 0x0D se leen además 5 u32 que se descartan. La
extracción del EMI (`extract_emi`, `mediatek/da/emi.rs`) sigue el
algoritmo ya documentado arriba (marcador MMM, mlen/siglen,
dramsize, `MTK_BLOADER_INFO_v` / `MTK_BIN`). Divergencias
defensivas frente a mtkclient: el contador de IDs NAND se limita a
16 (mtkclient no pone tope); un byte distinto de ACK tras
ENABLE_DRAM es error (mtkclient lo ignora en silencio y sigue sin
configurar la DRAM); un `dramlength` que no cabe en el EMI es error
en vez de mandar un blob recortado a ciegas; un marcador MMM
malformado (`mlen < siglen`, offsets fuera del fichero, `dramsize`
0 tras el fallback) devuelve `None` en vez de recortar a ciegas.
Sin EMI, el flujo se para tras leer el `draminfo` y devuelve un
error con el id DRAM (el mismo hex que registra mtkclient), para
buscar el preloader a mano (`dram_match_keys`).

**XFlash: dos longitudes, no una.** `get_packet_length` devuelve
`(write_packet_length, read_packet_length)` — dos u32 LE. Nuestro
módulo guarda un solo `packet_size` para ambos. `send_ack`: UN paquete
de 16 bytes para dacode 0x6781, DOS escrituras para 0x6771/0x6750/0x6762/
0x6785/0x6761 — nuestro comentario lista 0x6781 como de dos escrituras,
contradice a mtkclient. `status()`: 2 bytes (u16) o 4 bytes (u32), y
0xFEEEEEEF cuenta como éxito. `send_param` trocea parámetros grandes en
escrituras de 0x200 bytes bajo una sola cabecera. `boot_to`: BOOT_TO →
status → params `<QQ` (dirección, longitud) → cabecera + params →
send_data → sleep 0.5 s → status 0 o SyncSignal 0x434E5953. `writeflash`:
longitud limitada al tamaño de la partición (min con plength de
get_storage) y padding a 512; por chunk TRES parámetros (0u32, checksum
u32 LE = suma & 0xFFFF, datos). `readflash`: cuerpo en trozos de
min(restante, read_packet_length, 0x400000); hilo escritor con
Queue(maxsize=32), join con timeout 30 s → aviso + False si sigue vivo.
`set_usb_speed`: SWITCH_USB_SPEED + 0x0E8D2001 (VID:PID al que
re-enumera el equipo — puerto DA 0x2001); `get_usb_speed` devuelve un
string ("full-speed"/"high-speed"/"hyper-speed"). `shutdown` (0x010007
+ 8 flags u32) no existe en nuestro módulo. `handle_sla`: busca en
da_sla_keys la clave cuyo módulo RSA aparece en los bytes de DA2; firmas
fijas por equipo para "_lake"/"_tides"/"_moon" (Xiaomi Redmi 14C) y
"motorola"/"lamu" (Motorola G05); ruta genérica: get_dev_fw_info, datos
= res[4:4+0x10], generar firma, set_remote_sec_policy; si no, dummy de
256 bytes cero.

**XML: el loop de subida, por fin completo.** `xread`: cabecera de 12 o
16 bytes; los paquetes Message (tipo 2) tienen cabecera de 16 bytes con
prioridad en 0xC, longitud − 4, y el texto se acumula como uartlog (log
de la DA). `xsend`: para strings, longitud = len + 1 (terminador NUL).
`ack()` manda "OK\0\0" (4 bytes: string "OK\0" + NUL) — el nuestro manda
"OK\0" (3 bytes), diferencia menor a verificar. `ack_value(length)`:
"OK@0x…\0" en hexadecimal con prefijo 0x. `send_command`: xsend →
get_response → "OK" → get_command_result → CMD:END: resultado != "OK"
→ error; ack(); caso especial: resultado "2nd DA address is invalid.
reset.\r\n" → error + exit(1); luego get_command_result → CMD:START y
OK → True. `patch_da`: verifica que la DA2 parcheada tenga la MISMA
longitud que la original; si no, vuelve a la sin parchear. `upload_da1`:
send_da → jump_da → CMD:START → setup_env → setup_hw_init →
setup_host_info. `writestate`/`reinit`: guarda `saves.state` (JSON:
flashmode, patched, hwcode, meid, socid, flashtype, flashsize,
target_config, tamaños legacy) para reanudar una sesión DA sin repetir
el handshake — la reanudación debe re-validar la identidad del equipo.

**Carbonara, maquinaria exacta.** `calc_da_hash`: calcula MD5/SHA-1/
SHA-256 de DA2 y busca cada digest en DA1, devuelve (hashmode 0=MD5/
1=SHA1/2=SHA256, idx). `find_da_hash_v6`: pos = len(da1) − siglen −
0x30, hash = da1[pos:pos+0x30], últimos 4 bytes cero → (pos, 2).
`find_da_hash_v5`: busca "MMU MAP: VA", hash en idx−0x30 (SHA-256,
modo 2) o idx−0x14 (SHA-1, modo 1). `fix_hash` recalcula el hash de DA2
y lo parchea en DA1 en hashpos. Con esto, Carbonara pasa de "dificultad
media" a "baja-media": el algoritmo está mapeado por completo.

### 12.2 Penumbra, XML a nivel de código

Archivos: `core/src/da/xml/cmd.rs` (552 líneas), `protocol.rs` (2.212),
`flash.rs` (774), `storage.rs`, `exts.rs` (895), `core/src/storage/gpt.rs`
(686). Todo AGPL-3.0: mecanismos descritos, nada copiado.

**Comandos XML (`cmd.rs`).** `FileSystemOp::default()`: MkDir →
"MKDIR\0"; Exists → "NOT-EXISTS\0" (mentira deliberada, "para evitar
más lecturas"); FileSize(size) → "0x{:X}\0"; RemoveAll → "REMOVE-ALL\0";
Remove → "REMOVE\0". `create_cmd` construye
`<?xml version="1.0" encoding="utf-8"?><da><version>{v}</version>
<command>CMD:{nombre}</command>` + secciones agrupadas en BTreeMap
(orden alfabético — "adv" antes que "arg") + `</da>\0` con NUL final.
Versión por comando (por defecto 1.0, SetRuntimeParameter 1.1).
`WriteFlash` usa source_file "MEM:\0x0:0x{length:X}" — con UNA sola
barra invertida; parece un typo de Penumbra (debería ser MEM://0x0:…),
se marca como curiosidad, no como bug confirmado.
`HostSupportedCommands`: host_capability
"CMD:DOWNLOAD-FILE^1@CMD:FILE-SYS-OPERATION^1@CMD:PROGRESS-REPORT^1@
CMD:UPLOAD-FILE^1@". Nuestro `set_runtime_parameter` ya incluye
`<adv><initialize_dram>YES</initialize_dram></adv>` ✓.

**Protocolo (`protocol.rs`).** `upload_stage1`: SetRuntimeParameter →
HostSupportedCommands (fallo tolerado) → SetHostInfo → NotifyInitHw →
handle_sla (UnsupportedCmd tolerado). `check_lifetime`: ante un Timeout
asume que se está reanudando una sesión y devuelve Ok — no falla por un
timeout que puede ser solo una sesión reanudada. `read_ack` acepta
"OK\0" u "OK@0x0\0"; "ERR!UNSUPPORTED" → UnsupportedCmd. `send_cmd`:
lifetime_ack CmdStart → mandar → read_ack; ante UnsupportedCmd,
lifetime_ack CmdEnd + error.

**`process_download_data` (host → DA).** ack(None) → ack(Some(size)) →
read_ack → packet_length del arg → guardar `write_packed_length` → por
chunk: ack(Some(0)) → read_ack → mandar chunk → read_ack. El timeout se
eleva durante la transferencia y se restaura a MIN_TIMEOUT después,
incluso ante error.

**`process_upload_data` (DA → host).** ack(None) → read_data →
parsear "OK@0x<size>" en hex → ack(None) → bucle con MAX_TIMEOUT:
read_ack → ack(None) → read_data → writer.write_all → ack(None) →
`bytes_received += to_read` (el tamaño PEDIDO, no `data.len()` — confía
en que el equipo mande exactamente lo pedido; un riesgo que conviene
anotar). `process_progress_report`: espera "OK!EOT\0", hace ACK de cada
paquete, parsea "OK!PROGRESS@<n>", progreso final (100,100); MAX_TIMEOUT
durante la espera, restaurado después.

**`upload_da` (XML).** Unfused exploit → upload_stage1 → Carbonara →
`boot_to(da2)` — si falla, reboot Normal y error (el equipo queda en un
estado conocido) → MAX_TIMEOUT → HostSupportedCommands tolerado →
NotifyInitHw → HeapBait → handle_sla → boot_extensions tolerado.
`boot_to`: comando BootTo con (addr, addr) dos veces, luego download_data
de los bytes de DA2, luego lifetime_ack CmdEnd. `send_data`: chunk
máximo = `write_packed_length.unwrap_or(0x8000)` (32 KiB por defecto);
antes `flush_usb_logs` (drena paquetes Message con timeout de 10 ms y
restaura el timeout). `read_data`: `read_next_flow_header` salta los
paquetes Message; longitud 0 → InvalidResponseLength; luego read_exact.

**`handle_sla`.** GetSysProperty "DA.SLA" (UnsupportedCmd → Ok, no hay
SLA) → get_upload_file_resp → ¿contiene "ENABLED"? → ¿AuthManager puede
firmar da2? → ruta dummy (feature exploits): SecuritySetFlashPolicy
"Penumbra Dummy SLA challenge" + 256 bytes cero + lifetime_ack CmdEnd;
si se acepta → Ok. Ruta real: SecurityGetDevFwInfo → parsear rnd/hrid/
socid en hex → SignRequest{purpose: DaSla, pubk_mod: da2} → firmar →
SecuritySetFlashPolicy "Penumbra SLA challenge" + descargar la firma +
lifetime_ack.

**`set_seccfg_lock_state`.** Obtener la partición "seccfg" de la GPT
(PartitionNotFound si falta) → leer la partición entera → redimensionar
a 0x200 → parsear `SecCfgV4` de hacc → retorno temprano si ya está en
el estado objetivo (guarda de no-op) → verificar el hash guardado ANTES
de escribir, con dos algoritmos (Sha simple; HWv4 descifrado SEJ AES
con anti_clone=true) → SecCfgAlgoNotFound si ninguno coincide (se niega
a escribir un seccfg no verificable) → cambiar lock state → nuevo hash
→ cifrar con SEJ si es HWv4 → write_partition("seccfg").

**Extensión SEJ AES — `sej_aes` (implementado 2026-11-17,
`src/mediatek/da/sej_ext.rs`, `XFlashSession::sej_aes`,
`XmlSession::sej_aes`).** Penumbra documenta `sej_aes` como una
extensión de la DA2 (payload que se carga con la DA2 parcheada):
XFlash: DeviceCtrl + `ExtSej = 0x0F0007` + parámetros de 12 bytes
(`length` LE u32, `encrypt`, `anti_clone`, `xor`, `legacy`, `cbc`,
`key_id`, `key_size`, `reserved`, 1 byte cada uno), descarga de los
datos en trozos de `write_packet_length` con el patrón de 3 paquetes
(0u32, checksum aditivo de 16 bits LE u32, datos) y un solo status
al final, subida del resultado con ACK por trozo, y status final
(0 o SyncSignal 0x434E5953). XML: comando `CMD:EXT-SEJ` con los
campos `encrypt`, `ac` (anti_clone), `length` (hex), `cbc`,
`key_id` y `key_size` — NO tiene campos `legacy` ni `xor`, así que
por XML solo llega el HwV4. Mapeo de algoritmos (nombres de
Penumbra, como `SeccfgAlgo`): Hw = anti_clone + legacy + xor,
HwV3 = anti_clone + legacy, HwV4 = anti_clone; Sha y SW no pasan
por la extensión (van por el host). **¡Ojo con los ids de
extensión!:** son de cada payload, no del protocolo. Penumbra usa
ExtSej = 0x0F0007 y mtkclient CUSTOM_SEJ_HW = 0x0F000B, Y ADEMÁS
con otro framing (mtkclient `xflash.py` `custom_sej_hw`: flags LE
u32, otp 32 B, seed 8 B, aeskey 32 B, dlen LE u32, datos; clave por
defecto un AES fijo del host). Aquí se usa el framing de Penumbra
(0x0F0007); el de mtkclient solo está documentado, no implementado.
**Puerta de entrada:** la extensión exige una DA2 con extensiones
arrancada (`set_extensions_booted(true)`); esta herramienta no trae
el binario de la extensión, no parchea DA2 y no implementa
`ExtSetupDaCtx`: sin extensiones arrancadas, el error es claro y no
se manda nada. **Sin verificar en el cable (comprobar en la primera
prueba con hardware):** el layout de 12 bytes de `SejParams` (se
deduce del derive `ToBytes` de Penumbra: campos en orden, bool como
1 byte, sin relleno) y el nombre `CMD:EXT-SEJ` (se deduce del patrón
de nombres del derive de comandos XML de Penumbra: BOOT-TO,
SET-RUNTIME-PARAMETER, …). Si la extensión rechaza los parámetros,
el layout es el primer sospechoso. La verificación de seccfg V4/V3
por XFlash/XML (`write_seccfg_xflash/xml`,
`write_seccfg_v3_xflash/xml`) usa la extensión con las mismas
defensas que en legacy (verificar antes de escribir, no-op,
dry-run, readback + restauración), leyendo y escribiendo la
partición por nombre (la DA resuelve "seccfg" por sí misma, sin
GPT ni direcciones). Por XML, un seccfg con interior Hw o HwV3 no
se puede verificar ni re-cifrar (error claro, sin escribir).

**SLA/DAA: framing del protocolo (documentado, NO implementado).**
En XFlash, Penumbra `handle_sla` (`xflash/protocol.rs`) pregunta
`SlaEnabledStatus` (DeviceCtrl 0x040016): la respuesta empieza por
un LE u32 con valor 1 si el SLA está activado; si no lo está, no hay
nada que hacer. Si está activado, el reto se pide con
`GetDevFwInfo` (0x040013: hrid, rnd, soc_id), se firma con la clave
del OEM y se manda con `SetRemoteSecPolicy` (0x02000B). En XML el
flujo es el mismo con los comandos XML equivalentes
(`GetSysProperty "DA.SLA"` → `SecurityGetDevFwInfo` →
`SecuritySetFlashPolicy`, ya documentado arriba en `handle_sla`).
**Límite explícito:** esta herramienta NO implementa la ruta dummy
de Penumbra (feature `exploits`: 256 bytes cero como firma en
`SetRemoteSecPolicy` / `SecuritySetFlashPolicy`) ni ninguna otra
firma de SLA/DAA: sin las claves del OEM no se puede autenticar, y
un intento a ciegas solo dejaría el equipo en un estado desconocido.
El framing queda documentado para reconocer un equipo con SLA/DAA
activo y parar con un error claro, no para saltarlo.
`set_rpmb_lock_state`: solo UFS, si no error. `read_efuses`: ReadEfuse +
upload_data con EFUSE_XML_BUF_LEN 0x5000. `partitions()`: get_storage
(cacheado) → si no es NAND: particiones GPT auxiliares + get_gpt_parts;
NAND → vacío.

**`flash.rs` (XML).** `read_flash` (ReadFlash sección, sección, tamaño,
dirección → upload_data → lifetime_ack); `write_flash` (WriteFlash →
file_system_op(FileSize) → progress_report pre-borrado → download_data
→ lifetime_ack); `erase_flash`; `read_partition` (ReadPartition nombre
dos veces → upload_data tamaño 0); `write_partition` (bucle dirigido por
el equipo: CMD_END → comprobar arg/result == "OK" o error con
arg/message; CMD_PROGRESS_REPORT; CMD_FILE_SYSTEM_OP por arg/key;
CMD_DOWNLOAD_FILE con MAX_TIMEOUT; si no, UnsupportedCmd);
`format_partition` (ErasePartition → progress_report(0) →
lifetime_ack); `flash_scatter` (parsear scatter → get_storage requerido
→ error si no hay particiones → contar particiones protegidas →
FlashUpdate → descargar el scatter → total_bytes con checked_add,
error TotalSizeOverflow → por fichero: mirar 4 bytes, ¿es sparse? →
SPARSE_TIMEOUT, el comentario dice que la DA puede tardar más de 40 s
des-esparciendo → process_download_data → global_written con
checked_add → si es sparse, poner MAX_TIMEOUT antes de la siguiente
lectura; manejo de `ProtectedRecord`; CMD_END → forzar relectura de PGPT
`set_partitions(vec![])`).

**`storage.rs`: detección tolerante.** `detect_storage` — GetHwInfo →
get_upload_file_resp → lifetime_ack CmdEnd → parsear el tag "storage":
"EMMC" → EmmcStorage::from_xml, "UFS" → UfsStorage::from_xml; si el
parseo falla solo se registra (debug) y devuelve None — best-effort, no
rompe la sesión.

**GPT (`core/src/storage/gpt.rs`).** GPT_SIZE 32 KB, MAX_GPT_PARTS 128,
GPT_HEADER_SIZE 92. `from_bytes`: detect_type (primero SGPT: último
sector "EFI PART" probando tamaños de sector [512, 1024, 2048, 4096,
8192]; luego PGPT en el offset del tamaño de sector); validaciones:
entry_size 0 o > GPT_SIZE → error; num_entries*entry_size con
checked_mul (overflow → GptEntryArrayOverflow); límites de trozos
comprobados; por entrada, límites comprobados; sin uso se salta (GUID de
tipo cero O start_lba == 0); validación final (CRC de cabecera + CRC de
entradas) o GptChecksumMismatch. `to_partitions`: salta end_lba <
start_lba; checked_sub/add; checked_mul para tamaño/dirección.
`from_partitions` (reconstrucción): salta particiones PL y entradas
PGPT/SGPT; salta tamaño cero; UUID v4 aleatorio nuevo por entrada; TODAS
las entradas con BASIC_DATA_GUID como GUID de tipo (reconstrucción con
pérdida — los GUID de tipo originales no se conservan); nombre UTF-16
truncado a 36; revisión de cabecera 0x10000; first_usable_lba = 2 +
array_blocks; CRCs recalculados; disk_guid todo ceros. `to_bytes`:
buffer de 32 KB; PGPT: cabecera en block_size, entradas en
block_size*2, TODO "ADD MBR to offset 0" — el MBR protector NO se
escribe; SGPT: entradas y luego cabecera al final; valida block_size !=
0 y que la cabecera quepa en un bloque.

**Extensiones XML (`exts.rs`).** DA_EXT es un payload precompilado
incrustado en el crate (`payloads/da_xml.bin`). La tabla de punteros
ExtPointerTable, magic 0x54525450 ("TRTP"): uart_base, reg_cmd,
clear_err_msg, set_err_msg, malloc, free, mmc_get_card — direcciones
halladas por ANÁLISIS BINARIO de DA2 (no hardcodeadas): reg_cmd por el
string "CMD:REBOOT" → siguiente BL → objetivo; malloc por el siguiente
BL tras reg_cmd; free por "Bad %s" → siguiente BL → siguiente BL+4 →
objetivo; mmc_get_card por "mmc_switch_part" → siguiente BL (0 si falta
— "en equipos nuevos, MMC ni siquiera está compilado"); set_err_msg por
"Unsupported command." → siguiente BL; clear_err_msg por "Unsupported
command." − 0x10 → siguiente BL; uart_base de la base de datos de SoC.
La tabla se escribe AL FINAL del binario de la extensión (len − SIZE).
`boot_extensions`: necesita info del chip; preparar extensiones;
ext_addr = 0x68000000 (XML; XFlash usa 0x4FFF0000 en mtkclient); boot_to
(ext_addr, ext_data); comando ExtAck; get_upload_file_resp; lifetime_ack
CmdEnd; parsear <status> == "OK"; luego ExtDaCtx con sej_base, tzcc_base,
ssr_base, da2_base, da2_size, storage, usb_log. CADA paso es tolerante a
fallos: cualquier error → aviso + Ok(false) "continuing without
extensions" — las extensiones son estrictamente opcionales, la
herramienta se degrada con gracia. peek (ExtReadMem dirección/longitud
→ upload_data → CmdEnd); poke (ExtWriteMem → download_data → CmdEnd);
read_register (ExtReadReg → get_upload_file_resp → CmdEnd → parsear
<value>); write_register (ExtWriteReg, sin leer respuesta); derive_key
(ExtKeyDerive tipo/longitud/label/salt; label/salt máx 0x20 bytes, en
hex); sej_aes (ExtSej encrypt/ac/length/cbc/key_id/key_size como
strings "yes"/"no"). ExtRpmbInit/Read/Write: partición, clave,
sector inicial, nº de sectores.

### 12.3 hacc (shomykohai/hacc, MIT) — el parser reutilizable

`src/da.rs`, `src/common/seccfg.rs`, `src/common/rpmb.rs`,
`src/common/lock_state.rs`, `src/lib.rs`. Crate no_std.

**Parser DA.** `DaRegion` {offset, length, addr, region_length, sig_len}
con region_length = length − sig_len (no se lee del fichero).
`is_valid()` anota que algunas DAs tienen regiones de longitud cero.
`DaEntryHeaderV4` (magic, hw_code, hw_sub_code, hw_ver, sw_ver,
_reserved, feature_set, entry_index, region_count, regions[10]) vs V3
(sin hw_sub_code ni _reserved; regiones desde 0x10, no 0x14).
`DaEntry::version()` detecta V3/V5/V6 escaneando los datos de DA1
buscando patrones: V5 "REVEIVING DEV CTRL CMD(0x%x)" [sic, con la falta
de ortografía original], V6 "<?xml version=" — nuestro despacho usa la
magia del fichero, más basto. `da1()`/`da2()`: region_count == 2 → da1 =
región 0, da2 = región 1; si no, da1 = región 1, da2 = región 2.
get_region_data/content/sig con límites comprobados. `validate()`:
region_count ≥ 2, ≤ 10 (MAX_REGIONS), por región is_valid + límites.
`DaHeader`: id [u8;32], desc [u8;64], version, magic 0x22668899,
da_count. `Da::entries()` itera según la versión de cabecera (tamaños
V3/V4), valida cada entrada y salta las inválidas. Ojo: hacc DA_MAGIC
0x22668899 vs nuestro DA_FILE_MAGIC 0x99886622 (invertido por bytes) —
pendiente de resolver con un fichero DA real. Y una sospecha, no una
afirmación: `get_region_sig` trocea data[end_off..length] donde length
es el campo de longitud de la región (no offset+length).

**seccfg (`src/common/seccfg.rs`).** `SecCfgV4` (repr(C), zerocopy):
start_magic u32 0x4D4D4D4D, seccfg_ver u32 = 4, seccfg_size u32 =
size_of::<Self>() (= 60), lock_state LockState, dm_verity_state
DmVerityState, sboot_runtime u32 = 0, end_magic u32 0x45454545, cipher
[u8; 32]. `new(lock_state)` construye uno nuevo. `is_valid()` comprueba
AMBAS magias. try_read exige len >= SIZE y magias válidas, si no
InvalidSize/InvalidData; try_write exige buffer >= SIZE. **Corrección a
la primera pasada:** la tabla de la doc etiquetaba mal el campo — el
"critical lock state" es en realidad dm_verity_state (StatusOk=0,
GeneralError=1), y la doc omitía seccfg_size.

**lock_state y RPMB.** `lock_state.rs`: LockState: Default=1, MpDefault=2,
Unlock=3, Lock=4 (por defecto), Verified=5, Custom=6. La doc "0x1
bloqueado / 0x3 desbloqueado" es una simplificación (1 = Default, con
bloqueo; 3 = Unlock; 4 = Lock explícito). `rpmb.rs`: `SecRpmbInfo`:
start_magic 0x52534543 ("RSEC"), rpmb_ver 1, lock_state, _reserved
[240], end_magic 0x43455352 ("CESR"); total 256 bytes (un sector);
is_valid comprueba ambas magias; lock_state por defecto = Lock. Nota:
`src/common.rs` NO existe (404) — SecCfgV4 vive en `src/common/seccfg.rs`.

### 12.4 da-boot (mt6572-mainline/da-boot, Rust, AGPL-3.0)

`main.rs` (891 líneas), `boot/bootrom.rs`, `boot/preloader.rs`,
`boot/rpc/selector.rs`. Todo en Rust, con serialport — NO nusb.

**Transporte serie, no USB.** COM a 921600 baudios, timeout 2 s.
`get_ports` filtra VID 0x0e8d, PID 0x2000 (Preloader) / 0x0003 (BROM).
Handshake: bucle mandando 0xA0 hasta que el equipo responde 0x5F; luego
manda [0x0A, 0x50, 0x05]; pausa 200 ms; limpia buffers ("Clean garbage
because we spam with handshake"). `open_port`: sondea cada 500 ms
imprimiendo "." hasta que aparece el equipo. `run_payload`: SendDA(addr,
len, 0, payload) y luego JumpDA(addr). `crash_to_brom`: Read32(0x0, 1)
— si da error de E/S, el equipo crasheó (éxito); si no, aborta con
"Device didn't crash, is brom usbdl disabled?". Modos de arranque:
BootROM / Preloader (por defecto) / LK / REPL.

**Parsing con hacc.** Preloader vía hacc: Preloader::try_read,
gfh().file_info().load_addr() + jump_offset() = pl_jump; quita la
cabecera "EMMC_BOOT" (drenar 0..0xB00) o "MMM" (drenar 0..0x300); si no,
aborta "Junk preloader"; redimensionar al máximo. LK: se parsea con
hacc Image, primera partición; LKBase se extrae del analizador del
preloader (da_patcher); el rango BSS de LK (512 KB) se pone en lista
negra de reubicación del payload ("better safe than sorry"). Usa kaiko
Analyzer, acon (SoC), da_patcher (Extract, LKBase), da_params
(PayloadParams), simpleport, clap_num::maybe_hex.

**BROM (`boot/bootrom.rs`).** Rango SRAM L2 del SoC → params.memory;
ptr_dl = 0x40B9C4 | 1, ptr_ul = 0x40BA4A | 1 (punteros a funciones USB
del BROM MT6572, con el bit Thumb puesto). Cada imagen subida + el
preloader se ponen en lista negra con params.blacklist_reloc
(addr..addr+len+1), abortando si falla. El payload se sube a 0x2001000
(SRAM) y luego start_rpc → "Got loader sync!". Modo BootROM: por imagen
protocol.upload + Message::BlacklistRange + la respuesta debe ser ACK o
abortar. Modo no-BootROM: subir preloader, Message::jump
(preloader_addr, None, None) → NACK → abortar; soltar el protocolo;
pausa 100 ms; abrir el puerto de nuevo (re-enumera como Preloader) →
invalidate_ready → handshake → run_preloader.

**Preloader (`boot/preloader.rs`).** Primero el workaround MT6572:
memoria = dram_start..dram_start + 512 MB; extrae PreloaderDLULPtr del
analizador del preloader (análisis binario, no hardcodeado).
`invalidate_ready`: lee hasta 20 bytes ignorando errores (drena un
posible string "READY", "just to be safe let's expect it may appear up
to 4 times"). El workaround MT6572: intentar get_hwcode; si falla,
soltar el puerto, reabrir, invalidate_ready, handshake.

**RPC (`boot/rpc/selector.rs`).** `run_rpc_preloader`: extrae BldrJump
(puntero a función bldr_jump + da_addr) del analizador del preloader;
pl_payload; inject_params; run_payload(da_addr); start_rpc → "Got
loader sync!"; Message::SetParams(Preloader(pl_params)) → ACK; subir
imágenes + BlacklistRange (ACK cada una). LK: subir + lista negra +
GetFreeRange para bootarg (el equipo asigna memoria libre;
Response::Range(Some(start))) → lista negra del rango bootarg → subir
bootarg. Modo LK: construye boot.img con mkbootimg externo
(kernel+ramdisk, --base 0x40000000, kernel_offset 0x8000,
ramdisk_offset 0x4000000), GetFreeRange, subir, lista negra; extrae
mt_part_generic_read + mt_part_get_partition (por SoC: MT6572/MT6582
MtPartGetPartition, MT6595 GetPart) → LKRunnerParams → SetParams(LK) →
ACK; Message::hook(HookId::MtPartGenericRead) → ACK; jump = entrada de
LK. Modo REPL: run_repl(protocol). Final: Message::jump(jump,
bootarg_base, bootarg_size) → NACK → abortar. `inject_params`: busca
MAGIC (da_params::MAGIC) en los bytes del payload con memmem y
sobrescribe size_of::<PayloadParams>() bytes en ese offset con los
parámetros serializados. brom_payload/pl_payload: se leen de
"target/armv7a-none-eabi/nostd/brom" (o include_bytes con la feature
static) — binarios ARM no-std separados. Protocolo de mensajes:
SetParams, BlacklistRange, GetFreeRange, Upload, Jump, Hook. Respuestas:
Ack/Nack/Range.

### 12.5 fenrir (R0rt1z2, AGPL-3.0, archivado)

Estructura: `payload/` (common/, devices/, stage1/, stage2/, stage3/ —
payload de 3 etapas + configuraciones por equipo), `injector/` (Python:
cert_bypass.py, device.py, devices.py de 43.9 KB — la base de datos por
equipo, inject.py, injector.py, patch_utils.py, stage.py de 10 KB,
utils.py), `flash.sh`, `inject.sh`, `build.sh`.

**El inyector trabaja sobre la partición LK, no sobre BROM/DA.**
`stage.py`: clase abstracta Stage con base_addr/pivot_addr/enabled.
`execute()`: comprueba los límites de base_addr y pivot_addr contra la
partición lk (ValueError si quedan fuera — una comprobación de
seguridad), copia el payload en los datos de lk en base_addr − base y
escribe un BL (encode_bl) en pivot_addr apuntando a base_addr.
PayloadStage carga payload.bin por equipo desde
payload_dir/<equipo>/<etapa>/; CustomPayloadStage (ruta propia);
InlinePayloadStage (payload en hex dentro de la config); PatchStage
(patrón/reemplazo en hex, match_mode first/all/índice, por partición o
todas; avisa si el patrón no se encuentra — no escribe a ciegas — y si
falta la partición; aplica los parches en orden inverso de offset para
que los offsets sigan siendo válidos). StageFactory.create_stage crea
cada etapa desde un dict de config. O sea: fenrir es un framework de
parcheo del bootloader LK — inyecta etapas en la partición lk con un BL
pivote, más parches por patrón de bytes. Perfil de riesgo distinto: ES
escribe la partición lk, así que un parche malo = brick (mitigado por
las comprobaciones de límites + el emparejamiento de patrones + los
avisos). La ventana de 8 segundos: el segundo puerto Preloader dura
~8 s — el inyector corre para subir a tiempo. Y el devices.py de 44 KB
confirma lo que decía la primera pasada sobre Kamakiri: el problema es
la base de datos por chip, no el protocolo.

### 12.6 sprig (R0rt1z2, AGPL-3.0, WIP)

`payload/` en C: bldr.c, debug.c, drivers/, entry.S, heap.c (3.3 KB),
hooks.c (9.3 KB — el corazón), include/, linker.ld, main.c (1.1 KB),
patches.c. `inject.py` (1 KB) en la raíz.

**Sprig es un payload de INVESTIGACIÓN, no el exploit final.**
`main.c`: arte ASCII, set_log_switch(LOG_ON), patch_apply_all(),
hook_install_all(), espera 5 segundos (llama a 0x02060B20(5000)),
bldr_handshake(), bucle infinito. Es un payload de etapa DA1: los hooks
se instalan ANTES de que cargue DA2, así observan el comportamiento de
DA2 desde el principio.

**`hook_install` (hooks.c): hook inline AArch64.** Escribe un trampolín
en el sitio del hook: STR LR, [SP, #-16]! (0xF81F0FFE), LDR X16, [PC,
#0x10] (0x58000090), BLR X16 (0xD63F0200), LDR LR, [SP], #16
(0xF84107FE), RET (0xD65F03C0), y la dirección del handler (64 bits) en
+0x14/+0x18; luego sobrescribe el sitio con un BL al trampolín; vacía la
dcache e invalida la icache. No necesita reproducir la instrucción
sobrescrita: el sitio es un call site y el handler vuelve a invocar la
función original por su dirección.

**Los hooks observan el heap.** `mxml_escape_malloc_hook`: el buffer de
mxml_escape tiene 0x200 bytes y se desborda pasando muchos caracteres
especiales que se expanden. La cabecera de chunk de heap es de 0x10
bytes (puntero 8 + tamaño 8); chunk_addr = result − 0x10; el chunk
siguiente = chunk_addr + saved_size + 0x10.
`malloc_for_file_hook`: "The host tells the DA we'll receive X bytes,
so this hook will receive X + 4 as the size parameter (da does this
internally)" — el +4 de la primera pasada; la segunda llamada es la
interesante (call_count == 2); "apparently the next chunk has been
overflowed already by the XML expansion payload?".
`free_on_abort_hook`: el DPC está en 0x40070028; tras el free, la región
DPC debería estar sobrescrita; vuelca 0x40070020. `dpc_call_hook`:
vuelca 0x5A000000−0x100 (la región del shellcode — el primer paquete AIO
deja el shellcode en 0x5A000000). `da2_init_hook`: instala hooks en
direcciones fijas de DA2 (free_on_abort 0x4000749C, malloc_for_file
0x4002AAB0, error_path 0x4002A9F0/0x4002AA88, dpc_call 0x4000987C,
mxml_free 0x4000FBE0, mxml_escape_malloc 0x4002A554, mxml_escape
0x4002A8F4); el hook de init de DA1 está en 0x02047F70. `da1_init_hook`
fuerza el nivel de log a DEBUG escribiendo la instrucción 0x52800028
(mov w8, #1) en 0x40200EC4 — un parche en vivo del setter de log.
Consecuencia para HeapB8: cada DA2 necesita sus propias direcciones de
hook — el problema de parámetros por DA es peor de lo que decía la
primera pasada.

### 12.7 kaeru (R0rt1z2, AGPL-3.0)

Confirmada la estructura, no leído en profundidad: es un árbol U-Boot
completo (arch/, board/, configs/, drivers/, lib/, main/, Kconfig,
Makefile de 16 KB, Dockerfile, flake.nix), no un exploit pequeño. El
motor SEJ (libsej, usado para el hash de seccfg) vive en este árbol. La
wiki sigue sin leerse (queda pendiente).

### 12.8 mtk-payloads (shomykohai, AGPL-3.0)

README: contenidos — da_x (DA Extensions V5/XFlash), da_xml (DA
Extensions V6/XML), extloader (un cargador pequeño que AÑADE el comando
boot_to y carga las DA Extensions), brom_defuse (payload BROM con
anclaje — tethered — para Legacy y V5 que desactiva la seguridad),
hakujoudai (payload V6 que explota heapb8), sla_xml (payload pequeño
para saltarse la DA SLA en DAs V6). Licencia AGPL-3.0 (con excepciones
por fichero). "intended for educational purposes only. Use them at your
own risk." Lo interesante: extloader RESTAURA el boot_to en DAs que no
lo tienen (las DA2 anteriores a 2024 lo tenían; las nuevas no).
brom_defuse es "tethered": necesita que el equipo siga conectado.

### 12.9 Recorrido del sitio de Penumbra (penumbra.itssho.my)

El índice lista: FAQ, Carbonara, HeapB8, Download Agent, SECCFG. Lo
recorrido en esta pasada, con lo que enseña cada parte:

- **Antumbra / Install** (https://penumbra.itssho.my/Penumbra/Antumbra/Install):
  Windows — descargar antumbra.exe de GitHub releases; drivers MTK de
  stock salvo que se use el exploit Linecode (entonces WinUSB o LibUSB
  con Zadig o el instalador de drivers de las releases; UsbDk NO
  soportado — problemas de estabilidad, sin mantener). Linux — libusb +
  reglas udev de mtkclient (errores "No device found" / "Permission
  denied" si están mal; no correr como root). Arch — PKGBUILD en el repo
  (app/res/arch). NixOS — flake o frostix. Android/Termux — necesita
  root, rust-nightly vía tur-repo, solo backend libusb.
- **Antumbra / TUI** (https://penumbra.itssho.my/Penumbra/Antumbra/TUI):
  `antumbra --tui` o `-t`, o doble clic en el .exe en Windows. Página de
  bienvenida → página de dispositivo (hay que seleccionar un fichero DA,
  extensión .bin) → página de opciones. Flechas + Enter.
- **Antumbra / CLI** (https://penumbra.itssho.my/Penumbra/Antumbra/CLI):
  hace falta un fichero DA; con DAA, la DA específica del equipo; con
  SLA, preloader de ingeniería o auth de pago. Comandos: pgpt/gpt (lista
  de particiones con dirección inicial y longitud); read/r/upload/up
  (volcar una partición); read-flash/rf (vía read flash, alternativa si
  read no funciona); read-all/rl --skip userdata,super (volcar todo
  menos lo saltado); write/w/download/dl; write-flash/wf; erase/e;
  format/ft; shutdown; reboot <normal|home-screen|fastboot|meta|test>;
  seccfg <unlock|lock> (extensiones; "Not all OEMs can be unlocked
  with this command. All this does is unlock seccfg. Vendors like
  OnePlus or Xiaomi use RPMB lock."); peek <addr> <len> <fichero>
  (extensiones, leer memoria). **Regla anti-brick del CLI:** "To flash
  preloader or preloader_backup, use write or download. If you use
  write-flash, make sure the preloader has the UFS_BOOT or EMMC_BOOT
  header, or the device will brick."
- **Crate / index** (https://penumbra.itssho.my/Penumbra/Crate/index):
  API de alto nivel DeviceBuilder, find_mtk_port, LockFlag. Ejemplo:
  buscar puerto VID 0x0E8D/PID 0x2000 (Preloader), PortBackend::Auto,
  DeviceBuilder::new(port).with_da_data(da_data).build(), device.init(),
  target_config con bit SBC 0x1, set_seccfg_lock_state(LockFlag::Unlock),
  read_partition("lk_a", progress, writer). Licencia AGPLv3-or-later.
  "no support will be provided for FRP erasing, IMEI spoofing"
  (relevante: Lachi hace trabajo de FRP). Feature flags: nusb (por
  defecto), libusb, serial (el mejor en Windows con drivers MTK VCOM,
  no todas las funciones), localslakeyring (claves SLA filtradas),
  reenumerate (re-enumerar a modo DA tras el handshake), exploits
  (parcheo automático de DA, DA Extensions, comandos propios); por
  defecto: nusb, libusb, serial, localslakeyring, exploits. Nightly
  requerido según la doc. El ejemplo de la doc es inconsistente
  (importa find_mtk_port pero llama a PortType::find_device).
- **BROM:** la URL /Mediatek/Common/BROM da 404 — no existe esa página;
  BROM se cubre en la página Download Agent y en la doc del crate.
  **Legacy DA Protocol:** 404 confirmado otra vez (es el hueco
  documental más importante; el protocolo legacy V3 no tiene
  documentación pública en esa web).

## 13. Cómo no brickear un teléfono

La regla de este proyecto: los equipos de prueba son escasos y no hay
margen para brickear. Esto es lo que hacen los proyectos leídos para no
brickear — y qué debe adoptar cada módulo nuestro. Cada práctica va
atada a nuestro código real y a sus TODOs.

### 13.1 Verificar antes de escribir

- **Penumbra, `set_seccfg_lock_state`:** guarda de no-op (retorna
  temprano si ya está en el estado objetivo); verifica el hash guardado
  ANTES de escribir, con dos algoritmos (Sha simple; HWv4 descifrado SEJ
  AES con anti_clone=true); si ninguno coincide, SecCfgAlgoNotFound —
  se niega a escribir un seccfg no verificable. → Cualquier futuro
  escritor de seccfg nuestro debe hacer lo mismo: leer → parsear →
  verificar hash → solo escribir si el hash cuadra y el estado cambia.
  (Hecho 2026-11-17 en `src/mediatek/da/seccfg.rs`, con una diferencia:
  nuestros dos algoritmos del host son Sha y SW. Soporte SEJ hecho
  2026-11-17 en `src/mediatek/da/sej.rs` (driver HACC por registros
  del DA legacy, no por la extensión DA `sej_aes` de Penumbra):
  las variantes HW (V2/V3/V4) también se verifican y se crean
  por el motor del equipo; sin base SEJ conocida o si el motor no
  responde, se rechaza sin escribir.)
- **mtkclient, `patch_da`:** verifica que la DA2 parcheada tenga la
  MISMA longitud que la original; si no, vuelve a la sin parchear. →
  Nunca subir una DA parcheada cuya longitud haya cambiado; verificar
  antes de mandar.
- **mtkclient, `writeflash` / Penumbra, `flash_scatter`:** la longitud
  se limita al tamaño de la partición (min con plength de get_storage);
  `flash_scatter` exige get_storage y da error si no hay particiones. →
  Nuestro `write_flash_in` debe limitarse al tamaño de la partición —
  hoy no tenemos ni el tamaño del flash: hace falta `read_flash_info`
  (DA1 + DA2) y GPT/PMT antes de cualquier escritura por nombre.
  (Hecho 2026-11-17: `DaSession::start()` ya lee y valida la fase
  DA1 y guarda `da1_info`; `read_flash_info` existe; GPT en
  `core/gpt.rs` y PMT en `core/pmt.rs` con `read_pmt()`; ver §13.6
  puntos 7 y 13.)
- **Penumbra, `gpt.rs`:** validar la GPT antes de usarla (CRC de
  cabecera + CRC de entradas, límites de entradas, aritmética con
  checked_*); `from_partitions` salta tamaño cero y particiones PL;
  `to_bytes` valida block_size != 0 y que la cabecera quepa en un
  bloque. → Nuestro futuro módulo GPT: nunca fiarse de una GPT que falle
  el CRC; nunca escribir una GPT reconstruida sin re-comprobar los CRCs.
- **fenrir, `stage.py`:** comprobación de límites de base/pivot contra
  la partición lk (ValueError si quedan fuera); PatchStage avisa si el
  patrón no se encuentra (no escribe a ciegas) y si falta la partición;
  parches en orden inverso de offset. → Cualquier parcheo nuestro:
  comprobar cada dirección contra la imagen/partición; negarse ante
  patrón-no-encontrado en vez de escribir en un offset adivinado.
- **da-boot:** lista negra de reubicación para cada imagen subida + el
  preloader + el BSS de LK (512 KB) — "better safe than sorry"; cada
  subida con ACK, abortar ante el primer fallo. → Nuestras subidas: ACK
  tras cada chunk; abortar (no seguir) ante el primer NACK/timeout.
- **mtkclient, `upload_da`:** EMI por fuerza bruta — prueba candidatos
  de preloader hasta que uno se acepta (send_emi False → probar el
  siguiente), en vez de forzar un solo EMI. → Nuestro `setup_da1` toma
  un blob EMI pre-extraído; un EMI incorrecto = DRAM mal configurada =
  riesgo de brick en la siguiente escritura; el patrón seguro es probar
  candidatos con verificación.

### 13.2 Leer de vuelta después de escribir

- **Penumbra, `flash_scatter`:** total_bytes con checked_add (error
  TotalSizeOverflow), global_written con checked_add; tras flashear el
  scatter, fuerza relectura de PGPT (`set_partitions(vec![])`) — no se
  fía de la copia en caché. → Tras cualquier escritura de GPT, releer la
  GPT.
- **Antumbra CLI:** read-flash como alternativa cuando read no
  funciona; read-all --skip para evitar volcar userdata/super (enormes
  y sensibles). → Nuestras lecturas: tener siempre un camino alternativo
  (read_partition vs read_flash) y saltar particiones enormes por
  defecto.
- **Nuestra regla a adoptar:** tras cada escritura, releer el mismo
  rango y comparar (hash o comparación de bytes) antes de reportar
  éxito. Hoy `write_flash_in` no hace readback: es el cambio de
  seguridad más barato y con más valor.

### 13.3 Validación de GPT y particiones

- **Penumbra, `partitions()`:** get_storage cacheado; NAND → vacío (no
  hay GPT en NAND); particiones GPT auxiliares + get_gpt_parts.
- **mtkclient, `read_pmt`:** tres variantes de PMT detectadas sondeando
  `partdata[0x48] == 0xFF`; `get_part_info` con longitud + ACK.
  (Hecho 2026-11-17: `core/pmt.rs` + `DaSession::read_pmt()`; ver
  §13.6 punto 13. Ojo: la rama 0x58/0x4C de mtkclient está rota y
  no se copió — la detección aquí es por puntuación, no por sondeo.)
- **Antumbra CLI:** el aviso del preloader (write vs write-flash +
  cabecera UFS_BOOT/EMMC_BOOT) — ver §12.9.
- → Nunca escribir por dirección cruda sin resolver antes la partición
  (GPT/PMT); las escrituras de preloader deben ir por el camino de
  partición con comprobación de cabecera.

### 13.4 Confirmación (el dry-run se eliminó 2026-12-02)

- **Penumbra, extensiones:** tolerantes a fallos — cualquier error →
  aviso + Ok(false), "continuing without extensions" (degradarse con
  gracia, nunca romper toda la sesión por una función opcional).
- **mtkclient, `upload_da1` / Penumbra, `upload_da`:** comprobar el byte
  de sync 0xC0 tras jump_da; si boot_to falla, reboot Normal y error
  (el equipo queda en un estado conocido).
- **da-boot, `crash_to_brom`:** verifica el crash (error de Read32 =
  éxito, si no aborta "Device didn't crash").
- → Cada operación destructiva nuestra debe validar todo antes de
  escribir y exigir una confirmación explícita del llamador; ante un
  fallo a mitad de flujo, dejar el equipo en un estado conocido
  (reboot normal / finish) en vez de abandonarlo a mitad de
  escritura. (El modo dry-run existió hasta 2026-12-02 y se eliminó
  por orden del usuario: nunca lo usó ni lo usará.)

### 13.5 Timeouts y manejo de errores

- **Penumbra XML:** el timeout se eleva durante la transferencia y se
  restaura a MIN_TIMEOUT después, incluso ante error; MAX_TIMEOUT durante
  la espera de progreso, restaurado después; `flush_usb_logs` drena
  paquetes Message con timeout de 10 ms y restaura el timeout.
  `check_lifetime`: Timeout → asume sesión reanudada, devuelve Ok (no
  fallar por un timeout que puede ser solo una reanudación).
- **mtkclient, `readflash`:** hilo escritor con Queue(maxsize=32),
  join con timeout 30 s → aviso + False si sigue vivo (no colgarse
  para siempre en un escritor atascado).
- **mtkclient, `reinit`:** si full-speed y reconexión: set_usb_speed,
  cerrar puerto, pausa 2 s, esperar reconexión CDC (sondeo cada 0.5 s),
  set_fast_mode(True) — la re-enumeración se maneja explícitamente, con
  pausas.
- **Nuestros módulos ya tienen:** sync 10 s, comando 60 s, paquete 30 s,
  borrado 600 s; timeouts en BulkChannel. Huecos a adoptar: restaurar los
  timeouts tras elevarlos (el nuestro no eleva/restaura en las
  transferencias); timeout de join para el hilo escritor; esperas
  explícitas de re-enumeración (nuestro `detect_mode` no espera el puerto
  DA 0x2001 tras jump_da — mtkclient sondea cada 0.5 s).
- **Debilidades de mtkclient que NO hay que copiar:** el checksum de
  readflash solo se registra, no se verifica (su lectura confía en el
  equipo); los errores de `formatflash` llaman a exit(1) (mata todo el
  proceso — nuestro código debe devolver errores, nunca salir);
  `sec_usb_recheck` incompleto (comentario "toDo / sha1 hash"); varias
  sospechas de bugs listadas en §12.1.

### 13.6 Checklist concreto para nuestros módulos

Atado a `mediatek/mod.rs`, `mediatek/da/*.rs` y sus TODOs (antes
`mediatek.rs` / `mediatek_da.rs`, reestructurados 2026-11-17), en
orden de valor. Estado de los puntos 1–8 actualizado 2026-11-17
tras el lote de 7 (verificado por inspección del código, no en
hardware):

1. **Cerrar los huecos legacy (lo más valioso ahora):** implementar el
   layout de `set_stage2_config` (campos + extras por SoC) y validar
   errorcode == 0 antes de seguir; sustituir el stub de
   `DaSession::boot_to_da2` por `brom_send` (dirección+tamaño+packetsize,
   chunks de 4 KB con ACK) y corregir el comentario de cabecera que
   dice que la DA1 legacy "solo tiene cmd_boot_to". (Hecho 2026-11-17,
   verificado en `mediatek/da/legacy.rs`: `build_stage2_setup()` con
   el layout por SoC y `boot_to_da2()` con dirección + tamaño +
   packetsize 0x1000, chunks de 4 KiB con ACK y settle de 500 ms;
   además `DaSession::start()` lee y valida la fase DA1 completa,
   ver punto 13.)
2. **Corregir el protocolo legacy:** ACK final en `read_reg32`; orden de
   dos ACKs en `switch_partition`; byte de velocidad en `check_status`;
   bootmode + segundo ACK en `finish`; checksum de escritura a BE u16
   (suma & 0xFFFF); cabeceras de lectura/escritura a BE u64 + packetsize;
   host byte 0x0B para Windows. (Hecho 2026-11-17, verificado en
   `mediatek/da/legacy.rs`: `read_reg32()` lee el valor y luego
   `expect_ack()`; `switch_partition()` con dos ACKs, el primero
   antes del byte de partición; `check_status()` lee el byte de
   velocidad; `LEGACY_HOST_ID_WINDOWS` 0x0B y `finish_with_bootmode()`
   existen. Sin probar en hardware: el orden exacto de ACKs solo se
   confirma en el cable.)
3. **Checksum de READ_CMD:** dejar de fallar la lectura por el XOR —
   registrarlo como hace mtkclient hasta confirmar el algoritmo (la suma
   & 0xFFFF es la candidata); añadir readback tras escritura.
   (Hecho 2026-11-17, decidido: `DaSession.last_read_checksum`
   guarda el checksum BE u16 que manda la DA sin verificarlo, como
   mtkclient, que solo lo registra; el readback tras escritura ya
   existe en `write_flash_in` / `write_seccfg`. La suma & 0xFFFF
   sigue sin confirmarse como algoritmo: sin verificar en hardware.)
4. **Parser DA:** entradas V3 (region_count en 0x0E, regiones en 0x10);
   exponer entry_region_index; selección DA1/DA2 por region_count (2 →
   0/1, si no 1/2); resolver el orden de bytes de la magia DA
   (0x99886622 vs 0x22668899) con un fichero DA real. (Sin verificar
   en este lote: no se tocó `mediatek/da/parser.rs`; la magia sigue
   sin resolverse y hace falta un fichero DA real.)
5. **XFlash:** separar `packet_size` en write_packet_length y
   read_packet_length (GET_PACKET_LENGTH devuelve dos u32); corregir el
   comentario de send_ack (0x6781 = un solo paquete de 16 bytes);
   implementar SHUTDOWN; añadir set/get_usb_speed (re-enumeración a
   0x0E8D:0x2001). (Hecho 2026-11-17, verificado en
   `mediatek/da/xflash.rs`: `get_packet_length()` devuelve
   `(u32, u32)` y `set_packet_lengths(write, read)`; `shutdown()`,
   `set_usb_speed()` y `get_usb_speed()` existen. Sin probar en
   hardware: la re-enumeración a 0x0E8D:0x2001 solo se confirma con
   un equipo real.)
6. **XML:** verificar el ACK "OK\0\0" (4 bytes) vs "OK\0" (3); añadir
   drenaje de logs estilo flush_usb_logs antes de las transferencias;
   restaurar timeouts tras elevarlos; no confiar en bytes_received +=
   to_read — contar data.len() real. (Hecho 2026-11-17, verificado en
   `mediatek/da/xml.rs`: `read_ack()`, `flush_usb_logs()` y
   `read_partition_to_writer()` existen. Sin probar en hardware: el
   ACK de 4 bytes y el drenaje solo se confirman en el cable.)
7. **Conocer el flash antes de escribir:** añadir `read_flash_info`
   (structs de sondeo DA1 + PassInfo DA2) para saber el tamaño real;
   limitar todas las escrituras al tamaño de la partición (GPT/PMT
   primero). (Hecho 2026-11-17: `read_flash_info()` y
   `DaSession::da1_info` / `Da1FlashInfo` existen; `write_flash_in`
   y `erase` usan `flash_info` como límite; GPT en `core/gpt.rs` y
   PMT en `core/pmt.rs` con `read_pmt()`; ver punto 13. Sin probar
   en hardware: los límites solo valen si la info leída del equipo
   es la real.)
8. **Módulo GPT** (validar CRCs, aritmética comprobada, releer tras
   escribir) antes de cualquier escritura de partición por nombre.
   (Hecho: `core/gpt.rs` con `parse_gpt()` estricto y, desde
   2026-11-17, `parse_gpt_lenient()` para el parseo histórico de
   Firehose; ver punto 19.)
9. **Modo dry-run** en cada camino de escritura/borrado/formato; nunca
   exit(1) ante un error — devolver errores. Hecho (2026-11-17,
   `core/dry_run.rs`): `DryRun` con plan de acciones (`PlannedAction`)
   y `set_dry_run(true)` en `DaSession` (write_reg32, write_flash_in
   — cubre write_flash y write_partition — y erase_with_progress),
   `XFlashSession` (write_data, format_with_progress,
   write_partition) y `XmlSession` (write_partition, añadido
   2026-11-17: CMD:WRITE-PARTITION con bucle de respuestas
   END / PROGRESS-REPORT / FILE-SYS-OPERATION / DOWNLOAD-FILE). En dry-run la validación corre igual (tamaño, límites del
   punto 7, partición resuelta) y la acción se anota en el plan sin
   mandar nada al equipo — tampoco el readback ni el check_status
   previo. Desactivar el dry-run es la confirmación explícita del
   que llama para escribir de verdad (§13.4). Hecho 2026-11-17 también fuera del DA de MTK, con el mismo
   `DryRun`: Firehose (`program()` con validación contra GPT,
   `erase()`, `patch()` con validación de sector, `set_bootable()`,
   `power_reset()`), Odin (`flash()`, `flash_lz4()`, `send_pit()`,
   con validación de encaje en la partición PIT), Spreadtrum
   (`write_flash()`), Fastboot (`flash()` y `erase()` nuevos, con
   validación de nombre/tamaño y de `max-download-size`) y ADB sync
   (`send()`/`send_with_mtime()`/`send_with_timeout()`). Matices
   honestos: en Firehose y Fastboot el dry-run sigue haciendo
   lecturas (GPT, `max-download-size`) para validar que cabe, sin
   mandar nada que escriba; los canales genéricos `send_xml()` y
   `command()` no tienen guarda (también sirven para lecturas) y
   mandarles un comando destructivo a mano se la salta.
   (Nota 2026-12-02: el modo dry-run descrito en este ítem se eliminó
   por completo del proyecto por orden del usuario; el resto del ítem
   queda como registro histórico.)
10. **Escritor de seccfg (hecho, 2026-11-17, `src/mediatek/da/seccfg.rs`):**
    guarda de no-op (bytes idénticos → no se escribe nada) + verificación
    de hash con dos algoritmos del host antes de escribir, como Penumbra
    (Sha = SHA-256 directo; SW = AES-256-CBC con la clave fija de
    software de mtkclient `sej_sec_cfg_sw`; verificado en
    `seccfg.py` + `hwcrypto_sej.py` + `CryptUtils.Aes.aes_cbc`).
    Escritura por `write_partition` (GPT) con dry-run, límites del punto
    7 y readback, más relectura y restauración de los bytes originales
    si el readback difiere. Soporte SEJ hecho 2026-11-17
    (`src/mediatek/da/sej.rs`): el hash HW (V2/V3/V4) se verifica y
    se crea con el motor SEJ/HACC del equipo por registros
    (read_reg32/write_reg32 del DA legacy, tabla de bases por hw_code
    de mtkclient `brom_config.py`, 68 SoCs; sin base conocida, o si el
    motor no marca listo tras 20 lecturas, se rechaza sin escribir —
    mtkclient avisa y sigue con datos dudosos, aquí no). ¡Ojo!:
    mtkclient y Penumbra invierten los nombres V3/V4 (mtkclient V3 =
    init no-legacy = Penumbra HWv4; mtkclient V4 = init legacy =
    Penumbra HWv3); el enlace es el flag `legacy`, igual en las dos
    fuentes. SecCfg V3 hecho 2026-11-17
    (`src/mediatek/da/seccfg_v3.rs`): el otro formato (cabecera
    "AND_SECCFG_v", 0x1860 bytes, interior cifrado de 0x1830 bytes
    con attr + enc_len), mismo SW del host y mismo motor SEJ en
    multi-bloque, detección SW → HwV4 → Hw → HwV3, no-op y
    transiciones de mtkclient `create`, y `write_seccfg_v3` con las
    mismas defensas que V4. No se escriben registros OTP: los flujos
    V3 de mtkclient no los leen (`sej_set_otp` solo aparece en rutas
    Samsung). hacc y Penumbra no cubren V3 (verificado en sus
    repos: hacc solo tiene `SecCfgV4`; Penumbra solo V4). Límites
    que quedan: las vías HW/HWXOR personalizadas de mtkclient
    (`custom_sej_hw`, con OTP y clave propias), y XFlash/XML (el
    driver SEJ por registros es solo legacy; sus DA exponen `sej_aes`
    por extensión, implementada 2026-11-17, ver abajo). Solo se
    exponen como objetivo bloquear (1) y desbloquear (3).
    Extensión `sej_aes` hecha 2026-11-17
    (`src/mediatek/da/sej_ext.rs`): el hash HW (V2/V3/V4) y el interior
    V3 también se verifican y se crean por XFlash/XML a través de la
    extensión SEJ de la DA2 (Penumbra `ExtSej = 0x0F0007`; XML
    `CMD:EXT-SEJ`, solo HwV4), con `write_seccfg_xflash/xml` y
    `write_seccfg_v3_xflash/xml` y las mismas defensas que en legacy
    (no-op, dry-run, readback + restauración), leyendo y escribiendo la
    partición por nombre. Requiere una DA2 con extensiones arrancada
    (`set_extensions_booted(true)`): sin ella, error claro y no se
    manda nada. Desde 2026-11-17 esa DA2 se arranca con
    `boot_extensions()` (`XFlashSession` / `XmlSession`, ver punto 18):
    antes no existía el arranque, solo el flag. Límites que quedan: el layout de 12 bytes de
    `SejParams` y el nombre `CMD:EXT-SEJ` se deducen de Penumbra y no
    están verificados en el cable; las vías HW/HWXOR personalizadas de
    mtkclient (`custom_sej_hw`, con OTP y clave propias) siguen fuera;
    por XML, un seccfg con interior Hw o HwV3 no es alcanzable.
11. **Flujo DRAM + extracción de EMI (hecho, 2026-11-17,
    `src/mediatek/da/emi.rs` + `DaSession::send_setup_with_dram`):**
    el errorcode 0xBC3 del setup ejecuta el flujo ENABLE_DRAM de
    mtkclient `set_stage2_config` con el blob EMI extraído del
    preloader (`extract_emi`, verificado contra `daconfig.py`
    `m_extract_emi`); sin EMI, error claro con el id DRAM para
    buscar el preloader a mano (`dram_match_keys`). Divergencias
    defensivas: tope de 16 IDs NAND, byte distinto de ACK tras
    ENABLE_DRAM = error, `dramlength` que no cabe en el EMI =
    error, marcador MMM malformado = `None`. Sin probar en
    hardware: la primera prueba real debe hacerse con un equipo
    que devuelva 0xBC3 y un preloader conocido bueno.
12. **Flasheo Odin LZ4 (hecho, 2026-11-17, `src/samsung/odin.rs` +
    `lz4_flex` 0.14):** los .lz4 de firmware Samsung son frames LZ4
    (magic 0x184D2204), no bloques puros (verificado en samloader-rs);
    `flash_lz4()` descomprime en el host y flashea por el `flash()`
    existente, con el tamaño descomprimido validado contra la cabecera
    y contra la capacidad PIT (nunca se trunca en silencio) y dry-run
    en `flash()`/`flash_lz4()`/`send_pit()`. Transferencia LZ4
    comprimida al equipo hecha 2026-11-17 (`flash_lz4_compressed()`,
    ver punto 15): el flag exacto sí se verificó en samloader-rs
    (bit 0x8000 de la sesión) y el camino existe, con
    `accepts_lz4_passthrough()` como guarda. Huecos que quedan: el
    passthrough solo se ha probado contra el código de samloader-rs,
    no contra un LOKE real; el checksum de cabecera lo delega
    en el decoder; frames concatenados no se detectan.
13. **Fase DA1 completa + PMT (hecho, 2026-11-17,
    `src/mediatek/da/legacy.rs` + `src/core/pmt.rs`, 625 líneas,
    9 tests):** `DaSession::start()` ya no lee solo 3 bytes tras el
    sync 0xC0: lee y valida toda la fase DA1 (nand_info BE u32 →
    contador NAND BE u16 con tope 16 + IDs → emmc_info BE u32 → 4
    IDs eMMC BE u32 → ACK host 0x5A → 3 bytes de info: versión
    mayor, menor y BBID) y guarda el resultado en el campo público
    `da1_info: Option<Da1FlashInfo>` (tipo deducido: NAND si algún
    ID NAND ≠ 0, si no eMMC si el primer ID eMMC ≠ 0, si no NOR).
    Antes, leer solo 3 bytes dejaba el canal desalineado (esos 3
    bytes eran los 3 primeros de nand_info) y el setup se mandaba
    con la DA todavía esperando su ACK. `DaSession::read_pmt()`
    (opcode 0xA5, fase DA2) lee la tabla PMT; `parse_pmt()` la
    parsea con variantes de entrada 0x60/0x58/0x4C y detección por
    puntuación (gana la variante con más entradas válidas; empate
    = `AmbiguousVariant`); `write_partition_pmt()` /
    `read_partition_pmt()` escriben/leen por nombre en PMT y
    `write_partition_any()` / `read_partition_any()` prueban GPT
    primero y PMT si no hay GPT o falta el nombre. Verificado
    contra mtkclient (`dalegacy_lib.py read_pmt` / `get_part_info`)
    y contra el log real de un MT6261 ("DA_INFO : 0xC0 , Ver :
    3.2 , ...") citado en el código; la rama 0x58/0x4C de
    mtkclient está rota y no se copió — la detección por
    puntuación es diseño propio. Qué queda para hardware: que
    `start()` complete la fase DA1 en un equipo real y que el
    tipo deducido coincida con el flash real; que `read_pmt()`
    devuelva una tabla cuya variante y entradas cuadren con la
    GPT (cuando la haya) y con el tamaño real del flash; probar
    `write_partition_any()` primero en dry-run y luego con una
    partición no crítica, con readback.
14. **Spreadtrum: erase + partition_list (hecho, 2026-11-17,
    `src/spreadtrum.rs`):** `erase(address, size)` con
    `BSL_CMD_ERASE_FLASH` 0x0A (dirección + tamaño BE, ACK,
    timeout 30 s, dry-run, rechaza tamaño 0 y exige FDL1/FDL2
    corriendo) y `partition_list()` con `BSL_CMD_READ_PARTITION`
    0x2D sin parámetros (respuesta `BSL_REP_READ_PARTITION` 0xBA,
    timeout 15 s, solo lectura, parseo con
    `parse_partition_table()`). Corrección del mismo lote:
    `BSL_REP_READ_FLASH` es 0x93, no 0x82 (0x82 es
    `BSL_REP_INVALID_CMD`): el valor viejo era inferido y
    erróneo. Verificado contra `spd_cmd.h` de spreadtrum_flash
    (rama main, commit 3d05825) y el diff de spd_dump (commit
    6ba15ed) para el envío sin parámetros. Qué queda para
    hardware: que `partition_list()` devuelva la tabla real de
    un equipo y que los tamaños cuadren (trampa: a veces vienen
    en sectores de 4K, no en bytes — si salen sospechosamente
    pequeños o no múltiplos de 1024, no fiarse sin contrastar
    con la GPT); que `erase()` borre solo el rango pedido y que
    el ACK llegue dentro de los 30 s; el timeout de 15 s de
    `partition_list()` es conservador y no está verificado.
15. **Odin LZ4 passthrough (hecho, 2026-11-17,
    `src/samsung/odin.rs`):** `flash_lz4_compressed(entry,
    compressed)` manda los bloques LZ4 tal cual para que LOKE
    descomprima: `Lz4Flash` 0x66/0x05, `Lz4Slice` 0x66/0x06 con
    [comprimido exacto, descomprimido] y `Lz4End` 0x66/0x07 con
    el SliceCommit de tamaño descomprimido; gate por el bit
    0x8000 de la sesión (0x64/0x00) y bloques de 1 MiB como
    máximo; `accepts_lz4_passthrough()` exige frame con content
    size presente, bloque máximo 1 MiB, bloques independientes,
    sin checksum de bloque ni dict id; límite de 30 MiB sobre el
    tamaño descomprimido; dry-run sin descomprimir.
    `flash_lz4()` (descompresión en el host) queda intacto como
    fallback. Verificado contra samloader-rs
    (topjohnwu/samloader-rs); el doc THOR_PROTOCOL.md de odin4
    no se pudo corroborar (fetch 503). Qué queda para hardware:
    que un LOKE real acepte el 0x66/0x05 y devuelva el bit 0x8000
    en la sesión; que el 0x66/0x07 con tamaño descomprimido
    cierre bien el flasheo y el equipo arranque; comparar el
    resultado con `flash_lz4()` en el mismo equipo y partición;
    si el passthrough falla, el fallback es el camino del host.
16. **ADB sync v2 + shell v2 (hecho, 2026-11-17,
    `src/adb/sync2.rs`, 944 líneas, y `src/adb/mod.rs`):**
    `SyncClientV2` con `stat`, `list_dir`, `recv`/`recv_to_writer`,
    `send` y `quit` sobre el mismo servicio `sync:`; registros de
    64 bits (`sync_stat_v2` 72 bytes / `sync_dent_v2` 76 bytes),
    sin tope de 4 GiB ni de 2038. Cada operación exige su feature
    del CNXN (`stat_v2`, `ls_v2`, `sendrecv_v2`) y falla con error
    claro si el equipo no la anuncia; la compresión brotli/lz4/zstd
    se rechaza con error explícito (sin codecs en el proyecto) y
    el dry-run cubre `send` como en v1. Shell v2:
    `shell_v2()` / `open_shell_v2()` sobre el servicio
    `shell,v2,raw:<cmd>`, con `ShellV2Result` (stdout y stderr
    separados, `exit_code: Option<u8>`); exige la feature
    `shell_v2` (Android 7.0/API 24 o superior). La v1 queda
    intacta y es el comportamiento por defecto. Verificado contra
    AOSP (`file_sync_protocol.h`, `file_sync_client.cpp`,
    `shell_protocol.h`, `SERVICES.TXT`). Qué queda para hardware:
    que un equipo con Android ≥ 7 anuncie `shell_v2` y que
    `shell_v2("id")` devuelva stdout, stderr vacío y exit 0;
    que `SyncClientV2::stat()`/`list_dir()` funcionen en
    `/sdcard` y que un `send` + `recv` de ida y vuelta devuelva
    los mismos bytes; que un equipo viejo sin las features falle
    con el error claro y no con un cuelgue.
17. **BROM por COM (hecho, 2026-11-17,
    `src/mediatek/brom_serial.rs`, 717 líneas, 6 tests):**
    `BromSerialSession` + `SerialChannel`, 115200 8N1 sin control
    de flujo, sin RTS/DTR; `find_mediatek_serial_ports()` puntúa
    cada puerto (VID 0x0e8d +2, PID BROM +2, umbral ≥ 2, nunca el
    primer puerto) y `open()` / `open_named()` /
    `open_named_unchecked()` abren el mejor candidato o el
    nombrado. El protocolo es el mismo que por USB: trait
    `BromTransport` + `BromProto` con `HandshakeConfig` en
    `mediatek/mod.rs`, y `BromSession` queda como cáscara fina.
    Verificado contra mtkclient: sync `A0 0A 50 05`, 20 ms/byte,
    reinicio al byte 0 si el eco falla, pausa 0,1 s, 100
    intentos, trozos de 512 B. Qué queda para hardware: abrir el
    "MediaTek USB Port" real y completar el handshake por COM;
    `hw_code()` / `chip_info()` / `me_id()` por serie; duda
    abierta — el BROM no ecoa comandos según este proyecto
    (verificado en MT6789/da-boot): si falla con "command echo
    mismatch", probar `set_command_echo(true)`; la capa DA aún
    no acepta el canal serie tras `jump_da()` (siguiente paso:
    que `DaSession` tome el `SerialChannel`, hoy solo toma
    `BulkChannel`).
18. **Extensiones DA sej_aes: arranque (hecho, 2026-11-17,
    `src/mediatek/da/extensions.rs`, 1.248 líneas, 11 tests):**
    `boot_extensions()` en `XFlashSession` (boot_to_da2 → ExtAck
    0x0F0000 → 3 paquetes seguidos DeviceCtrl + ExtSetupDaCtx
    0x0F0001 + `DaCtx` → `extensions_booted`) y en `XmlSession`
    (`CMD:EXT-ACK` → descarga → `CMD:EXT-DA-CTX` + `CMD:END`).
    `DaExtError::BinaryMissing` si falta el binario (`da_x.bin` /
    `da_xml.bin`, de Penumbra/mtk-payloads, AGPL, NO incluidos en
    el proyecto). mtkclient usa OTRO binario e ids (0x0F0001 /
    0x0F000B, carga 0x4FFF0000), incompatible con el framing de
    Penumbra; rechazado explícitamente. Verificado contra
    Penumbra (`boot_extensions`, `ExtAck` 0x0F0000,
    `ExtSetupDaCtx` 0x0F0001, `ExtSej` 0x0F0007) y contrastado con
    mtkclient (ids distintos, framing distinto). Qué queda para
    hardware, en orden: (a) orden de los 8 campos `DaCtx`
    (`XFlashDaCtx`: sej_base, tzcc_base, da2_base, da2_size,
    write/read_pkt_len, storage_type, usb_log) + layout de 12 B
    de `SejParams`; (b) nombres `CMD:EXT-ACK` / `CMD:EXT-DA-CTX` /
    `CMD:EXT-SEJ`; (c) intercambio ExtAck (variante Penumbra sin
    status vs mtkclient con status); (d) `ExtSetupDaCtx` sin
    status (variante mtkclient con status si falla). Falta
    además: el binario, el analizador binario de DA2 (resolver
    punteros por strings + BLs), las tablas tzcc/ssr/uart por SoC
    (en 0), extloader + re-firmado DA1 (solo DAs ≥ finales 2023).
    Sin binario no hay prueba de `boot_extensions()` posible:
    el primer paso es conseguirlo de una fuente AGPL-compatible
    con el uso que se le vaya a dar.
19. **Consolidación de transportes (hecho, 2026-11-17,
    `src/core/bulk_channel.rs` 332 → 509 líneas):**
    `BulkChannel::open_interface()` es ahora la única apertura en
    4 pasos (`open_matching`, `open_interface_matching`,
    `open_interface_matching_any_bulk`, `write_empty`,
    `read_exact_skip_empty`, `out_max_packet_size`). `MtkChannel`
    está ELIMINADO: `BromSession` guarda el `BulkChannel` e
    `into_channel()` lo entrega tal cual; la capa DA toma
    `BulkChannel`. MTP/Odin (`samsung/transport.rs`) y EDL
    (`qualcomm/transport.rs`) están unificados sobre ella, y el
    GPT de Qualcomm vive en `core/gpt.rs`:
    `parse_gpt_lenient()` (PGPT solo, sin CRC, hasta 512 entradas
    ≥ 56 B) con el mismo conjunto aceptar/rechazar que el parseo
    viejo de Firehose. Quedan fuera con motivo: `spreadtrum.rs`
    (control transfer `SET_CONTROL_LINE_STATE`, reclama la
    interfaz 0 como fallback, errores `SpdError`) y
    `brom_serial.rs` (COM, no USB). Verificado por inspección
    del código (cada apertura pasa por `open_matching`) y por
    compilación. Qué queda para hardware: que cada modo siga
    abriendo su interfaz como antes (ADB, Fastboot, MTP, Odin,
    EDL, BROM) tras el cambio — una regresión aquí se nota en el
    primer `open_interface()` de cada modo; probar un equipo por
    modo con solo lectura antes de cualquier escritura.

## 14. frp-freedom (youngrichu, Python): mapa de métodos FRP y prácticas de laboratorio

**Fuente:** la documentación del proyecto (README.md, `FRP Bypass
Methods research.md` y PRD.md) y el listado de su estructura, leídos
el 2026-11-17. Los ficheros de implementación de `src/bypass/` **no**
se usaron como fuente: uno de ellos (`adb_exploits.py`) no pasó una
comprobación de seguridad, así que no se leyó más allá ni se usó.
Esta sección es, por tanto, un mapa de métodos y prácticas sacado de
sus documentos, no una verificación de su código.

### 14.1 Qué es y cómo se organiza

frp-freedom es una herramienta de bypass FRP en Python 3.9+ con
interfaz de asistente (tkinter), multiplataforma (Windows, macOS,
Linux), que dice cubrir Android 5.0 a 15.0 y los grandes fabricantes
(Samsung, Google, Huawei, Xiaomi, OnePlus, LG, Sony, Motorola).
Su estructura es modular y es lo más imitable del proyecto:

- `src/core/`: configuración, registro (logger) y gestión de
  dispositivos (detección y comunicación).
- `src/bypass/`: un gestor (`bypass_manager.py`) y un módulo por
  familia de métodos: `adb_exploits.py`, `interface_exploits.py`,
  `system_exploits.py`, `hardware_exploits.py` (cada uno ~32-37 KB).
- `src/ai/`: `ai_engine.py` y `notification_system.py`.
- `src/gui/`: ventana principal, selección de equipo y de método,
  ejecución con seguimiento.
- `main.py` (1.389 bytes), `config.yaml`, `tests/`, `test_app.py`.

La "IA" del proyecto no es aprendizaje automático: son heurísticas
basadas en reglas — perfilado del equipo, evaluación de
vulnerabilidades por reglas, recomendación de método según el
equipo, estimación de probabilidad de éxito a partir de datos
históricos y seguimiento de intentos (éxitos y fallos). Útil como
idea de diseño (un recomendador por reglas encima de los métodos),
no como modelo que copiar.

### 14.2 Las cuatro familias de métodos (y dónde encaja lo nuestro)

El proyecto clasifica los bypass en cuatro familias. Es el mapa más
claro visto hasta ahora para ordenar el trabajo FRP:

1. **ADB**: exploits del asistente de configuración, TalkBack,
   Chrome e intents. La idea central: conseguir ADB durante el
   asistente y desde ahí lanzar ajustes o el navegador, o editar
   bases de datos de cuentas.
2. **Interfaz**: llamada de emergencia, intents de Chrome,
   exploits de teclado. No necesitan PC ni ADB: abusan de lo que
   el asistente deja tocar (accesibilidad, marcador, teclado).
3. **Sistema**: modificar la base de datos de cuentas (SQLite),
   editar particiones (`/persist` o `/data`, donde según el PRD
   viven los flags de FRP) o parchear el framework.
4. **Hardware**: modo Download (Odin/Heimdall en Samsung,
   herramientas MTK), EDL de Qualcomm, exploits por chipset.

Nuestro `samsung_frp.rs` es **un solo método de la familia 1**
(AT por el puerto módem → ADB → comandos de `settings`). El mapa
sirve para ver lo que falta: las familias 2 y 3 no existen aún en
nuestra herramienta, y la familia 4 ya tiene la mitad construida
— el acceso de bajo nivel existe (`qualcomm.rs` EDL, `mediatek.rs`
BROM/DA, `samsung.rs` Download), lo que falta es la aplicación
concreta a FRP (qué partición o base de datos tocar en cada caso).

### 14.3 El panorama 2024-2025 según su documento de investigación

Su `FRP Bypass Methods research.md` es un repaso de métodos
recientes (2024-2025) basado en informes de la comunidad (XDA,
Reddit, YouTube), no en código verificado. Lo que aporta:

- **TalkBack + Chrome en Samsung Android 14/15**: activar TalkBack,
  navegar a Chrome con comandos de voz e instalar APKs que quitan
  los flags de FRP. Los vídeos de mediados de 2025 lo muestran en
  Galaxy A04 y S24, a menudo sin PC, con tasas de éxito del 90%+
  según esos informes. **Esto importa: es la familia que cubre
  Android 14/15, justo donde nuestro método AT se queda en 13.**
- **ADB e intents**: SamFw FRP Tool o comandos ADB para editar la
  base de datos SQLite de cuentas. Efectivo en Android 12-15 según
  el documento, pero muchas veces necesita la depuración USB ya
  activa antes del reseteo.
- **APKs**: Easy Flashing FRP Bypass 8.0, RootJunky FRP Bypass o
  FRP Hijacker. Populares para casos sin PC, pero el propio
  documento advierte del riesgo de malware.
- **Tabla de herramientas (estimaciones 2025 del documento)**:
  Tenorshare 4uKey 95% (de pago), Dr.Fone Unlock 90% (caro, con
  EDL), SamFw FRP Tool 85% (gratis, Samsung, Android 14/15),
  Pangu 80% (desactualizado), TFT Unlock 92% (MediaTek, de pago),
  BMB Unlock Tool 88% (Oppo/Vivo/Realme). Son cifras del proyecto,
  no verificadas por nosotros.
- **Hardware**: bypass de autenticación MTK para flashear firmware
  modificado (MT67xx/MT68xx; el documento cita CVE-2025-20698,
  escrituras fuera de límites); EDL de Qualcomm para editar
  particiones directamente (el documento afirma 100% en la serie
  S24 — cifra no creíble tal cual, ver §14.5); bootloader y TWRP
  para montar `/persist` (bloqueado en parches posteriores a 2023).
- **Kernel y GPU**: bugs del driver Mali en Pixel 7/8 Pro (Android
  14) con use-after-free que dan root y permiten parchear las bases
  de datos de FRP; Binder UAF CVE-2023-20938; bugs de GPU Qualcomm
  CVE-2025-48530. Explotables en equipos sin parchear, parcheados
  en las actualizaciones.
- **Endurecimiento de Android 15**: Google exige las credenciales
  para restablecer y bloquea la reventa no autorizada. El documento
  concluye que los bypass gratuitos se van a métodos de pago o a
  exploits por chipset, y que los parches mensuales reducen rápido
  la eficacia de cada método.

### 14.4 Lo que el PRD aporta a nuestro laboratorio (prácticas, no código)

El PRD (documento de requisitos, agosto 2025) es más valioso por
sus prácticas de seguridad que por sus métodos. Varias encajan
directo con nuestra regla de no brickear y con la §13:

- **Copia de seguridad antes de escribir** y modos de
  recuperación (safe-mode fallbacks): el PRD clasifica el brick
  como probabilidad baja e impacto alto, y lo mitiga con avisos
  de backup y marcha atrás. Es la misma idea que nuestra §13.4
  (confirmación, §13.4) y §13.2 (leer de vuelta).
- **Límite de intentos por equipo** (3 al día en el PRD): en un
  laboratorio con equipos escasos, un tope de reintentos por
  equipo evita insistir sobre un equipo que ya falló y acabar
  rompiéndolo a base de probar.
- **Registro de auditoría**: registrar cada operación (qué
  método, en qué equipo, con qué resultado). En el laboratorio
  eso es reproducibilidad: saber qué se probó en cada equipo y
  qué funcionó, en vez de fiarse de la memoria.
- **Verificación de propiedad** (IMEI/serie): el PRD la pide
  como comprobación obligatoria. En nuestro caso es el registro
  del equipo: antes de experimentar, anotar modelo, IMEI y
  estado, para no mezclar equipos ni probar en el equivocado.
- **Procesado local, sin servidores**: el README insiste en que
  nada se transmite fuera. Para un taller, eso también es
  privacidad del cliente.

### 14.5 Advertencias honestas: qué no creerse y qué no se verificó

- **Las tasas de éxito del README son afirmaciones del proyecto,
  no medidas nuestras**: Samsung 85-95%, Pixel 90-98%, Huawei
  75-85%, Xiaomi 80-90%, OnePlus 85-92%, LG 70-80%, Sony 75-85%,
  Motorola 80-88%, con un "Smart Boost" de +3-15% por la
  selección inteligente. Sin metodología publicada ni datos, son
  orientativas como mucho.
- **El "100% bypass" de EDL en S24 que cita el documento de
  investigación no es creíble tal cual**: ningún método de
  bypass es 100% en todos los equipos y parches. Tratarlo como
  exageración de la fuente.
- **La "IA" son reglas, no un modelo**: no hay nada que entrenar
  ni que evaluar como ML; el valor es el recomendador por reglas.
- **Licencia: el README y su insignia dicen MIT, pero no hay
  fichero LICENSE en la raíz del repo** (comprobado el
  2026-11-17 en el listado de la API). Hasta que exista, la
  licencia está sin verificar: **no copiar código de este
  proyecto**; el conocimiento (métodos, prácticas) se documenta
  con palabras propias.
- **No se leyó el código de los exploits**: `src/bypass/*.py`
  no se usó como fuente (ver la nota al inicio de esta sección).
  Todo lo de §14.2 y §14.3 viene de los documentos del proyecto,
  no de su implementación. TalkBack/Chrome para Android 14/15 se
  implementó 2026-11-17 (`samsung/frp14.rs`) a partir de los
  documentos (no del código de exploits) y contrastado con
  androidsolve.com, que da el camino clásico por parcheado en
  Android 12+: el módulo lleva un diagnóstico go/no-go y marca
  como manual lo que es manual (ver §14.6).

### 14.6 TalkBack → Chrome en Samsung Android 14/15 (hecho, 2026-11-17, `samsung/frp14.rs`)

- **Qué hace el módulo:** guía de 10 pasos con estado (`Frp14Guide`):
  8 pasos son manuales en el teléfono (activar TalkBack, recorrer su
  menú, llegar a Chrome, descargar/instalar el APK, `*#0*#` opcional,
  activar depuración USB, restablecimiento final) y 2 son código de la
  herramienta (sonda de versión por ADB y la mitad ADB reutilizando
  `run_manual_frp_bypass` de frp.rs, más verificación de flags tras
  el reinicio). Cada paso manual lleva su incertidumbre escrita en el
  propio código.
- **Diagnóstico go/no-go (paso 2):** antes de perder tiempo, el flujo
  comprueba si el equipo deja llegar a Chrome; si está parcheado, se
  para ahí.
- **Tasas de éxito: contradicción documentada.** frp-freedom afirma
  90%+ en Samsung Android 14/15 (vídeos de mediados de 2025, Galaxy
  A04 y S24) y 85–95% en su README; androidsolve.com (pruebas propias,
  nov. 2025) dice que el camino clásico está parcheado en Android 12+
  y que en Samsung One UI 5.0 (Android 13)+ no es viable (sin gesto en
  L, sin Help & Feedback, enlaces en visor restringido). Otras fuentes
  de 2026 coinciden en que en Android 13/14/15 los APKs de bypass son
  de éxito extremadamente bajo y con riesgo de malware/Knox. El
  resultado real depende del modelo y del parche mensual, no de una
  cifra.
- **Límites honestos:** no descarga ni recomienda APKs de terceros
  (riesgo de malware, lo advierte la propia fuente); no automatiza
  pulsaciones ni voz (imposible sin ADB previo, y ADB previo es justo
  lo que el bloqueo impide); límite PRD de 3 intentos/día por equipo
  (`Frp14AttemptLog`); la vía oficial (recuperación de cuenta
  Google/Samsung con prueba de compra) sigue siendo la segura.

## Conclusiones: lo más valioso para nuestra hoja de ruta

**Qué cambió tras la lectura del código (2026-11-17):**

- **Primero endurecer lo que ya existe, antes de construir exploits
  nuevos.** La lectura del código sacó 22 discrepancias entre nuestros
  módulos y mtkclient (setup legacy, checksums, cabeceras, ACKs, parser
  V3, XFlash de dos longitudes). Corregir eso (§13.6, puntos 1–6) vale
  más que cualquier módulo nuevo: es trabajo directo sobre código que ya
  existe y elimina riesgos de brick reales (un checksum de 1 byte o un
  ACK sin leer corrompen el canal y pueden dejar una escritura a medias).
- **El hueco legacy se cierra.** El setup DA1 (`set_stage2_config`) y la
  carga de DA2 (`brom_send`) están mapeados por completo en mtkclient.
  El legacy deja de ser "el protocolo sin documentar" y pasa a ser el
  trabajo de implementación más cercano.
- **Carbonara baja de dificultad media a baja-media:** la maquinaria de
  hash (`calc_da_hash` / `find_da_hash_v5` / `find_da_hash_v6` /
  `fix_hash`) está mapeada por completo.
- **Kamakiri sigue siendo un problema de base de datos, no de
  protocolo:** fenrir lleva un `devices.py` de 44 KB con los layouts por
  equipo. Sin esa base de datos no hay Kamakiri.
- **HeapB8 es más caro de lo que parecía:** sprig muestra que cada DA2
  necesita sus propias direcciones de hook hardcodeadas. El parámetro
  por DA no es solo el tamaño de heap: son direcciones de funciones.
  Solo vale si hay demanda de equipos V6 concretos sin parche.
- **El lector de seccfg es fácil; el escritor, no:** hacc da la struct
  exacta (`SecCfgV4`, 60 bytes) y Penumbra el protocolo de verificación
  previa (dos algoritmos, rechazo si no cuadra). El hash solo lo genera
  el SEJ del propio equipo.
- **La prioridad nueva es la seguridad (§13):** readback tras escritura,
  limitar al tamaño de partición, GPT validada, dry-run, restaurar
  timeouts. Ninguno de estos existía como práctica explícita en nuestros
  módulos.

**Los 4 recursos imprescindibles:**

1. **Documentación de Penumbra** — la referencia de protocolo (DA,
   XFlash, XML, extensiones, seccfg). Es lo que valida y completa
   `mediatek_da.rs`.
2. **mtkclient** — la implementación de referencia y la tabla canónica
   de comandos. Es el oráculo para verificar cualquier constante nueva.
3. **El writeup de HeapB8** — el funcionamiento interno de DA2, el
   flujo exacto de subida XML y los parámetros del heap. Cierra
   nuestro TODO más difícil de documentar.
4. **hacc** — el único recurso MIT de la lista; parser de estructuras
   MTK reutilizable sin problemas de licencia.

**Qué TODOs nuestros ayuda a cerrar cada recurso:**

- Flujo de subida XML (best-effort en `XmlSession`): lo cierran el
  writeup de HeapB8 y la página XML de Penumbra.
- IDs de comandos XFlash y `boot_to_da2`: ya cerrados con Penumbra y
  mtkclient (aplicados como correcciones).
- Layout del setup DA1 legacy y opcode `boot_to` legacy: **ninguno de
  estos recursos lo cubre**. El legacy está sin documentar en todas
  partes (la página *Legacy DA Protocol* de Penumbra da 404) y solo
  vive en el código de mtkclient (`dalegacy_param.py`) y en el
  comportamiento del viejo SP Flash Tool.
- DA SLA / DAA: la FAQ de Penumbra y el writeup explican el mecanismo
  (reto, firma, `CMD_SECURITY_GET_DEV_FW_INFO` /
  `CMD_SECURITY_SET_FLASH_POLICY`, claves en `SLA_Challenge.dll`),
  pero las claves son del OEM o de pago. Sin claves no hay módulo.
- Checksums legacy (`READ_CMD`, `WRITE_DATA`) y parámetros de
  `FORMAT_CMD`: sin cubrir por estos recursos; hay que verificarlos
  contra mtkclient o contra capturas reales.

**Futuros módulos posibles, ordenados por valor y viabilidad:**

1. **Parser de seccfg** (`seccfg.rs`): ~~pequeño, autocontenido, layout
   V4 ya conocido. Leer el estado de bloqueo sin flashear nada es de
   alto valor para un técnico. Escribir seccfg no se puede falsificar
   (hash SEJ), así que el módulo sería de lectura y verificación.~~
   Hecho 2026-11-17 (punto 10 de §13.6): parser + escritor para los
   hashes Sha y SW; soporte SEJ hecho 2026-11-17 (`sej.rs`, driver
   HACC por registros del DA legacy): las variantes HW (V2/V3/V4)
   también se verifican y se crean por el motor del equipo; sin
   base SEJ conocida o si el motor no responde, se rechaza.
   SecCfg V3 hecho 2026-11-17 (`seccfg_v3.rs`): el otro formato
   (cabecera "AND_SECCFG_v", 0x1860 bytes, interior cifrado de
   0x1830 bytes), mismo SW del host y mismo motor SEJ en
   multi-bloque, detección SW → HwV4 → Hw → HwV3; hacc y Penumbra
   no lo cubren, la única fuente es mtkclient `seccfg.py`.
2. **Comando AIO y lectura de particiones por nombre en `XmlSession`:**
   añadir `CMD:SECURITY-SET-ALLINONE-SIGNATURE` y consolidar
   `read_partition` con el flujo documentado. Trabajo directo sobre
   código que ya existe.
3. **Soporte host de DA Extensions:** subir extensiones con `boot_to`
   (a `0x68000000`) y hablar sus comandos (`CMD:EXP-CALL-FUNC`,
   `CMD:EXP-PATCH-MEM`). Requiere una DA2 parcheada o vulnerable; el
   lado host es nuestro trabajo, los payloads son de mtk-payloads.
4. **Carbonara** (`carbonara.rs`): escanear DA1 buscando el hash de DA2
   y aplicar el `boot_to` manipulado. Dificultad media; solo DAs
   anteriores a 2024.
5. **Kamakiri** (`kamakiri.rs`): el exploit de BROM clásico. El
   protocolo (spray con read32/write32, `SendCert` 0xE0, trigger por
   control transfer) está documentado, pero cada BROM necesita su
   layout (dirección del scratch, `wIndex`, dirección de carga del
   certificado). El problema es la base de datos por chip, no el
   protocolo.
6. **HeapB8** (`heapb8.rs`): el más ambicioso — parámetros de heap por
   DA, shellcode ARM64, NOP sled, payload hakujoudai. Y las DAs de
   2025 ya lo parchean. Solo vale la pena si hay demanda de equipos
   V6 concretos sin parche.
7. **Lector de logs por UART** (acompañante de depuración): con
   `serialport`, a 921600 8N1, para ver lo que hace la DA mientras
   nuestro código habla con ella. No es un módulo de flasheo, pero es
   la herramienta que hace posibles los demás.
8. **FRP, siguiente familia: TalkBack/Chrome para Android 14/15**
   (§14): nuestro `samsung_frp.rs` cubre Android 13 por AT; la
   familia que cubre 14/15 es TalkBack → Chrome → APK. Hecho
   2026-11-17 (`samsung/frp14.rs`): guía de 10 pasos + mitad ADB;
   ver §14.6.

**Mapa de licencias (para no equivocarse):**

| Recurso | Licencia | Se puede usar como dependencia |
| --- | --- | --- |
| moto-experiments, hacc | MIT | Sí |
| mtkclient | GPL-3.0 | No (copyleft) |
| Penumbra, kaeru, fenrir, sprig, da-boot, mtk-payloads | AGPL-3.0 | No (copyleft + red) |
| frp-freedom | MIT según README (sin verificar: no hay LICENSE en la raíz) | No (hasta verificar) |

**Lecciones de metodología:**

- La verdad de un protocolo se establece con tres patas: la
  documentación (Penumbra), una implementación de referencia
  (mtkclient) y capturas reales (sniffer USB Beagle + UART). Con una
  sola pata, los valores se confunden — así nació nuestro bug de
  `XF_GET_PACKET_LENGTH` (0x4000C era la longitud devuelta, no el ID
  del comando).
- No hardcodear direcciones: los autores parchean placeholders
  analizando el binario (hakujoudai) o escanean buscando patrones
  (Carbonara). Nuestro código ya sigue esa idea con el parser de DA
  por HW code.
- Nunca fiarse de los tamaños que anuncia el equipo: el bug de
  `fp_read_host_file` es exactamente ese fallo. Nuestros topes de
  seguridad (chunks, nombres, mensajes) existen por esto.

**No se pudo acceder o verificar (actualizado tras la segunda pasada):**

- La página *Legacy DA Protocol* de Penumbra da 404 (confirmado
  2026-11-17, dos veces). Es el hueco documental más importante: el
  protocolo legacy V3 no tiene documentación pública en esa web. La
  página *BROM* del mismo sitio también da 404.
- La wiki de kaeru (solo se leyó la estructura del repo): guías de
  portado y APIs de personalización no revisadas; el código de libsej
  no se leyó en profundidad.
- La página *HeapB8* de la documentación de Penumbra (no se abrió por
  separado; el writeup del blog la cubre con más detalle).
- El código C de los payloads de fenrir y sprig se leyó a nivel de
  estructura y ficheros clave (stage.py, main.c, hooks.c), no fichero
  por fichero; los payloads de mtk-payloads (da_x, da_xml, hakujoudai,
  sla_xml, extloader, brom_defuse) solo se conocen por el README.
- El listado de la API de GitHub para `Library/DA/xmlflash` de
  mtkclient devolvió 403 en un intento (no se reintentó); el contenido
  de xml_lib.py se leyó por otras vías.
- `hacc/src/common.rs` no existe (404): SecCfgV4 vive en
  `src/common/seccfg.rs`.
- frp-freedom: los ficheros de implementación de `src/bypass/`
  no se usaron como fuente (uno de ellos, `adb_exploits.py`, no
  pasó una comprobación de seguridad y no se leyó más allá). La
  §14 se basa en su README, su documento de investigación y su
  PRD; el código de sus métodos queda sin verificar.
- Resuelto en esta pasada: el código fuente de mtkclient en profundidad
  (dalegacy_lib.py, daconfig.py, dalegacy_param.py, mtk_daloader.py,
  xflash_lib.py, xml_lib.py) y el XML de Penumbra (protocol.rs, cmd.rs,
  flash.rs, storage.rs, exts.rs, gpt.rs) ya están leídos y reflejados
  en la §12.
