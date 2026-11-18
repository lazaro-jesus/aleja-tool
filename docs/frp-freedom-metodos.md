# Métodos FRP de frp-freedom — inventario completo

Fuente: repo `youngrichu/frp-freedom`, revisado el 2026-11-18 (clon superficial).
Registro oficial de métodos: `src/bypass/bypass_manager.py::_initialize_methods`
(15 métodos). Más métodos implementados fuera del registro y 3 variantes AT
en `src/core/samsung_adb_enabler.py`. **Total: 25 métodos nombrados.**

Nota de alcance: esto es un inventario (nombres, familia, objetivo y estado).
No se descargó, instaló ni ejecutó nada del repo, y no se copió su código.
Una parte del código revisado no pasó una comprobación de seguridad: sus
detalles de descarga/instalación no se reproducen aquí ni se verificaron.

## Familia ADB (5)

| # | Nombre | Objetivo | Estado en el repo | En nuestra herramienta |
|---|---|---|---|---|
| 1 | `adb_setup_wizard` | Setup wizard → activar ADB. Android 5–11, Samsung/Google/LG/HTC | Implementado | NO (nuestro FRP AT es otro camino para activar ADB) |
| 2 | `adb_talkback_chrome` | TalkBack + Chrome. Android 14/15, Samsung | Implementado | SÍ: `samsung/frp/frp14.rs` (guía manual + mitad ADB; sin APK) |
| 3 | `adb_talkback_legacy` | TalkBack clásico. Android 5–10 | Implementado | NO |
| 4 | `adb_intent_manipulation` | Intents + edición SQLite de la base de cuentas. Android 12–15 | Implementado | NO |
| 5 | `chrome_browser_exploit` | Chrome por ADB | Solo en código, fuera del registro | NO |

## Familia Interface (5)

| # | Nombre | Objetivo | Estado en el repo | En nuestra herramienta |
|---|---|---|---|---|
| 6 | `emergency_call_exploit` | Llamada de emergencia → ajustes. Android 5–8 | Implementado | NO |
| 7 | `chrome_intent_exploit` | Intent a Chrome. Android 6–10 | Implementado | NO |
| 8 | `keyboard_exploit` | Ajustes de teclado → sistema | Solo en código, fuera del registro | NO |
| 9 | `apk_injection_setup` | Inyección de APK en el setup, sin PC. Android 13–15 | Implementado | NO (APK de terceros: riesgo de malware) |
| 10 | `samsung_setup_wizard_2025` | Setup wizard Samsung 2025 (timing preciso). Android 14/15 | Implementado | NO |

## Familia System (4)

| # | Nombre | Objetivo | Estado en el repo | En nuestra herramienta |
|---|---|---|---|---|
| 11 | `accounts_db_modification` | Modificar la base de cuentas (root + recovery) | Implementado | NO |
| 12 | `persist_partition_edit` | Editar la partición persist (bootloader desbloqueado + recovery) | Implementado | NO |
| 13 | `framework_patch_exploit` | Parcheo del framework | Solo en código, fuera del registro | NO |
| 14 | `framework_patch_android15` | Parcheo del framework, Android 15 (root + recovery) | Implementado | NO |

## Familia Hardware (7 nombres)

| # | Nombre | Objetivo | Estado en el repo | En nuestra herramienta |
|---|---|---|---|---|
| 15 | `download_mode_flash` / `download_mode_exploit` | Flasheo por download mode (Samsung) | Entra en el modo; NO ejecuta el bypass (fail-closed) | NO |
| 16 | `qualcomm_edl_exploit` | EDL genérico | Solo en código; fail-closed | NO |
| 17 | `mediatek_sp_flash_exploit` | SP Flash Tool | Solo en código; fail-closed | NO |
| 18 | `samsung_odin_exploit` | Odin | Solo en código; fail-closed | NO |
| 19 | `qualcomm_edl_2025` | EDL + GPU CVE-2025-48530 | Registro; fail-closed | NO |
| 20 | `mediatek_cve_2025` | MTK CVE-2025-20698 | Registro; fail-closed | NO |
| 21 | `mali_gpu_pixel_exploit` | Mali GPU, Pixel 7/8, Android 14 | Registro; fail-closed | NO |

"Fail-closed" significa: el código entra en el modo o detecta el chipset,
pero la función que haría el bypass devuelve falso con "not implemented;
refusing simulated success". Son nombres + entrada en modo, no exploits
funcionales. Es código honesto, y es lo que hay que saber antes de contar
con ellos.

## Samsung AT por módem (3 variantes, fuera del registro)

En `src/core/samsung_adb_enabler.py`. Las tres marcan `*#0*#` primero y
mandan los comandos sin comprobar las respuestas (a ciegas).

| # | Nombre | Contenido | En nuestra herramienta |
|---|---|---|---|
| 22 | AT pre-ago-2022 | Secuencia corta de 6 comandos (DUMPCTRL / DEBUGLVC / SWATD / ACTIVATE) | SÍ: `samsung/frp/mod.rs` — la misma secuencia, pero con verificación de respuestas y drenaje de 3 s; la de ellos manda a ciegas |
| 23 | AT ago-dic 2022 | La misma base repetida ~100 veces ("abrumar al teléfono") | NO |
| 24 | AT 2024 | Secuencia de 11 comandos, distinta: añade DEVCONINFO, VERSNAME, REACTIVE y PRECONFIG | NO — nueva para nosotros |

## Solo mencionados en la investigación (no implementados en el repo)

Documento `FRP Bypass Methods research.md`. Herramientas de terceros:
SamFw FRP Tool, Tenorshare 4uKey, Dr.Fone, Pangu, TFT Unlock, BMB Unlock
Tool (varias de pago). APKs: Easy Flashing FRP Bypass 8.0, RootJunky FRP
Bypass, FRP Hijacker. Técnicas nombradas sin código: Binder UAF
CVE-2023-20938, abuso NFC HCE, RAM dumps/implants, scripts Frida.

## Notas honestas

- Las tasas de éxito del registro (70–95%) son afirmaciones del proyecto,
  sin verificar. La de `adb_talkback_chrome` (92%) contradice lo que dice
  androidsolve (el camino clásico está parcheado desde Android 12+).
- Licencia: el README dice MIT pero no hay archivo LICENSE en el repo.
  No copiar su código.
- Nuestra herramienta cubre hoy 2 de 25: AT pre-2022 (`samsung/frp/mod.rs`) y
  TalkBack→Chrome 14/15 (`samsung/frp/frp14.rs`, sin APK). El resto está nombrado
  aquí, pendiente de que Lachi elija cuáles implementar.
- Candidatos con más valor para nosotros: AT 2024 (Samsung, sin hardware
  especial), `adb_intent_manipulation` (usa lo que ya tenemos: ADB +
  shell), `emergency_call_exploit` y `keyboard_exploit` (solo necesitan
  el teléfono). Los de hardware del repo no aportan nada funcional hoy.
