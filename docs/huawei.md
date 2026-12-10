# Huawei HiSilicon en ALEJA Tool

Unlock bootloader (temporal y permanente), FRP, flash y backup
para equipos Huawei con SoC HiSilicon (Kirin), por el modo
descarga COM 1.0 y el factory fastboot.

> **Sin pruebas en hardware todavía.** El módulo está
> implementado contra el protocolo documentado en las
> fuentes de abajo y probado solo con transporte simulado
> (tests). La primera prueba en un equipo real (Windows,
> con testpoint) está pendiente: ver
> `docs/checklist-hardware.md`.

## Fuentes

- **PotatoNV** (mashed-potatoes, GPLv3): unlock por NVME
  (FBLOCK, WVLOCK, USRKEY = SHA-256 del código) y subida
  del bootloader por COM 1.0. ALEJA no copia su código:
  el protocolo se portó a Rust desde cero, como se hizo
  con miasst. Ficheros de referencia: `Core.cs`,
  `Utils/UsbController.cs`, `Utils/Bootloader.cs`.
- **Potato.ImageFlasher / Potato.Fastboot** (GPLv3, basados
  en penn5/hisi-idt): protocolo DOWNLOAD_VCOM por serie y
  fastboot por USB con comandos crudos.
- **hisi-idt** (penn5, MIT, 2019): `imageflasher.py` y
  `fastbootflasher.py` confirman el protocolo VCOM y el
  comando `ultraflash`.
