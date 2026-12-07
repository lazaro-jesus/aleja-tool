# Checklist de verificación con hardware — ALEJA Tool

Cada fila es una prueba en un teléfono real. Solo los Passed van a
`docs/test-dispositivos-reales.md`; aquí queda también lo que falló,
con su log, para no repetirlo a ciegas.

Columnas: qué se prueba | equipo / SoC | resultado esperado | estado | log.

## Ya verificado (resumen)

- FRP enable-ADB test mode: A505G, A125F, G986U, J327T1, A205G — Passed
  (en `docs/test-dispositivos-reales.md`).
- Flash .tar con aviso y seguir: A105M — OK (11 particiones, 9 saltadas
  por no estar en el PIT).
- Desactivar actualizaciones Samsung por ADB: A042M — OK.
- MTK Read Info por BROM: A125U1 — OK, repetible.
- SEND_AUTH con auth del mismo firmware: placa angelican (9C NFC) con
  auth dandelion — OK (primer SEND_AUTH aceptado); SEND_DA rechazado
  SLA 0x1D0D, confirmado en SP Flash Tool 0xC0060005.
- Prueba 7.6 (PIT-alias): A156U — FALLA en el envío del PIT
  (short read 0/8), también con el PIT original; no es el alias, es el
  envío del PIT en ese equipo. Recuperación por AT+SUDDLMOD.
- Root Motorola kansas con KernelSU Next 3.4.2 (init_boot + vendor_boot)
  — fuera de la herramienta, pero valida el flujo fastboot.

## Pendiente — MTK / DA

| Prueba | Equipo / SoC | Resultado esperado | Estado | Log |
|---|---|---|---|---|
| DA por COM tras jump_da (BROM serie → DA) | A125U1 / MT6765, COM23 | La DA sube y lee info por serie | Pendiente | |
| DA legacy: setup DA1 + salto a DA2 | Redmi con auth del mismo firmware | boot_to_da2 OK | Pendiente | |
| XFlash: read/write por nombre de partición | Redmi / MT6765 | Lectura y escritura con readback | Pendiente | |
| Patch Misc (BCB 1088 B) | A125U1 o A505G | El recovery hace el wipe | Pendiente | |
| seccfg: backup + escritura V4 | Redmi con auth | Bloqueo/desbloqueo con readback | Pendiente | |
| Baud 460800 opt-in | MT6765 | Cambio de velocidad con fallback a 115200 | Pendiente | |
| SC9863A: FDL1 0x5000 / FDL2 0x9EFFFE00 del .pac stock Lenovo K13 | SC9863A | Primero el -sign entero; si no responde, el payload sin cabecera | Pendiente | |
| DA Xiaomi MT6765 del tool + auth dandelion | Placa angelican | SEND_DA aceptado, o rechazo documentado | Pendiente | |

## Pendiente — Samsung / Odin / ADB

| Prueba | Equipo / SoC | Resultado esperado | Estado | Log |
|---|---|---|---|---|
| Flash Odin con "Boot update" marcado | A115F u otro | Flashea con el flag | Pendiente | |
| Flash con el mismo nombre en dos slots (dedup) | — | Se flashea una sola vez por sesión | Pendiente | |
| Prueba 7.6 en A125U1 | A125U1 / MT6765, FRP on | Alias persistent/frp + reboot | Pendiente | |
| Enable ADB test mode | A125U1 | ADB aparece | Pendiente | |
| Cambio de CSC por AT | Android 9–11 | sales code releído tras reboot | Pendiente | |
| Nota de bloqueo de red XAU | Samsung XAU bloqueado | Muestra AT&T (EE. UU.) · CSC XAU | Pendiente | |
| Parche de noviembre 2026 en info ADB | Cualquier Samsung | vendor security patch + veredicto | Pendiente | |
| ABI de CPU en info ADB | Cualquier Android | "cpu abi: arm64-v8a" | Pendiente | |
| Guía FRP Android 14/15 | Android 14/15 | 10 pasos + verificación de flags | Pendiente | |
| Sonda 0x69 (solo protocolo v4) | Equipo v4 | Respuesta documentada | Pendiente | |

## Pendiente — Qualcomm EDL

| Prueba | Equipo / SoC | Resultado esperado | Estado | Log |
|---|---|---|---|---|
| EDL real en 9008 con loader del paquete | G986U (candidato) | Sahara hello + Firehose configure | Pendiente | |
| Firehose peek | 9008 | Lectura por sector | Pendiente | |
| Resets a EDL / parcial | 9008 | El equipo vuelve a EDL o reinicia parcial | Pendiente | |
| EXECUTE (4 comandos) | 9008 | Respuesta documentada | Pendiente | |
| configure con ACK opt-in | 9008 | ACK cada N paquetes | Pendiente | |
| Loader VIP | 9008 con loader VIP | — | Pendiente (falta loader) | |
| Multi-imagen Sahara | 9008 | Subida de varias imágenes | Pendiente | |
| Ramdump 0x900e | 9008 | Volcado de memoria | Pendiente | |

## Pendiente — Spreadtrum

| Prueba | Equipo / SoC | Resultado esperado | Estado | Log |
|---|---|---|---|---|
| Subida FDL1+FDL2 stock SC9863A | SC9863A | CHECK_BAUD responde | Pendiente | |
| read/write/erase por SPD | Unisoc | Lectura, escritura y borrado | Pendiente | |
| partition_list: tamaños en sectores 4K vs bytes | Unisoc | Contrastar con la GPT antes de fiarse | Pendiente | |

## Pendiente — iPhone

| Prueba | Equipo / SoC | Resultado esperado | Estado | Log |
|---|---|---|---|---|
| ideviceinfo en iPhone con confianza | iPhone real | Info leída | Pendiente | |
| Entrar/salir de Recovery | iPhone real | — | Pendiente | |
| irecovery -q en Recovery/DFU | iPhone real | Consulta responde | Pendiente | |
| Restore/update con IPSW firmado | iPhone real | Conserva los datos | Pendiente | |
| Override cryptex (real+748) | iPhone con Error 1110 | Solo con idevicerestore parcheado 3SENN + log | Pendiente | |
| Detección DFU + entrada manual | iPhone real | DFU detectado | Pendiente | |

## Pendiente — Fastboot / APK

| Prueba | Equipo / SoC | Resultado esperado | Estado | Log |
|---|---|---|---|---|
| Flash por fastboot | Motorola kansas | Flasheo + hint preflash si aplica | Pendiente | |
| Script .bat (Xiaomi) / .xml (Motorola) | — | Ejecución completa | Pendiente | |
| Diagnóstico post-flash | — | build/slot/kernel en el log | Pendiente | |
| APK manager (pruebas 3.7–3.9) | — | Instalación y listado | Pendiente | |

## Cómo registrar

- Una fila por intento, aunque falle: fecha, equipo, SoC,
  firmware/parche, resultado, nombre del log en `logs/`.
- Un fallo con su log vale más que un "probado" sin evidencia: si
  falla, se anota el paso exacto (el reporte FALLO del log ya trae
  paso + VID/PID + SoC + hora).
- Cuando un pendiente pasa a Passed, se mueve a
  `docs/test-dispositivos-reales.md` y aquí queda como verificado.
