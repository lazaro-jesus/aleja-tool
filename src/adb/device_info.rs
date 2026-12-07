//! Información del equipo por ADB (`adb.exe shell getprop` y
//! parseo de las líneas `[clave]: [valor]`, `service call
//! iphonesubinfo 1` para el IMEI y `command -v su` para la detección
//! de root).
//!
//! Este lector vive en `adb/` y no en `crate::device_info`:
//! su única dependencia de protocolo es el trait `AdbShell` de
//! este mismo módulo, y `samsung::frp` lo usa para guardar la
//! info del equipo en su informe antes del reinicio. Si viviera
//! en `device_info/`, `frp` importaría `device_info` mientras
//! `device_info` importa `samsung::frp` (sesión AT), y el ciclo
//! `device_info` ↔ `samsung::frp` seguiría vivo. `device_info`
//! lo re-exporta (`crate::device_info::read_adb_info`) para que
//! los llamadores no tengan que saber dónde vive.

use super::transport::AdbShell;
use crate::core::bulk_channel::ChannelError;
use crate::core::device::{take_extra, take_extra_or_warn, take_field, DeviceInfo};
use crate::core::usb_monitor::DeviceMode;

/// Parsea la salida de `getprop`: líneas `[clave]: [valor]` en una
/// lista de pares. Las líneas con otro formato se ignoran.
pub(crate) fn parse_getprop(output: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((key, value)) = rest.split_once("]: [") else {
            continue;
        };
        let Some(value) = value.strip_suffix(']') else {
            continue;
        };
        out.push((key.to_string(), value.to_string()));
    }
    out
}