- **Kirin-Tool** (free, Kethily Daniel & NDXCode;
  https://kirintool.cfd): factory fastboot, FRP de 3 pasos,
  volcado de particiones (`oem dump-emmc` /
  `oem dump-storage`), backup de oeminfo, permitir
  downgrade. Su fuente es de solo lectura (licencia
  Read-Only Reference): se leyó, no se copió. La variante
  Linux (redminote11tech/kirin-tool-linux, BSL 1.1) se
  usó como referencia para el volcado y el FRP.
- **XDA / Hydra**: entrada a COM 1.0 por testpoint,
  `fastboot erase frp` en factory fastboot.

## Flujo

1. **Testpoint + cable**: el equipo entra en modo descarga
   y expone **HUAWEI USB COM 1.0** (VID `0x12D1`,
   PID `0x3609`) por serie. ALEJA espera a que aparezca
   el puerto (hasta 120 s), como en el resto de
   procedimientos COM.
2. **DOWNLOAD_VCOM por serie** (115200 baudios, DTR/RTS
   activos): se suben a RAM las imágenes del bootloader
   de board software (xloader, fastboot, ...) con su
   dirección de carga, en tramas de 1024 bytes con
   CRC-16/XMODEM y ACK `0xAA` tras cada trama.
3. El equipo re-enumera en **fastboot** (VID `0x18D1`,
   PID `0xD00D`) y ahí se hacen el resto de operaciones.
   El factory fastboot tiene acceso de lectura/escritura
   a cualquier partición, incluida `nvme` y `oeminfo`.

## Protocolo DOWNLOAD_VCOM (por serie)

- Head: `FE 00 FF 01` + longitud (4 bytes BE) +
  dirección (4 bytes BE) + CRC16 (BE).
- Datos: `DA` + nº de secuencia (1..) + `~seq` + hasta
  1024 bytes + CRC16 (BE).
- Tail: `ED` + nº de secuencia (última + 1) + `~seq` +
  CRC16 (BE).
- Tras cada trama el equipo responde un byte `0xAA`; si
  no, la subida falla (no se reintenta a ciegas: un
  bootloader a medias en RAM no arranca).
- CRC-16/XMODEM (polinomio `0x1021`, init 0, mensaje
  aumentado con 2 bytes cero; el mismo de
  `binascii.crc_hqx`).
- hisi-idt manda antes una trama de inicio
  (`FE 00 FF 01 00 00 00 04 00 00 02 01`) con reintentos;
  PotatoNV no la manda y funciona: aquí no se envía.

## Bootloaders (huawei-bootloaders/)

Los bootloaders de board software son propiedad de Huawei
y **no se embeben ni se descargan**: los aporta el
usuario en `huawei-bootloaders/<nombre>/` con un
`manifest.xml`:

```xml
<bootloader name="Kirin 659 (A)">
  <image path="xloader.img" role="xloader" hash="" address="0x00020000" />
  <image path="fastboot.img" role="fastboot" hash="..." address="0x1AC00000" />
</bootloader>
```

- `hash` es el SHA-1 del fichero (opcional: sin hash solo
  se exige que exista).
- `address` es la dirección de carga en RAM (hex con `0x`
  o decimal). Ejemplo verificado en hisi-idt:
  xloader a `0x00020000`, fastboot a `0x1AC00000`
  (varía por modelo: el manifiesto del board software
  manda).
- ALEJA verifica cada conjunto (existe + SHA-1) antes de
  subir nada y lo lista en «Huawei: verificar bootloaders
  en disco».

## Unlock temporal

Cargar el factory fastboot en RAM y dejar el equipo en
fastboot desbloqueado **esa sesión** (hasta el reboot).
Sirve para FRP, flash y backup sin tocar NVME. Al
reiniciar, el equipo vuelve a su bootloader normal
(bloqueado).

## Unlock permanente

1. Unlock temporal (factory fastboot en RAM).
2. Escritura NVME por fastboot USB con bytes crudos
   (`getvar:nve:<prop>@` + valor; el equipo responde
   «set nv ok»):
   - `FBLOCK` = 1 byte (`0` desbloqueado, `1` bloqueado).
     Si el write falla, fallback `oem hwdog certify set`
     y luego `oem backdoor set`; una respuesta «equal»
     vale como éxito (ya estaba en ese estado).
   - `WVLOCK` = el código en ASCII (16 caracteres A-Z0-9,
     tecleado por el usuario).
   - `USRKEY` = SHA-256 del código, 32 bytes crudos.
3. `fastboot oem unlock <código>` con el módulo fastboot
   existente. El equipo muestra la pantalla de
   confirmación: hay que aceptarla con volumen + power.
   **El unlock permanente borra los datos del equipo.**

La clave de fábrica guardada (`getvar:nve:WVLOCK`) se
puede leer en «Huawei: leer información».

## FRP

Tres pasos con el factory fastboot (el mismo patrón que
Kirin-Tool): `erase frp`, `erase config`,
`oem frp-erase`. Cada paso debe responder OKAY; si alguno
falla, se informa cuál. Con confirmación explícita.
La guía XDA usa solo `erase frp` y luego `oem unlock`;
aquí se hacen los tres, como Kirin-Tool.

## Read info

Por fastboot: serie USB, Board ID (`oem read_bsn`),
modelo (`oem get-product-model`), build
(`oem get-build-number`, sin `:`), estado FBLOCK
(`oem lock-state info`, fallback `oem backdoor info`;
desbloqueado si el texto casa con `FB...UNLOCKED`) y
clave de fábrica (`getvar:nve:WVLOCK`).

## Listar particiones

`getvar:ptable`: el fastboot de fábrica devuelve una
línea INFO `:nombre` por partición.

## Flash

`fastboot flash <partición> <fichero>` con el módulo
fastboot existente, con el bootloader temporal o
permanente desbloqueado. Reglas:

- El fichero debe existir (se valida antes de lanzar nada).
- **Backup exacto previo** de la partición (salvo
  `userdata`, excluida por regla). Si el backup no se
  puede hacer, **no se flashea**: la regla de backup no
  se salta.
- Las particiones críticas (boot, recovery, vbmeta,
  xloader, fastboot, nvme, oeminfo, dtb, kernel, teeos,
  trustfirmware, modem, ...) exigen confirmación
  explícita antes de flashear.

## Backup (volcado)

`oem dump-emmc <partición> "<ruta>"` y, si falla,
`oem dump-storage <partición> "<ruta>"` (mismo orden que
Kirin-Tool). El volcado va por la **fase DATA** del
protocolo fastboot: el equipo responde `DATA<size>` y
envía los bytes por bulk IN; el cliente los escribe al
fichero con progreso y verificación de tamaño. Se borra
antes un fichero viejo con el mismo nombre para no
confundir un resto con un volcado real, y el éxito exige
fichero con tamaño > 0 y respuesta sin «fail»/«error».

> **Límite del fastboot de serie:** el `fastboot.exe` de
> platform-tools pasa el comando `oem dump-*` al equipo
> pero **no guarda los datos que sube** (Kirin-Tool lo
> documenta en su código: «stock fastboot passes
> "oem dump-*" through without saving the uploaded
> data»). Por eso el volcado usa el cliente fastboot
> **nativo** de ALEJA (huawei/fastboot_usb.rs), que sí
> lee la fase DATA y la escribe al fichero. Kirin-Tool
> lo resuelve con su propio fastboot compilado desde
> AOSP con la misma capacidad.

El volcado de una partición grande (p. ej. `super`)
tarda minutos: Kirin-Tool usa 300 minutos de timeout;
aquí el timeout es por trozo (60 s), no por operación,
y Stop lo cancela limpio entre trozos.

### oeminfo

`oem dump-emmc oeminfo "<ruta>"` lo respalda y
`flash oeminfo <fichero>` lo restaura. oeminfo guarda
versiones y certificados: se respalda antes de tocar
FRP (Hydra y Kirin-Tool lo hacen).

### Permitir downgrade

Borra las versiones guardadas en oeminfo:
`oem oeminfoerase-amssver`, `oem oeminfoerase-basever`,
`oem oeminfoerase-custver`, `oem oeminfoerase-preloadver`.
Con confirmación explícita: bajar de versión puede
dejar el equipo inservible si el firmware viejo no es
compatible.

## Cobertura por Kirin (honesta)

| Vía | Kirin | Condición |
| --- | --- | --- |
| PotatoNV (COM 1.0 + NVME) | 620, 65x, 925, 935, 950, 955, 960 | — |
| Kirin-Tool (factory fastboot) | 710, 710F, 970, 980 | EMUI 9.1 o menos |
| Kirin-Tool Linux v2.4.4 | 620–990 5G (sin 990 4G) | bootloader de ingeniería (990 5G) |

- **EMUI 10+ no tiene `fastboot oem unlock`**: Huawei
  quitó el desbloqueo por código en Android 10; el
  unlock permanente por NVME no aplica ahí.
- **EMUI 12 no funciona** con el factory fastboot
  (Huawei parcheó el desbloqueo OEM).
- **Kirin 9000+ no tiene vía free** conocida.
- La entrada a COM 1.0 por SWTP exige EMUI con parche
  de seguridad de enero de 2021 o anterior (y
  actualización offline con `update_sd_base`); si no,
  testpoint por hardware (abrir el equipo).

## Riesgos

- El testpoint exige abrir el equipo: flex de huella
  frágil, riesgo de daño físico.
- El unlock permanente **borra los datos**.
- Flashear un bootloader o una partición crítica
  equivocados puede dejar el equipo inservible; el
  backup previo es obligatorio (salvo userdata).
- Sin escritura de IMEI: el módulo no la tiene ni la
  tendrá.

## Acciones

Consola (sección Huawei): leer información, unlock
temporal, unlock permanente, borrar FRP, listar
particiones, flashear partición (con backup), backup de
partición (volcado), backup de oeminfo, restaurar
oeminfo, permitir downgrade, verificar bootloaders en
disco. GUI: panel «Huawei» con las mismas acciones.
