use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::DeviceMode;
use crate::mtk::MtkInfoSession;

use crate::adb::device_info::{
    csc_carrier, detect_root, fill_adb_info, november_2026_patch_verdict, parse_getprop,
    parse_iphonesubinfo_parcel, read_adb_info,
};
use crate::adb::transport::AdbShell;
use super::at::{
    at_value, has_same_software_version, is_valid_imei, last_reply_line,
    parse_devconinfo, parse_svcifpgm, parse_sysscope, parse_versname,
};
use crate::core::device::warn_on_close_error;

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
/// protocolo y detalles de la sesión, sin PIT) sin campos de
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
/// reinicia: `read_odin_info` no manda nada nuevo tras el
/// inicio de sesión (0x64/0x00 y 0x64/0x05, ya enviados por
/// `begin`); solo anota los campos de la sesión (versión del
/// protocolo, soporte LZ4 y tamaño de paquete) y el modelo
/// por DVIF si el equipo lo dio antes del handshake. El modelo
/// sale solo del campo MODEL de la cadena DVIF: nunca se pide
/// por protocolo. No manda el volcado del PIT (0x65) ni el
/// cierre con reinicio (0x67).
/// Sin el PIT, la info tampoco trae "partitions" ni
/// "partition names": eso es el respaldo del PIT, acción
/// aparte. Sesión falsa (transporte falso de Odin).
#[test]
fn read_odin_info_reads_no_pit_and_sends_no_reboot() {
    let replies = vec![
        odin_response(0x64, (2 << 16) | 0x8000),
        odin_response(0x64, 0),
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
    // Solo los campos de la sesión negociada en `begin`:
    // protocolo 2 (con LZ4, bit 0x8000) y paquete de 1 MiB.
    assert!(
        info.extra
            .iter()
            .any(|(key, value)| key == "odin protocol version" && value == "2"),
        "extras: {:?}",
        info.extra
    );
    assert!(
        info.extra
            .iter()
            .any(|(key, value)| key == "lz4" && value == "supported"),
        "extras: {:?}",
        info.extra
    );
    assert!(
        info.extra
            .iter()
            .any(|(key, value)| key == "packet size" && value == "1048576 bytes"),
        "extras: {:?}",
        info.extra
    );
    // Sin DVIF el equipo no dio modelo: no se inventa ninguno.
    assert_eq!(info.model, None);
    // Solo inicio (0x64/0x00, 0x64/0x05): nada de PIT (0x65)
    // ni de cierre (0x67), y nada más: `read_odin_info` no
    // manda ningún comando nuevo.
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
    assert_eq!(sent, vec![(0x64, 0x00), (0x64, 0x05)]);
}

/// El fallo de cierre de la sesión Odin queda como aviso
/// en la info leída, no se traga en silencio: un cierre
/// que falla no debe dejar un resultado aparentemente
/// limpio.
#[test]
fn close_error_is_a_warning_not_a_silent_success() {
    let info = DeviceInfo::new(DeviceMode::DownloadMode);
    let warned = warn_on_close_error(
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
    let ok = warn_on_close_error(clean, Ok(()));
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
    // respuestas no llevan espacio tras los dos puntos, así
    // que at_value parte por ':' y devuelve solo el valor
    // ("3,12", no la línea entera); los parsers toleran
    // ambas formas.
    assert_eq!(
        at_value(
            "AT+VERSNAME=3,2,3\r\n+VERSNAME:3,12\r\nOK\r\n",
            "AT+VERSNAME=3,2,3"
        )
        .as_deref(),
        Some("3,12")
    );
    assert_eq!(
        at_value(
            "AT+SVCIFPGM=1,4\r\n+SVCIFPGM:1,4,UNLOCK,OK\r\nOK\r\n",
            "AT+SVCIFPGM=1,4"
        )
        .as_deref(),
        Some("1,4,UNLOCK,OK")
    );
    assert_eq!(
        at_value(
            "AT+SYSSCOPE=1,0\r\n+SYSSCOPE:1,NORMAL\r\nOK\r\n",
            "AT+SYSSCOPE=1,0"
        )
        .as_deref(),
        Some("1,NORMAL")
    );
}

#[test]
fn at_value_parses_prefixed_line_without_space() {
    // Un módem que contesta sin espacio tras los dos puntos:
    // el valor es el IMEI, no la línea entera.
    assert_eq!(
        at_value("AT+CGSN\r\n+CGSN:354462102486010\r\nOK\r\n", "AT+CGSN").as_deref(),
        Some("354462102486010")
    );
    assert_eq!(
        at_value("AT+CGSN\r\n+CGSN: 354462102486010\r\nOK\r\n", "AT+CGSN").as_deref(),
        Some("354462102486010")
    );
}

#[test]
fn is_valid_imei_accepts_14_to_16_digits() {
    assert!(is_valid_imei("35446210248601"));
    assert!(is_valid_imei("354462102486010"));
    assert!(is_valid_imei("3544621024860101"));
    assert!(!is_valid_imei("3544621024860"));
    assert!(!is_valid_imei("35446210248601012"));
    assert!(!is_valid_imei("35446210248601A"));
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
fn imei_values_must_be_14_to_16_ascii_digits() {
    // 14 dígitos: IMEI sin el dígito de control, que algunos
    // módems devuelven por AT+CGSN (el Parcel de ADB también
    // acepta 14-16).
    assert!(is_valid_imei("35446210248601"));
    assert!(is_valid_imei("354462102486010"));
    assert!(is_valid_imei("3544621024860101"));
    assert!(!is_valid_imei("+CME Error:PACM(AP),NOT_ALLOWED_CRO"));
    assert!(!is_valid_imei("3544621024860"));
    assert!(!is_valid_imei("35446210248601012"));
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
        "[ro.product.cpu.abi]: [arm64-v8a]\n",
        "[gsm.sim.state]: [READY]\n",
        "[gsm.operator.alpha]: [T-Mobile]\n",
        "[gsm.operator.numeric]: [310260]\n",
        "[ro.hardware]: [exynos7885]\n",
        "[gsm.version.baseband]: [A205USQS9CWB1]\n",
        "[ro.build.version.release]: [10]\n",
        "[ro.build.version.sdk]: [29]\n",
        "[ro.build.flavor]: [a20ue-user]\n",
        "[ro.build.version.security_patch]: [2023-02-01]\n",
        "[ro.vendor.build.security_patch]: [2023-02-01]\n",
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
    assert_eq!(extra("cpu abi"), Some("arm64-v8a"));
    assert_eq!(extra("flavor"), Some("a20ue-user"));
    assert_eq!(extra("security patch"), Some("2023-02-01"));
    assert_eq!(extra("vendor security patch"), Some("2023-02-01"));
    assert_eq!(
        extra("november 2026 patch"),
        Some(
            "No trae el parche de noviembre de 2026 (plataforma 2023-02-01 < 2026-11-01; fabricante 2023-02-01 < 2026-11-05)"
        )
    );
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
    assert!(
        shown.contains("vendor security patch: 2023-02-01"),
        "display:\n{shown}"
    );
    assert!(shown.contains("cpu abi: arm64-v8a"), "display:\n{shown}");
    assert!(
        shown.contains("november 2026 patch: No trae el parche de noviembre de 2026"),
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
        "vendor security patch",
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

#[test]
fn csc_carrier_maps_verified_us_carriers() {
    assert_eq!(csc_carrier("XAU"), Some("AT&T (EE. UU.)"));
    assert_eq!(csc_carrier("TMB"), Some("T-Mobile (EE. UU.)"));
    assert_eq!(csc_carrier("TMK"), Some("T-Mobile (EE. UU.)"));
    assert_eq!(csc_carrier("VZW"), Some("Verizon (EE. UU.)"));
    assert_eq!(csc_carrier("USC"), Some("US Cellular (EE. UU.)"));
    assert_eq!(csc_carrier("ZZZ"), None);
    assert_eq!(csc_carrier(""), None);
}

#[test]
fn adb_info_network_locked_xau_shows_carrier_note() {
    let props = parse_getprop(
        "[gsm.sim.state]: [NETWORK_LOCKED]\n[ro.csc.sales_code]: [XAU]\n[ro.product.model]: [SM-A156U]\n",
    );
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    fill_adb_info(&mut info, &props);
    let extra = |key: &str| {
        info.extra
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(extra("sales code"), Some("XAU"));
    let note = extra("network lock").expect("network lock note");
    assert!(note.contains("AT&T (EE. UU.)"), "note: {note}");
    assert!(note.contains("CSC XAU"), "note: {note}");
    assert!(note.contains("#7465625*638*#"), "note: {note}");
    let shown = info.display();
    assert!(
        shown.contains("network lock: Bloqueado por red"),
        "display:\n{shown}"
    );
}

#[test]
fn adb_info_network_locked_unknown_csc_shows_generic_note() {
    let props = parse_getprop(
        "[gsm.sim.state]: [NETWORK_LOCKED]\n[ro.csc.sales_code]: [ZZZ]\n[ro.product.model]: [SM-A156U]\n",
    );
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    fill_adb_info(&mut info, &props);
    let note = info
        .extra
        .iter()
        .find(|(name, _)| name == "network lock")
        .map(|(_, value)| value.as_str())
        .expect("network lock note");
    assert!(note.contains("Bloqueado por red"), "note: {note}");
    assert!(note.contains("CSC ZZZ"), "note: {note}");
    assert!(!note.contains("AT&T"), "note: {note}");
}

#[test]
fn adb_info_ready_sim_has_no_network_lock_note() {
    let props = parse_getprop(
        "[gsm.sim.state]: [READY]\n[ro.csc.sales_code]: [XAU]\n[ro.product.model]: [SM-A156U]\n",
    );
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    fill_adb_info(&mut info, &props);
    assert_eq!(
        info.extra
            .iter()
            .find(|(name, _)| name == "sales code")
            .map(|(_, value)| value.as_str()),
        Some("XAU")
    );
    assert!(
        !info.extra.iter().any(|(name, _)| name == "network lock"),
        "extras: {:?}",
        info.extra
    );
}

#[test]
fn adb_info_dual_sim_locked_slot_shows_network_lock_note() {
    // Dual-SIM: la primera SIM bloqueada por red y la segunda
    // ausente; la comparación exacta con "NETWORK_LOCKED" no
    // lo vería.
    for state in ["NETWORK_LOCKED,ABSENT", "READY,NETWORK_LOCKED"] {
        let props = parse_getprop(&format!(
            "[gsm.sim.state]: [{state}]\n[ro.csc.sales_code]: [XAU]\n[ro.product.model]: [SM-A156U]\n",
        ));
        let mut info = DeviceInfo::new(DeviceMode::Adb);
        fill_adb_info(&mut info, &props);
        let note = info
            .extra
            .iter()
            .find(|(name, _)| name == "network lock")
            .map(|(_, value)| value.as_str())
            .expect("network lock note");
        assert!(note.contains("AT&T (EE. UU.)"), "state {state}, note: {note}");
    }
}

/// Shell falsa para read_adb_info: contesta getprop, el
/// iphonesubinfo vacío y el sondeo de root con salida vacía.
struct StubShell {
    commands: Vec<String>,
}

impl AdbShell for StubShell {
    fn shell(&mut self, command: &str) -> Result<String, ChannelError> {
        self.commands.push(command.to_string());
        match command {
            "getprop" => Ok("[ro.build.tags]: [release-keys]\n".to_string()),
            "service call iphonesubinfo 1" => Ok(String::new()),
            "command -v su || true" => Ok(String::new()),
            other => Err(ChannelError::Protocol(format!(
                "comando no esperado en el stub: {other}"
            ))),
        }
    }

    fn shell_with_timeout(
        &mut self,
        command: &str,
        _timeout: std::time::Duration,
    ) -> Result<String, ChannelError> {
        self.shell(command)
    }
}

#[test]
fn read_adb_info_root_check_reports_not_detected_without_warning() {
    // Sin su, el sondeo no debe fallar (el adb moderno propaga
    // el código de salida): la salida vacía es "not detected",
    // no un aviso de "root check failed".
    let mut shell = StubShell {
        commands: Vec::new(),
    };
    let info = read_adb_info(&mut shell).unwrap();
    assert!(
        shell
            .commands
            .iter()
            .any(|command| command == "command -v su || true"),
        "comandos: {:?}",
        shell.commands
    );
    assert!(
        !shell.commands.iter().any(|command| command == "which su"),
        "comandos: {:?}",
        shell.commands
    );
    assert_eq!(
        info.extra
            .iter()
            .find(|(name, _)| name == "root")
            .map(|(_, value)| value.as_str()),
        Some("not detected")
    );
    assert!(
        info.warnings.iter().all(|warning| !warning.contains("root check")),
        "avisos: {:?}",
        info.warnings
    );
}

#[test]
fn november_2026_patch_verdict_both_reach() {
    assert_eq!(
        november_2026_patch_verdict(Some("2026-11-01"), Some("2026-11-05")),
        "Trae el parche de noviembre de 2026"
    );
    assert_eq!(
        november_2026_patch_verdict(Some("2026-12-01"), Some("2026-12-05")),
        "Trae el parche de noviembre de 2026"
    );
}

#[test]
fn november_2026_patch_verdict_short_platform() {
    assert_eq!(
        november_2026_patch_verdict(Some("2026-10-01"), Some("2026-11-05")),
        "No trae el parche de noviembre de 2026 (plataforma 2026-10-01 < 2026-11-01)"
    );
}

#[test]
fn november_2026_patch_verdict_short_vendor() {
    assert_eq!(
        november_2026_patch_verdict(Some("2026-11-01"), Some("2026-10-05")),
        "No trae el parche de noviembre de 2026 (fabricante 2026-10-05 < 2026-11-05)"
    );
}

#[test]
fn november_2026_patch_verdict_missing_date_is_short() {
    assert_eq!(
        november_2026_patch_verdict(Some("2026-11-01"), None),
        "No trae el parche de noviembre de 2026 (fabricante no disponible)"
    );
    assert_eq!(
        november_2026_patch_verdict(None, Some("2026-11-05")),
        "No trae el parche de noviembre de 2026 (plataforma no disponible)"
    );
}

#[test]
fn november_2026_patch_verdict_malformed_date_does_not_count() {
    assert_eq!(
        november_2026_patch_verdict(Some("2026-11"), Some("2026-11-05")),
        "No trae el parche de noviembre de 2026 (plataforma 2026-11 < 2026-11-01)"
    );
    assert_eq!(
        november_2026_patch_verdict(Some("noviembre"), Some("2026-11-05")),
        "No trae el parche de noviembre de 2026 (plataforma noviembre < 2026-11-01)"
    );
}

#[test]
fn adb_info_november_patch_verdict_appears_with_either_date() {
    let props = parse_getprop(
        "[ro.build.version.security_patch]: [2026-11-01]\n[ro.vendor.build.security_patch]: [2026-11-05]\n[ro.product.model]: [SM-S938U]\n",
    );
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    fill_adb_info(&mut info, &props);
    let verdict = info
        .extra
        .iter()
        .find(|(name, _)| name == "november 2026 patch")
        .map(|(_, value)| value.as_str());
    assert_eq!(verdict, Some("Trae el parche de noviembre de 2026"));
    // Con solo la fecha de plataforma, el veredicto aparece
    // y señala la del fabricante como no disponible.
    let props = parse_getprop(
        "[ro.build.version.security_patch]: [2026-11-01]\n[ro.product.model]: [SM-S938U]\n",
    );
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    fill_adb_info(&mut info, &props);
    let verdict = info
        .extra
        .iter()
        .find(|(name, _)| name == "november 2026 patch")
        .map(|(_, value)| value.as_str());
    assert_eq!(
        verdict,
        Some("No trae el parche de noviembre de 2026 (fabricante no disponible)")
    );
    // Sin ninguna fecha no hay veredicto: nada que juzgar.
    let props = parse_getprop("[ro.product.model]: [SM-S938U]\n");
    let mut info = DeviceInfo::new(DeviceMode::Adb);
    fill_adb_info(&mut info, &props);
    assert!(
        !info
            .extra
            .iter()
            .any(|(name, _)| name == "november 2026 patch"),
        "extras: {:?}",
        info.extra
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

#[test]
fn unlocked_from_securestate_maps_motorola_states() {
    // El Motorola kansas (MT6835) contesta `securestate:
    // flashing_unlocked` porque `getvar unlocked` no existe.
    assert_eq!(
        fastboot::unlocked_from_securestate("flashing_unlocked"),
        Some("yes")
    );
    assert_eq!(
        fastboot::unlocked_from_securestate("flashing_locked"),
        Some("no")
    );
    // Cualquier otro valor no se interpreta: no inventar.
    assert_eq!(fastboot::unlocked_from_securestate(""), None);
    assert_eq!(fastboot::unlocked_from_securestate("unknown"), None);
    assert_eq!(fastboot::unlocked_from_securestate("not found"), None);
    assert_eq!(
        fastboot::unlocked_from_securestate(" flashing_unlocked "),
        Some("yes")
    );
}
