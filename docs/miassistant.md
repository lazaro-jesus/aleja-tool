# Mi Assistant — Xiaomi en modo recovery

> Módulo: `src/xiaomi/miassistant/` (fases 0–4). GUI: panel
> «Xiaomi: Mi Assistant» (`src/gui/panels_miassistant.rs`).
> Consola: «Xiaomi → Mi Assistant» (`src/menu.rs`, 18 acciones).
> Protocolo, endpoint y claves: MiForge / MiAssistantTool
> (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
> Implementación propia en Rust, escrita desde cero a partir
> del protocolo; no se copió código ni comentarios de Python.

## 1. Qué es y qué hace

Habla con el teléfono Xiaomi en modo recovery **«Connect with
MiAssistant»** (Mi Recovery → Connect with MiAssistant, por USB)
y ejecuta las 18 acciones de miasst. No desbloquea el
bootloader, no flashea ROMs fastboot (`.tgz` por Mi Flash) ni
ROMs no oficiales: solo ROMs Recovery oficiales firmadas por
Xiaomi y **aprobadas por el servidor de Xiaomi** para ese
equipo concreto.

ALEJA implementa el protocolo ADB por cable (CNXN/OPEN/OKAY/
WRTE/CLSE) directamente sobre USB, sin `adb.exe` ni demonio
adb: por eso funciona donde `adb sideload` fallaba con
`failed to read command: No error` (caso tanzanite,
2026-12-09).

**ALEJA no descarga ROMs.** El usuario aporta el ZIP; la
opción «ROMs That Can Be Flashed» muestra los enlaces bigota
para bajarlas a mano. Tampoco genera el token FRP: el
signedMiToken lo pega el usuario (ver §5).

## 2. Procedimiento: conectar el teléfono

1. En el teléfono: Mi Recovery → **Connect with MiAssistant**,
   y conectarlo por USB.
2. En ALEJA: Xiaomi → Mi Assistant (consola) o el panel
   «Xiaomi: Mi Assistant» (GUI). Cualquier acción conecta
   sola: no hay que conectar antes.
3. Antes de abrir el equipo, **ALEJA mata el servidor adb
   solo** (`adb kill-server`) y no corre ningún `adb`
   después: el servidor adb retiene el equipo compuesto y
   el open falla con Access denied si no se mata antes.

### Si da «Access denied» al conectar

Es el fallo del 2026-12-09 (libusb issue #1065): otro proceso
tiene el equipo abierto. **Ejecutar como administrador NO lo
soluciona.** Hacer esto, en orden:

1. Cerrar **Mi PC Suite / Mi Flash / UnlockTool / Chimera**
   (o cualquier herramienta que tenga el equipo abierto).
2. `adb kill-server` justo antes, en la misma ventana, y no
   correr ningún `adb` después (lo revive).
3. Si sigue: **Zadig → WinUSB** al teléfono en modo
   Mi Assistant (https://zadig.akeo.ie/).

El mensaje de error de ALEJA dice «cierra adb / kill-server»,
no «ejecuta como administrador».

## 3. Las 18 acciones (misma numeración que miasst)

| Nº | Acción | Qué hace |
|----|--------|----------|
| 1 | Read Info | 11 campos (`get<campo>:`) + propiedades del banner `sideload::` |
| 2 | Flash Official Recovery ROM | Flashea un ZIP Recovery oficial aprobado por el servidor (§4) |
| 3 | ROMs That Can Be Flashed | ROMs aprobadas por el servidor para este equipo, con enlaces bigota |
| 4 | Format Data | Borra userdata (pide YES) |
| 5 | Format Cache | Borra la caché (no pide confirmación) |
| 6 | Format Storage | Borra el almacenamiento interno (pide YES) |
| 7 | Format Data + Storage | Borra userdata Y el interno (pide YES) |
| 8 | Format FRP | `format-frp:<signedMiToken>` con el token que pega el usuario (§5) |
| 9 | Wipe Data Storage | Borra userdata y el interno (pide YES) |
| 10 | **Wipe EFS** | Borra el EFS: **destruye el IMEI y la red para siempre** (§6) |
| 11 | Reboot | Reinicia a sistema |
| 12 | Reboot to recovery | Reinicia a recovery |
| 13 | Reboot to fastboot | Reinicia a fastboot |
| 14 | Reboot to bootloader | Reinicia al bootloader |
| 15 | Shutdown | Apaga el equipo |
| 16 | Get Minidump | Vuelca el minidump del kernel |
| 17 | List Files | Lista un directorio remoto (sync v2, por defecto `/cache/`) |
| 18 | Pull File | Baja un fichero remoto por streaming (por defecto `/cache/recovery/log`) |

Las destructivas (4, 6, 7, 9, 10) piden **teclear YES**: en
consola se teclea ante el aviso; en la GUI hay un campo YES
(el botón no se habilita hasta teclearlo) y Wipe EFS tiene su
propio campo y su propia sección, separada y bien visible.
Sin YES no se envía nada al teléfono.

## 4. Flash Official Recovery ROM

1. **Hash**: se calcula MD5 y SHA1 del ZIP completo por
   streaming (bloques de 1 MiB, sin cargarlo en RAM). En
   consola se muestran MD5/SHA1 antes de validar; en la GUI
   el progreso del hash sale en la salida del panel. (El
   flash los vuelve a calcular dentro: dos pasadas de hash
   sobre un ZIP de 5 GB; es un coste conocido, no un error.)
2. **Validación**: `POST http://update.miui.com/updates/miotaV3.php`
   con el MD5 cifrado en AES-128-CBC; el token `Validate` se
   descifra con RSA crudo y se exige SHA1 del servidor ==
   SHA1 del fichero local. Si no coincide, **no se flashea
   nada**. Si el servidor no aprueba ese MD5, se busca entre
   todas las ROMs aprobadas una con el mismo SHA1; si ninguna
   coincide, se muestra la lista de ROMs que sí se pueden
   flashear y no se transfiere nada.
3. **Aviso Erase**: si el servidor dice que el ROM borra
   datos (`Erase: 1`, o no se sabe), se pide confirmación
   YES antes de transferir. En la GUI es la casilla
   «Permitir el borrado si el servidor dice que este ROM
   borra datos»: sin ella, el flash se niega antes de
   transferir nada.
4. **Transferencia en dos pasadas** (el teléfono pide los
   bloques por número, en cualquier orden y repetidos):
   pasada **1/2 Transferring** y pasada **2/2 Installing**
   (capada en 99% hasta el mensaje final). El botón Stop
   (GUI) o Ctrl+C (consola) cancela **entre bloques**, nunca
   a mitad de un envío: cancelar en la pasada 1 es seguro
   (el teléfono aún no instala); cancelar en la pasada 2
   puede dejar el teléfono a medias — hay que mirar la
   pantalla del teléfono y, si hace falta, reintentar el
   flash entero.

### Si el flash aborta al 99% (`Installation_aborted`)

Es un aborto **en el teléfono**, no un fallo de transporte:
el servidor aprobó el ROM y la transferencia llegó al 100%,
pero el teléfono no lo instaló (caso tanzanite con OS1.0.7.0,
dos veces; OS2.0.210.0 sí instaló). **No reintentar el mismo
ROM a ciegas.** El motivo real está en el log del recovery:

1. List Files de `/cache/` (acción 17).
2. Pull File de **`/cache/recovery/log`** (acción 18) y leer
   el motivo. **Nunca `last_log`**: es solo el arranque.
   También sirve `/cache/recovery/last_install`.
3. Probar otro ROM aprobado de la lista (acción 3).

### El servidor de Xiaomi es punto único de fallo

El flash depende 100% de `update.miui.com`, de la clave AES
embebida y de la clave pública RSA embebida. Si Xiaomi cambia
el endpoint, la clave o el formato, el flash deja de funcionar
aunque el USB y el teléfono estén perfectos. ALEJA lo dice
claro cuando falla («el servidor no aprobó este ROM», no
«error USB»).

**Aprobación ≠ instalación**: que el servidor apruebe un ROM
no garantiza que el teléfono lo instale (ver el aborto al 99%
arriba). Y **anti-rollback lo decide el servidor**: no aprueba
ROMs por debajo del anti-rollback del equipo (tanzanite:
anti 1). No hay bypass local y no se prometen downgrades.

**Privacidad**: por la validación solo viajan device,
versión, serie y MD5 (lo mismo que envía miasst). Sin
telemetría: nada más sale de ALEJA hacia Xiaomi.

## 5. Format FRP (acción 8)

Primero lee el MiToken del equipo y luego envía
`format-frp:<signedMiToken>` con el token que **teclea el
usuario**. El token firmado viene del servidor de Xiaomi y
**ALEJA no lo genera**: hay que obtenerlo por los canales
oficiales de Xiaomi. Sin token no funciona (un token vacío es
error antes de enviar nada).

## 6. Wipe EFS (acción 10) — DAÑO PERMANENTE

Wipe EFS **destruye la partición EFS: el IMEI y toda la
identidad de red móvil se pierden para siempre**. El teléfono
no volverá a conectarse nunca a ninguna red móvil, y desde
este modo **no hay forma de hacer backup del EFS** antes de
borrarlo: la regla de backup «siempre» no lo cubre porque no
hay backup posible. Por eso va en su propia sección (GUI) con
su propio campo YES, y en consola con su aviso y YES tecleado.

Confirmado por Lachi el 2026-12-09, en la última fase, después
de que el resto estuviera probado. No lo uses salvo que sepas
exactamente lo que haces.

## 7. Qué NO hace este módulo

- Desbloqueo de bootloader / bypass de la espera de Mi Unlock
  (decisión del servidor de Xiaomi).
- ROMs fastboot (`.tgz` por Mi Flash) y ROMs no oficiales /
  custom.
- Descarga de ROMs desde ALEJA.
- Modo Termux/OTG (ALEJA es solo Windows).
- Bypass de la aprobación del servidor (no existe: el
  teléfono verifica el token Validate firmado por Xiaomi).

## 8. Pruebas en hardware (PC de Lachi, Windows)

Checklist del plan §6, en orden:

1. **Fases 0/1**: tanzanite (u otro Xiaomi) en recovery →
   Connect with MiAssistant → Read Info en ALEJA == Read Info
   en miasst; ROMs That Can Be Flashed == opción 3 de miasst
   (misma lista, mismos MD5).
2. **Conflicto adb**: con el servidor adb corriendo, ALEJA
   debe hacer kill-server solo y abrir el equipo sin Access
   denied (reproducir el fallo del 2026-12-09 y comprobar
   que ya no pasa).
3. **Fase 2**: flash de OS2.0.210.0 (u otro ROM ya probado) en
   un equipo en bootloop; comprobar arranque y versión
   instalada. Si aborta al 99%, Pull File de
   `/cache/recovery/log` desde ALEJA y leer el motivo.
4. **Fase 3**: Format Cache + reboot (no destructivo) en un
   equipo de pruebas; List Files de `/cache/`; Pull File de
   un log pequeño. Format Data solo en un equipo sin datos
   que importen, con YES.
5. **Regresión**: ADB normal, Fastboot y MTP siguen
   funcionando después de añadir el módulo (el kill-server
   previo no debe romper los flujos que usan `adb.exe`).

Equipos: el tanzanite ya está reparado — **no** es conejillo
de indias para el flash salvo que Lachi lo decida. Ideal: otro
Xiaomi en bootloop o un equipo de pruebas. Sin equipo de
pruebas, las fases 2 y 3 se prueban cuando llegue un trabajo
real de este tipo.
