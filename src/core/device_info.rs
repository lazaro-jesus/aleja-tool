//! Información del equipo (solo lectura): un lector por modo, todos
//! sobre las sesiones que ya existen en el proyecto. Este módulo no
//! abre equipos, no escribe nada, no cambia ningún estado y no
//! flashea: solo pregunta y anota lo que el equipo contesta. Es el
//! módulo más seguro del proyecto.
//!
//! Un lector por modo (fuente entre paréntesis):
//! - ADB (`AdbConnection::shell`, un `getprop` y parseo de las
//!   líneas `[clave]: [valor]`).
//! - Fastboot (`FastbootConnection::get_var`, un getvar por variable).
//! - MTP (campo `MtpSession.device_info`, ya leído al abrir la
//!   sesión; aquí no se manda nada nuevo).
//! - Samsung en modo MTP (`read_samsung_mtp_info`): el módem AT
//!   primero (`FrpAtSession::open` + `read_at_info`) y fusión
//!   con lo básico de MTP GetDeviceInfo; si no hay módem o está
//!   ocupado, aviso y solo MTP. El listado MTP de archivos no
//!   pasa por aquí: eso sigue siendo solo MTP.
//! - Download/Odin (`OdinSession::dump_pit` + `device_model_code`;
//!   Download no tiene una consulta de info como getvar, así que
//!   el PIT es lo más parecido a un inventario del equipo).
//! - EDL (`SaharaSession::hello_handshake`: versión, modo y
//!   tamaño máximo de paquete del HELLO).
//! - Spreadtrum (`SpdSession::version`, `stage` y `transcode`,
//!   todo leído de la sesión, sin mandar nada nuevo).
//! - MediaTek BROM/Preloader (`BromSession::chip_info` y `me_id`,
//!   con llamadas individuales de reserva si `chip_info` falla).
//! - AT por serie (`FrpAtSession::send`: AT+CGMI, AT+CGMM, AT+CGMR
//!   y AT+CGSN; es el único modo que da el IMEI).
//!
//! Regla de resultados parciales: cada campo que no se puede leer
//! queda en None y suma un aviso; la lectura entera solo falla
//! (Err) si no se pudo leer nada y el error es de transporte.
//! Cada llamada que falla (un getvar, un comando AT, el `dump_pit`)
//! deja su propio aviso con el error. Los campos de `extra` son
//! detalles opcionales: si no vienen, se omiten sin aviso.
//!
//! Límites conocidos:
//! - Odin no tiene consulta de información del equipo: no hay
//!   modelo, serie ni versión por protocolo; solo la versión del
//!   protocolo negociada, el código de modelo (si el equipo lo da)
//!   y el PIT.
//! - La información del modo DA de MediaTek vive en
//!   `mtk/da` (`DaSession.info: Option<DaInfo>`, con la
//!   versión del DA y el BBID) y no se duplica aquí: el DA es una
//!   sesión distinta que se abre tras `jump_da`.
//! - La shell de ADB es v1: no devuelve código de salida. Una
//!   respuesta vacía de `getprop` es un aviso, no un fallo.
//! - El IMEI solo sale por AT (AT+CGSN). Por ADB no hay forma
//!   fiable de leerlo sin permisos de telefonía. Y aun por AT
//!   puede no contestar: en un SM-A505G real el módem contestó
//!   AT+CGMI/CGMM/CGMR pero no AT+CGSN; en ese caso el IMEI
//!   queda en None con su aviso y el resto se lee igual.
//! - En EDL, el chip id (`SaharaSession::chip_id`) necesita el
//!   modo comando de Sahara y queda fuera de este lector: el HELLO
//!   no lo anuncia.
//!
//! `DeviceInfo` (este módulo) no es `nusb::DeviceInfo` (los datos
//! de enumeración USB: VID/PID, interfaces): este es la identidad
//! leída del equipo por su propio protocolo.

