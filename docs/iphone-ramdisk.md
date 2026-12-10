# iOS: backup y restore vía ramdisk (estilo UnlockTool)

Guía de trabajo con ramdisk en iPhone. Fecha: 2026-12-10.
Verificado contra código fuente en `hidden_files/iphone-3utools-study/`:
`idevicerestore/src/recovery.c`, `iDescriptor/src/firmware/flash.rs`,
`palera1n/docs/palera1n.1`. UnlockTool es cerrado: su flujo interno no es
público; lo que se describe aquí es el flujo estándar que usan estas
herramientas, verificado en esos repos abiertos.

## 1. Qué es un ramdisk en iOS

Un ramdisk es un sistema mínimo que se carga en RAM (no se instala en el
NAND) y arranca el equipo en un entorno controlado. Hay dos clases, y no
hay que mezclarlas:

| | RestoreRamDisk (Apple) | Ramdisk SSH personalizado |
|---|---|---|
| Firma | Firmado por Apple, dentro del IPSW | Sin firmar (personalizado) |
| Cómo arranca | Restore normal, con ticket TSS | Solo con exploit de bootrom (checkm8, A5–A11) |
| Qué corre | `restored` (servicio de restore) | Shell + servidor SSH + utilidades |
| Uso | Restaurar/actualizar con IPSW firmado | Acceso directo a particiones sin arrancar iOS |

## 2. RestoreRamDisk firmado: el flujo de restore

Es el que ALEJA Tool ya usa (vía `idevicerestore` empaquetado). Secuencia
verificada en `idevicerestore/src/recovery.c` (`recovery_enter_restore_mode`
+ `recovery_send_ramdisk`) y en `iDescriptor/src/firmware/flash.rs`
(`boot_to_restore`):

1. Equipo en Recovery (o DFU → iBSS → iBEC → Recovery).
2. `setautoboot false` (no arrancar solo).
3. Se envía `RestoreLogo` (opcional, `setpicture 4` + `bgcolor 0 0 0`).
4. Se envían los componentes que carga iBoot.
5. **Se envía `RestoreRamDisk`** (del IPSW, personalizado con el ticket
   IMG4/TSS): se lee `ramdisk-size`, se envía el componente, se manda
   `getenv ramdisk-delay` y el comando `ramdisk`. Espera 2 s.
6. Se envía `RestoreDeviceTree` + comando `devicetree`.
7. Si existe, `RestoreSEP` + `rsepfirmware`.
8. Se envía `RestoreKernelCache` y el equipo reinicia al modo restore.
9. Arranca `restored` (`com.apple.mobile.restored`) y el restore procede
   con ASR (Apple Software Restore).

Notas útiles:

- `idevicerestore -z / --no-restore`: arranca el ramdisk y se detiene ahí,
  sin restaurar. Es la forma de quedarse en modo ramdisk con el ramdisk
  firmado.
- Todo va personalizado con el ticket TSS (ApTicket): sin ticket válido para
  ese ECID y esa build, iBoot rechaza los componentes. Por eso solo vale con
  iOS firmado.
- El `RestoreRamDisk.dmg` vive dentro del IPSW y se identifica en el
  `BuildManifest.plist` por el componente `RestoreRamDisk`.

## 3. Ramdisk SSH personalizado: el que usan UnlockTool y compañía

Cuando el equipo no arranca iOS (o no se puede entrar en modo normal), las
herramientas arrancan un ramdisk propio con SSH para tocar el NAND
directamente. Referencia verificada: `palera1n/docs/palera1n.1`.

Qué lleva dentro el ramdisk:

- Una shell, un servidor SSH y utilidades de línea de comandos.
- SSH en el puerto **44** (en loopback y en todas las interfaces según el
  modo). Hay opción de telnet en el puerto 46 (sin autenticación).
- Overlay opcional (`-o`): un dmg con `Applications` + `loader.dmg` que se
  monta en `/cores/binpack` durante el arranque.
- Ramdisk propio (`-r`): como mínimo debe contener `/cores/ploosh` y un
  dyld falso en `/usr/lib/dyld` donde va la lógica.
