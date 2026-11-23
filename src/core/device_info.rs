//! Información del equipo (solo lectura): un lector por modo, todos
//! sobre las sesiones que ya existen en el proyecto. Este módulo no
//! abre equipos, no escribe nada, no cambia ningún estado y no
//! flashea: solo pregunta y anota lo que el equipo contesta. Es el
//! módulo más seguro del proyecto.
//!
//! Un lector por modo (fuente entre paréntesis):
//! - ADB (`adb.exe shell getprop` y parseo de las
//!   líneas `[clave]: [valor]`, `service call iphonesubinfo 1`
//!   para el IMEI y `which su` para la detección de root).
//! - Fastboot (`fastboot.exe getvar`, un getvar por variable).
//! - MTP (campo `MtpSession.device_info`, ya leído al abrir la
//!   sesión; aquí no se manda nada nuevo).
//! - Samsung en modo MTP/normal (`read_samsung_device_info`):
//!   el módem AT primero (`FrpAtSession::open` + `read_at_info`)
//!   y fusión con lo básico de MTP GetDeviceInfo; si el MTP no
//!   abre (driver incompatible, sin WinUSB), aviso y solo AT; si
//!   no hay módem o está ocupado, aviso y solo MTP. La variante
//!   `read_samsung_mtp_info` es la misma fusión pero con la
//!   sesión MTP ya abierta (la usa el modo automático, que ya la
//!   abrió para listar archivos). El listado MTP de archivos no
//!   pasa por aquí: eso sigue siendo solo MTP.
//! - Serial/Unknown (`read_at_only_info`): el equipo no se
//!   detecta en un modo con lector propio (p. ej. un Samsung que
//!   solo expone el módem, o sin interfaces legibles); se intenta
//!   la lectura por AT del módem y, si no hay módem, Err con el
//!   motivo. MassStorage e HID siguen sin lector: no hay fuente
//!   de datos para ellos.
//! - Download/Odin (`read_samsung_download_info`): el módem AT
//!   primero (como SamFw: en Download la info sale del módem,
//!   no de la interfaz USB) y el Odin como enriquecimiento si
//!   abre (`device_model_code`: versión del protocolo y código
//!   de modelo). Leer información no reinicia el equipo y no
//!   lee el PIT: el PIT es otra acción (respaldo del PIT), no
//!   parte de la información.
//! - EDL (`SaharaSession::hello_handshake`: versión, modo y
//!   tamaño máximo de paquete del HELLO).
//! - Spreadtrum (`SpdSession::version`, `stage` y `transcode`,
//!   todo leído de la sesión, sin mandar nada nuevo).
//! - MediaTek BROM/Preloader (`MtkInfoSession`: `BromSession` por
//!   USB o `BromSerialSession` por serie; `chip_info` y `me_id`,
//!   con llamadas individuales de reserva si `chip_info` falla).
//! - AT por serie (`FrpAtSession::send`: AT+CGMI, AT+CGMM, AT+CGMR,
//!   AT+SWVER, AT+CGSN y las sondas AT+IMEINUM, AT+DEVCONINFO,
//!   AT+VERSNAME=3,2,3, AT+SVCIFPGM=1,4 y AT+SYSSCOPE=1,0;
//!   es el único modo que da el IMEI).
//!
//! Regla de resultados parciales: cada campo que no se puede leer
//! queda en None y suma un aviso; la lectura entera solo falla
//! (Err) si no se pudo leer nada y el error es de transporte.
//! Cada llamada que falla (un getvar, un comando AT, un comando
//! Odin) deja su propio aviso con el error. Los campos de `extra`
//! son detalles opcionales: si no vienen, se omiten sin aviso.
//!
//! Límites conocidos:
//! - Odin no tiene consulta de información del equipo: no hay
//!   modelo, serie ni versión por protocolo; solo la versión del
//!   protocolo negociada y el código de modelo (si el equipo lo
//!   da). La familia 0x66 se usa para escribir y este módulo
//!   no implementa una lectura de contenido de particiones. El
//!   PIT no es información del equipo: se lee aparte, con su
//!   propia acción de respaldo. Por eso en modo Download la fuente principal de
//!   info es el módem AT (`read_samsung_download_info`): el
//!   Odin solo enriquece si abre. Los campos que SamFw muestra
//!   en Download y no tienen equivalente AT conocido (CSC, AP,
//!   Bit, FWVER 0003, Unique number, DID, storage, disk) quedan
//!   como investigación abierta: no se inventa ningún comando
//!   para ellos.
//! - La información del modo DA de MediaTek vive en
//!   `mtk/da` (`DaSession.info: Option<DaInfo>`, con la
//!   versión del DA y el BBID) y no se duplica aquí: el DA es una
//!   sesión distinta que se abre tras `jump_da`.
//! - La shell de ADB es v1: no devuelve código de salida. Una
//!   respuesta vacía de `getprop` es un aviso, no un fallo.
//! - El IMEI por ADB se intenta con el método clásico
//!   `service call iphonesubinfo 1` (parseo defensivo del
//!   Parcel: solo se aceptan 14-16 dígitos). En Android 10+ la
//!   shell ADB normalmente no puede leerlo y queda en None con
//!   aviso; la fuente fiable sigue siendo AT (AT+CGSN). Y aun
//!   por AT puede no contestar: en un SM-A505G real el módem
//!   contestó AT+CGMI/CGMM/CGMR pero no AT+CGSN; en ese caso el
//!   IMEI queda en None con su aviso y el resto se lee igual.
//! - La detección de root por ADB es solo eso, detección:
//!   `which su` y ro.build.tags (test-keys). No ejecuta nada
//!   como root ni intenta elevar privilegios.
//! - En EDL, el chip id (`SaharaSession::chip_id`) necesita el
//!   modo comando de Sahara y queda fuera de este lector: el HELLO
//!   no lo anuncia.
//!
//! `DeviceInfo` (este módulo) no es `nusb::DeviceInfo` (los datos
//! de enumeración USB: VID/PID, interfaces): este es la identidad
//! leída del equipo por su propio protocolo.

use crate::adb::transport::AdbShell;
use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::{DeviceMode, UsbDevice};
use crate::fastboot::FastbootCli;
use crate::mtk::{chip_name, MtkInfoSession};
use crate::qualcomm::SaharaSession;
use crate::samsung::frp::{AtStatus, FrpAtSession};
use crate::samsung::{MtpSession, OdinSession};
use crate::spreadtrum::SpdSession;

/// Información leída de un equipo en un modo. Los campos que no se
/// pudieron leer quedan en None y el motivo en `warnings`; `extra`
/// lleva los detalles propios de cada modo como pares clave/valor.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    /// Modo en el que se leyó la información.
    pub mode: DeviceMode,
    /// Fabricante (ADB: ro.product.manufacturer; MTP/AT: el equipo).
    pub manufacturer: Option<String>,
    /// Modelo (ADB: ro.product.model; MTP/AT: el equipo).
    pub model: Option<String>,
    /// Número de serie (ADB: ro.serialno; MTP: serial_number).
    pub serial: Option<String>,
    /// IMEI (AT: AT+CGSN; ADB: service call iphonesubinfo 1,
    /// restringido en Android 10+).
    pub imei: Option<String>,
    /// Versión de Android (ADB: ro.build.version.release).
    pub android_version: Option<String>,
    /// Nivel de API (ADB: ro.build.version.sdk).
    pub sdk: Option<u32>,
    /// Versión del bootloader (ADB: ro.bootloader; Fastboot:
    /// version-bootloader).
    pub bootloader_version: Option<String>,
    /// Versión de la banda base (ADB: gsm.version.baseband;
    /// Fastboot: version-baseband).
    pub baseband_version: Option<String>,
    /// Código del chip (MediaTek: hw_code, p. ej. 0x6789).
    pub hw_code: Option<u16>,
    /// Nombre del chip/hardware, si se conoce (ADB: ro.hardware,
    /// p. ej. exynos7885; MediaTek: MT6789...).
    pub chip: Option<String>,
    /// Detalles propios del modo, como pares clave/valor.
    pub extra: Vec<(String, String)>,
    /// Avisos: un campo que no se pudo leer o una llamada que falló.
    pub warnings: Vec<String>,
}