use crate::adb::AdbConnection;
use crate::core::bulk_channel::ChannelError;
use crate::fastboot::FastbootConnection;
use crate::mtk::{BromSession, chip_name};
use crate::qualcomm::SaharaSession;
use crate::samsung::{MtpSession, OdinSession};
use crate::samsung::frp::FrpAtSession;
use crate::spreadtrum::SpdSession;
use crate::core::usb_monitor::DeviceMode;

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
    /// IMEI (solo AT: AT+CGSN).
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
    /// Nombre del chip, si se conoce (MediaTek: MT6789...).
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

    /// Una línea legible por campo ("-" si falta), luego los
    /// detalles de `extra` y al final los avisos, si los hay.
    pub fn display(&self) -> String {
        let show = |value: &Option<String>| {
            value.clone().unwrap_or_else(|| "-".to_string())
        };
        let mut out = String::new();
        out.push_str(&format!("mode: {}\n", self.mode.label()));
        out.push_str(&format!("manufacturer: {}\n", show(&self.manufacturer)));
        out.push_str(&format!("model: {}\n", show(&self.model)));
        out.push_str(&format!("serial: {}\n", show(&self.serial)));
        out.push_str(&format!("imei: {}\n", show(&self.imei)));
        out.push_str(&format!("android: {}\n", show(&self.android_version)));
        out.push_str(&format!(
            "sdk: {}\n",
            self.sdk
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string())
        ));
        out.push_str(&format!(
            "bootloader: {}\n",
            show(&self.bootloader_version)
        ));
        out.push_str(&format!("baseband: {}\n", show(&self.baseband_version)));
        out.push_str(&format!(
            "hw code: {}\n",
            self.hw_code
                .map(|value| format!("0x{value:04x}"))
                .unwrap_or_else(|| "-".to_string())
        ));
        out.push_str(&format!("chip: {}\n", show(&self.chip)));
        for (key, value) in &self.extra {
            out.push_str(&format!("{key}: {value}\n"));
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

/// Cierre común de los lectores: si no se leyó nada y hay un error
/// de transporte guardado, la lectura entera falla con ese error;
/// en cualquier otro caso se devuelve lo leído, con sus avisos.
fn finish(
    info: DeviceInfo,
    first_error: Option<ChannelError>,
) -> Result<DeviceInfo, ChannelError> {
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

/// Información por ADB: un `getprop` por shell y parseo de las
/// líneas `[clave]: [valor]`. La shell v1 no da código de salida:
/// una respuesta vacía es un aviso, no un fallo. Solo un error de
/// transporte (la llamada a shell) devuelve Err.
pub fn read_adb_info(conn: &mut AdbConnection) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    let output = conn.shell("getprop")?;
    if output.trim().is_empty() {
        info.warnings
            .push("getprop returned no output".to_string());
        return Ok(info);
    }
    let props = parse_getprop(&output);
    if props.is_empty() {
        info.warnings
            .push("getprop output had no [key]: [value] lines".to_string());
        return Ok(info);
    }
    take_field(
        &mut info.manufacturer,
        &mut info.warnings,
        "manufacturer",
        prop(&props, "ro.product.manufacturer"),
    );
    take_field(
        &mut info.model,
        &mut info.warnings,
        "model",
        prop(&props, "ro.product.model"),
    );
    let serial = prop(&props, "ro.serialno").or_else(|| prop(&props, "ro.boot.serialno"));
    take_field(&mut info.serial, &mut info.warnings, "serial", serial);
    take_field(
        &mut info.android_version,
        &mut info.warnings,
        "android version",
        prop(&props, "ro.build.version.release"),
    );
    match prop(&props, "ro.build.version.sdk") {
        Some(raw) if !raw.trim().is_empty() => match raw.trim().parse::<u32>() {
            Ok(sdk) => info.sdk = Some(sdk),
            Err(_) => {
                info.warnings.push(format!(
                    "could not parse sdk {:?} as a number",
                    raw.trim()
                ));
                info.extra
                    .push(("sdk".to_string(), raw.trim().to_string()));
            }
        },
        _ => info.warnings.push("sdk not available".to_string()),
    }
    take_field(
        &mut info.bootloader_version,
        &mut info.warnings,
        "bootloader version",
        prop(&props, "ro.bootloader"),
    );
    let baseband = prop(&props, "gsm.version.baseband")
        .or_else(|| prop(&props, "ro.build.version.baseband"));
    take_field(
        &mut info.baseband_version,
        &mut info.warnings,
        "baseband version",
        baseband,
    );
    take_extra(&mut info.extra, "device", prop(&props, "ro.product.device"));
    take_extra(&mut info.extra, "brand", prop(&props, "ro.product.brand"));
    take_extra(
        &mut info.extra,
        "fingerprint",
        prop(&props, "ro.build.fingerprint"),
    );
    take_extra(
        &mut info.extra,
        "security patch",
        prop(&props, "ro.build.version.security_patch"),
    );
    take_extra(&mut info.extra, "hardware", prop(&props, "ro.hardware"));
    take_extra(
        &mut info.extra,
        "platform",
        prop(&props, "ro.board.platform"),
    );
    Ok(info)
}

/// Lee una variable Fastboot con getvar: el valor si viene, None
/// con aviso si viene vacío o el getvar falla.
fn fastboot_var(
    conn: &mut FastbootConnection,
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
            note_error(first_error, warnings, &format!("fastboot getvar:{name}"), error);
            None
        }
    }
}