- Opción de shell PongoOS (`-p` / `-P`): arranca solo la shell de PongoOS.

Condición dura: un ramdisk sin firmar solo arranca con exploit de bootrom
(checkm8), que cubre A5–A11 (hasta iPhone X). En A12+ no hay exploit
público de bootrom: no hay ramdisk personalizado.

## 4. Backup y restore vía ramdisk, estilo UnlockTool

Flujo estándar, a nivel de componentes:

1. **Entrar en DFU** y arrancar el ramdisk personalizado (iBSS → iBEC →
   ramdisk + kernelcache, igual que el §2 pero con componentes propios).
2. **Conectar por SSH** (puerto 44) al equipo ya en ramdisk.
3. **Montar la partición de datos** (`/dev/disk0s1s2`, el volumen Data).
   En ramdisk el sistema de archivos se monta en lectura/escritura a mano;
   nada se monta solo.
4. **Backup**: copiar fuera lo que interesa (`/var/mobile/Media` — fotos y
   vídeos —, `/var/mobile/Library`, etc.) por `scp`/`tar` a través del SSH.
   Es una copia de ficheros, no un backup de iTunes: no hay `Manifest.db`
   ni cifrado de backup.
5. **Restore**: escribir de vuelta los ficheros copiados en la partición
   montada, con los permisos y dueños correctos.
6. **Reiniciar** en modo normal.

Qué se puede y qué no se puede con este método:

- **Sí**: sacar fotos, vídeos y ficheros de usuario de un equipo que no
  arranca iOS o que no entra en modo normal; preservar datos antes de un
  restore que borraría todo.
- **No**: no saca datos cifrados con claves del SEP (llavero/Keychain, datos
  con protección de clase completa) sin el passcode; el ramdisk no rompe el
  cifrado, solo da acceso al NAND. Tampoco restaura un backup de iTunes
  (eso es `idevicebackup2`, modo normal).
- **Riesgo**: escribir en la partición montada con permisos mal puestos
  deja el equipo sin arrancar. Por eso el restore por ramdisk siempre es
  con copia previa.

## 5. Qué tiene ALEJA hoy y qué no

- **Tiene**: restore/actualizar con IPSW firmado (RestoreRamDisk firmado,
  `idevicerestore` empaquetado) y backup/restore local en modo normal
  (`idevicebackup2`, lote 4, `feature/iphone`).
- **No tiene**: arranque de ramdisk personalizado ni SSH a ramdisk. Eso
  exige implementar checkm8, que está en la lista de límites de ALEJA
  (sin checkm8, sin jailbreak, sin bypass de passcode/Activation
  Lock/MDM/operadora). Esta guía es conocimiento de referencia, no una
  función de la herramienta.
- Si algún día se quisiera el backup por ramdisk en ALEJA, el trabajo sería:
  (a) cliente SSH en Rust, (b) montaje y copia por el servicio SSH del
  ramdisk, (c) el arranque del ramdisk seguiría fuera de ALEJA (herramienta
  externa con checkm8).

## 6. Referencias

- `hidden_files/iphone-3utools-study/idevicerestore/src/recovery.c` —
  `recovery_send_ramdisk()` (línea ~459) y la secuencia de
  `recovery_enter_restore_mode()`. Opción `-z/--no-restore` en
  `src/idevicerestore.c:164`.
- `hidden_files/iphone-3utools-study/iDescriptor/src/firmware/flash.rs` —
  `boot_to_restore()`: mismo flujo en Rust (iBEC → RestoreLogo →
  RestoreRamDisk + `ramdisk` → RestoreDeviceTree → RestoreSEP →
  RestoreKernelCache).
- `hidden_files/iphone-3utools-study/palera1n/docs/palera1n.1` — contenido
  del ramdisk, SSH puerto 44, overlay (`-o`), ramdisk propio (`-r`),
  PongoOS (`-p`).
- `docs/iphone-engine.md` (repo, `feature/iphone`) — motor de iPhone de
  ALEJA, `idevicerestore`, parche 3SENN y Error 1110.