impl DeviceInfo {
    /// Información vacía para un modo; los lectores la rellenan.
    pub fn new(mode: DeviceMode) -> Self {
        Self {
            mode,
            manufacturer: None,
            model: None,
            serial: None,
            imei: None,
            android_version: None,
            sdk: None,
            bootloader_version: None,
            baseband_version: None,
            hw_code: None,
            chip: None,
            extra: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// True si no se leyó ningún campo ni detalle: la lectura no
    /// sacó nada del equipo.
    pub fn is_empty(&self) -> bool {
        self.manufacturer.is_none()
            && self.model.is_none()
            && self.serial.is_none()
            && self.imei.is_none()
            && self.android_version.is_none()
            && self.sdk.is_none()
            && self.bootloader_version.is_none()
            && self.baseband_version.is_none()
            && self.hw_code.is_none()
            && self.chip.is_none()
            && self.extra.is_empty()
    }

    /// Solo lo que se pudo leer: cada campo con valor sale en
    /// su línea; los que no se pudieron leer NO aparecen (ni
    /// "-" ni fila vacía). Luego los detalles de `extra` y al
    /// final los avisos, si los hay. Si no se leyó nada, un
    /// aviso corto en vez de una lista vacía.
    pub fn display(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("mode: {}\n", self.mode.label()));
        if let Some(value) = &self.manufacturer {
            out.push_str(&format!("manufacturer: {value}\n"));
        }
        if let Some(value) = &self.model {
            out.push_str(&format!("model: {value}\n"));
        }
        if let Some(value) = &self.serial {
            out.push_str(&format!("serial: {value}\n"));
        }
        if let Some(value) = &self.imei {
            out.push_str(&format!("imei: {value}\n"));
        }
        if let Some(value) = &self.android_version {
            out.push_str(&format!("android: {value}\n"));
        }
        if let Some(value) = self.sdk {
            out.push_str(&format!("sdk: {value}\n"));
        }
        if let Some(value) = &self.bootloader_version {
            out.push_str(&format!("bootloader: {value}\n"));
        }
        if let Some(value) = &self.baseband_version {
            out.push_str(&format!("baseband: {value}\n"));
        }
        if let Some(value) = self.hw_code {
            out.push_str(&format!("hw code: 0x{value:04x}\n"));
        }
        if let Some(value) = &self.chip {
            out.push_str(&format!("chip: {value}\n"));
        }
        for (key, value) in &self.extra {
            out.push_str(&format!("{key}: {value}\n"));
        }
        if self.is_empty() {
            out.push_str("no se pudo leer información del equipo\n");
        }
        if !self.warnings.is_empty() {
            out.push_str("warnings:\n");
            for warning in &self.warnings {
                out.push_str(&format!("  ! {warning}\n"));
            }
        }
        out.trim_end().to_string()
    }
}

/// Registra un fallo de lectura: aviso con el error, y guarda el
/// primer error de transporte por si al final no se leyó nada.
fn note_error(
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    label: &str,
    error: ChannelError,
) {
    warnings.push(format!("{label}: {error}"));
    if first_error.is_none() {
        *first_error = Some(error);
    }
}

/// Añade el fallo de cierre de la sesión Odin como aviso a la
/// info leída (si la hubo): un cierre que falla no debe dejar
/// un resultado aparentemente limpio.
fn warn_on_close_error(mut info: DeviceInfo, close: Result<(), ChannelError>) -> DeviceInfo {
    if let Err(error) = close {
        info.warnings
            .push(format!("Odin end_session: {error}"));
    }
    info
}

/// Cierre común de los lectores: si no se leyó nada y hay un error
/// de transporte guardado, la lectura entera falla con ese error;
/// en cualquier otro caso se devuelve lo leído, con sus avisos.
fn finish(info: DeviceInfo, first_error: Option<ChannelError>) -> Result<DeviceInfo, ChannelError> {
    if info.is_empty() {
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    Ok(info)
}

/// Guarda el valor en el campo si no viene vacío; si no, aviso.
/// Para los campos obligatorios de la estructura.
fn take_field(
    field: &mut Option<String>,
    warnings: &mut Vec<String>,
    label: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.trim().is_empty() => {
            *field = Some(value.trim().to_string());
        }
        _ => warnings.push(format!("{label} not available")),
    }
}

/// Guarda el valor en `extra` si no viene vacío; si no, nada.
/// Los extras son detalles opcionales, no campos obligatorios.
fn take_extra(extra: &mut Vec<(String, String)>, label: &str, value: Option<&str>) {
    if let Some(value) = value {
        let value = value.trim();
        if !value.is_empty() {
            extra.push((label.to_string(), value.to_string()));
        }
    }
}

/// Guarda el valor en `extra` si no viene vacío; si no, aviso.
/// Para los detalles pedidos (build id, marca, SIM, operadora,
/// flavor, parche, bloqueo, arranque verificado): si faltan se
/// avisa, igual que los campos obligatorios.
fn take_extra_or_warn(
    extra: &mut Vec<(String, String)>,
    warnings: &mut Vec<String>,
    label: &str,
    value: Option<&str>,
) {
    match value {
        Some(value) if !value.trim().is_empty() => {
            extra.push((label.to_string(), value.trim().to_string()));
        }
        _ => warnings.push(format!("{label} not available")),
    }
}

/// Parsea la salida de `getprop`: líneas `[clave]: [valor]` en una
/// lista de pares. Las líneas con otro formato se ignoran.
fn parse_getprop(output: &str) -> Vec<(String, String)> {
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
fn parse_iphonesubinfo_parcel(output: &str) -> Option<String> {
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

/// Detección de root, solo lectura: la salida de `which su`
/// (vacía = no encontrado) y ro.build.tags (test-keys). No
/// ejecuta nada como root ni intenta elevar privilegios: esto
/// solo dice si se encontró alguna señal, no prueba que el
/// equipo no tenga root por otro camino.
fn detect_root(props: &[(String, String)], which_su_output: &str) -> String {
    let mut signals: Vec<String> = Vec::new();
    if let Some(path) = which_su_output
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

/// Rellena los campos de un DeviceInfo con las propiedades de
/// `getprop` (función pura para poder probarla sin equipo). Cada
/// propiedad que falta deja su aviso y el resto se lee igual;
/// los detalles de `extra` que no son del conjunto pedido
/// (device, fingerprint, platform) se omiten sin aviso, como
/// antes. El IMEI y el root no van aquí: salen de comandos
/// aparte en `read_adb_info`.
fn fill_adb_info(info: &mut DeviceInfo, props: &[(String, String)]) {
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
    take_extra_or_warn(
        &mut info.extra,
        &mut info.warnings,
        "sim state",
        prop(props, "gsm.sim.state"),
    );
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
/// flavor, parche, bloqueo y arranque verificado), `service call
/// iphonesubinfo 1` para el IMEI y `which su` para la detección
/// de root. La shell v1 no da código de salida: una respuesta
/// vacía es un aviso, no un fallo. Solo un error de transporte
/// en el `getprop` devuelve Err; los dos comandos extra que
/// fallen quedan en aviso y el resto se lee igual.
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
    // Root: solo detección. `which su` vacío = no encontrado;
    // ro.build.tags con test-keys es la otra señal (ver
    // detect_root). Un fallo del comando queda en aviso.
    match shell.shell("which su") {
        Ok(output) => {
            let status = detect_root(&props, output.trim());
            info.extra.push(("root".to_string(), status));
        }
        Err(error) => info
            .warnings
            .push(format!("root check (which su) failed: {error}")),
    }
    Ok(info)
}

/// Lee una variable Fastboot con getvar: el valor si viene, None
/// con aviso si viene vacío o el getvar falla.
fn fastboot_var(
    conn: &mut FastbootCli,
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    name: &str,
) -> Option<String> {
    match conn.get_var(name) {
        Ok(value) if !value.trim().is_empty() => Some(value.trim().to_string()),
        Ok(_) => {
            warnings.push(format!("fastboot getvar:{name} returned an empty value"));
            None
        }
        Err(error) => {
            note_error(
                first_error,
                warnings,
                &format!("fastboot getvar:{name}"),
                error,
            );
            None
        }
    }
}

/// Información por Fastboot: un getvar por variable (product,
/// serialno, version, version-bootloader, version-baseband,
/// unlocked, secure). Cada getvar que falla queda en aviso y se
/// sigue con la siguiente; solo si no se leyó nada y hubo un error
/// de transporte devuelve Err.
pub fn read_fastboot_info(conn: &mut FastbootCli) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Fastboot);
    let mut first_error: Option<ChannelError> = None;
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "product") {
        info.model = Some(value);
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "serialno") {
        info.serial = Some(value);
    }
    if let Some(value) = fastboot_var(
        conn,
        &mut first_error,
        &mut info.warnings,
        "version-bootloader",
    ) {
        info.bootloader_version = Some(value);
    }
    if let Some(value) = fastboot_var(
        conn,
        &mut first_error,
        &mut info.warnings,
        "version-baseband",
    ) {
        info.baseband_version = Some(value);
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "version") {
        info.extra.push(("fastboot version".to_string(), value));
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "unlocked") {
        info.extra.push(("unlocked".to_string(), value));
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "secure") {
        info.extra.push(("secure".to_string(), value));
    }
    finish(info, first_error)
}

/// Información por MTP: envuelve el `device_info` que la sesión
/// ya trae (leído al abrirla con GetDeviceInfo). No manda nada
/// nuevo al equipo. Devuelve Result por uniformidad con los demás
/// lectores; en la práctica nunca falla.
pub fn read_mtp_info(session: &MtpSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Mtp);
    let device = &session.device_info;
    take_field(
        &mut info.manufacturer,
        &mut info.warnings,
        "manufacturer",
        (!device.manufacturer.is_empty()).then_some(device.manufacturer.as_str()),
    );
    take_field(
        &mut info.model,
        &mut info.warnings,
        "model",
        (!device.model.is_empty()).then_some(device.model.as_str()),
    );
    take_field(
        &mut info.serial,
        &mut info.warnings,
        "serial",
        (!device.serial_number.is_empty()).then_some(device.serial_number.as_str()),
    );
    take_extra(
        &mut info.extra,
        "device version",
        (!device.device_version.is_empty()).then_some(device.device_version.as_str()),
    );
    info.extra.push((
        "mtp version".to_string(),
        format!(
            "{}.{:02}",
            device.standard_version / 100,
            device.standard_version % 100
        ),
    ));
    take_extra(
        &mut info.extra,
        "vendor extension",
        (!device.vendor_extension_desc.is_empty()).then_some(device.vendor_extension_desc.as_str()),
    );
    info.extra.push((
        "functional mode".to_string(),
        format!("0x{:04x}", device.functional_mode),
    ));
    Ok(info)
}

/// Fusiona dos lecturas del mismo equipo: `primary` manda en
/// cada campo y `fallback` rellena lo que `primary` no trajo.
/// Los detalles de `extra` se juntan (primero los de `primary`;
/// si una clave ya existe, la de `fallback` no se duplica) y los
/// avisos se concatenan en el mismo orden. El `mode` lo decide
/// el llamador: esta fusión no lo toca.
///
/// Función pura (sin hardware) para poder probarla sin equipo:
/// el caso real es AT (primary) + MTP (fallback) en un Samsung
/// en modo normal.
pub fn merge_device_info(primary: DeviceInfo, fallback: DeviceInfo) -> DeviceInfo {
    let mut merged = DeviceInfo::new(fallback.mode);
    merged.manufacturer = primary.manufacturer.or(fallback.manufacturer);
    merged.model = primary.model.or(fallback.model);
    merged.serial = primary.serial.or(fallback.serial);
    merged.imei = primary.imei.or(fallback.imei);
    merged.android_version = primary.android_version.or(fallback.android_version);
    merged.sdk = primary.sdk.or(fallback.sdk);
    merged.bootloader_version = primary.bootloader_version.or(fallback.bootloader_version);
    merged.baseband_version = primary.baseband_version.or(fallback.baseband_version);
    merged.hw_code = primary.hw_code.or(fallback.hw_code);
    merged.chip = primary.chip.or(fallback.chip);
    merged.extra = primary.extra;
    for (key, value) in fallback.extra {
        if !merged.extra.iter().any(|(name, _)| name == &key) {
            merged.extra.push((key, value));
        }
    }
    merged.warnings = primary.warnings;
    merged.warnings.extend(fallback.warnings);
    merged
}

/// Información de un Samsung en modo MTP/normal: intenta
/// PRIMERO el puerto módem AT y fusiona con lo básico de MTP.
///
/// El GetDeviceInfo de MTP (0x1001) ya se leyó al abrir la
/// sesión, así que no manda nada nuevo por MTP; lo que se
/// intenta primero es el módem, porque es la única fuente del
/// IMEI y de la revisión de firmware. La fusión da prioridad
/// al AT en cada campo y MTP rellena lo que el AT no trajo
/// (sobre todo el número de serie, que el AT solo da si el
/// módem contesta AT+DEVCONINFO).
///
/// Retroceso sin romper nada: si no hay puerto módem, si hay
/// varios y no se puede elegir solo, o si está ocupado (otro
/// programa lo tiene abierto, p. ej. SamFw), queda un aviso y
/// se devuelve solo la información MTP. Si el módem abre pero
/// la lectura AT falla entera, lo mismo: aviso y solo MTP.
/// Cada comando AT que falla por separado ya deja su propio
/// aviso dentro de `read_at_info` (p. ej. AT+CGSN sin
/// respuesta: IMEI en None, resto intacto).
///
/// No toca el listado MTP de archivos ni el flujo FRP AT: solo
/// abre el puerto, lee cuatro comandos de información y lo
/// cierra al soltar la sesión.
pub fn read_samsung_mtp_info(session: &MtpSession) -> Result<DeviceInfo, ChannelError> {
    let mut mtp_info = read_mtp_info(session)?;
    match FrpAtSession::open() {
        Ok(mut at_session) => match read_at_info(&mut at_session) {
            Ok(at_info) => {
                let mut merged = merge_device_info(at_info, mtp_info);
                // El equipo está en modo MTP: el AT solo enriquece
                // la lectura, no cambia el modo que se muestra.
                merged.mode = DeviceMode::Mtp;
                Ok(merged)
            }
            Err(error) => {
                mtp_info
                    .warnings
                    .push(format!("modem AT info failed ({error}); MTP info only"));
                Ok(mtp_info)
            }
        },
        Err(error) => {
            mtp_info.warnings.push(format!(
                "Samsung modem port not available ({error}); MTP info only"
            ));
            Ok(mtp_info)
        }
    }
}