/// Información por Fastboot: un getvar por variable (product,
/// serialno, version, version-bootloader, version-baseband,
/// unlocked, secure). Cada getvar que falla queda en aviso y se
/// sigue con la siguiente; solo si no se leyó nada y hubo un error
/// de transporte devuelve Err.
pub fn read_fastboot_info(
    conn: &mut FastbootConnection,
) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Fastboot);
    let mut first_error: Option<ChannelError> = None;
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "product")
    {
        info.model = Some(value);
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "serialno")
    {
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
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "version")
    {
        info.extra.push(("fastboot version".to_string(), value));
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "unlocked")
    {
        info.extra.push(("unlocked".to_string(), value));
    }
    if let Some(value) = fastboot_var(conn, &mut first_error, &mut info.warnings, "secure")
    {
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
        (!device.vendor_extension_desc.is_empty())
            .then_some(device.vendor_extension_desc.as_str()),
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
    merged.bootloader_version = primary
        .bootloader_version
        .or(fallback.bootloader_version);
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
/// (sobre todo el número de serie, que AT no da).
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
                mtp_info.warnings.push(format!(
                    "modem AT info failed ({error}); MTP info only"
                ));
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

/// Información por Download/Odin: versión del protocolo negociada,
/// soporte LZ4 y tamaño de paquete (campos de la sesión), código
/// de modelo si el equipo lo da y resumen del PIT (número de
/// particiones y sus nombres). Download no tiene getvar: el PIT es
/// lo más parecido a un inventario del equipo.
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
    match session.dump_pit() {
        Ok(pit) => {
            info.extra
                .push(("partitions".to_string(), pit.entries.len().to_string()));
            let names: Vec<&str> = pit
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect();
            info.extra
                .push(("partition names".to_string(), names.join(", ")));
        }
        Err(error) => note_error(&mut first_error, &mut info.warnings, "dump_pit", error),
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
        info.extra.push(("version".to_string(), version.to_string()));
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
    info.extra.push((
        "hw sub code".to_string(),
        format!("0x{:04x}", chip.hw_sub_code),
    ));
    info.extra.push((
        "hw version".to_string(),
        format!("0x{:04x}", chip.hw_ver),
    ));
    info.extra.push((
        "sw version".to_string(),
        format!("0x{:04x}", chip.sw_ver),
    ));
    if let Some(config) = chip.target_config {
        info.extra
            .push(("target config".to_string(), config.display()));
        if config.sla || config.daa {
            info.warnings.push(
                "device requires SLA/DAA (OEM-signed DA needed)".to_string(),
            );
        }
    }
    if let Some(version) = chip.brom_version {
        info.extra.push((
            "brom version".to_string(),
            format!("0x{version:02x}"),
        ));
    }
    if let Some(version) = chip.preloader_version {
        info.extra.push((
            "preloader version".to_string(),
            format!("0x{version:02x}"),
        ));
    }
}

/// Información por MediaTek BROM/Preloader: `chip_info` (hw code,
/// versiones hw/sw, target config con los bits de secure boot, SLA
/// y DAA, y versiones del BROM/Preloader) y el ME ID como detalle
/// en hexadecimal. Si `chip_info` falla se intentan las llamadas
/// individuales (hw_code, hw_sw_ver, target_config, versiones);
/// cada una que falla deja un aviso. Solo si no se leyó nada y
/// hubo un error de transporte devuelve Err.
pub fn read_mtk_info(session: &mut BromSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(session.device().mode);
    let mut first_error: Option<ChannelError> = None;
    match session.chip_info() {
        Ok(chip) => fill_from_chip_info(&mut info, &chip),
        Err(error) => {
            note_error(&mut first_error, &mut info.warnings, "chip_info", error);
            match session.hw_code() {
                Ok(code) => {
                    info.hw_code = Some(code);
                    info.chip = chip_name(code).map(|name| name.to_string());
                }
                Err(error) => {
                    note_error(&mut first_error, &mut info.warnings, "hw_code", error)
                }
            }
            match session.hw_sw_ver() {
                Ok((sub, ver, sw)) => {
                    info.extra.push((
                        "hw sub code".to_string(),
                        format!("0x{sub:04x}"),
                    ));
                    info.extra.push((
                        "hw version".to_string(),
                        format!("0x{ver:04x}"),
                    ));
                    info.extra
                        .push(("sw version".to_string(), format!("0x{sw:04x}")));
                }
                Err(error) => note_error(
                    &mut first_error,
                    &mut info.warnings,
                    "hw_sw_ver",
                    error,
                ),
            }
            match session.target_config() {
                Ok(config) => {
                    info.extra
                        .push(("target config".to_string(), config.display()));
                    if config.sla || config.daa {
                        info.warnings.push(
                            "device requires SLA/DAA (OEM-signed DA needed)".to_string(),
                        );
                    }
                }
                Err(error) => note_error(
                    &mut first_error,
                    &mut info.warnings,
                    "target_config",
                    error,
                ),
            }
            match session.brom_version() {
                Ok(version) => info.extra.push((
                    "brom version".to_string(),
                    format!("0x{version:02x}"),
                )),
                Err(error) => note_error(
                    &mut first_error,
                    &mut info.warnings,
                    "brom_version",
                    error,
                ),
            }
            match session.preloader_version() {
                Ok(version) => info.extra.push((
                    "preloader version".to_string(),
                    format!("0x{version:02x}"),
                )),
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
    finish(info, first_error)
}

/// Valor de una respuesta AT: quita el eco del comando, las líneas
/// OK/ERROR y las vacías; si la línea trae prefijo "+CMD: ", quita
/// el prefijo. Devuelve la primera línea que queda.
fn at_value(reply: &str, command: &str) -> Option<String> {
    for line in reply.lines() {
        let line = line.trim();
        if line.is_empty() || line == "OK" || line == "ERROR" || line == command {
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
            if !result.success {
                if result.reply.trim().is_empty() {
                    // El módem no contestó nada (ni OK ni ERROR):
                    // pasa con AT+CGSN en algunos módems Samsung.
                    warnings.push(format!("{command} failed: no reply from modem"));
                } else {
                    warnings.push(format!("{command} failed: {}", result.reply.trim()));
                }
                return None;
            }
            match at_value(&result.reply, command) {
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
/// firmware) y AT+CGSN (IMEI). Cada comando es independiente: si
/// uno falla queda en aviso y se sigue con el siguiente. Solo si
/// los cuatro fallan por transporte devuelve Err. El AT+CGSN
/// devuelve el IMEI en la mayoría de módems; algunos devuelven el
/// IMEISV (16 dígitos) y se guarda tal cual.
pub fn read_at_info(session: &mut FrpAtSession) -> Result<DeviceInfo, ChannelError> {
    let mut info = DeviceInfo::new(DeviceMode::Serial);
    let mut first_error: Option<ChannelError> = None;
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+CGMI",
    ) {
        info.manufacturer = Some(value);
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+CGMM",
    ) {
        info.model = Some(value);
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+CGMR",
    ) {
        info.extra.push(("firmware revision".to_string(), value));
    }
    if let Some(value) = at_query(
        session,
        &mut first_error,
        &mut info.warnings,
        "AT+CGSN",
    ) {
        info.imei = Some(value);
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
        let keys: Vec<&str> = merged
            .extra
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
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
    fn at_value_returns_none_without_a_value() {
        // Solo eco y OK: el comando no trajo valor.
        assert_eq!(at_value("AT+CGSN\r\nOK\r\n", "AT+CGSN"), None);
        // Sin respuesta: tampoco hay valor.
        assert_eq!(at_value("", "AT+CGSN"), None);
        // ERROR: tampoco.
        assert_eq!(at_value("AT+CGSN\r\nERROR\r\n", "AT+CGSN"), None);
    }
}