/// Valor de una propiedad en la lista parseada, si existe.
fn prop<'a>(props: &'a [(String, String)], key: &str) -> Option<&'a str> {
    props
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// Extrae el IMEI del volcado de un Parcel de `service call
/// iphonesubinfo 1`: cada línea trae palabras de 32 bits en
/// hexadecimal (little-endian) y el IMEI va como texto UTF-16LE
/// tras el código de excepción y la longitud. Solo se acepta una
/// ristra de 14 a 16 dígitos: un Parcel vacío o restringido (todo
/// ceros, lo habitual en Android 10+) no trae dígitos y devuelve
/// None. Nunca inventa un valor ni rellena con ceros.
pub(crate) fn parse_iphonesubinfo_parcel(output: &str) -> Option<String> {
    let mut bytes: Vec<u8> = Vec::new();
    for line in output.lines() {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        // La columna ASCII entre comillas no se parsea: ahí los
        // bytes cero salen como puntos y romperían los dígitos.
        let hex_part = match rest.split('\'').next() {
            Some(part) => part,
            None => rest,
        };
        for word in hex_part.split_whitespace() {
            if word.len() != 8 || !word.chars().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            if let Ok(value) = u32::from_str_radix(word, 16) {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    // Decodifica los bytes como unidades UTF-16LE y busca la
    // primera ristra de dígitos con longitud de IMEI (14-16).
    // Una ristra más larga no es un IMEI y se salta.
    let mut run = String::new();
    let mut found: Option<String> = None;
    for unit in bytes.chunks_exact(2) {
        let code = u16::from_le_bytes([unit[0], unit[1]]);
        if (0x0030..=0x0039).contains(&code) {
            if found.is_none() {
                run.push((code as u8) as char);
            }
        } else if (14..=16).contains(&run.len()) && found.is_none() {
            found = Some(std::mem::take(&mut run));
        } else {
            run.clear();
        }
    }
    if found.is_none() && (14..=16).contains(&run.len()) {
        found = Some(run);
    }
    found
}

/// Detección de root, solo lectura: la salida de `command -v su`
/// (vacía = no encontrado) y ro.build.tags (test-keys). No
/// ejecuta nada como root ni intenta elevar privilegios: esto
/// solo dice si se encontró alguna señal, no prueba que el
/// equipo no tenga root por otro camino.
pub(crate) fn detect_root(props: &[(String, String)], su_output: &str) -> String {
    let mut signals: Vec<String> = Vec::new();
    if let Some(path) = su_output
        .lines()
        .next()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
    {
        signals.push(format!("su found at {path}"));
    }
    if let Some(tags) = prop(props, "ro.build.tags") {
        if tags.split(',').any(|tag| tag.trim() == "test-keys") {
            signals.push("test-keys build".to_string());
        }
    }
    if signals.is_empty() {
        "not detected".to_string()
    } else {
        signals.join("; ")
    }
}

/// Operadora de un CSC de Samsung (modelos U de EE. UU.).
/// Solo mapeos verificados: XAU es AT&T; TMB/TMK, T-Mobile;
/// VZW, Verizon; USC, US Cellular. Cualquier otro código
/// devuelve None: no se inventa la operadora.
pub(crate) fn csc_carrier(code: &str) -> Option<&'static str> {
    match code {
        "XAU" => Some("AT&T (EE. UU.)"),
        "TMB" | "TMK" => Some("T-Mobile (EE. UU.)"),
        "VZW" => Some("Verizon (EE. UU.)"),
        "USC" => Some("US Cellular (EE. UU.)"),
        _ => None,
    }
}

/// Fecha de parche (AAAA-MM-DD) que llega al umbral, o no.
/// Solo vale el formato ISO con los guiones en su sitio:
/// cualquier otro valor, o una fecha vacía, no cuenta como
/// que llega. La comparación por texto coincide con la
/// cronológica en ese formato.
fn patch_date_at_least(date: &str, threshold: &str) -> bool {
    let date = date.trim();
    date.len() == 10
        && date.as_bytes()[4] == b'-'
        && date.as_bytes()[7] == b'-'
        && date
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
        && date >= threshold
}

/// Veredicto del parche de noviembre de 2026: la plataforma
/// llega al 2026-11-01 y el fabricante al 2026-11-05. Si
/// ambas llegan, trae el parche; si alguna no llega o falta,
/// dice cuál queda corta. Solo lee las fechas que reporta el
/// teléfono, sin adivinar ninguna.
pub(crate) fn november_2026_patch_verdict(
    platform: Option<&str>,
    vendor: Option<&str>,
) -> String {
    let mut short: Vec<String> = Vec::new();
    match platform {
        Some(date) if patch_date_at_least(date, "2026-11-01") => {}
        Some(date) => short.push(format!("plataforma {} < 2026-11-01", date.trim())),
        None => short.push("plataforma no disponible".to_string()),
    }
    match vendor {
        Some(date) if patch_date_at_least(date, "2026-11-05") => {}
        Some(date) => short.push(format!("fabricante {} < 2026-11-05", date.trim())),
        None => short.push("fabricante no disponible".to_string()),
    }
    if short.is_empty() {
        "Trae el parche de noviembre de 2026".to_string()
    } else {
        format!(
            "No trae el parche de noviembre de 2026 ({})",
            short.join("; ")
        )
    }
}

/// Rellena los campos de un DeviceInfo con las propiedades de
/// `getprop` (función pura para poder probarla sin equipo). Cada
/// propiedad que falta deja su aviso y el resto se lee igual;
/// los detalles de `extra` que no son del conjunto pedido
/// (device, fingerprint, platform, sales code) se omiten sin aviso, como
/// antes. El IMEI y el root no van aquí: salen de comandos
/// aparte en `read_adb_info`.
pub(crate) fn fill_adb_info(info: &mut DeviceInfo, props: &[(String, String)]) {
    take_field(
        &mut info.manufacturer,
        &mut info.warnings,
        "manufacturer",
        prop(props, "ro.product.manufacturer"),
    );
    take_field(
        &mut info.model,
        &mut info.warnings,
        "model",
        prop(props, "ro.product.model"),
    );
    let serial = prop(props, "ro.serialno").or_else(|| prop(props, "ro.boot.serialno"));
    take_field(&mut info.serial, &mut info.warnings, "serial", serial);
    take_field(
        &mut info.android_version,
        &mut info.warnings,
        "android version",
        prop(props, "ro.build.version.release"),
    );
    match prop(props, "ro.build.version.sdk") {
        Some(raw) if !raw.trim().is_empty() => match raw.trim().parse::<u32>() {
            Ok(sdk) => info.sdk = Some(sdk),
            Err(_) => {
                info.warnings
                    .push(format!("could not parse sdk {:?} as a number", raw.trim()));
                info.extra.push(("sdk".to_string(), raw.trim().to_string()));
            }
        },
        _ => info.warnings.push("sdk not available".to_string()),
    }
    take_field(
        &mut info.bootloader_version,
        &mut info.warnings,
        "bootloader version",
        prop(props, "ro.bootloader"),
    );
    let baseband =
        prop(props, "gsm.version.baseband").or_else(|| prop(props, "ro.build.version.baseband"));
    take_field(
        &mut info.baseband_version,
        &mut info.warnings,
        "baseband version",
        baseband,
    );
    take_field(
        &mut info.chip,
        &mut info.warnings,
        "chipset",
        prop(props, "ro.hardware"),
    );
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "build id",
        prop(props, "ro.build.id"),
    );
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "brand",
        prop(props, "ro.product.brand"),
    );
    take_extra(&mut info.extra, "device", prop(props, "ro.product.device"));
    // ABI de CPU: dice si el equipo es arm64-v8a o
    // armeabi-v7a; sirve para elegir la variante
    // correcta de un APK. Sin aviso si falta, como "device".
    take_extra(
        &mut info.extra,
        "cpu abi",
        prop(props, "ro.product.cpu.abi"),
    );
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "flavor",
        prop(props, "ro.build.flavor"),
    );
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "security patch",
        prop(props, "ro.build.version.security_patch"),
    );
    // Parche del fabricante, junto al de plataforma: el
    // veredicto de noviembre de 2026 compara ambas fechas.
    // Si falta, deja su aviso como los demás campos.
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "vendor security patch",
        prop(props, "ro.vendor.build.security_patch"),
    );
    // Veredicto de noviembre de 2026, solo si el teléfono
    // reporta al menos una de las dos fechas: sin ninguna no
    // hay nada que juzgar y el extra no aparece.
    let platform_patch = prop(props, "ro.build.version.security_patch");
    let vendor_patch = prop(props, "ro.vendor.build.security_patch");
    if platform_patch.is_some() || vendor_patch.is_some() {
        info.extra.push((
            "november 2026 patch".to_string(),
            november_2026_patch_verdict(platform_patch, vendor_patch),
        ));
    }
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "sim state",
        prop(props, "gsm.sim.state"),
    );
    // CSC (sales code): la operadora de fábrica del equipo.
    // Sin aviso si falta: es un detalle opcional, como
    // device/fingerprint/platform.
    take_extra(
        &mut info.extra,
        "sales code",
        prop(props, "ro.csc.sales_code"),
    );
    // Bloqueo de red: si la SIM está bloqueada por red y el CSC
    // identifica la operadora, se muestra en la info del equipo
    // (GUI y consola la enseñan vía display()).
    // Dual-SIM: la propiedad es una lista por slot
    // (p. ej. "NETWORK_LOCKED,ABSENT"), así que basta con que
    // un slot esté bloqueado por red.
    let sim_locked = prop(props, "gsm.sim.state")
        .map(|state| {
            state
                .split(',')
                .any(|part| part.trim() == "NETWORK_LOCKED")
        })
        .unwrap_or(false);
    if sim_locked {
        let code = prop(props, "ro.csc.sales_code")
            .map(str::trim)
            .filter(|code| !code.is_empty());
        let note = match code {
            Some(code) => match csc_carrier(code) {
                Some(carrier) => format!(
                    "Bloqueado por red — {carrier} · CSC {code}. Desbloqueo: SIM de otra operadora y escribir el código cuando lo pida, o marcar #7465625*638*# para abrir la pantalla (intentos limitados, normalmente 5)."
                ),
                None => format!("Bloqueado por red · CSC {code}"),
            },
            None => "Bloqueado por red (CSC no leído)".to_string(),
        };
        info.extra.push(("network lock".to_string(), note));
    }
    // Operadora: el nombre si está; si no, el código numérico
    // (MCC+MNC). Solo se avisa si no hay ninguno de los dos.
    let operator = prop(props, "gsm.operator.alpha")
        .filter(|value| !value.trim().is_empty())
        .or_else(|| prop(props, "gsm.operator.numeric").filter(|value| !value.trim().is_empty()));
    take_extra_or_warn(&mut info.extra, &mut info.warnings, "operator", operator);
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "flash locked",
        prop(props, "ro.boot.flash.locked"),
    );
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "verified boot state",
        prop(props, "ro.boot.verifiedbootstate"),
    );
    take_extra(
        &mut info.extra,
        "fingerprint",
        prop(props, "ro.build.fingerprint"),
    );
    take_extra(
        &mut info.extra,
        "platform",
        prop(props, "ro.board.platform"),
    );
}