/// Combina las dos fuentes de información de un Samsung en modo
/// normal/MTP, cada una opcional con su error si falló:
///
/// - Ambas: fusión con `merge_device_info` (AT manda, MTP rellena
///   huecos), modo Mtp.
/// - Solo AT (el MTP no abrió: driver incompatible, sin WinUSB):
///   Ok con la info AT, modo Mtp y un aviso con el motivo del MTP.
/// - Solo MTP (sin módem o ocupado): Ok con la info MTP y un aviso
///   con el motivo del módem.
/// - Ninguna: Err con el motivo de ambos.
///
/// Función pura (sin hardware) para poder probarla sin equipo: los
/// lectores reales solo rellenan los cuatro argumentos.
pub fn combine_samsung_info(
    at: Option<DeviceInfo>,
    at_error: Option<ChannelError>,
    mtp: Option<DeviceInfo>,
    mtp_error: Option<ChannelError>,
) -> Result<DeviceInfo, ChannelError> {
    match (at, mtp) {
        (Some(at_info), Some(mtp_info)) => {
            let mut merged = merge_device_info(at_info, mtp_info);
            merged.mode = DeviceMode::Mtp;
            Ok(merged)
        }
        (Some(mut at_info), None) => {
            if let Some(error) = mtp_error {
                at_info
                    .warnings
                    .push(format!("MTP info not available ({error}); AT info only"));
            }
            // El equipo está en modo MTP: el AT solo da la
            // lectura, no cambia el modo que se muestra.
            at_info.mode = DeviceMode::Mtp;
            Ok(at_info)
        }
        (None, Some(mut mtp_info)) => {
            if let Some(error) = at_error {
                mtp_info.warnings.push(format!(
                    "Samsung modem port not available ({error}); MTP info only"
                ));
            }
            Ok(mtp_info)
        }
        (None, None) => Err(ChannelError::NotFound(format!(
            "no device info: modem AT failed ({}) and MTP failed ({})",
            at_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no modem info".to_string()),
            mtp_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no MTP info".to_string()),
        ))),
    }
}

/// Combina las dos fuentes de información de un Samsung en modo
/// Download, cada una opcional con su error si falló (espejo de
/// `combine_samsung_info`, pero con el Odin como fuente
/// secundaria en vez del MTP):
///
/// - Ambas: fusión con `merge_device_info` (AT manda, Odin
///   enriquece con sus detalles), modo DownloadMode.
/// - Solo AT (el Odin no abre: ni el COM serie ni el USB bulk):
///   Ok con la info AT, modo DownloadMode y un aviso con el
///   motivo del Odin.
/// - Solo Odin (sin módem o ocupado): Ok con la info Odin y un
///   aviso con el motivo del módem.
/// - Ninguna: Err con el motivo de ambos.
///
/// Función pura (sin hardware) para poder probarla sin equipo.
pub fn combine_download_info(
    at: Option<DeviceInfo>,
    at_error: Option<ChannelError>,
    odin: Option<DeviceInfo>,
    odin_error: Option<ChannelError>,
) -> Result<DeviceInfo, ChannelError> {
    match (at, odin) {
        (Some(at_info), Some(odin_info)) => {
            let mut merged = merge_device_info(at_info, odin_info);
            merged.mode = DeviceMode::DownloadMode;
            Ok(merged)
        }
        (Some(mut at_info), None) => {
            if let Some(error) = odin_error {
                at_info
                    .warnings
                    .push(format!("Odin info not available ({error}); AT info only"));
            }
            // El equipo está en modo Download: el AT solo da la
            // lectura, no cambia el modo que se muestra.
            at_info.mode = DeviceMode::DownloadMode;
            Ok(at_info)
        }
        (None, Some(mut odin_info)) => {
            if let Some(error) = at_error {
                odin_info.warnings.push(format!(
                    "Samsung modem port not available ({error}); Odin info only"
                ));
            }
            Ok(odin_info)
        }
        (None, None) => Err(ChannelError::NotFound(format!(
            "no device info: modem AT failed ({}) and Odin failed ({})",
            at_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no modem info".to_string()),
            odin_error
                .as_ref()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "no Odin info".to_string()),
        ))),
    }
}

/// Información de un Samsung en modo normal/MTP: intenta PRIMERO
/// el puerto módem AT y luego el MTP como relleno, sin necesitar
/// ninguna sesión abierta de antemano.
///
/// Orden y retrocesos (lo que el log real pedía: 13 "No se pudo
/// abrir MTP" con el módem COM229 disponible en la misma sesión):
/// 1. Módem AT (`FrpAtSession::open` + `read_at_info`): la única
///    fuente del IMEI y de la revisión de firmware.
/// 2. MTP (`MtpSession::open_by_id` + `read_mtp_info`): rellena
///    lo que el AT no trajo, sobre todo el número de serie.
/// Si el MTP no abre (driver incompatible, sin WinUSB), se
/// devuelve la info AT con un aviso, NO un error. Si no hay
/// módem o está ocupado, se devuelve solo MTP con un aviso
/// (comportamiento anterior). Si AMBOS fallan, Err con el motivo
/// de ambos. El modo del resultado es siempre Mtp.
///
/// No toca el listado MTP de archivos ni el flujo FRP AT: solo
/// abre el puerto, lee cuatro comandos de información y lo
/// cierra al soltar la sesión; la sesión MTP se cierra tras leer
/// su GetDeviceInfo.
pub fn read_samsung_device_info(device: &UsbDevice) -> Result<DeviceInfo, ChannelError> {
    let (at, at_error) = match FrpAtSession::open() {
        Ok(mut session) => match read_at_info(&mut session) {
            Ok(info) => (Some(info), None),
            Err(error) => (None, Some(error)),
        },
        Err(error) => (None, Some(error)),
    };
    let (mtp, mtp_error) = match MtpSession::open_by_id(device.id, 1) {
        Ok(mut session) => {
            let info = read_mtp_info(&session);
            let _ = session.close();
            match info {
                Ok(info) => (Some(info), None),
                Err(error) => (None, Some(error)),
            }
        }
        Err(error) => (None, Some(error)),
    };
    combine_samsung_info(at, at_error, mtp, mtp_error)
}

/// Información de un Samsung en modo Download: intenta PRIMERO
/// el puerto módem AT y luego el Odin como enriquecimiento, sin
/// necesitar ninguna sesión abierta de antemano.
///
/// Es la misma lección que con el MTP: SamFw lee la info en
/// Download por el puerto módem (COM6, "SAMSUNG Mobile USB
/// Modem #4" en el A505G) y saca modelo, CSC, AP, Bit, FWVER,
/// Unique number, storage y DID; la interfaz USB de Download no
/// da esa información. El Odin por protocolo (dump PIT, flasheo,
/// reboot) prefiere ahora el COM serie de Download (sin WinUSB)
/// y solo cae al USB bulk si no hay un único COM Samsung; la
/// LECTURA de info sigue yendo por el módem, como antes.
///
/// Orden y retrocesos:
/// 1. Módem AT (`FrpAtSession::open` + `read_at_info`): la única
///    fuente del IMEI y de la revisión de firmware (y de la
///    versión de software con AT+SWVER, si el módem contesta).
/// 2. Odin (`OdinSession::begin_by_id` + `read_odin_info`):
///    enriquece con la versión del protocolo y el código de
///    modelo, si abre. Si no abre (ni el COM serie ni el USB
///    bulk), se devuelve la info AT con un aviso, NO un
///    error. Si no hay módem o está ocupado, se devuelve solo
///    Odin con un aviso. Si AMBOS fallan, Err con el motivo de
///    ambos. El modo del resultado es siempre DownloadMode.
///
/// Leer información NO reinicia el equipo: la lectura termina
/// la sesión con `end_session()`, sin reboot; el equipo sigue
/// en Download. El PIT es otra acción (respaldo del PIT), no
/// parte de la información: `read_odin_info` no lo lee.
///
/// Los campos de SamFw sin equivalente AT conocido (CSC, AP,
/// Bit, FWVER 0003, Unique number, DID, storage, disk) no se
/// intentan: no hay comando AT documentado para ellos y no se
/// inventa ninguno.
pub fn read_samsung_download_info(device: &UsbDevice) -> Result<DeviceInfo, ChannelError> {
    let (at, at_error) = match FrpAtSession::open() {
        Ok(mut session) => match read_at_info(&mut session) {
            Ok(info) => (Some(info), None),
            Err(error) => (None, Some(error)),
        },
        Err(error) => (None, Some(error)),
    };
    let (odin, odin_error) = match OdinSession::begin_by_id(device.id) {
        Ok(mut session) => {
            let info = read_odin_info(&mut session);
            // Leer información no reinicia el equipo: solo se
            // termina la sesión, sin reboot (antes se llamaba
            // a finish_to_download() y el equipo se reiniciaba
            // tras cada lectura). El equipo sigue en Download.
            // Si el cierre falla, queda como aviso en la info
            // (no se devuelve un resultado aparentemente limpio).
            let close = session.end_session();
            match info {
                Ok(info) => (Some(warn_on_close_error(info, close)), None),
                Err(error) => (None, Some(error)),
            }
        }
        Err(error) => (None, Some(error)),
    };
    combine_download_info(at, at_error, odin, odin_error)
}

/// Información solo por el módem AT, para equipos que no se
/// detectan en un modo con lector propio: Serial (CDC), cuando
/// el equipo solo expone el módem (un Samsung en modo módem
/// aparece así), y Unknown, cuando no se pudo clasificar (sin
/// interfaces legibles, p. ej. durante un cambio de modo o con
/// el driver a medias). Intenta abrir el puerto módem Samsung
/// y leer por AT; si no hay módem o falla la lectura, Err con
/// el motivo y el llamador mantiene su mensaje con una pista
/// accionable. El modo del resultado es Serial: la lectura salió
/// por el puerto serie, aunque la detección USB dijera otra
/// cosa. No inventa lectores para modos sin fuente de datos:
/// MassStorage e HID siguen sin lector.
pub fn read_at_only_info() -> Result<DeviceInfo, ChannelError> {
    let mut session = FrpAtSession::open()?;
    read_at_info(&mut session)
}

/// Información por Download/Odin: versión del protocolo negociada,
/// soporte LZ4 y tamaño de paquete (campos de la sesión) y código
/// de modelo si el equipo lo da. Download no tiene getvar.
///
/// Leer información NO es leer el PIT: son dos funciones
/// diferentes. Esta no lee el PIT (ni el número de particiones
/// ni sus nombres): eso es el respaldo del PIT, acción aparte.
/// Tampoco reinicia el equipo: solo lee y el llamador termina
/// la sesión sin reboot.
pub fn read_odin_info(session: &mut OdinSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::DownloadMode);
    let mut first_error: Option<ChannelError> = None;
    info.extra.push((
        "odin protocol version".to_string(),
        session.protocol_version.to_string(),
    ));
    info.extra.push((
        "lz4".to_string(),
        if session.lz4_supported {
            "supported".to_string()
        } else {
            "not supported".to_string()
        },
    ));
    info.extra.push((
        "packet size".to_string(),
        format!("{} bytes", session.packet_size),
    ));
    // Información DVIF (si el equipo la dio antes del handshake):
    // modelo y detalles. El AT manda en la fusión
    // (merge_device_info deduplica los extras por clave), así
    // que estas claves usan los mismos nombres que el AT donde
    // coinciden ("software version"). RAND no se incluye: es un
    // nonce por sesión, no información del equipo.
    if let Some(download) = &session.download_info {
        if let Some(model) = &download.model {
            info.model = Some(model.clone());
        }
        if let Some(ver) = &download.ver {
            info.extra
                .push(("software version".to_string(), ver.clone()));
        }
        if let Some(un) = &download.un {
            info.extra.push(("unique number".to_string(), un.clone()));
        }
        if let Some(capa) = &download.capa {
            info.extra.push(("capacity".to_string(), capa.clone()));
        }
        if let Some(vendor) = &download.vendor {
            info.extra.push(("vendor".to_string(), vendor.clone()));
        }
        if let Some(fwver) = &download.fwver {
            info.extra
                .push(("firmware version".to_string(), fwver.clone()));
        }
        if let Some(product) = &download.product {
            info.extra.push(("product".to_string(), product.clone()));
        }
        if let Some(sales) = &download.sales {
            info.extra.push(("sales code".to_string(), sales.clone()));
        }
        if let Some(did) = &download.did {
            info.extra.push(("device id".to_string(), did.clone()));
        }
    }
    match session.device_model_code() {
        Ok(code) => info
            .extra
            .push(("model code".to_string(), format!("0x{code:08x}"))),
        Err(error) => note_error(
            &mut first_error,
            &mut info.warnings,
            "device_model_code",
            error,
        ),
    }
    finish(info, first_error)
}

/// Información por EDL: lo que anunció el equipo en el HELLO de
/// Sahara (versión, compatible, tamaño máximo de paquete y modo).
/// El HELLO no trae chip id: para eso hace falta el modo comando
/// (`SaharaSession::chip_id`), fuera de este lector. Si el equipo
/// ya corre un programmer Firehose, el handshake devuelve un error
/// de protocolo y la lectura falla.
pub fn read_edl_info(session: &mut SaharaSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Edl);
    let hello = session.hello_handshake()?;
    info.extra
        .push(("sahara version".to_string(), hello.version.to_string()));
    info.extra.push((
        "sahara compatible".to_string(),
        hello.compatible.to_string(),
    ));
    info.extra.push((
        "sahara max packet".to_string(),
        hello.max_length.to_string(),
    ));
    info.extra
        .push(("sahara mode".to_string(), format!("{:?}", hello.mode)));
    Ok(info)
}

/// Información por Spreadtrum: versión, fase y transcode, todo
/// leído de la sesión sin mandar nada nuevo (el `version` viene
/// del handshake: "SPRD3" en BootROM, la versión del boot block
/// en FDL1). Devuelve Result por uniformidad con los demás
/// lectores; en la práctica nunca falla.
pub fn read_spd_info(session: &SpdSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Spreadtrum);
    if let Some(version) = session.version() {
        info.extra
            .push(("version".to_string(), version.to_string()));
    }
    info.extra
        .push(("stage".to_string(), format!("{:?}", session.stage())));
    info.extra.push((
        "transcode".to_string(),
        if session.transcode() {
            "on".to_string()
        } else {
            "off".to_string()
        },
    ));
    Ok(info)
}

/// Rellena lo que `chip_info` ya trae (hw code, sub code, versiones
/// hw/sw, target config y versiones del BROM/Preloader) en la
/// información. La config objetivo va como detalle y, si exige
/// SLA/DAA, suma un aviso: hará falta un DA firmado por el OEM.
fn fill_from_chip_info(info: &mut DeviceInfo, chip: &crate::mtk::ChipInfo) {
    info.hw_code = Some(chip.hw_code);
    info.chip = chip.chip_name().map(|name| name.to_string());
    if let Some(details) = crate::mtk::chip_details(chip.hw_code) {
        info.extra
            .push(("chip pid".to_string(), details.pid.to_string()));
        info.extra
            .push(("chip uid".to_string(), details.uid.to_string()));
        info.extra
            .push(("chip version".to_string(), details.ver.to_string()));
    }
    info.extra.push((
        "hw sub code".to_string(),
        format!("0x{:04x}", chip.hw_sub_code),
    ));
    info.extra
        .push(("hw version".to_string(), format!("0x{:04x}", chip.hw_ver)));
    info.extra
        .push(("sw version".to_string(), format!("0x{:04x}", chip.sw_ver)));
    info.extra.push((
        "hw_sw_ver sub code".to_string(),
        format!("0x{:04x}", chip.hw_sw_sub_code),
    ));
    if let Some(config) = chip.target_config {
        info.extra
            .push(("target config".to_string(), config.display()));
        if config.sla || config.daa {
            info.warnings
                .push("device requires SLA/DAA (OEM-signed DA needed)".to_string());
        }
    }
    if let Some(version) = chip.brom_version {
        info.extra
            .push(("brom version".to_string(), format!("0x{version:02x}")));
    }
    if let Some(version) = chip.preloader_version {
        info.extra
            .push(("preloader version".to_string(), format!("0x{version:02x}")));
    }
}

/// Información por MediaTek BROM/Preloader: `chip_info` (hw code,
/// versiones hw/sw, target config con los bits de secure boot, SLA
/// y DAA, y versiones del BROM/Preloader) y el ME ID y el SOC ID
/// como detalles en hexadecimal. Si `chip_info` falla se intentan
/// las llamadas individuales (hw_code, hw_sw_ver, target_config,
/// versiones); cada una que falla deja un aviso. Solo si no se leyó
/// nada y hubo un error de transporte devuelve Err.
pub fn read_mtk_info(session: &mut impl MtkInfoSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(session.device_mode());
    let mut first_error: Option<ChannelError> = None;
    match session.chip_info() {
        Ok(chip) => fill_from_chip_info(&mut info, &chip),
        Err(error) => {
            note_error(&mut first_error, &mut info.warnings, "chip_info", error);
            match session.hw_code() {
                Ok(code) => {
                    info.hw_code = Some(code);
                    info.chip = chip_name(code).map(|name| name.to_string());
                    if let Some(details) = crate::mtk::chip_details(code) {
                        info.extra
                            .push(("chip pid".to_string(), details.pid.to_string()));
                        info.extra
                            .push(("chip uid".to_string(), details.uid.to_string()));
                        info.extra.push((
                            "chip version".to_string(),
                            details.ver.to_string(),
                        ));
                    }
                }
                Err(error) => note_error(&mut first_error, &mut info.warnings, "hw_code", error),
            }
            match session.hw_sw_ver() {
                Ok((sub, ver, sw)) => {
                    info.extra.push((
                        "hw_sw_ver sub code".to_string(),
                        format!("0x{sub:04x}"),
                    ));
                    info.extra
                        .push(("hw version".to_string(), format!("0x{ver:04x}")));
                    info.extra
                        .push(("sw version".to_string(), format!("0x{sw:04x}")));
                }
                Err(error) => note_error(&mut first_error, &mut info.warnings, "hw_sw_ver", error),
            }
            match session.target_config() {
                Ok(config) => {
                    info.extra
                        .push(("target config".to_string(), config.display()));
                    if config.sla || config.daa {
                        info.warnings
                            .push("device requires SLA/DAA (OEM-signed DA needed)".to_string());
                    }
                }
                Err(error) => {
                    note_error(&mut first_error, &mut info.warnings, "target_config", error)
                }
            }
            match session.brom_version() {
                Ok(version) => info
                    .extra
                    .push(("brom version".to_string(), format!("0x{version:02x}"))),
                Err(error) => {
                    note_error(&mut first_error, &mut info.warnings, "brom_version", error)
                }
            }
            match session.preloader_version() {
                Ok(version) => info
                    .extra
                    .push(("preloader version".to_string(), format!("0x{version:02x}"))),
                Err(error) => note_error(
                    &mut first_error,
                    &mut info.warnings,
                    "preloader_version",
                    error,
                ),
            }
        }
    }
    match session.me_id() {
        Ok(id) => {
            let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
            info.extra.push(("me id".to_string(), hex));
        }
        Err(error) => note_error(&mut first_error, &mut info.warnings, "me_id", error),
    }
    match session.soc_id() {
        Ok(id) => {
            let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
            info.extra.push(("soc id".to_string(), hex));
        }
        Err(error) => note_error(&mut first_error, &mut info.warnings, "soc_id", error),
    }
    finish(info, first_error)
}

/// Valor de una respuesta AT: quita el eco, los terminadores,
/// errores y avisos asíncronos. Si la línea trae prefijo "+CMD: ",
/// quita el prefijo. Devuelve la primera línea de datos.
fn at_value(reply: &str, command: &str) -> Option<String> {
    for line in reply.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.eq_ignore_ascii_case("OK")
            || line.eq_ignore_ascii_case("ERROR")
            || line.eq_ignore_ascii_case(command)
            || is_at_error_or_notification(line)
        {
            continue;
        }
        if line.starts_with('+') {
            if let Some((_, value)) = line.split_once(": ") {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
                continue;
            }
        }
        return Some(line.to_string());
    }
    None
}