/// Información por ADB: un `getprop` por shell y parseo de las
/// líneas `[clave]: [valor]` (serie, fabricante, marca, modelo,
/// build, SIM, operadora, hardware, baseband, versión de Android,
/// flavor, parches de plataforma y fabricante con el veredicto
/// de noviembre de 2026, bloqueo y arranque verificado, CSC y
/// bloqueo de red), `service call iphonesubinfo 1` para el IMEI y `command -v su` para la detección
/// de root. El adb moderno (shell v2, platform-tools >= 24)
/// propaga el código de salida del comando remoto, así que los
/// sondeos cuyo fallo es el resultado esperado llevan `|| true`
/// y una respuesta vacía es un aviso, no un fallo. Solo un error
/// de transporte en el `getprop` devuelve Err; los dos comandos
/// extra que fallen quedan en aviso y el resto se lee igual.
///
/// Genérica sobre el transporte (USB propio o adb.exe): el
/// llamador abre la shell con transport::open_adb_shell.
pub fn read_adb_info<S: AdbShell>(shell: &mut S) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    let output = shell.shell("getprop")?;
    let props = if output.trim().is_empty() {
        info.warnings.push("getprop returned no output".to_string());
        Vec::new()
    } else {
        let parsed = parse_getprop(&output);
        if parsed.is_empty() {
            info.warnings
                .push("getprop output had no [key]: [value] lines".to_string());
        }
        parsed
    };
    if !props.is_empty() {
        fill_adb_info(&mut info, &props);
    }
    // IMEI por el método clásico de ADB. En Android 10+ la shell
    // normalmente no puede leerlo: el Parcel viene vacío o todo
    // ceros y el IMEI queda en None con su aviso, nunca inventado.
    match shell.shell("service call iphonesubinfo 1") {
        Ok(reply) => match parse_iphonesubinfo_parcel(&reply) {
            Some(imei) => info.imei = Some(imei),
            None => info.warnings.push(
                "imei not available via ADB: service call iphonesubinfo returned \
                 no digits (restricted on Android 10+)"
                    .to_string(),
            ),
        },
        Err(error) => info.warnings.push(format!(
            "imei lookup (service call iphonesubinfo) failed: {error}"
        )),
    }
    // Root: solo detección. `command -v su` vacío = no encontrado;
    // ro.build.tags con test-keys es la otra señal (ver
    // detect_root). `command -v` es un builtin de la shell y no
    // imprime nada al fallar (a diferencia de `which`, cuyo
    // "not found" iría a la salida y parecería una ruta); el
    // `|| true` es porque el adb moderno (shell v2,
    // platform-tools >= 24) propaga el código de salida del
    // comando remoto y que no haya `su` es el resultado
    // esperado, no un error. Un fallo del comando queda en aviso.
    match shell.shell("command -v su || true") {
        Ok(output) => {
            let status = detect_root(&props, output.trim());
            info.extra.push(("root".to_string(), status));
        }
        Err(error) => info
            .warnings
            .push(format!("root check failed: {error}")),
    }
    Ok(info)
}