fn is_at_error_or_notification(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    [
        "+CME ERROR",
        "CME ERROR",
        "+CMS ERROR",
        "CMS ERROR",
        "NO CARRIER",
        "NO ANSWER",
        "BUSY",
        "[DR]:",
        "[ATD]:",
        "BOOTING COMPLETED",
        "SETTING TYPE",
        "RIL_SW_VER PROP",
        "+USB READY",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

fn is_valid_imei(value: &str) -> bool {
    (value.len() == 15 || value.len() == 16) && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Última línea con contenido de una respuesta AT, sin el eco
/// del comando: es lo que dice el módem (p. ej. "+CME ERROR:
/// 614") y es lo que cabe en un aviso de una línea. None si la
/// respuesta solo trae el eco o está vacía.
fn last_reply_line(reply: &str, command: &str) -> Option<String> {
    reply
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.eq_ignore_ascii_case(command))
        .last()
        .map(str::to_string)
}

/// Manda un comando AT de información: el valor si el módem
/// contestó bien, None con aviso si el comando falló o no trajo
/// valor.
fn at_query(
    session: &mut FrpAtSession,
    first_error: &mut Option<ChannelError>,
    warnings: &mut Vec<String>,
    command: &str,
) -> Option<String> {
    match session.send(command) {
        Ok(result) => {
            if result.status != AtStatus::Success {
                if result.status == AtStatus::Indeterminate && result.reply.trim().is_empty() {
                    // El módem no contestó nada (ni OK ni ERROR):
                    // pasa con AT+CGSN en algunos módems Samsung.
                    warnings.push(format!("{command} failed: no reply from modem"));
                } else if result.status == AtStatus::Indeterminate {
                    let detail = last_reply_line(&result.reply, command)
                        .unwrap_or_else(|| result.reply.trim().to_string());
                    warnings.push(format!(
                        "{command} response was not confirmed: {detail}"
                    ));
                } else {
                    let detail = last_reply_line(&result.reply, command)
                        .unwrap_or_else(|| result.reply.trim().to_string());
                    warnings.push(format!("{command} failed: {detail}"));
                }
                return None;
            }
            match at_value(&result.reply, command) {
                Some(value)
                    if (command == "AT+CGSN" || command == "AT+IMEINUM")
                        && !is_valid_imei(&value) =>
                {
                    warnings.push(format!(
                        "{command} returned an invalid IMEI/IMEISV value; discarded"
                    ));
                    None
                }
                Some(value) => Some(value),
                None => {
                    warnings.push(format!("{command} returned no value"));
                    None
                }
            }
        }
        Err(error) => {
            note_error(first_error, warnings, command, error);
            None
        }
    }
}

/// Información por AT (puerto módem serie): comandos estándar 3GPP
/// AT+CGMI (fabricante), AT+CGMM (modelo), AT+CGMR (revisión del
/// firmware), AT+SWVER (versión de software, documentado en el
/// repo Mobile-Diagnostics-Research de fsinnes) y AT+CGSN (IMEI),
/// más cinco sondas Samsung de solo lectura (todas de fsinnes,
/// verificadas en hardware en un SM-A125U1, 2026-11-23):
/// AT+IMEINUM (IMEI alternativo; solo se usa si AT+CGSN no dio
/// IMEI), AT+DEVCONINFO (se parsea: modelo, serie, IMEI, versiones
/// de software, carrier, bloqueo y HVID; rellena solo los campos
/// que los comandos estándar no dieron), AT+VERSNAME=3,2,3
/// (versión de Android), AT+SVCIFPGM=1,4 (bloqueo de red) y
/// AT+SYSSCOPE=1,0 (estado de root). Cada comando es independiente:
/// si uno falla queda en aviso y se sigue con el siguiente. Solo
/// si los diez fallan por transporte devuelve Err. El AT+CGSN
/// devuelve el IMEI en la mayoría de módems; algunos devuelven el
/// IMEISV (16 dígitos) y se guarda tal cual. AT+SWVER es un intento
/// de solo lectura: si el módem no lo implementa, queda el aviso
/// y se sigue.
/// Versión de Android de `+VERSNAME:3,12`: el último segmento
/// (12) es la versión mayor. Formato verificado en un SM-A125U1.
fn parse_versname(value: &str) -> Option<String> {
    let version = value.rsplit(',').next()?.trim();
    if !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(version.to_string())
    } else {
        None
    }
}

/// Bloqueo de red de `+SVCIFPGM:1,4,UNLOCK,OK`: el tercer
/// segmento (UNLOCK / LOCK). Formato verificado en un SM-A125U1.
fn parse_svcifpgm(value: &str) -> Option<String> {
    let status = value.split(',').nth(2)?.trim();
    if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    }
}

/// Estado de root de `+SYSSCOPE:1,NORMAL`: el segundo segmento.
/// Formato verificado en un SM-A125U1.
fn parse_sysscope(value: &str) -> Option<String> {
    let status = value.split(',').nth(1)?.trim();
    if status.is_empty() {
        None
    } else {
        Some(status.to_string())
    }
}

/// True si el extra ya trae "software version" (AT+SWVER) con
/// el mismo valor: el VER de DEVCONINFO no añade nada y no se
/// repite la línea en el informe.
fn has_same_software_version(extra: &[(String, String)], value: &str) -> bool {
    extra
        .iter()
        .any(|(key, existing)| key == "software version" && existing == value)
}

/// Campos de `+DEVCONINFO: MN(...);BASE(...);VER(...);...`:
/// devuelve (etiqueta, valor) en orden de aparición, con las
/// etiquetas que usa `read_at_info` ("model", "serial", "imei"
/// rellenan campos; el resto va a `extra`). Se descartan los
/// valores vacíos, UNKNOWN y null (p. ej. BASE y PN cuando el
/// módem no los da). Formato verificado en un SM-A125U1.
fn parse_devconinfo(value: &str) -> Vec<(&'static str, String)> {
    let mut fields = Vec::new();
    for segment in value.split(';') {
        let Some((key, rest)) = segment.split_once('(') else {
            continue;
        };
        let Some(raw) = rest.strip_suffix(')') else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty()
            || raw.eq_ignore_ascii_case("unknown")
            || raw.eq_ignore_ascii_case("null")
        {
            continue;
        }
        let label = match key.trim() {
            "MN" => "model",
            "SN" => "serial",
            "IMEI" => "imei",
            "VER" => "software versions",
            "PRD" => "carrier code",
            "CC" => "country code",
            "LOCK" => "device lock",
            "SDP" => "SDP state",
            "HVID" => "hardware version ids",
            _ => continue,
        };
        fields.push((label, raw.to_string()));
    }
    fields
}

pub fn read_at_info(session: &mut FrpAtSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Serial);
    let mut first_error: Option<ChannelError> = None;
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGMI") {
        info.manufacturer = Some(value);
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGMM") {
        info.model = Some(value);
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGMR") {
        info.extra.push(("firmware revision".to_string(), value));
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+SWVER") {
        info.extra.push(("software version".to_string(), value));
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+CGSN") {
        info.imei = Some(value);
    }
    if let Some(value) = at_query(session, &mut first_error, &mut info.warnings, "AT+IMEINUM") {
        if info.imei.is_none() {
            info.imei = Some(value);
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+DEVCONINFO",
    ) {
        let fields = parse_devconinfo(&value);
        if fields.is_empty() {
            // Formato inesperado: se guarda tal cual, como antes.
            info.extra.push(("device config info".to_string(), value));
        } else {
            for (label, field) in fields {
                match label {
                    "model" if info.model.is_none() => info.model = Some(field),
                    "serial" if info.serial.is_none() => info.serial = Some(field),
                    "imei" if info.imei.is_none() && is_valid_imei(&field) => {
                        info.imei = Some(field)
                    }
                    "model" | "serial" | "imei" => {}
                    "software versions"
                        if has_same_software_version(&info.extra, &field) => {}
                    _ => info.extra.push((label.to_string(), field)),
                }
            }
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+VERSNAME=3,2,3",
    ) {
        if let Some(version) = parse_versname(&value) {
            info.android_version = Some(version);
        } else {
            info.warnings.push(format!(
                "AT+VERSNAME=3,2,3 returned an unexpected value: {value}"
            ));
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+SVCIFPGM=1,4",
    ) {
        if let Some(status) = parse_svcifpgm(&value) {
            info.extra.push(("network lock".to_string(), status));
        } else {
            info.warnings.push(format!(
                "AT+SVCIFPGM=1,4 returned an unexpected value: {value}"
            ));
        }
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+SYSSCOPE=1,0",
    ) {
        if let Some(status) = parse_sysscope(&value) {
            info.extra.push(("root status".to_string(), status));
        } else {
            info.warnings.push(format!(
                "AT+SYSSCOPE=1,0 returned an unexpected value: {value}"
            ));
        }
    }
    finish(info, first_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixture AT: lo que contestó el módem de un SM-A505G real
    /// salvo el IMEI (AT+CGSN no contestó).
    fn at_info() -> DeviceInfo {
        let mut info = DeviceInfo::new(DeviceMode::Serial);
        info.manufacturer = Some("SAMSUNG".to_string());
        info.model = Some("SM-A505G".to_string());
        info.extra
            .push(("firmware revision".to_string(), "A505GUBS...".to_string()));
        info.warnings
            .push("AT+CGSN failed: no reply from modem".to_string());
        info
    }

    /// Fixture MTP: lo que da GetDeviceInfo (0x1001) del mismo
    /// equipo.
    fn mtp_info() -> DeviceInfo {
        let mut info = DeviceInfo::new(DeviceMode::Mtp);
        info.manufacturer = Some("SAMSUNG".to_string());
        info.model = Some("SM-A505G".to_string());
        info.serial = Some("R28M326Z4AB".to_string());
        info.extra
            .push(("device version".to_string(), "9".to_string()));
        info.extra
            .push(("mtp version".to_string(), "1.00".to_string()));
        info
    }

    #[test]
    fn merge_prefers_at_and_fills_gaps_from_mtp() {
        let merged = merge_device_info(at_info(), mtp_info());
        // El AT manda en fabricante y modelo; el IMEI solo lo
        // tiene el AT; la serie solo la tiene MTP.
        assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
        assert_eq!(merged.model.as_deref(), Some("SM-A505G"));
        assert_eq!(merged.serial.as_deref(), Some("R28M326Z4AB"));
        assert_eq!(merged.imei, None);
        // El modo es el del fallback (MTP): el llamador lo fija.
        assert_eq!(merged.mode, DeviceMode::Mtp);
        // Extras: primero los del AT, luego los de MTP.
        let keys: Vec<&str> = merged.extra.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["firmware revision", "device version", "mtp version"]);
        // El aviso del AT+CGSN que no contestó sigue presente.
        assert!(
            merged
                .warnings
                .iter()
                .any(|warning| warning.contains("AT+CGSN")),
            "warnings: {:?}",
            merged.warnings
        );
    }

    #[test]
    fn merge_with_empty_primary_keeps_fallback() {
        // El módem no contestó nada: el AT trae solo avisos.
        let mut at = DeviceInfo::new(DeviceMode::Serial);
        at.warnings
            .push("AT+CGMI failed: no reply from modem".to_string());
        let merged = merge_device_info(at, mtp_info());
        assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
        assert_eq!(merged.model.as_deref(), Some("SM-A505G"));
        assert_eq!(merged.serial.as_deref(), Some("R28M326Z4AB"));
        assert_eq!(merged.imei, None);
        assert!(
            merged
                .warnings
                .iter()
                .any(|warning| warning.contains("AT+CGMI")),
            "warnings: {:?}",
            merged.warnings
        );
    }

    #[test]
    fn merge_does_not_duplicate_extra_keys() {
        let mut at = at_info();
        at.extra
            .push(("device version".to_string(), "from AT".to_string()));
        let merged = merge_device_info(at, mtp_info());
        let versions: Vec<&(String, String)> = merged
            .extra
            .iter()
            .filter(|(key, _)| key == "device version")
            .collect();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].1, "from AT");
    }

    #[test]
    fn merge_keeps_imei_when_at_answers_it() {
        let mut at = at_info();
        at.imei = Some("354462102486010".to_string());
        at.warnings.clear();
        let merged = merge_device_info(at, mtp_info());
        assert_eq!(merged.imei.as_deref(), Some("354462102486010"));
        assert!(merged.warnings.is_empty());
    }

    #[test]
    fn combine_both_sources_merges_at_first() {
        let result = combine_samsung_info(Some(at_info()), None, Some(mtp_info()), None);
        assert!(result.is_ok(), "both sources present: {result:?}");
        if let Ok(merged) = result {
            assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
            assert_eq!(merged.model.as_deref(), Some("SM-A505G"));
            assert_eq!(merged.serial.as_deref(), Some("R28M326Z4AB"));
            assert_eq!(merged.mode, DeviceMode::Mtp);
            assert!(
                merged
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("AT+CGSN")),
                "warnings: {:?}",
                merged.warnings
            );
        }
    }

    #[test]
    fn combine_at_only_when_mtp_fails() {
        // El caso del log real: MTP no abre (driver incompatible)
        // pero el módem COM229 estaba disponible.
        let result = combine_samsung_info(
            Some(at_info()),
            None,
            None,
            Some(ChannelError::Usb(
                "incompatible driver is installed for this device".to_string(),
            )),
        );
        assert!(result.is_ok(), "AT alone must succeed: {result:?}");
        if let Ok(merged) = result {
            assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
            assert_eq!(merged.model.as_deref(), Some("SM-A505G"));
            assert_eq!(merged.serial, None);
            assert_eq!(merged.mode, DeviceMode::Mtp);
            assert!(
                merged
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("MTP info not available")),
                "warnings: {:?}",
                merged.warnings
            );
        }
    }

    #[test]
    fn combine_mtp_only_when_modem_fails() {
        // Comportamiento anterior: sin módem, solo MTP con aviso.
        let result = combine_samsung_info(
            None,
            Some(ChannelError::NotFound(
                "no Samsung modem/AT serial port found".to_string(),
            )),
            Some(mtp_info()),
            None,
        );
        assert!(result.is_ok(), "MTP alone must succeed: {result:?}");
        if let Ok(merged) = result {
            assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
            assert_eq!(merged.serial.as_deref(), Some("R28M326Z4AB"));
            assert_eq!(merged.mode, DeviceMode::Mtp);
            assert!(
                merged
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("MTP info only")),
                "warnings: {:?}",
                merged.warnings
            );
        }
    }

    #[test]
    fn combine_neither_fails_with_both_reasons() {
        let result = combine_samsung_info(
            None,
            Some(ChannelError::NotFound(
                "no Samsung modem/AT serial port found".to_string(),
            )),
            None,
            Some(ChannelError::Usb(
                "incompatible driver is installed for this device".to_string(),
            )),
        );
        assert!(result.is_err(), "both sources failed: {result:?}");
        if let Err(error) = result {
            let message = error.to_string();
            assert!(message.contains("modem AT failed"), "error: {message}");
            assert!(message.contains("MTP failed"), "error: {message}");
            assert!(message.contains("incompatible driver"), "error: {message}");
        }
    }

    #[test]
    fn combine_neither_without_details_still_fails() {
        // Defensa: aunque no vengan los errores, el fallo es Err.
        let result = combine_samsung_info(None, None, None, None);
        assert!(result.is_err(), "no source at all: {result:?}");
        if let Err(error) = result {
            assert!(
                error.to_string().contains("no device info"),
                "error: {error}"
            );
        }
    }

    /// Fixture Odin: lo que da read_odin_info (versión del
    /// protocolo y código de modelo, sin PIT) sin campos de
    /// identidad.
    fn odin_info() -> DeviceInfo {
        let mut info = DeviceInfo::new(DeviceMode::DownloadMode);
        info.extra
            .push(("odin protocol version".to_string(), "2".to_string()));
        info
    }

    #[test]
    fn combine_download_both_sources_merges_at_first() {
        let result = combine_download_info(Some(at_info()), None, Some(odin_info()), None);
        assert!(result.is_ok(), "both sources present: {result:?}");
        if let Ok(merged) = result {
            assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
            assert_eq!(merged.model.as_deref(), Some("SM-A505G"));
            assert_eq!(merged.mode, DeviceMode::DownloadMode);
            // Extras: primero los del AT, luego los del Odin.
            let keys: Vec<&str> = merged.extra.iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(keys, ["firmware revision", "odin protocol version"]);
        }
    }

    /// Leer información por Odin no es leer el PIT y no
    /// reinicia: `read_odin_info` solo pide el código de modelo
    /// (0x64/0x01) tras el inicio de sesión; no manda el
    /// volcado del PIT (0x65) ni el cierre con reinicio (0x67).
    /// Sin el PIT, la info tampoco trae "partitions" ni
    /// "partition names": eso es el respaldo del PIT, acción
    /// aparte. Sesión falsa (transporte falso de Odin).
    #[test]
    fn read_odin_info_reads_no_pit_and_sends_no_reboot() {
        let replies = vec![
            odin_response(0x64, (2 << 16) | 0x8000),
            odin_response(0x64, 0),
            odin_response(0x64, 0x1e),
        ];
        let (mut session, written, _) =
            crate::samsung::odin::fake_transport::session_with_replies(
                vec![b"LOKE".to_vec()],
                replies,
            );
        let info =
            super::read_odin_info(&mut session).expect("fake Odin info must succeed");
        // Sin PIT: ni número de particiones ni sus nombres.
        assert!(
            !info.extra.iter().any(|(key, _)| key == "partitions"),
            "extras: {:?}",
            info.extra
        );
        assert!(
            !info.extra
                .iter()
                .any(|(key, _)| key == "partition names"),
            "extras: {:?}",
            info.extra
        );
        assert!(
            info.extra
                .iter()
                .any(|(key, value)| key == "model code" && value == "0x0000001e"),
            "extras: {:?}",
            info.extra
        );
        // Solo inicio (0x64/0x00, 0x64/0x05) y código de modelo
        // (0x64/0x01): nada de PIT (0x65) ni de cierre (0x67).
        // Los primeros 8 bytes escritos son "DVIF" + "ODIN".
        let bytes = written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert!(bytes.len() >= 8, "written: {} bytes", bytes.len());
        let mut sent: Vec<(u32, u32)> = Vec::new();
        for chunk in bytes[8..].chunks_exact(1024) {
            let id = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let sub = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
            sent.push((id, sub));
        }
        assert_eq!(sent, vec![(0x64, 0x00), (0x64, 0x05), (0x64, 0x01)]);
    }

    /// El fallo de cierre de la sesión Odin queda como aviso
    /// en la info leída, no se traga en silencio: un cierre
    /// que falla no debe dejar un resultado aparentemente
    /// limpio.
    #[test]
    fn close_error_is_a_warning_not_a_silent_success() {
        let info = DeviceInfo::new(DeviceMode::DownloadMode);
        let warned = super::warn_on_close_error(
            info,
            Err(ChannelError::Protocol("close failed".to_string())),
        );
        assert!(
            warned
                .warnings
                .iter()
                .any(|warning| warning.contains("end_session")),
            "warnings: {:?}",
            warned.warnings
        );
        let clean = DeviceInfo::new(DeviceMode::DownloadMode);
        let ok = super::warn_on_close_error(clean, Ok(()));
        assert!(ok.warnings.is_empty(), "warnings: {:?}", ok.warnings);
    }

    /// Respuesta Odin de 8 bytes (id + valor, little-endian).
    fn odin_response(id: u32, value: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    #[test]
    fn combine_download_at_only_when_odin_fails() {
        // El caso del log real: el Odin no abre (driver
        // incompatible, sin WinUSB) pero el módem estaba
        // disponible (SamFw lo usaba por COM6).
        let result = combine_download_info(
            Some(at_info()),
            None,
            None,
            Some(ChannelError::Usb(
                "incompatible driver is installed for this device".to_string(),
            )),
        );
        assert!(result.is_ok(), "AT alone must succeed: {result:?}");
        if let Ok(merged) = result {
            assert_eq!(merged.manufacturer.as_deref(), Some("SAMSUNG"));
            assert_eq!(merged.model.as_deref(), Some("SM-A505G"));
            assert_eq!(merged.mode, DeviceMode::DownloadMode);
            assert!(
                merged
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("Odin info not available")),
                "warnings: {:?}",
                merged.warnings
            );
        }
    }

    #[test]
    fn combine_download_odin_only_when_modem_fails() {
        let result = combine_download_info(
            None,
            Some(ChannelError::NotFound(
                "no Samsung modem/AT serial port found".to_string(),
            )),
            Some(odin_info()),
            None,
        );
        assert!(result.is_ok(), "Odin alone must succeed: {result:?}");
        if let Ok(merged) = result {
            assert_eq!(merged.mode, DeviceMode::DownloadMode);
            assert!(
                merged
                    .extra
                    .iter()
                    .any(|(key, value)| key == "odin protocol version" && value == "2"),
                "extras: {:?}",
                merged.extra
            );
            assert!(
                merged
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("Odin info only")),
                "warnings: {:?}",
                merged.warnings
            );
        }
    }

    #[test]
    fn combine_download_neither_fails_with_both_reasons() {
        let result = combine_download_info(
            None,
            Some(ChannelError::NotFound(
                "no Samsung modem/AT serial port found".to_string(),
            )),
            None,
            Some(ChannelError::Usb(
                "incompatible driver is installed for this device".to_string(),
            )),
        );
        assert!(result.is_err(), "both sources failed: {result:?}");
        if let Err(error) = result {
            let message = error.to_string();
            assert!(message.contains("modem AT failed"), "error: {message}");
            assert!(message.contains("Odin failed"), "error: {message}");
            assert!(message.contains("incompatible driver"), "error: {message}");
        }
    }

    #[test]
    fn at_value_parses_swver_plain_line() {
        // AT+SWVER contesta con la versión en una línea plana.
        assert_eq!(
            at_value("AT+SWVER\r\nA505GUBU1ASBD\r\nOK\r\n", "AT+SWVER").as_deref(),
            Some("A505GUBU1ASBD")
        );
    }

    #[test]
    fn at_value_parses_plain_and_prefixed_lines() {
        assert_eq!(
            at_value("AT+CGMI\r\nSAMSUNG\r\nOK\r\n", "AT+CGMI").as_deref(),
            Some("SAMSUNG")
        );
        assert_eq!(
            at_value("AT+CGSN\r\n+CGSN: 354462102486010\r\nOK\r\n", "AT+CGSN").as_deref(),
            Some("354462102486010")
        );
    }

    #[test]
    fn at_value_parses_probe_commands() {
        // Sondas nuevas de read_at_info: AT+IMEINUM (IMEI
        // alternativo, con prefijo) y AT+DEVCONINFO (línea plana;
        // su formato real no está verificado, se toma la primera
        // línea con valor como con los demás comandos).
        assert_eq!(
            at_value(
                "AT+IMEINUM\r\n+IMEINUM: 354462102486010\r\nOK\r\n",
                "AT+IMEINUM"
            )
            .as_deref(),
            Some("354462102486010")
        );
        assert_eq!(
            at_value("AT+IMEINUM\r\n354462102486010\r\nOK\r\n", "AT+IMEINUM").as_deref(),
            Some("354462102486010")
        );
        assert_eq!(
            at_value("AT+DEVCONINFO\r\nSM-A505G\r\nOK\r\n", "AT+DEVCONINFO").as_deref(),
            Some("SM-A505G")
        );
        assert_eq!(at_value("AT+DEVCONINFO\r\nOK\r\n", "AT+DEVCONINFO"), None);
    }

    #[test]
    fn at_value_parses_new_at_commands() {
        // Las tres sondas nuevas de read_at_info, con el eco
        // del módem y la respuesta real de un SM-A125U1. Estas
        // respuestas no llevan ": " tras el prefijo, así que
        // at_value devuelve la línea entera y son los parsers
        // (parse_versname, etc.) los que quitan el prefijo.
        assert_eq!(
            at_value(
                "AT+VERSNAME=3,2,3\r\n+VERSNAME:3,12\r\nOK\r\n",
                "AT+VERSNAME=3,2,3"
            )
            .as_deref(),
            Some("+VERSNAME:3,12")
        );
        assert_eq!(
            at_value(
                "AT+SVCIFPGM=1,4\r\n+SVCIFPGM:1,4,UNLOCK,OK\r\nOK\r\n",
                "AT+SVCIFPGM=1,4"
            )
            .as_deref(),
            Some("+SVCIFPGM:1,4,UNLOCK,OK")
        );
        assert_eq!(
            at_value(
                "AT+SYSSCOPE=1,0\r\n+SYSSCOPE:1,NORMAL\r\nOK\r\n",
                "AT+SYSSCOPE=1,0"
            )
            .as_deref(),
            Some("+SYSSCOPE:1,NORMAL")
        );
    }

    #[test]
    fn new_at_parsers_read_a125u1_replies() {
        assert_eq!(parse_versname("3,12").as_deref(), Some("12"));
        assert_eq!(parse_versname("3,13").as_deref(), Some("13"));
        assert_eq!(parse_versname("3,"), None);
        assert_eq!(parse_versname(""), None);
        // Con el prefijo +VERSNAME que at_value deja pasar.
        assert_eq!(parse_versname("+VERSNAME:3,12").as_deref(), Some("12"));
        assert_eq!(
            parse_svcifpgm("1,4,UNLOCK,OK").as_deref(),
            Some("UNLOCK")
        );
        assert_eq!(parse_svcifpgm("1,4,LOCK,OK").as_deref(), Some("LOCK"));
        assert_eq!(parse_svcifpgm("1,4"), None);
        assert_eq!(
            parse_svcifpgm("+SVCIFPGM:1,4,UNLOCK,OK").as_deref(),
            Some("UNLOCK")
        );
        assert_eq!(parse_sysscope("1,NORMAL").as_deref(), Some("NORMAL"));
        assert_eq!(parse_sysscope("1"), None);
        assert_eq!(
            parse_sysscope("+SYSSCOPE:1,NORMAL").as_deref(),
            Some("NORMAL")
        );
    }

    #[test]
    fn parse_devconinfo_reads_a125u1_reply() {
        // Respuesta real de un SM-A125U1 con la serie y el IMEI
        // sustituidos por valores de prueba.
        let reply = "MN(SM-A125U1);BASE(UNKNOWN);VER(A125U1UES8CWL1/A125U1OYM8CWL1/A125U1UES8CWL1/A125U1UES8CWL1);HIDVER(A125U1UES8CWL1/A125U1OYM8CWL1/A125U1UES8CWL1/A125U1UES8CWL1);MNC();MCC();PRD(XAA);AID();CC(US);OMCCODE();SN(R58TEST12345);IMEI(354462102486010);UN(CDX000000000000);PN(null);CON(AT,MTP);LOCK(NONE);LIMIT(FALSE);SDP(RUNTIME);HVID(Data:196609,Cache:262145,System:327681)";
        let fields = parse_devconinfo(reply);
        assert_eq!(
            fields,
            vec![
                ("model", "SM-A125U1".to_string()),
                (
                    "software versions",
                    "A125U1UES8CWL1/A125U1OYM8CWL1/A125U1UES8CWL1/A125U1UES8CWL1".to_string()
                ),
                ("carrier code", "XAA".to_string()),
                ("country code", "US".to_string()),
                ("serial", "R58TEST12345".to_string()),
                ("imei", "354462102486010".to_string()),
                ("device lock", "NONE".to_string()),
                ("SDP state", "RUNTIME".to_string()),
                (
                    "hardware version ids",
                    "Data:196609,Cache:262145,System:327681".to_string()
                ),
            ]
        );
        assert_eq!(parse_devconinfo("SM-A505G"), Vec::new());
        assert_eq!(parse_devconinfo(""), Vec::new());
    }

    #[test]
    fn last_reply_line_keeps_only_the_modem_error() {
        // La respuesta real de AT+CGMI en un SM-A125U1: eco,
        // líneas vacías y el error del módem.
        assert_eq!(
            last_reply_line("AT+CGMI\r\n\r\n+CME ERROR: 614\r\n", "AT+CGMI").as_deref(),
            Some("+CME ERROR: 614")
        );
        assert_eq!(
            last_reply_line("AT+CGMI\r\nOK\r\n", "AT+CGMI").as_deref(),
            Some("OK")
        );
        assert_eq!(last_reply_line("AT+CGMI\r\n", "AT+CGMI"), None);
        assert_eq!(last_reply_line("", "AT+CGMI"), None);
    }

    #[test]
    fn same_software_version_dedups_devconinfo_ver() {
        let extra = vec![("software version".to_string(), "A/B/C/D".to_string())];
        assert!(has_same_software_version(&extra, "A/B/C/D"));
        assert!(!has_same_software_version(&extra, "A/B/C/E"));
        assert!(!has_same_software_version(&[], "A/B/C/D"));
    }

    #[test]
    fn at_value_returns_none_without_a_value() {
        // Solo eco y OK: el comando no trajo valor.
        assert_eq!(at_value("AT+CGSN\r\nOK\r\n", "AT+CGSN"), None);
        // Sin respuesta: tampoco hay valor.
        assert_eq!(at_value("", "AT+CGSN"), None);
        // ERROR: tampoco.
        assert_eq!(at_value("AT+CGSN\r\nERROR\r\n", "AT+CGSN"), None);
    }

    #[test]
    fn at_value_discards_modem_errors_and_async_status_lines() {
        assert_eq!(
            at_value(
                "AT+CGMM\r\n+CME Error:PACM(AP),NOT_ALLOWED_CRO\r\nOK\r\n",
                "AT+CGMM"
            ),
            None
        );
        assert_eq!(
            at_value(
                "AT+CGMM\r\nBOOTING COMPLETED\r\nSETTING TYPE : NONE\r\nSM-A505G\r\nOK\r\n",
                "AT+CGMM"
            )
            .as_deref(),
            Some("SM-A505G")
        );
    }

    #[test]
    fn imei_values_must_be_15_or_16_ascii_digits() {
        assert!(is_valid_imei("354462102486010"));
        assert!(is_valid_imei("3544621024860101"));
        assert!(!is_valid_imei("+CME Error:PACM(AP),NOT_ALLOWED_CRO"));
        assert!(!is_valid_imei("35446210248601"));
    }

    /// Fixture getprop: lo que contestaría un SM-A205U (Android
    /// 10, parche 2023-02-01) con todas las propiedades pedidas.
    /// Los valores de baseband y bootloader son inventados pero
    /// con formato real; el IMEI no sale por getprop. Incluye
    /// dos líneas con mal formato, que el parser debe ignorar.
    fn adb_getprop_full() -> &'static str {
        concat!(
            "[ro.serialno]: [R58MB4D497M]\n",
            "[ro.build.id]: [QP1A.190711.020]\n",
            "[ro.product.manufacturer]: [samsung]\n",
            "[ro.product.brand]: [samsung]\n",
            "[ro.product.model]: [SM-A205U]\n",
            "[ro.product.device]: [a20]\n",
            "[gsm.sim.state]: [READY]\n",
            "[gsm.operator.alpha]: [T-Mobile]\n",
            "[gsm.operator.numeric]: [310260]\n",
            "[ro.hardware]: [exynos7885]\n",
            "[gsm.version.baseband]: [A205USQS9CWB1]\n",
            "[ro.build.version.release]: [10]\n",
            "[ro.build.version.sdk]: [29]\n",
            "[ro.build.flavor]: [a20ue-user]\n",
            "[ro.build.version.security_patch]: [2023-02-01]\n",
            "[ro.boot.flash.locked]: [1]\n",
            "[ro.boot.verifiedbootstate]: [green]\n",
            "[ro.build.tags]: [release-keys]\n",
            "[ro.bootloader]: [A205USQS9CWB1]\n",
            "[ro.build.fingerprint]: [samsung/a20ue/a20:10/QP1A.190711.020/A205USQS9CWB1:user/release-keys]\n",
            "[ro.board.platform]: [exynos7885]\n",
            "this line has no brackets\n",
            "[broken line\n",
        )
    }

    #[test]
    fn adb_info_reads_full_getprop() {
        let props = parse_getprop(adb_getprop_full());
        let mut info = DeviceInfo::new(DeviceMode::Adb);
        fill_adb_info(&mut info, &props);
        assert_eq!(info.manufacturer.as_deref(), Some("samsung"));
        assert_eq!(info.model.as_deref(), Some("SM-A205U"));
        assert_eq!(info.serial.as_deref(), Some("R58MB4D497M"));
        assert_eq!(info.android_version.as_deref(), Some("10"));
        assert_eq!(info.sdk, Some(29));
        assert_eq!(info.bootloader_version.as_deref(), Some("A205USQS9CWB1"));
        assert_eq!(info.baseband_version.as_deref(), Some("A205USQS9CWB1"));
        assert_eq!(info.chip.as_deref(), Some("exynos7885"));
        // El IMEI no sale por getprop: lo da el service call.
        assert_eq!(info.imei, None);
        let extra = |key: &str| {
            info.extra
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(extra("build id"), Some("QP1A.190711.020"));
        assert_eq!(extra("brand"), Some("samsung"));
        assert_eq!(extra("device"), Some("a20"));
        assert_eq!(extra("flavor"), Some("a20ue-user"));
        assert_eq!(extra("security patch"), Some("2023-02-01"));
        assert_eq!(extra("sim state"), Some("READY"));
        assert_eq!(extra("operator"), Some("T-Mobile"));
        assert_eq!(extra("flash locked"), Some("1"));
        assert_eq!(extra("verified boot state"), Some("green"));
        assert!(info.warnings.is_empty(), "warnings: {:?}", info.warnings);
        // display() muestra los extras.
        let shown = info.display();
        assert!(shown.contains("operator: T-Mobile"), "display:\n{shown}");
        assert!(
            shown.contains("security patch: 2023-02-01"),
            "display:\n{shown}"
        );
        assert!(shown.contains("chip: exynos7885"), "display:\n{shown}");
        // El IMEI no se leyó: no aparece ni como "-" ni como
        // fila vacía.
        assert!(!shown.contains("imei:"), "display:\n{shown}");
        assert!(!shown.contains("imei: -"), "display:\n{shown}");
    }

    #[test]
    fn display_omits_missing_fields() {
        let mut info = DeviceInfo::new(DeviceMode::Adb);
        info.model = Some("SM-A205U".to_string());
        let shown = info.display();
        assert!(shown.contains("mode: ADB"), "display:\n{shown}");
        assert!(shown.contains("model: SM-A205U"), "display:\n{shown}");
        // Ningún campo no leído aparece en la lista.
        for label in [
            "manufacturer:",
            "serial:",
            "imei:",
            "android:",
            "sdk:",
            "bootloader:",
            "baseband:",
            "hw code:",
            "chip:",
        ] {
            assert!(!shown.contains(label), "display:\n{shown}");
        }
        assert!(!shown.contains(" -"), "display:\n{shown}");
    }

    #[test]
    fn display_empty_shows_short_notice() {
        let mut info = DeviceInfo::new(DeviceMode::Fastboot);
        info.warnings.push("connection timed out".to_string());
        let shown = info.display();
        assert!(shown.contains("mode: Fastboot"), "display:\n{shown}");
        assert!(
            shown.contains("no se pudo leer información del equipo"),
            "display:\n{shown}"
        );
        // Lista vacía: ningún campo aparece.
        for label in [
            "manufacturer:",
            "model:",
            "serial:",
            "imei:",
            "android:",
            "sdk:",
            "bootloader:",
            "baseband:",
            "hw code:",
            "chip:",
        ] {
            assert!(!shown.contains(label), "display:\n{shown}");
        }
        // El motivo sigue en los avisos.
        assert!(shown.contains("connection timed out"), "display:\n{shown}");
    }

    #[test]
    fn adb_info_missing_props_warn_each_field() {
        let props = parse_getprop("[ro.product.model]: [SM-A205U]\n");
        let mut info = DeviceInfo::new(DeviceMode::Adb);
        fill_adb_info(&mut info, &props);
        assert_eq!(info.model.as_deref(), Some("SM-A205U"));
        assert_eq!(info.manufacturer, None);
        assert_eq!(info.serial, None);
        assert_eq!(info.chip, None);
        assert!(info.extra.is_empty(), "extras: {:?}", info.extra);
        for label in [
            "manufacturer",
            "serial",
            "android version",
            "sdk",
            "bootloader version",
            "baseband version",
            "chipset",
            "build id",
            "brand",
            "flavor",
            "security patch",
            "sim state",
            "operator",
            "flash locked",
            "verified boot state",
        ] {
            assert!(
                info.warnings
                    .iter()
                    .any(|warning| warning == &format!("{label} not available")),
                "missing warning for {label}: {:?}",
                info.warnings
            );
        }
    }

    #[test]
    fn adb_info_operator_falls_back_to_numeric() {
        let props =
            parse_getprop("[gsm.operator.numeric]: [310260]\n[ro.product.model]: [SM-A205U]\n");
        let mut info = DeviceInfo::new(DeviceMode::Adb);
        fill_adb_info(&mut info, &props);
        let operator = info
            .extra
            .iter()
            .find(|(name, _)| name == "operator")
            .map(|(_, value)| value.as_str());
        assert_eq!(operator, Some("310260"));
        assert!(
            !info.warnings.iter().any(|w| w.contains("operator")),
            "warnings: {:?}",
            info.warnings
        );
    }

    /// Volcado de `service call iphonesubinfo 1` con el IMEI
    /// 354462102486010 como texto UTF-16LE (dos dígitos por
    /// palabra de 32 bits little-endian, tras el código de
    /// excepción 0 y la longitud 15).
    fn iphonesubinfo_parcel_with_imei() -> &'static str {
        concat!(
            "Result: Parcel(\n",
            "  0x00000000: 00000000 0000000f 00350033 00340034 '........3.5.4.4.'\n",
            "  0x00000010: 00320036 00300031 00340032 00360038 '6.2.1.0.2.4.8.6.'\n",
            "  0x00000020: 00310030 00000030 00000000 00000000 '0.1.0.......'\n",
            ")\n",
        )
    }

    /// Parcel restringido (Android 10+): todo ceros, sin dígitos.
    fn iphonesubinfo_parcel_restricted() -> &'static str {
        concat!(
            "Result: Parcel(\n",
            "  0x00000000: 00000000 00000000 00000000 00000000 '................'\n",
            "  0x00000010: 00000000 00000000 00000000 00000000 '................'\n",
            ")\n",
        )
    }

    #[test]
    fn iphonesubinfo_parcel_extracts_imei() {
        assert_eq!(
            parse_iphonesubinfo_parcel(iphonesubinfo_parcel_with_imei()).as_deref(),
            Some("354462102486010")
        );
    }

    #[test]
    fn iphonesubinfo_parcel_restricted_or_empty_is_none() {
        assert_eq!(
            parse_iphonesubinfo_parcel(iphonesubinfo_parcel_restricted()),
            None
        );
        assert_eq!(parse_iphonesubinfo_parcel(""), None);
        assert_eq!(parse_iphonesubinfo_parcel("Result: Parcel(\n)\n"), None);
    }

    #[test]
    fn iphonesubinfo_parcel_rejects_wrong_digit_runs() {
        // Una cadena de 5 dígitos no es un IMEI.
        let short = concat!(
            "Result: Parcel(\n",
            "  0x00000000: 00000000 00000005 00320031 00340033 '........1.2.3.4.'\n",
            "  0x00000010: 00000035 00000000 00000000 00000000 '5.......'\n",
            ")\n",
        );
        assert_eq!(parse_iphonesubinfo_parcel(short), None);
        // Una ristra de 17 dígitos tampoco: más larga que un IMEI.
        let long = concat!(
            "Result: Parcel(\n",
            "  0x00000000: 00000000 00000011 00320031 00340033 '........1.2.3.4.'\n",
            "  0x00000010: 00360035 00380037 00300039 00320031 '5.6.7.8.9.0.1.2.'\n",
            "  0x00000020: 00340033 00360035 00000037 00000000 '3.4.5.6.7...'\n",
            ")\n",
        );
        assert_eq!(parse_iphonesubinfo_parcel(long), None);
    }

    #[test]
    fn root_detection_signals() {
        let props = parse_getprop("[ro.build.tags]: [release-keys]\n");
        // Sin su y con release-keys: no detectado.
        assert_eq!(detect_root(&props, ""), "not detected");
        assert_eq!(detect_root(&props, "\n"), "not detected");
        // su encontrado: se muestra la ruta.
        assert_eq!(
            detect_root(&props, "/system/xbin/su\n"),
            "su found at /system/xbin/su"
        );
        // test-keys sin su: también es señal.
        let test_keys = parse_getprop("[ro.build.tags]: [test-keys]\n");
        assert_eq!(detect_root(&test_keys, ""), "test-keys build");
        // Ambas señales a la vez.
        assert_eq!(
            detect_root(&test_keys, "/system/bin/su\n"),
            "su found at /system/bin/su; test-keys build"
        );
    }

    /// Sesión MTK falsa con los valores del A125U1 real por COM23
    /// (2026-11-23): hw 0x0766, target config 0x000000E5, ME ID
    /// 0ccc6a3c94c1b4d47ed941eb9e9d31d0.
    struct FakeInfoSession {
        chip: crate::mtk::ChipInfo,
        me_id: Vec<u8>,
        soc_id: [u8; 32],
        fail_chip_info: bool,
    }

    impl FakeInfoSession {
        fn a125u1() -> Self {
            Self {
                chip: crate::mtk::ChipInfo {
                    hw_code: 0x0766,
                    hw_sub_code: 0x0000,
                    hw_sw_sub_code: 0x8A00,
                    hw_ver: 0xCA00,
                    sw_ver: 0x0000,
                    target_config: Some(crate::mtk::TargetConfig::from_raw(0x0000_00E5)),
                    brom_version: Some(0x05),
                    preloader_version: Some(0xFE),
                },
                me_id: vec![
                    0x0c, 0xcc, 0x6a, 0x3c, 0x94, 0xc1, 0xb4, 0xd4, 0x7e, 0xd9, 0x41, 0xeb,
                    0x9e, 0x9d, 0x31, 0xd0,
                ],
                soc_id: [
                    0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b,
                    0x2c, 0x2d, 0x2e, 0x2f, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37,
                    0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f,
                ],
                fail_chip_info: false,
            }
        }
    }

    impl MtkInfoSession for FakeInfoSession {
        fn device_mode(&self) -> DeviceMode {
            DeviceMode::Brom
        }

        fn chip_info(&mut self) -> Result<crate::mtk::ChipInfo, ChannelError> {
            if self.fail_chip_info {
                return Err(ChannelError::Protocol("chip_info falló".to_string()));
            }
            Ok(self.chip.clone())
        }

        fn hw_code(&mut self) -> Result<u16, ChannelError> {
            Ok(self.chip.hw_code)
        }

        fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
            Ok((self.chip.hw_sw_sub_code, self.chip.hw_ver, self.chip.sw_ver))
        }

        fn target_config(&mut self) -> Result<crate::mtk::TargetConfig, ChannelError> {
            self.chip
                .target_config
                .ok_or_else(|| ChannelError::Protocol("sin target config".to_string()))
        }

        fn brom_version(&mut self) -> Result<u8, ChannelError> {
            self.chip
                .brom_version
                .ok_or_else(|| ChannelError::Protocol("sin brom version".to_string()))
        }

        fn preloader_version(&mut self) -> Result<u8, ChannelError> {
            self.chip
                .preloader_version
                .ok_or_else(|| ChannelError::Protocol("sin preloader version".to_string()))
        }

        fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
            Ok(self.me_id.clone())
        }

        fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
            Ok(self.soc_id)
        }
    }

    #[test]
    fn read_mtk_info_builds_device_info_block() {
        let mut session = FakeInfoSession::a125u1();
        let info = read_mtk_info(&mut session).expect("read_mtk_info");
        assert_eq!(info.mode, DeviceMode::Brom);
        assert_eq!(info.hw_code, Some(0x0766));
        assert_eq!(info.chip.as_deref(), Some("MT6765"));
        let shown = info.display();
        assert!(shown.contains("mode: BROM"), "display:\n{shown}");
        assert!(shown.contains("chip: MT6765"), "display:\n{shown}");
        assert!(
            shown.contains("chip pid: Helio A25/G25/P22/G35/P35"),
            "display:\n{shown}"
        );
        assert!(shown.contains("chip uid: cervino"), "display:\n{shown}");
        assert!(
            shown.contains("chip version: CHIP_VER_E1"),
            "display:\n{shown}"
        );
        assert!(
            shown.contains("hw_sw_ver sub code: 0x8a00"),
            "display:\n{shown}"
        );
        assert!(
            shown.contains("me id: 0ccc6a3c94c1b4d47ed941eb9e9d31d0"),
            "display:\n{shown}"
        );
        assert!(
            shown.contains(
                "soc id: 202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f"
            ),
            "display:\n{shown}"
        );
        assert!(
            shown.contains("target config: 0x000000e5"),
            "display:\n{shown}"
        );
        assert!(
            shown.contains("MemRead, MemWrite, CacheOp"),
            "display:\n{shown}"
        );
        assert!(
            shown.contains("device requires SLA/DAA"),
            "display:\n{shown}"
        );
    }

    #[test]
    fn read_mtk_info_falls_back_to_individual_calls() {
        let mut session = FakeInfoSession::a125u1();
        session.fail_chip_info = true;
        let info = read_mtk_info(&mut session).expect("read_mtk_info");
        assert_eq!(info.hw_code, Some(0x0766));
        assert_eq!(info.chip.as_deref(), Some("MT6765"));
        assert!(
            info.warnings.iter().any(|w| w.starts_with("chip_info:")),
            "warnings: {:?}",
            info.warnings
        );
        let shown = info.display();
        assert!(
            shown.contains("me id: 0ccc6a3c94c1b4d47ed941eb9e9d31d0"),
            "display:\n{shown}"
        );
    }
}
