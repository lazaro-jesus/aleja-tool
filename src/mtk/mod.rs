// mtk/mod.rs — MediaTek BROM / Preloader, con Rust y nusb 0.2.9
//
// Qué hace:
// - BromSession: abre el transporte bulk del puerto CDC-ACM del
//   BROM/Preloader, hace el handshake de sincronización, identifica
//   el chip (HW code, versiones, target config, ME ID) y sube un
//   Download Agent (SEND_DA) para luego saltar a él (JUMP_DA).
// - No implementa el protocolo del DA una vez arranca (legacy /
//   XFlash V5 / XML V6): eso es otro módulo, encima de este.
// - No implementa SLA ni DAA: necesitan claves del OEM. Si el
//   target config dice SLA o DAA, send_da() devuelve error claro
//   en vez de intentarlo a ciegas.
//
// Transporte:
// - El BROM/Preloader se ve como un puerto serie CDC-ACM ("MediaTek
//   USB Port"), pero mtkclient habla con él por USB bulk directo
//   (pyusb, endpoints EP_IN/EP_OUT de la interfaz de datos CDC),
//   no por el puerto COM. Este módulo hace lo mismo con nusb: busca
//   la interfaz de datos CDC (clase 0x0A) y usa sus endpoints bulk.
// - En Windows, si el driver VCOM de MediaTek tiene el equipo,
//   claim_interface() falla: hace falta WinUSB (Zadig) o el filtro
//   UsbDk, igual que con ADB. La alternativa es el camino por
//   puerto COM (SerialClass en mtkclient): mtk/brom_serial.rs
//   (BromSerialSession) habla el mismo protocolo por el puerto COM
//   con serialport 4.10.1 a 115200 8N1, sin tocar el driver USB.
//   El protocolo vive una sola vez en BromProto (abajo), sobre el
//   trait BromTransport: el camino USB y el serie solo cambian el
//   transporte.
// - mtkclient además hace SET_LINE_CODING (921600 8N1) y
//   SET_CONTROL_LINE_STATE por control transfer antes del sync.
//   Aquí NO se hace: Ultron lo degrada a aviso cuando no está
//   disponible y hay implementaciones que funcionan solo con bulk.
//   TODO: añadirlo cuando se confirme la API de control transfers
//   de nusb en este proyecto.
//
// Protocolo (fuentes: bkerler/mtkclient, mt6572-mainline/da-boot,
// arzam16/empty-sixty-five, UltronTool docs/PROTOCOL.md §12,
// blog.r0rt1z2.com "Exploiting MediaTek's Download Agent"):
// - Sync: 4 bytes 0xA0 0x0A 0x50 0x05, enviados DE UNO EN UNO, cada
//   uno con su eco invertido (0x5F 0xF5 0xAF 0xFA). Si se mandan los
//   4 juntos en un solo paquete, el BROM trata el 0x0A como un
//   comando nuevo y todo lo demás sale basura.
// - Comandos de un byte, respuestas big-endian. El eco depende del
//   TRANSPORTE, no solo del modo: por USB en modo BROM el opcode NO
//   se ecoa (verificado en MT6789 y en da-boot); por SERIE (UART) el
//   equipo SÍ ecoa cada opcode en BROM y en Preloader (verificado en
//   MT6765 por COM23, 2026-11-23: sin consumir el eco, chip_info
//   leyó hw code 0xFD07 en vez de 0x0766; mtkclient Port.mtk_cmd y
//   Penumbra PlProtocol::echo lo esperan siempre). En modo Preloader
//   por USB el preloader SÍ ecoa cada comando (download.c:
//   usbdl_put_byte(cmd), salvo GET_BL_VER). Por eso cada sesión lleva
//   el flag command_echo según su transporte y modo, y se puede
//   cambiar a mano.
// - Excepción: GET_BROM_VER (0xFF) y GET_PRELOADER_VER (0xFE) NO
//   llevan eco en ningún transporte ni modo: su único byte de
//   respuesta es la versión (0xFE en modo BROM = identidad, como
//   hacen mtkclient get_blver/get_bromver y Penumbra get_br_ver/
//   get_bl_ver). Por eso brom_version() y preloader_version() no
//   consumen eco nunca.
// - GET_HW_CODE 0xFD -> hwcode u16 + hw_sub_code u16 (mtkclient
//   llama al segundo "hwver"; da-boot lo trata como status que
//   debe ser 0: en la práctica suele ser 0, aquí se devuelve tal
//   cual y no se rechaza).
// - SEND_DA 0xD7: dirección/tamaño/sig_len en BE u32 con eco,
//   status u16 (0x1D0D = SLA bloqueado), datos en trozos del tamaño
//   de paquete del endpoint con ZLP cada 0x2000 bytes y uno final,
//   checksum XOR de palabras LE u16 enviado como BE u16, y al final
//   el equipo devuelve su checksum u16 + status u16.
// - JUMP_DA 0xD5: dirección BE u32 con eco + status u16.
//
// Límites honestos:
// - Chips nuevos con bootrom parcheado (MT6781, MT6789, MT6855,
//   MT6886, MT6895, MT6983, MT8985...) usan el protocolo V6 con un
//   loader: este módulo solo cubre el BROM/Preloader clásico.
// - El DA va firmado por chip (DAA): sin el DA correcto y firmado
//   para ese SoC, el BROM lo rechaza. Este módulo no sortea eso.
// - Compila: `cargo check` y `cargo build` pasan; la prueba con
//   un equipo real está pendiente.
// - La capa del DA (mtk/da) toma MtkChannel (nusb, rusb o serie):
//   la sesión serie entrega su canal como MtkChannel::Serial, así
//   que la DA corre por serie igual que por USB (a 115200, lenta).

pub mod bcb;
pub mod brom_serial;
pub mod da;
pub mod da_chain;
pub mod devices;
pub mod handshake;
#[allow(dead_code)]
pub mod lk_patch;
pub mod patch_misc;
pub mod procedures;
pub mod rusb_channel;
pub mod seccfg_chain;
pub mod transport_detect;

// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use bcb::{build_bcb_wipe_data, BCB_LEN};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use brom_serial::{BromSerialCandidate, BromSerialSession, SerialChannel};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use patch_misc::{
    patch_misc_wipe_data, plan_patch_misc, PatchMiscError, PatchMiscOptions, PatchMiscOutcome,
    PatchMiscPlan,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use devices::{embedded_devices, find_by_hw_code, find_by_model_code, MtkDevice};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use procedures::{MtkEraseMode, MtkProcedure, ProcedureFiles};
pub use rusb_channel::RusbChannel;
pub use transport_detect::{
    detect_mtk_transport, find_mtk_serial_port, wait_for_mtk_port, MtkTransport,
    MTK_PORT_WAIT_TIMEOUT,
};
use transport_detect::gather_driver_facts;

use std::time::{Duration, Instant};

use nusb::{DeviceInfo, MaybeFuture};

use crate::core::bulk_channel::{BulkChannel, ChannelError, DEFAULT_TIMEOUT};
use crate::core::cancel::{cancel_requested, sleep_or_cancel};
use crate::core::port_wait::PortAppearance;
use crate::core::usb_monitor::{list_devices, DeviceMode, UsbDevice};

use handshake::{
    check_handshake_deadline, check_handshake_not_cancelled, handshake_no_answer_error,
    HANDSHAKE_TOTAL_TIMEOUT,
};

/// VID de MediaTek.
pub const MTK_VENDOR_ID: u16 = 0x0e8d;
/// PID del BROM.
// PID del BROM (protocolo MTK): se conserva para el reconocimiento de transporte.
#[allow(dead_code)]
pub const MTK_PID_BROM: u16 = 0x0003;
/// PID del Preloader (el habitual).
// PID del Preloader (protocolo MTK): se conserva para el reconocimiento de transporte.
#[allow(dead_code)]
pub const MTK_PID_PRELOADER: u16 = 0x2000;
/// PID alternativo del Preloader.
// PID alternativo del Preloader (protocolo MTK): se conserva para el reconocimiento de transporte.
#[allow(dead_code)]
pub const MTK_PID_PRELOADER_ALT: u16 = 0x2001;

/// PIDs que mtkclient identifica como BROM/Preloader. Los 0xD1xx y
/// 0xF200 vienen de mtkclient (Port.py); los dos primeros ya están
/// en la detección de core/usb_monitor.rs.
pub const MTK_BROM_PIDS: &[u16] = &[0x0003, 0xF200, 0xD1E9, 0xD1E2, 0xD1EC, 0xD1DD];
pub const MTK_PRELOADER_PIDS: &[u16] = &[0x2000, 0x2001];

/// Secuencia de sync del handshake: 4 bytes, uno por intercambio.
pub const HANDSHAKE_BYTES: [u8; 4] = [0xA0, 0x0A, 0x50, 0x05];
/// Eco invertido que devuelve el equipo por cada byte del handshake.
pub const HANDSHAKE_ECHO: [u8; 4] = [0x5F, 0xF5, 0xAF, 0xFA];

/// Tiempo máximo por byte del handshake (mtkclient usa 500 ms).
pub const HANDSHAKE_BYTE_TIMEOUT: Duration = Duration::from_millis(500);
/// Intentos del handshake antes de rendirse (Ultron usa 30).
pub const HANDSHAKE_ATTEMPTS: u32 = 30;
/// Tamaño del trozo de subida del DA: se escribe en trozos del
/// tamaño de paquete del endpoint (EP-paced).
pub const DA_ZLP_INTERVAL: usize = 0x2000;

/// Comandos BROM/Preloader de un byte (mtkclient Cmd, da-boot).
pub const CMD_GET_HW_CODE: u8 = 0xFD;
pub const CMD_GET_HW_SW_VER: u8 = 0xFC;
pub const CMD_GET_BROM_VER: u8 = 0xFF;
pub const CMD_GET_PRELOADER_VER: u8 = 0xFE;
pub const CMD_GET_ME_ID: u8 = 0xE1;
/// SOC ID de 32 bytes (Penumbra: GetSocId, verificado en su
/// protocolo; Pandora lo lee antes de cargar la DA).
pub const CMD_GET_SOC_ID: u8 = 0xE7;
pub const CMD_GET_TARGET_CONFIG: u8 = 0xD8;
pub const CMD_SEND_DA: u8 = 0xD7;
pub const CMD_JUMP_DA: u8 = 0xD5;
// Comando BROM (protocolo MTK).
#[allow(dead_code)]
pub const CMD_READ32: u8 = 0xD1;
/// Lectura de 16 bits (modo IoT, p. ej. MT6261).
// Comando BROM (protocolo MTK).
#[allow(dead_code)]
pub const CMD_READ16_A2: u8 = 0xA2;
/// TODO: no implementados, necesitan claves del OEM.
/// Enviar el archivo de autenticación (DAA).
pub const CMD_SEND_AUTH: u8 = 0xE2;
/// Respuesta firmada al reto SLA.
// Comando BROM (protocolo MTK).
#[allow(dead_code)]
pub const CMD_SLA: u8 = 0xE3;

/// Respuestas de un byte del protocolo del DA (legado).
pub const RSP_ACK: u8 = 0x5A;
pub const RSP_NACK: u8 = 0xA5;
pub const RSP_CONT: u8 = 0x69;

/// Bits del target config (GET_TARGET_CONFIG).
pub const TARGET_CONFIG_SBC: u32 = 0x1;
pub const TARGET_CONFIG_SLA: u32 = 0x2;
pub const TARGET_CONFIG_DAA: u32 = 0x4;
/// Bits altos del target config (Penumbra: get_target_config;
/// DFT Pro muestra MEM_READ y MEM_WRITE de aquí).
pub const TARGET_CONFIG_EPP_PARAM: u32 = 0x8;
pub const TARGET_CONFIG_ROOT_CERT: u32 = 0x10;
pub const TARGET_CONFIG_MEM_READ: u32 = 0x20;
pub const TARGET_CONFIG_MEM_WRITE: u32 = 0x40;
pub const TARGET_CONFIG_CACHE_OP: u32 = 0x80;
pub const TARGET_CONFIG_SCTRL_CERT: u32 = 0x100;

/// Status que devuelve SEND_DA cuando el SLA bloquea la subida.
pub const STATUS_SLA_LOCKED: u16 = 0x1D0D;

/// Magic del USBDL del BROM (referencia, mtkclient).
// Magic del USBDL (protocolo MTK, referencia): se conserva.
#[allow(dead_code)]
pub const USBDL_MAGIC: u32 = 0x444C_0000;
/// Registro del HW code, para el camino legacy por lectura directa.
// Registro del HW code (camino legacy por lectura directa): se conserva.
#[allow(dead_code)]
pub const HW_CODE_REGISTER: u32 = 0x8001_0008;

/// Cabecera del fichero DA: 0x6C bytes, con el magic al principio.
pub const DA_HEADER_LEN: usize = 0x6C;
pub const DA_MAGIC_LEGACY: &[u8] = b"MTK_DOWNLOAD_AGENT";
pub const DA_MAGIC_V6: &[u8] = b"MTK_DA_v6";

/// Modo en el que está el equipo MediaTek.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BromMode {
    Brom,
    Preloader,
}

impl BromMode {
    pub fn label(&self) -> &'static str {
        match self {
            BromMode::Brom => "BROM",
            BromMode::Preloader => "Preloader",
        }
    }

    /// Modo según el PID, si es uno conocido de MediaTek.
    pub fn from_pid(pid: u16) -> Option<Self> {
        if MTK_BROM_PIDS.contains(&pid) {
            Some(BromMode::Brom)
        } else if MTK_PRELOADER_PIDS.contains(&pid) {
            Some(BromMode::Preloader)
        } else {
            None
        }
    }
}

impl std::fmt::Display for BromMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label())
    }
}

/// Configuración de seguridad del equipo (GET_TARGET_CONFIG).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetConfig {
    pub raw: u32,
    /// Secure Boot Control: el boot está firmado.
    pub secure_boot: bool,
    /// Serial Link Authorization: hace falta reto firmado.
    pub sla: bool,
    /// Download Agent Authentication: el DA va firmado por chip.
    pub daa: bool,
    /// Parámetros EPP (bit 0x8).
    pub epp_param: bool,
    /// Certificado raíz (bit 0x10).
    pub root_cert: bool,
    /// Lectura de memoria autorizada (bit 0x20; DFT Pro:
    /// SEC_CFG_MEM_READ).
    pub mem_read: bool,
    /// Escritura de memoria autorizada (bit 0x40; DFT Pro:
    /// SEC_CFG_MEM_WRITE).
    pub mem_write: bool,
    /// Operaciones de caché autorizadas (bit 0x80).
    pub cache_op: bool,
    /// Certificado de control seguro (bit 0x100).
    pub sctrl_cert: bool,
}

impl TargetConfig {
    pub fn from_raw(raw: u32) -> Self {
        Self {
            raw,
            secure_boot: raw & TARGET_CONFIG_SBC != 0,
            sla: raw & TARGET_CONFIG_SLA != 0,
            daa: raw & TARGET_CONFIG_DAA != 0,
            epp_param: raw & TARGET_CONFIG_EPP_PARAM != 0,
            root_cert: raw & TARGET_CONFIG_ROOT_CERT != 0,
            mem_read: raw & TARGET_CONFIG_MEM_READ != 0,
            mem_write: raw & TARGET_CONFIG_MEM_WRITE != 0,
            cache_op: raw & TARGET_CONFIG_CACHE_OP != 0,
            sctrl_cert: raw & TARGET_CONFIG_SCTRL_CERT != 0,
        }
    }

    pub fn display(&self) -> String {
        let mut extra = Vec::new();
        if self.epp_param {
            extra.push("EPP");
        }
        if self.root_cert {
            extra.push("RootCert");
        }
        if self.mem_read {
            extra.push("MemRead");
        }
        if self.mem_write {
            extra.push("MemWrite");
        }
        if self.cache_op {
            extra.push("CacheOp");
        }
        if self.sctrl_cert {
            extra.push("SctrlCert");
        }
        let extra = if extra.is_empty() {
            String::new()
        } else {
            format!(", {}", extra.join(", "))
        };
        format!(
            "0x{:08x} (secure boot: {}, SLA: {}, DAA: {}{})",
            self.raw, self.secure_boot, self.sla, self.daa, extra
        )
    }
}

/// Identificación completa del chip.
#[derive(Debug, Clone)]
pub struct ChipInfo {
    /// Código del chip, p. ej. 0x6789 = MT6789.
    pub hw_code: u16,
    /// Segunda palabra de GET_HW_CODE (mtkclient: hwver).
    pub hw_sub_code: u16,
    /// Primera palabra de GET_HW_SW_VER: el sub que Pandora y
    /// AndroidUtility muestran como HW SUB CODE (0x8A00 en el
    /// MT6765). Distinto de `hw_sub_code`, que en el MT6765 es
    /// 0x0000 y antes se descartaba.
    pub hw_sw_sub_code: u16,
    /// De GET_HW_SW_VER.
    pub hw_ver: u16,
    /// De GET_HW_SW_VER.
    pub sw_ver: u16,
    /// De GET_TARGET_CONFIG; None si el equipo no lo devolvió.
    pub target_config: Option<TargetConfig>,
    /// De GET_BROM_VER; None si no se pudo leer.
    pub brom_version: Option<u8>,
    /// De GET_PRELOADER_VER; None si no se pudo leer.
    pub preloader_version: Option<u8>,
}

impl ChipInfo {
    /// Nombre conocido del chip, si está en la tabla. La tabla solo
    /// tiene los códigos verificados en esta sesión; que no salga
    /// no significa que el chip no exista.
    pub fn chip_name(&self) -> Option<&'static str> {
        chip_name(self.hw_code)
    }

    pub fn display(&self) -> String {
        let name = self
            .chip_name()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        let config = self
            .target_config
            .map(|c| format!(", target config {}", c.display()))
            .unwrap_or_default();
        let brom = self
            .brom_version
            .map(|v| format!(", brom ver 0x{v:02x}"))
            .unwrap_or_default();
        let preloader = self
            .preloader_version
            .map(|v| format!(", preloader ver 0x{v:02x}"))
            .unwrap_or_default();
        let details = chip_details(self.hw_code)
            .map(|d| format!(", pid {} uid {} ver {}", d.pid, d.uid, d.ver))
            .unwrap_or_default();
        format!(
            "hw code 0x{:04x}{} hw_code sub 0x{:04x} hw ver 0x{:04x} sw ver 0x{:04x} hw_sw_ver sub 0x{:04x}{}{}{}{}",
            self.hw_code,
            name,
            self.hw_sub_code,
            self.hw_ver,
            self.sw_ver,
            self.hw_sw_sub_code,
            config,
            brom,
            preloader,
            details
        )
    }
}

/// Nombre del chip para los HW codes verificados en esta sesión.
/// 0x6789 y 0x1296 salen de logs reales de mtkclient/DeepEyeUnlocker;
/// 0x6580, 0x6582, 0x6573 y 0x6250, de empty-sixty-five.
pub fn chip_name(hw_code: u16) -> Option<&'static str> {
    match hw_code {
        0x6789 => Some("MT6789 Helio G99"),
        0x0766 => Some("MT6765"),
        0x1296 => Some("MT6985 Dimensity 9200/9200+"),
        0x6580 => Some("MT6580"),
        0x6582 => Some("MT6582"),
        0x6573 => Some("MT6573"),
        0x6250 => Some("MT6252"),
        _ => None,
    }
}

/// Datos conocidos de un chip (PID, UID y versión), de los logs
/// de herramientas en hardware real. Solo hay datos verificados
/// para el MT6765 (AndroidUtility en el A125U1 y Pandora en el
/// A037U); que no salga no significa que el chip no exista.
pub struct ChipDetails {
    /// Familia comercial, p. ej. "Helio A25/G25/P22/G35/P35".
    pub pid: &'static str,
    /// Nombre interno del silicio, p. ej. "cervino".
    pub uid: &'static str,
    /// Revisión del chip, p. ej. "CHIP_VER_E1".
    pub ver: &'static str,
}

pub fn chip_details(hw_code: u16) -> Option<ChipDetails> {
    match hw_code {
        0x0766 => Some(ChipDetails {
            pid: "Helio A25/G25/P22/G35/P35",
            uid: "cervino",
            ver: "CHIP_VER_E1",
        }),
        _ => None,
    }
}

/// Variante del fichero DA según su magic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaKind {
    /// DA clásico (MTK_AllInOne_DA.bin y compañía).
    Legacy,
    /// DA XML V6 (chips modernos, Dimensity / Helio nuevos).
    V6,
    /// No empieza por un magic conocido.
    Unknown,
}

/// Clasifica un fichero DA por su magic. Para parsear la cabecera
/// completa (0x6C bytes, entradas por SoC y regiones) y elegir la
/// región del hw_code que toca con su dirección de carga y sig_len,
/// usa mtk::da::parse_da_file(). OJO: ningún DA real empieza por
/// "MTK_DA_v6" (todos empiezan por "MTK_DOWNLOAD_AGENT"); el
/// marcador V6 está en el file_id (0x20..0x60). La ruta por chip
/// (damode) es la que manda en la cadena DA; esto es solo el
/// fallback cuando el chip no está en la tabla.
pub fn da_file_kind(data: &[u8]) -> DaKind {
    if data.starts_with(DA_MAGIC_V6) {
        return DaKind::V6;
    }
    if !data.starts_with(DA_MAGIC_LEGACY) {
        return DaKind::Unknown;
    }
    let file_id = data.get(0x20..0x60).unwrap_or(&[]);
    if file_id
        .windows(DA_MAGIC_V6.len())
        .any(|window| window == DA_MAGIC_V6)
    {
        DaKind::V6
    } else {
        DaKind::Legacy
    }
}

/// Checksum de subida del DA: XOR de los datos como palabras
/// little-endian de 16 bits. Si sobra un byte impar, entra como
/// palabra con el byte alto a 0. (Ultron §12, desde mtkclient.)
pub fn da_checksum(data: &[u8]) -> u16 {
    let mut checksum: u16 = 0;
    for pair in data.chunks(2) {
        let word = if pair.len() == 2 {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], 0])
        };
        checksum ^= word;
    }
    checksum
}

/// True si el dispositivo es un MediaTek en BROM o Preloader:
/// VID 0x0e8d y modo detectado, o PID de la lista conocida.
pub fn is_mediatek_device(device: &UsbDevice) -> bool {
    if device.vendor_id != MTK_VENDOR_ID {
        return false;
    }
    matches!(device.mode, DeviceMode::Brom | DeviceMode::Preloader)
        || MTK_BROM_PIDS.contains(&device.product_id)
        || MTK_PRELOADER_PIDS.contains(&device.product_id)
}

/// Dispositivos MediaTek en BROM/Preloader conectados ahora mismo.
pub fn find_mediatek_devices() -> Vec<UsbDevice> {
    list_devices()
        .into_iter()
        .filter(is_mediatek_device)
        .collect()
}

/// Canal MTK (BROM/DA): nusb, rusb o serie, según el driver que
/// la detección reconoció antes de abrir (ver transport_detect.rs).
/// El protocolo (BromProto, DA legacy/XFlash/XML) solo ve el
/// trait BromTransport; el transporte concreto no se filtra a
/// los paneles ni al menú, así que el rediseño MTK por
/// procedimientos podrá usar esta misma sesión sin tocar el
/// transporte. Los métodos inherentes existen para que la capa
/// del DA siga llamando channel.write/read_exact/... como antes
/// (igual que BulkChannel); el trait delega en ellos.
pub enum MtkChannel {
    Nusb(BulkChannel),
    Rusb(RusbChannel),
    Serial(SerialChannel),
}

impl MtkChannel {
    /// Qué transporte lleva (para el log: se ve qué se eligió).
    pub fn transport(&self) -> MtkTransport {
        match self {
            MtkChannel::Nusb(_) => MtkTransport::Nusb,
            MtkChannel::Rusb(_) => MtkTransport::Rusb,
            MtkChannel::Serial(_) => MtkTransport::Serial,
        }
    }

    /// Nombre legible del transporte (para display()).
    pub fn transport_name(&self) -> &'static str {
        self.transport().label()
    }

    /// Aplica el cambio de velocidad del DA pedido para el
    /// canal serie (ver SerialChannel::apply_requested_da_baud):
    /// Some(460800) si cambió, None si no se pidió o si el
    /// transporte no es serie (USB no tiene velocidad serie).
    /// Un intento fallido devuelve el error con el fallback ya
    /// hecho (puerto a 115200).
    pub(crate) fn apply_requested_da_baud(&mut self) -> Result<Option<u32>, ChannelError> {
        match self {
            MtkChannel::Nusb(_) | MtkChannel::Rusb(_) => Ok(None),
            MtkChannel::Serial(channel) => channel.apply_requested_da_baud(),
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        match self {
            MtkChannel::Nusb(channel) => BulkChannel::write(channel, data),
            MtkChannel::Rusb(channel) => BromTransport::write(channel, data),
            MtkChannel::Serial(channel) => BromTransport::write(channel, data),
        }
    }

    fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        match self {
            MtkChannel::Nusb(channel) => BulkChannel::write_timeout(channel, data, timeout),
            MtkChannel::Rusb(channel) => BromTransport::write_timeout(channel, data, timeout),
            MtkChannel::Serial(channel) => {
                BromTransport::write_timeout(channel, data, timeout)
            }
        }
    }

    fn write_zlp(&mut self) -> Result<(), ChannelError> {
        match self {
            MtkChannel::Nusb(channel) => BulkChannel::write_empty_timeout(channel, DEFAULT_TIMEOUT),
            MtkChannel::Rusb(channel) => BromTransport::write_zlp(channel),
            MtkChannel::Serial(channel) => BromTransport::write_zlp(channel),
        }
    }

    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        match self {
            MtkChannel::Nusb(channel) => BulkChannel::read_exact(channel, needed),
            MtkChannel::Rusb(channel) => BromTransport::read_exact(channel, needed),
            MtkChannel::Serial(channel) => BromTransport::read_exact(channel, needed),
        }
    }

    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        match self {
            MtkChannel::Nusb(channel) => {
                BulkChannel::read_exact_timeout(channel, needed, timeout)
            }
            MtkChannel::Rusb(channel) => {
                BromTransport::read_exact_timeout(channel, needed, timeout)
            }
            MtkChannel::Serial(channel) => {
                BromTransport::read_exact_timeout(channel, needed, timeout)
            }
        }
    }

    fn max_packet_size(&self) -> usize {
        match self {
            // BulkChannel lo guarda como campo público, no como
            // método (ver el trait impl de abajo).
            MtkChannel::Nusb(channel) => channel.max_packet_size,
            MtkChannel::Rusb(channel) => BromTransport::max_packet_size(channel),
            MtkChannel::Serial(channel) => BromTransport::max_packet_size(channel),
        }
    }
}

impl BromTransport for MtkChannel {
    // OJO: estas llamadas usan la ruta cualificada al método
    // inherente de MtkChannel, no al del trait: si se llamasen
    // como self.write(...) resolverían igual al inherente por
    // precedencia, pero aquí queda explícito y no hay recursión.
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        MtkChannel::write(self, data)
    }

    fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        MtkChannel::write_timeout(self, data, timeout)
    }

    fn write_zlp(&mut self) -> Result<(), ChannelError> {
        MtkChannel::write_zlp(self)
    }

    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        MtkChannel::read_exact(self, needed)
    }

    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        MtkChannel::read_exact_timeout(self, needed, timeout)
    }

    fn max_packet_size(&self) -> usize {
        MtkChannel::max_packet_size(self)
    }
}

/// Sesión con un equipo MediaTek en BROM o Preloader.
/// Guarda el canal bulk y el modo; el canal se presta solo a esta
/// sesión.
pub struct BromSession {
    channel: MtkChannel,
    device: UsbDevice,
    mode: BromMode,
    /// Si el equipo ecoa cada opcode (Preloader sí, BROM no, según
    /// las fuentes; se puede cambiar con set_command_echo()).
    command_echo: bool,
}

/// Sesión MTK (USB o serie) que puede contestar las lecturas de
/// información del equipo: `chip_info`, ME ID y las llamadas
/// individuales de reserva. `BromSession` (USB) y
/// `BromSerialSession` (COM) la implementan con los mismos
/// métodos; `read_mtk_info` solo depende de ella, así que el
/// mismo lector sirve para los dos transportes sin duplicar
/// la lógica.
pub trait MtkInfoSession {
    /// Modo del equipo como `DeviceMode` (BROM o Preloader).
    /// Es el mismo que `UsbDevice.mode` en el flujo USB: las
    /// dos clasificaciones usan las mismas listas de PID
    /// (`MTK_BROM_PIDS` / `MTK_PRELOADER_PIDS`).
    fn device_mode(&self) -> DeviceMode;
    fn chip_info(&mut self) -> Result<ChipInfo, ChannelError>;
    fn hw_code(&mut self) -> Result<u16, ChannelError>;
    fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError>;
    fn target_config(&mut self) -> Result<TargetConfig, ChannelError>;
    fn brom_version(&mut self) -> Result<u8, ChannelError>;
    fn preloader_version(&mut self) -> Result<u8, ChannelError>;
    fn me_id(&mut self) -> Result<Vec<u8>, ChannelError>;
    fn soc_id(&mut self) -> Result<[u8; 32], ChannelError>;
}

impl MtkInfoSession for BromSession {
    fn device_mode(&self) -> DeviceMode {
        match self.mode() {
            BromMode::Brom => DeviceMode::Brom,
            BromMode::Preloader => DeviceMode::Preloader,
        }
    }

    fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.proto().chip_info()
    }

    fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.proto().hw_code()
    }

    fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.proto().hw_sw_ver()
    }

    fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.proto().target_config()
    }

    fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().brom_version()
    }

    fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().preloader_version()
    }

    fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.proto().me_id()
    }

    fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        self.proto().soc_id()
    }
}

/// Parámetros del handshake de sincronización. La secuencia de
/// bytes es la misma por USB que por serie (A0 0A 50 05 con ecos
/// inversos), pero el resto difiere: ver Port.py, run_handshake
/// (USB) frente a run_serial_handshake + serial_handshake (serie).
pub(crate) struct HandshakeConfig {
    /// Intentos antes de rendirse.
    pub(crate) attempts: u32,
    /// Tiempo máximo por byte del handshake (USB: 500 ms;
    /// serie: 20 ms, como mtkclient).
    pub(crate) byte_timeout: Duration,
    /// Si un eco no coincide, volver al primer byte dentro del
    /// mismo intento (serie, mtkclient) en vez de fallar el
    /// intento (USB).
    pub(crate) restart_on_mismatch: bool,
    /// Pausa entre intentos (serie: 0,1 s como mtkclient;
    /// USB: ninguna).
    pub(crate) retry_delay: Duration,
    /// Tope de bytes de sync por intento cuando se reinicia
    /// (serie: 64; USB: sin tope, el intento falla al primer eco
    /// que no coincide). Sin tope, un equipo que emitiese basura
    /// sin parar reiniciaría el intento para siempre: mtkclient
    /// no lo tiene; aquí es una guarda de seguridad.
    pub(crate) max_bytes_per_attempt: usize,
    /// Plazo máximo total del handshake, desde el primer byte
    /// hasta el último intento (USB: HANDSHAKE_TOTAL_TIMEOUT;
    /// serie: SERIAL_HANDSHAKE_TOTAL_TIMEOUT). Los intentos
    /// solos no bastan: una I/O lenta puede alargar cada intento
    /// mucho más de lo natural (Redmi 12C, 2026-11-30), así que
    /// el plazo corta el handshake aunque queden intentos.
    pub(crate) overall_timeout: Duration,
    /// Etiqueta del puerto/transporte para los errores (p. ej.
    /// "COM283 (serial, 115200 baud 8N1)" o el display() de la
    /// sesión USB): el log debe decir en qué puerto no contestó
    /// el teléfono, no solo que el handshake falló.
    pub(crate) port_label: String,
}

/// El protocolo BROM/Preloader, una sola vez, sobre cualquier
/// transporte. BromSession (USB) y BromSerialSession (serie) son
/// cáscaras finas encima: abren su transporte, guardan el modo y
/// delegan aquí. El comportamiento del camino USB es el mismo de
/// antes: los métodos de BromSession llaman a estos con los
/// parámetros USB de siempre y el mismo orden de operaciones.
pub(crate) struct BromProto<'a> {
    transport: &'a mut dyn BromTransport,
    command_echo: bool,
}

/// Tamaño máximo de un fichero .auth (1 MiB; un auth real son
/// unos pocos KB). Sin el límite, un fichero gigante por error
/// del usuario se cargaría entero en RAM antes de enviarse.
const MAX_AUTH_FILE_BYTES: u64 = 1_048_576;

/// Lee un fichero .auth de disco con límite de tamaño (ver
/// MAX_AUTH_FILE_BYTES). Lo usan la cadena DA de la GUI y la
/// de consola antes de send_auth().
pub(crate) fn read_auth_file(path: &str) -> Result<Vec<u8>, ChannelError> {
    let size = std::fs::metadata(path)
        .map_err(|error| {
            ChannelError::Protocol(format!("cannot stat auth file {path}: {error}"))
        })?
        .len();
    if size > MAX_AUTH_FILE_BYTES {
        return Err(ChannelError::Protocol(format!(
            "auth file too large: {size} bytes (max {MAX_AUTH_FILE_BYTES})"
        )));
    }
    std::fs::read(path).map_err(|error| {
        ChannelError::Protocol(format!("cannot read auth file {path}: {error}"))
    })
}

impl<'a> BromProto<'a> {
    pub(crate) fn new(transport: &'a mut dyn BromTransport, command_echo: bool) -> Self {
        Self {
            transport,
            command_echo,
        }
    }

    /// El handshake, con el número de intentos que se pida.
    /// Cada intento manda los 4 bytes DE UNO EN UNO y espera el eco
    /// invertido de cada uno. Si un intento falla, se drenan los
    /// bytes que queden en el canal antes de reintentar.
    ///
    /// Stop y plazo (lote 2026-11-30, Redmi 12C): el flag de
    /// cancelación se mira entre intentos, entre bytes (ver
    /// handshake_once) y durante la pausa entre intentos, y el
    /// plazo total se mira en los mismos puntos. Sin esto, un
    /// teléfono que no contesta dejaba el job colgado dentro del
    /// handshake y el Stop no lo paraba (40 pulsaciones sin
    /// efecto): cada operación de I/O lleva su propio timeout
    /// (byte_timeout), así que entre dos chequeos solo cabe una
    /// operación acotada. Al cancelar se devuelve Cancelled y
    /// quien llama suelta la sesión, lo que cierra el puerto.
    pub(crate) fn handshake_with_attempts(
        &mut self,
        config: HandshakeConfig,
    ) -> Result<(), ChannelError> {
        let started = Instant::now();
        for _ in 0..config.attempts {
            check_handshake_not_cancelled()?;
            check_handshake_deadline(started, config.overall_timeout, &config.port_label)?;
            match self.handshake_once(&config, started) {
                Ok(()) => return Ok(()),
                Err(_) => {
                    // Si el usuario pulsó Stop mientras una
                    // operación bloqueante por fin volvía, la
                    // cancelación manda sobre el error de I/O:
                    // el log debe decir que se paró, no que el
                    // equipo falló.
                    if cancel_requested() {
                        return Err(ChannelError::Cancelled);
                    }
                    self.drain_stale();
                    if cancel_requested() {
                        return Err(ChannelError::Cancelled);
                    }
                    check_handshake_deadline(
                        started,
                        config.overall_timeout,
                        &config.port_label,
                    )?;
                    // Pausa en trozos cortos (como wait_for en
                    // core/port_wait.rs): el Stop no espera a que
                    // acabe la pausa entera.
                    if !config.retry_delay.is_zero() && sleep_or_cancel(config.retry_delay)
                    {
                        return Err(ChannelError::Cancelled);
                    }
                }
            }
        }
        Err(handshake_no_answer_error(
            &config.port_label,
            config.attempts,
        ))
    }

    fn handshake_once(
        &mut self,
        config: &HandshakeConfig,
        started: Instant,
    ) -> Result<(), ChannelError> {
        let mut index = 0usize;
        let mut bytes_sent = 0usize;
        while index < HANDSHAKE_BYTES.len() {
            // Stop y plazo entre bytes: un intento puede mandar
            // hasta 64 bytes (serie, con reinicio al fallar un
            // eco), así que mirar solo entre intentos dejaría el
            // Stop esperando todo un intento.
            check_handshake_not_cancelled()?;
            check_handshake_deadline(started, config.overall_timeout, &config.port_label)?;
            let byte = HANDSHAKE_BYTES[index];
            // Un solo byte por transferencia: si se mandan los 4
            // juntos, el BROM trata el 0x0A como un comando nuevo.
            self.transport.write_timeout(&[byte], config.byte_timeout)?;
            let reply = self.transport.read_exact_timeout(1, config.byte_timeout)?;
            if reply[0] != HANDSHAKE_ECHO[index] {
                if config.restart_on_mismatch {
                    // Como mtkclient (run_serial_handshake): el
                    // intento vuelve a empezar desde el primer
                    // byte, sin salir al bucle exterior.
                    bytes_sent += 1;
                    if bytes_sent >= config.max_bytes_per_attempt {
                        return Err(ChannelError::Protocol(format!(
                            "handshake restart limit reached ({bytes_sent} bytes): device keeps answering without the inverted echo"
                        )));
                    }
                    index = 0;
                    continue;
                }
                return Err(ChannelError::Protocol(format!(
                    "handshake echo mismatch on byte {}: sent 0x{:02x}, got 0x{:02x}, expected 0x{:02x}",
                    index, byte, reply[0], HANDSHAKE_ECHO[index]
                )));
            }
            bytes_sent += 1;
            index += 1;
        }
        Ok(())
    }

    /// Lee y descarta los bytes que queden en el canal, con
    /// timeout corto, para dejarlo limpio tras un intento fallido.
    /// Sale antes si el usuario pulsó Stop: no tiene sentido
    /// drenar un canal que se va a soltar.
    fn drain_stale(&mut self) {
        for _ in 0..16 {
            if cancel_requested() {
                return;
            }
            match self
                .transport
                .read_exact_timeout(1, Duration::from_millis(20))
            {
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }

    /// Envía un opcode de un byte y, si el modo lo pide, lee y
    /// verifica su eco.
    fn send_opcode(&mut self, opcode: u8) -> Result<(), ChannelError> {
        self.transport.write(&[opcode])?;
        if self.command_echo {
            let echo = self.transport.read_exact(1)?;
            if echo[0] != opcode {
                return Err(ChannelError::Protocol(format!(
                    "command echo mismatch: sent 0x{opcode:02x}, got 0x{:02x}",
                    echo[0]
                )));
            }
        }
        Ok(())
    }

    /// Envía un opcode de un byte sin leer eco. Solo para
    /// GET_BROM_VER (0xFF) y GET_PRELOADER_VER (0xFE): esos dos
    /// comandos no ecoan en ningún transporte ni modo (su único
    /// byte de respuesta ES la versión); consumir un eco ahí
    /// leería la versión como si fuera eco y la perdería.
    fn send_opcode_no_echo(&mut self, opcode: u8) -> Result<(), ChannelError> {
        self.transport.write(&[opcode])?;
        Ok(())
    }

    /// Lee un u16 big-endian.
    fn read_u16_be(&mut self) -> Result<u16, ChannelError> {
        let bytes = self.transport.read_exact(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    /// Lee un u16 big-endian y exige que sea 0 (status de éxito).
    fn read_status(&mut self) -> Result<(), ChannelError> {
        let status = self.read_u16_be()?;
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "device status error: 0x{status:04x}"
            )));
        }
        Ok(())
    }

    /// Envía un u32 big-endian y verifica su eco (SEND_DA/JUMP_DA).
    fn write_u32_be_echo(&mut self, value: u32) -> Result<(), ChannelError> {
        let bytes = value.to_be_bytes();
        self.transport.write(&bytes)?;
        let echo = self.transport.read_exact(4)?;
        if echo != bytes {
            return Err(ChannelError::Protocol(format!(
                "parameter echo mismatch: sent 0x{value:08x}, got 0x{:02x}{:02x}{:02x}{:02x}",
                echo[0], echo[1], echo[2], echo[3]
            )));
        }
        Ok(())
    }

    /// HW code del chip (GET_HW_CODE 0xFD). Respuesta: hwcode u16
    /// + segunda palabra u16, ambas big-endian.
    pub(crate) fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.send_opcode(CMD_GET_HW_CODE)?;
        let bytes = self.transport.read_exact(4)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    /// HW subcode, HW version y SW version (GET_HW_SW_VER 0xFC).
    /// Respuesta: 4 palabras u16 big-endian; la cuarta es el status
    /// y debe ser 0 (Ultron dice 4 u16; otras fuentes solo listan
    /// las 3 primeras: la cuarta es el status, como en el resto de
    /// comandos).
    pub(crate) fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.send_opcode(CMD_GET_HW_SW_VER)?;
        let bytes = self.transport.read_exact(8)?;
        let sub = u16::from_be_bytes([bytes[0], bytes[1]]);
        let ver = u16::from_be_bytes([bytes[2], bytes[3]]);
        let sw = u16::from_be_bytes([bytes[4], bytes[5]]);
        let status = u16::from_be_bytes([bytes[6], bytes[7]]);
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "GET_HW_SW_VER status error: 0x{status:04x}"
            )));
        }
        Ok((sub, ver, sw))
    }

    /// Identificación completa: HW code, versiones y, si el equipo
    /// las da, target config y versiones del BROM/Preloader.
    pub(crate) fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.send_opcode(CMD_GET_HW_CODE)?;
        let bytes = self.transport.read_exact(4)?;
        let hw_code = u16::from_be_bytes([bytes[0], bytes[1]]);
        let hw_sub_code = u16::from_be_bytes([bytes[2], bytes[3]]);
        let (hw_sw_sub_code, hw_ver, sw_ver) = match self.hw_sw_ver() {
            Ok((sub, ver, sw)) => (sub, ver, sw),
            Err(_) => (0, 0, 0),
        };
        let target_config = self.target_config().ok();
        let brom_version = self.brom_version().ok();
        let preloader_version = self.preloader_version().ok();
        Ok(ChipInfo {
            hw_code,
            hw_sub_code,
            hw_sw_sub_code,
            hw_ver,
            sw_ver,
            target_config,
            brom_version,
            preloader_version,
        })
    }

    /// Target config (GET_TARGET_CONFIG 0xD8): u32 big-endian con los
    /// bits SBC/SLA/DAA + status u16 que debe ser 0.
    pub(crate) fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.send_opcode(CMD_GET_TARGET_CONFIG)?;
        let bytes = self.transport.read_exact(6)?;
        let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let status = u16::from_be_bytes([bytes[4], bytes[5]]);
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "GET_TARGET_CONFIG status error: 0x{status:04x}"
            )));
        }
        Ok(TargetConfig::from_raw(raw))
    }

    /// ME ID (GET_ME_ID 0xE1): longitud u32 big-endian, N bytes de
    /// identificador y status u16 que debe ser 0. Solo en equipos
    /// modernos; en legacy no existe.
    pub(crate) fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.send_opcode(CMD_GET_ME_ID)?;
        let len_bytes = self.transport.read_exact(4)?;
        let len = u32::from_be_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]]);
        if len as usize > 1024 {
            return Err(ChannelError::Protocol(format!(
                "ME ID length out of range: {len}"
            )));
        }
        let id = self.transport.read_exact(len as usize)?;
        self.read_status()?;
        Ok(id)
    }

    /// SOC ID (GET_SOC_ID 0xE7): longitud u32 big-endian, 32 bytes
    /// de identificador y status u16 que debe ser 0. Con eco, como
    /// GET_ME_ID (Penumbra: core/src/preloader/protocol.rs).
    pub(crate) fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        self.send_opcode(CMD_GET_SOC_ID)?;
        let len_bytes = self.transport.read_exact(4)?;
        let len = u32::from_be_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]]);
        if len != 32 {
            return Err(ChannelError::Protocol(format!(
                "SOC ID length out of range: {len}"
            )));
        }
        let bytes = self.transport.read_exact(32)?;
        let mut id = [0u8; 32];
        id.copy_from_slice(&bytes);
        self.read_status()?;
        Ok(id)
    }

    /// Versión del BROM (GET_BROM_VER 0xFF): 1 byte. Si devuelve
    /// 0xFF, el equipo está en modo Preloader, no BROM. Sin eco:
    /// el comando de versión no ecoa en ningún transporte ni modo.
    pub(crate) fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.send_opcode_no_echo(CMD_GET_BROM_VER)?;
        let bytes = self.transport.read_exact(1)?;
        Ok(bytes[0])
    }

    /// Versión del Preloader (GET_PRELOADER_VER 0xFE): 1 byte. Si
    /// devuelve 0xFE, el equipo está en modo BROM, no Preloader.
    /// Sin eco, como brom_version().
    pub(crate) fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.send_opcode_no_echo(CMD_GET_PRELOADER_VER)?;
        let bytes = self.transport.read_exact(1)?;
        Ok(bytes[0])
    }

    /// Lee dwords de 32 bits de la memoria del equipo (READ32 0xD1):
    /// dirección y cantidad como u32 big-endian, y devuelve los
    /// valores como u32 big-endian.
    ///
    /// Flujo verificado contra mtkclient (mtk_preloader.py `read`):
    /// opcode con eco, dirección y cantidad con eco (BE u32),
    /// status u16 antes de los datos, datos, y status u16 final.
    /// Los dos status deben ser 0, como en el resto de comandos
    /// BROM de este archivo; mtkclient acepta cualquier status
    /// <= 0xFF, así que si el hardware devuelve un status pequeño
    /// distinto de cero, este es el primer sitio que hay que
    /// revisar. El flujo mínimo anterior (sin eco de parámetros
    /// ni status, tomado de da-boot) leía los ecos como si fueran
    /// datos y por eso no podía funcionar en serie.
// Lectura de 32 bits por BROM (protocolo MTK): sin verificar en hardware; se conserva.
#[allow(dead_code)]
    pub(crate) fn read32(&mut self, address: u32, dwords: u32) -> Result<Vec<u32>, ChannelError> {
        if dwords == 0 {
            return Ok(Vec::new());
        }
        self.send_opcode(CMD_READ32)?;
        self.write_u32_be_echo(address)?;
        self.write_u32_be_echo(dwords)?;
        self.read_status()?;
        let bytes = self.transport.read_exact(dwords as usize * 4)?;
        let mut out = Vec::with_capacity(dwords as usize);
        for word in bytes.chunks_exact(4) {
            out.push(u32::from_be_bytes([word[0], word[1], word[2], word[3]]));
        }
        self.read_status()?;
        Ok(out)
    }

    /// Envía el archivo de autenticación (SEND_AUTH 0xE2) al
    /// BROM. Debe llamarse ANTES de send_da() si el
    /// target_config tiene DAA activo: sin auth previo el BROM
    /// rechaza la DA con el status final 0x7017
    /// (DAA_Security_Error).
    ///
    /// Flujo (mtkclient, mtk_preloader.py send_auth): opcode
    /// 0xE2 con eco, tamaño del fichero BE u32 con eco, status
    /// intermedio u16 (se sigue solo si es < 0xFF), los bytes del
    /// fichero (con un 0x00 de relleno si la longitud es impar),
    /// ZLP, pausa de 35 ms, palabra CRC u16 (se lee y se descarta)
    /// y status final u16 (0x00-0xFF = aceptado). Un status
    /// mayor (p. ej. 0x7017) significa que el fichero no es
    /// válido para este equipo.
    /// Las dos lecturas intermedias son obligatorias: el BROM las
    /// manda siempre y si no se leen el flujo queda desalineado 4
    /// bytes — en hardware (2026-11-24) eso rompía el eco del
    /// 0xD7 de send_da con 0x1e/0x1d. El eco de la longitud quedó
    /// verificado en ese mismo hardware (el auth fue aceptado).
    pub(crate) fn send_auth(&mut self, auth_data: &[u8]) -> Result<(), ChannelError> {
        if auth_data.is_empty() {
            return Err(ChannelError::Protocol("empty auth file".to_string()));
        }
        // mtkclient rellena con un 0x00 si la longitud es impar;
        // el tamaño enviado es el del fichero ya rellenado.
        let mut data = auth_data.to_vec();
        if data.len() % 2 == 1 {
            data.push(0);
        }
        self.send_opcode(CMD_SEND_AUTH)?;
        let len = u32::try_from(data.len()).map_err(|_| {
            ChannelError::Protocol(format!(
                "auth file too large: {} bytes",
                data.len()
            ))
        })?;
        self.write_u32_be_echo(len)?;
        // Status intermedio: el BROM lo manda antes de recibir
        // los datos; solo se sigue si es < 0xFF (mtkclient).
        let status = self.read_u16_be()?;
        if status >= 0xFF {
            return Err(ChannelError::Auth(format!(
                "SEND_AUTH refused before upload with status 0x{status:04x}"
            )));
        }
        self.transport.write(&data)?;
        self.transport.write_zlp()?;
        std::thread::sleep(Duration::from_millis(35));
        // Palabra CRC del BROM: se lee y se descarta (mtkclient
        // la ignora); sin esta lectura el flujo queda desalineado
        // y el eco del 0xD7 de send_da lee bytes viejos.
        let _crc = self.read_u16_be()?;
        let status = self.read_u16_be()?;
        if status > 0xFF {
            return Err(ChannelError::Auth(format!(
                "SEND_AUTH failed with status 0x{status:04x}"
            )));
        }
        Ok(())
    }

    /// Sube un Download Agent (SEND_DA 0xD7).
    ///
    /// `address` es la dirección de carga en SRAM/DRAM y `sig_len`
    /// la longitud de la firma que va al final de los datos (0 si el
    /// DA no va firmado). Ambos salen del fichero DA: extrae la
    /// región que toca para este hw_code con
    /// mtk::da::parse_da_file().
    /// `da` son los bytes ya extraídos de esa región, no el fichero
    /// entero.
    ///
    /// Flujo verificado (Ultron §12, da-boot, DeepEyeUnlocker):
    /// opcode, dirección/tamaño/sig_len BE u32 con eco, status u16
    /// (0x1D0D = SLA bloqueado), datos en trozos del tamaño de
    /// paquete con ZLP cada 0x2000 bytes y uno final, checksum XOR
    /// de palabras LE u16 como BE u16, y al final el equipo devuelve
    /// su checksum u16 + status u16.
    /// Nota: DeepEyeUnlocker documenta la respuesta final como
    /// 0x5A 0xA5 (ACK/NACK); aquí se sigue a da-boot/Ultron (u16
    /// checksum + u16 status). Si en un chip la respuesta final es
    /// distinta, este es el primer sitio que hay que revisar.
    /// En serie no hay ZLP (el transporte lo ignora) y el trozo es
    /// de 512 bytes; el resto del flujo es idéntico, porque
    /// mtkclient usa la misma abstracción (usbread/usbwrite) para
    /// los dos transportes.
    pub(crate) fn send_da(
        &mut self,
        address: u32,
        da: &[u8],
        sig_len: u32,
    ) -> Result<(), ChannelError> {
        if da.is_empty() {
            return Err(ChannelError::Protocol("empty DA".to_string()));
        }
        if sig_len as usize > da.len() {
            return Err(ChannelError::Protocol(format!(
                "DA signature length {sig_len} exceeds DA size {}",
                da.len()
            )));
        }
        // Si el equipo tiene SLA/DAA, la subida se rechaza con el
        // status 0x1D0D de abajo. Quien llama puede leer antes el
        // target_config() para avisar sin subir nada.
        self.send_opcode(CMD_SEND_DA)?;
        self.write_u32_be_echo(address)?;
        self.write_u32_be_echo(da.len() as u32)?;
        self.write_u32_be_echo(sig_len)?;
        let status = self.read_u16_be()?;
        if status == STATUS_SLA_LOCKED {
            return Err(ChannelError::Auth(
                "SEND_DA refused: SLA locked (0x1D0D), needs signed auth".to_string(),
            ));
        }
        if status != 0 {
            return Err(ChannelError::Protocol(format!(
                "SEND_DA header status error: 0x{status:04x}"
            )));
        }
        // Subida: trozos del tamaño de paquete del transporte, ZLP
        // cada 0x2000 bytes acumulados y un ZLP final (en serie el
        // ZLP no hace nada: no hay paquetes que delimitar).
        let mut since_zlp: usize = 0;
        for chunk in da.chunks(self.transport.max_packet_size()) {
            self.transport.write(chunk)?;
            since_zlp += chunk.len();
            if since_zlp >= DA_ZLP_INTERVAL {
                self.transport.write_zlp()?;
                since_zlp = 0;
            }
        }
        self.transport.write_zlp()?;
        // Checksum y respuesta final del equipo.
        let checksum = da_checksum(da);
        self.transport.write(&checksum.to_be_bytes())?;
        let reply = self.transport.read_exact(4)?;
        let device_checksum = u16::from_be_bytes([reply[0], reply[1]]);
        let final_status = u16::from_be_bytes([reply[2], reply[3]]);
        if device_checksum != checksum {
            return Err(ChannelError::Protocol(format!(
                "SEND_DA checksum mismatch: device 0x{device_checksum:04x}, expected 0x{checksum:04x}"
            )));
        }
        if final_status != 0 {
            return Err(ChannelError::Protocol(format!(
                "SEND_DA final status error: 0x{final_status:04x}"
            )));
        }
        Ok(())
    }

    /// Salta a ejecutar el DA subido (JUMP_DA 0xD5): dirección BE
    /// u32 con eco + status u16. Tras esto el equipo ya no habla el
    /// protocolo BROM: habla el protocolo del DA (DA1Setup con sync
    /// 0xC0 y luego legacy/XFlash/XML según el DA, en mtk/da/).
    /// El canal se entrega con into_channel().
    pub(crate) fn jump_da(&mut self, address: u32) -> Result<(), ChannelError> {
        self.send_opcode(CMD_JUMP_DA)?;
        self.write_u32_be_echo(address)?;
        self.read_status()?;
        Ok(())
    }
}

// Sesión BROM: métodos de la superficie del protocolo.
#[allow(dead_code)]
impl BromSession {
    /// Abre el transporte bulk del equipo. No hace el handshake:
    /// llama a handshake() después. Falla con WrongMode si el
    /// equipo no es BROM/Preloader.
    ///
    /// El transporte se RECONOCE antes de abrir (decisión del
    /// usuario, 2026-11-22): WinUSB -> nusb, filtro libusb-win32
    /// -> rusb, puerto COM (VCOM) -> serie. Nada de probar nusb
    /// y reintentar con rusb si falla. Si el equipo va por COM,
    /// esta sesión USB no lo abre: el error dice qué puerto COM
    /// es y que toca el flujo BROM por serie.
    pub fn open(info: &DeviceInfo) -> Result<Self, ChannelError> {
        let device = UsbDevice::from_info(info);
        let mode = BromMode::from_pid(device.product_id).ok_or_else(|| {
            ChannelError::WrongMode(format!(
                "expected MediaTek BROM/Preloader, got {:04x}:{:04x} mode={}",
                device.vendor_id, device.product_id, device.mode
            ))
        })?;
        // La interfaz que lleva los datos es la de datos CDC
        // (0x0A, 0x00, 0x00); si el BROM expone una interfaz
        // vendor-specific sin clase fija, vale cualquier interfaz
        // con un par bulk IN + OUT (ver open_interface_matching
        // en core/bulk_channel.rs; el canal rusb aplica el mismo
        // criterio sobre los descriptores de libusb).
        let channel = match detect_mtk_transport(device.vendor_id, device.product_id)? {
            MtkTransport::Nusb => MtkChannel::Nusb(BulkChannel::open_interface_matching_any_bulk(
                info,
                "no CDC data interface found",
                |class, subclass, protocol| (class, subclass, protocol) == (0x0a, 0x00, 0x00),
            )?),
            MtkTransport::Rusb => MtkChannel::Rusb(RusbChannel::open(
                device.vendor_id,
                device.product_id,
                // nusb no expone el número de bus como u8 (solo
                // bus_id() como texto y device_address()): si el
                // texto es un número se usa como filtro de bus;
                // si no, solo VID/PID + dirección (suficiente en
                // la práctica: dos MTK iguales a la vez es raro).
                info.bus_id().parse::<u8>().ok(),
                Some(info.device_address()),
            )?),
            MtkTransport::Serial => {
                let facts =
                    transport_detect::gather_driver_facts(device.vendor_id, device.product_id);
                let com = facts
                    .com_port
                    .map(|port| format!(" ({port})"))
                    .unwrap_or_default();
                return Err(ChannelError::WrongMode(format!(
                    "MTK device [{:04x}:{:04x}] is on the VCOM serial driver{com}: use the MTK BROM over COM flow (serial), not USB",
                    device.vendor_id, device.product_id
                )));
            }
        };
        // Regla SOLO para USB: el Preloader ecoa cada comando
        // (download.c); el BROM por USB no (verificado en MT6789 y
        // en da-boot). Por serie la regla es otra (ver
        // brom_serial.rs: el equipo ecoa siempre). Se puede cambiar
        // a mano si un chip se comporta distinto.
        let command_echo = mode == BromMode::Preloader;
        Ok(Self {
            channel,
            device,
            mode,
            command_echo,
        })
    }

    /// Abre el primer MediaTek en BROM/Preloader conectado.
    pub fn open_first() -> Result<Self, ChannelError> {
        let devices = find_mediatek_devices();
        let device = devices.into_iter().next().ok_or_else(|| {
            ChannelError::NotFound("no MediaTek BROM/Preloader device found".to_string())
        })?;
        let info = crate::core::usb_monitor::find_device_info(device.id)
            .ok_or_else(|| ChannelError::NotFound("device disappeared".to_string()))?;
        Self::open(&info)
    }

    pub fn mode(&self) -> BromMode {
        self.mode
    }

    pub fn device(&self) -> &UsbDevice {
        &self.device
    }

    /// Entrega el canal de esta sesión, para seguir hablando con
    /// el equipo tras jump_da(): el DA corre en el equipo y habla
    /// por el mismo canal (nusb o rusb, el que se reconoció al
    /// abrir). Consume la sesión.
    pub fn into_channel(self) -> MtkChannel {
        self.channel
    }

    /// Cambia el comportamiento del eco de comandos. Úsalo si un
    /// chip ecoa (o no ecoa) distinto de lo esperado: el primer
    /// comando fallaría con echo mismatch y aquí se corrige.
    pub fn set_command_echo(&mut self, echo: bool) {
        self.command_echo = echo;
    }

    pub fn display(&self) -> String {
        format!(
            "MediaTek {} {} [{}]",
            self.mode,
            self.device.display(),
            self.channel.transport_name()
        )
    }

    /// Handshake de sincronización con los reintentos habituales
    /// (30 intentos, drenando bytes viejos entre intentos).
    /// La lógica vive en BromProto; aquí solo van los parámetros
    /// USB (500 ms por byte, sin reinicio al fallar un eco).
    pub fn handshake(&mut self) -> Result<(), ChannelError> {
        self.handshake_with_attempts(HANDSHAKE_ATTEMPTS)
    }

    /// El handshake, con el número de intentos que se pida.
    /// Cada intento manda los 4 bytes DE UNO EN UNO y espera el eco
    /// invertido de cada uno (500 ms por byte). Si un intento falla,
    /// se drenan los bytes que queden en el canal antes de reintentar.
    pub fn handshake_with_attempts(&mut self, attempts: u32) -> Result<(), ChannelError> {
        // La etiqueta se calcula antes de prestar el canal al
        // protocolo: display() y proto() no pueden pedir el
        // préstamo a la vez.
        let port_label = self.display();
        self.proto().handshake_with_attempts(HandshakeConfig {
            attempts,
            byte_timeout: HANDSHAKE_BYTE_TIMEOUT,
            restart_on_mismatch: false,
            retry_delay: Duration::from_millis(0),
            max_bytes_per_attempt: usize::MAX,
            overall_timeout: HANDSHAKE_TOTAL_TIMEOUT,
            port_label,
        })
    }

    /// El protocolo sobre este canal, con el eco de comandos de
    /// esta sesión. Todos los comandos de abajo delegan aquí.
    fn proto(&mut self) -> BromProto<'_> {
        BromProto::new(&mut self.channel, self.command_echo)
    }

    /// HW code del chip (GET_HW_CODE 0xFD). Respuesta: hwcode u16
    /// + segunda palabra u16, ambas big-endian.
    pub fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.proto().hw_code()
    }

    /// HW subcode, HW version y SW version (GET_HW_SW_VER 0xFC).
    /// Respuesta: 4 palabras u16 big-endian; la cuarta es el status
    /// y debe ser 0 (Ultron dice 4 u16; otras fuentes solo listan
    /// las 3 primeras: la cuarta es el status, como en el resto de
    /// comandos).
    pub fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.proto().hw_sw_ver()
    }

    /// Identificación completa: HW code, versiones y, si el equipo
    /// las da, target config y versiones del BROM/Preloader.
    pub fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.proto().chip_info()
    }

    /// Target config (GET_TARGET_CONFIG 0xD8): u32 big-endian con los
    /// bits SBC/SLA/DAA + status u16 que debe ser 0.
    pub fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.proto().target_config()
    }

    /// ME ID (GET_ME_ID 0xE1): longitud u32 big-endian, N bytes de
    /// identificador y status u16 que debe ser 0. Solo en equipos
    /// modernos; en legacy no existe.
    pub fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.proto().me_id()
    }

    /// Versión del BROM (GET_BROM_VER 0xFF): 1 byte. Si devuelve
    /// 0xFF, el equipo está en modo Preloader, no BROM.
    pub fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().brom_version()
    }

    /// Versión del Preloader (GET_PRELOADER_VER 0xFE): 1 byte. Si
    /// devuelve 0xFE, el equipo está en modo BROM, no Preloader.
    pub fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().preloader_version()
    }

    /// Lee dwords de 32 bits de la memoria del equipo (READ32 0xD1):
    /// dirección y cantidad como u32 big-endian, y devuelve los
    /// valores como u32 big-endian.
    /// TODO: verificar en hardware que los parámetros no llevan eco
    /// y que no hay status final; las fuentes consultadas no lo
    /// dicen y aquí se asume el flujo mínimo (da-boot).
    pub fn read32(&mut self, address: u32, dwords: u32) -> Result<Vec<u32>, ChannelError> {
        self.proto().read32(address, dwords)
    }

    /// Sube un Download Agent (SEND_DA 0xD7).
    ///
    /// `address` es la dirección de carga en SRAM/DRAM y `sig_len`
    /// la longitud de la firma que va al final de los datos (0 si el
    /// DA no va firmado). Ambos salen del fichero DA: extrae la
    /// región que toca para este hw_code con
    /// mtk::da::parse_da_file().
    /// `da` son los bytes ya extraídos de esa región, no el fichero
    /// entero.
    ///
    /// Flujo verificado (Ultron §12, da-boot, DeepEyeUnlocker):
    /// opcode, dirección/tamaño/sig_len BE u32 con eco, status u16
    /// (0x1D0D = SLA bloqueado), datos en trozos del tamaño de
    /// paquete con ZLP cada 0x2000 bytes y uno final, checksum XOR
    /// de palabras LE u16 como BE u16, y al final el equipo devuelve
    /// su checksum u16 + status u16.
    /// Nota: DeepEyeUnlocker documenta la respuesta final como
    /// 0x5A 0xA5 (ACK/NACK); aquí se sigue a da-boot/Ultron (u16
    /// checksum + u16 status). Si en un chip la respuesta final es
    /// distinta, este es el primer sitio que hay que revisar.
    pub fn send_da(&mut self, address: u32, da: &[u8], sig_len: u32) -> Result<(), ChannelError> {
        self.proto().send_da(address, da, sig_len)
    }

    /// Envía el archivo de autenticación (SEND_AUTH 0xE2).
    /// Debe llamarse ANTES de send_da() si el target_config
    /// tiene DAA activo.
    pub fn send_auth(&mut self, auth_data: &[u8]) -> Result<(), ChannelError> {
        self.proto().send_auth(auth_data)
    }

    /// Salta a ejecutar el DA subido (JUMP_DA 0xD5): dirección BE
    /// u32 con eco + status u16. Tras esto el equipo ya no habla el
    /// protocolo BROM: habla el protocolo del DA (DA1Setup con sync
    /// 0xC0 y luego legacy/XFlash/XML según el DA, en mtk/da/).
    /// El canal se entrega con into_channel().
    pub fn jump_da(&mut self, address: u32) -> Result<(), ChannelError> {
        self.proto().jump_da(address)
    }
}

/// Sesión BROM abierta, por USB o por serie: la decide el
/// transporte que la detección reconoció antes de abrir (ver
/// open_mtk_brom). Es el tipo que devuelven TODOS los trabajos
/// MTK (Read Info, subir DA, particiones, borrado, seccfg, en GUI
/// y en consola): ningún job vuelve a decidir el transporte por su
/// cuenta ni a abrir BromSession/BromSerialSession directamente.
/// Los métodos son los mismos que los de las dos sesiones, con las
/// mismas firmas, así que el código que usaba una de ellas no
/// cambia salvo el tipo.
pub enum MtkBromSession {
    Usb(BromSession),
    Serial(BromSerialSession),
}

impl MtkBromSession {
    /// Handshake de sincronización con los reintentos habituales.
    pub fn handshake(&mut self) -> Result<(), ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.handshake(),
            MtkBromSession::Serial(session) => session.handshake(),
        }
    }

    pub fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.chip_info(),
            MtkBromSession::Serial(session) => session.chip_info(),
        }
    }

    pub fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.target_config(),
            MtkBromSession::Serial(session) => session.target_config(),
        }
    }

    pub fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.me_id(),
            MtkBromSession::Serial(session) => session.me_id(),
        }
    }

    pub fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.soc_id(),
            MtkBromSession::Serial(session) => session.soc_id(),
        }
    }

    pub fn brom_version(&mut self) -> Result<u8, ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.brom_version(),
            MtkBromSession::Serial(session) => session.brom_version(),
        }
    }

    pub fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.preloader_version(),
            MtkBromSession::Serial(session) => session.preloader_version(),
        }
    }

    pub fn send_da(&mut self, address: u32, da: &[u8], sig_len: u32) -> Result<(), ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.send_da(address, da, sig_len),
            MtkBromSession::Serial(session) => session.send_da(address, da, sig_len),
        }
    }

    /// Envía el archivo de autenticación (SEND_AUTH 0xE2).
    /// Debe llamarse ANTES de send_da() si el target_config
    /// tiene DAA activo.
    pub fn send_auth(&mut self, auth_data: &[u8]) -> Result<(), ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.send_auth(auth_data),
            MtkBromSession::Serial(session) => session.send_auth(auth_data),
        }
    }

    pub fn jump_da(&mut self, address: u32) -> Result<(), ChannelError> {
        match self {
            MtkBromSession::Usb(session) => session.jump_da(address),
            MtkBromSession::Serial(session) => session.jump_da(address),
        }
    }

    /// Entrega el canal de esta sesión, para seguir hablando con
    /// el equipo tras jump_da(): la DA corre en el equipo y habla
    /// por el mismo transporte. Consume la sesión.
    pub fn into_channel(self) -> MtkChannel {
        match self {
            MtkBromSession::Usb(session) => session.into_channel(),
            MtkBromSession::Serial(session) => session.into_channel(),
        }
    }

    pub fn display(&self) -> String {
        match self {
            MtkBromSession::Usb(session) => session.display(),
            MtkBromSession::Serial(session) => session.display(),
        }
    }

    /// VID/PID USB del equipo, si la sesión va por USB: por
    /// serie (COM) no hay VID/PID y devuelve None. Lo usa el
    /// informe estructurado de fallos (failure_report) para
    /// identificar el equipo que falló sin tocar la sesión.
    pub(crate) fn usb_ids(&self) -> Option<(u16, u16)> {
        match self {
            MtkBromSession::Usb(session) => {
                Some((session.device.vendor_id, session.device.product_id))
            }
            MtkBromSession::Serial(_) => None,
        }
    }
}

impl MtkInfoSession for MtkBromSession {
    fn device_mode(&self) -> DeviceMode {
        let mode = match self {
            MtkBromSession::Usb(session) => session.mode(),
            MtkBromSession::Serial(session) => session.mode(),
        };
        match mode {
            BromMode::Brom => DeviceMode::Brom,
            BromMode::Preloader => DeviceMode::Preloader,
        }
    }

    fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        MtkBromSession::chip_info(self)
    }

    fn hw_code(&mut self) -> Result<u16, ChannelError> {
        match self {
            MtkBromSession::Usb(session) => {
                <BromSession as MtkInfoSession>::hw_code(session)
            }
            MtkBromSession::Serial(session) => {
                <BromSerialSession as MtkInfoSession>::hw_code(session)
            }
        }
    }

    fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        match self {
            MtkBromSession::Usb(session) => {
                <BromSession as MtkInfoSession>::hw_sw_ver(session)
            }
            MtkBromSession::Serial(session) => {
                <BromSerialSession as MtkInfoSession>::hw_sw_ver(session)
            }
        }
    }

    fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        MtkBromSession::target_config(self)
    }

    fn brom_version(&mut self) -> Result<u8, ChannelError> {
        MtkBromSession::brom_version(self)
    }

    fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        MtkBromSession::preloader_version(self)
    }

    fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        MtkBromSession::me_id(self)
    }

    fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        MtkBromSession::soc_id(self)
    }
}

/// Abre la sesión BROM del equipo, por el transporte que la
/// detección reconoció: el ÚNICO punto de entrada para abrir un
/// BROM en todos los trabajos MTK (GUI y consola). Un puerto USB
/// con driver VCOM se abre por serie (su puerto COM sale de los
/// hechos del driver); un puerto serie se abre por nombre.
/// Devuelve la sesión lista para handshake().
pub fn open_mtk_brom(port: PortAppearance) -> Result<MtkBromSession, ChannelError> {
    match port {
        PortAppearance::Usb(device) => {
            let transport = detect_mtk_transport(device.vendor_id, device.product_id)?;
            match transport {
                MtkTransport::Serial => Ok(MtkBromSession::Serial(open_serial_for_device(
                    &device,
                )?)),
                _ => {
                    let Some(info) =
                        crate::core::usb_monitor::find_device_info(device.id)
                    else {
                        return Err(ChannelError::NotFound(format!(
                            "MTK device {} disconnected",
                            device.display()
                        )));
                    };
                    Ok(MtkBromSession::Usb(BromSession::open(&info)?))
                }
            }
        }
        PortAppearance::Serial(port) => Ok(MtkBromSession::Serial(
            BromSerialSession::open_named(&port)?,
        )),
    }
}

/// Abre el puerto serie del equipo USB dado (driver VCOM): por su
/// puerto COM si los hechos del driver lo dan, si no el único
/// puerto serie MTK que haya.
fn open_serial_for_device(device: &UsbDevice) -> Result<BromSerialSession, ChannelError> {
    let facts = gather_driver_facts(device.vendor_id, device.product_id);
    if let Some(port) = facts.com_port {
        match BromSerialSession::open_named(&port) {
            Ok(session) => return Ok(session),
            Err(first) => match BromSerialSession::open() {
                Ok(session) => return Ok(session),
                Err(_) => return Err(first),
            },
        }
    }
    BromSerialSession::open()
}

/// Transporte mínimo que necesita el protocolo BROM/Preloader.
///
/// El protocolo (handshake, comandos de un byte, SEND_DA/JUMP_DA)
/// es el mismo por USB bulk que por puerto serie: solo cambia cómo
/// se mueven los bytes. BromProto (abajo) implementa el protocolo
/// una sola vez sobre este trait; BulkChannel (USB, en
/// core/bulk_channel.rs) y SerialChannel (serie, en brom_serial.rs)
/// son los dos transportes.
///
/// - `write_zlp` en USB manda un paquete vacío; en serie no hay
///   paquetes y es un no-op (mtkclient escribe un búfer vacío).
/// - `max_packet_size` en USB es el del endpoint; en serie es el
///   trozo de escritura de mtkclient (512 bytes).
pub trait BromTransport {
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError>;
    fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError>;
    fn write_zlp(&mut self) -> Result<(), ChannelError>;
    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError>;
    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError>;
    fn max_packet_size(&self) -> usize;
}

impl BromTransport for BulkChannel {
    // OJO: estas llamadas usan la ruta cualificada al método
    // inherente de BulkChannel, no al del trait: si se llamasen
    // como self.write(...) resolverían igual al inherente por
    // precedencia, pero aquí queda explícito y no hay recursión.
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        BulkChannel::write(self, data)
    }

    fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        BulkChannel::write_timeout(self, data, timeout)
    }

    fn write_zlp(&mut self) -> Result<(), ChannelError> {
        BulkChannel::write_empty_timeout(self, DEFAULT_TIMEOUT)
    }

    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        BulkChannel::read_exact(self, needed)
    }

    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        BulkChannel::read_exact_timeout(self, needed, timeout)
    }

    fn max_packet_size(&self) -> usize {
        self.max_packet_size
    }
}

/// El canal bulk USB de BROM/Preloader es MtkChannel: nusb
/// (BulkChannel) o rusb (RusbChannel) según el driver reconocido
/// antes de abrir (ver transport_detect.rs). Se abre con
/// open_interface_matching_any_bulk() para la interfaz de datos
/// CDC (0x0A, 0x00, 0x00), con el respaldo de cualquier interfaz
/// con un par bulk IN + OUT (algunos BROM exponen una interfaz
/// vendor-specific); el canal rusb aplica el mismo criterio sobre
/// los descriptores de libusb. El MtkChannel que había aquí se
/// borró en la consolidación de transportes (2026-11-17) porque
/// duplicaba la apertura y las lecturas/escrituras de BulkChannel;
/// el de ahora no duplica nada: es el enum sobre los dos
/// transportes reales. La lógica de protocolo vive en BromProto,
/// no aquí; la capa del DA toma el mismo MtkChannel con
/// into_channel().

/// Busca el DeviceInfo del primer MediaTek en ese modo.
// Búsqueda del primer equipo MTK en un modo: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn find_first_device_info(mode: BromMode) -> Option<DeviceInfo> {
    match nusb::list_devices().wait() {
        Ok(mut list) => list.find(|info| {
            BromMode::from_pid(info.product_id()) == Some(mode) && info.vendor_id() == MTK_VENDOR_ID
        }),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// ME ID de 16 bytes del equipo falso.
    const FAKE_ME_ID: [u8; 16] = [
        0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D,
        0x1E, 0x1F,
    ];

    /// SOC ID de 32 bytes del equipo falso.
    const FAKE_SOC_ID: [u8; 32] = [
        0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D,
        0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B,
        0x3C, 0x3D, 0x3E, 0x3F,
    ];

    /// Transporte falso que imita un BROM serie (MT6765) que ecoa
    /// cada opcode, salvo GET_BROM_VER (0xFF) y GET_PRELOADER_VER
    /// (0xFE), cuya única respuesta es el byte de versión. Es el
    /// comportamiento verificado en hardware por COM23 el
    /// 2026-11-23 (ver la simulación en el reporte de ese día:
    /// con eco=false reproduce el log real byte a byte).
    /// Para READ32 (0xD1) además sirve status + datos + status
    /// tras el eco de la cantidad, como hace mtkclient; los datos
    /// son 0x10000000 + i por palabra.
    struct FakeEchoBrom {
        rx: VecDeque<u8>,
        read32_stage: u8,
        /// Si se pone, GET_SOC_ID anuncia esta longitud (con 32
        /// bytes de ID detrás) en vez de 32: para probar que
        /// soc_id rechaza longitudes cortas.
        soc_id_short_len: Option<u32>,
        /// Flujo SEND_AUTH: 0 = inactivo, 1 = visto el opcode
        /// 0xE2 (la próxima escritura es la longitud, con eco,
        /// y detrás el status intermedio), 2 = la próxima
        /// escritura son los datos del auth (sin eco; se
        /// contestan la palabra CRC y el status final).
        auth_stage: u8,
        /// Si se pone, SEND_AUTH contesta este status en vez de
        /// 0: para probar que send_auth rechaza un status
        /// distinto de 0 (p. ej. 0x7017).
        auth_status: Option<u16>,
        /// Si se pone, SEND_AUTH contesta este status intermedio
        /// (tras el eco de la longitud) en vez de 0: para probar
        /// que send_auth no sube los datos si es >= 0xFF.
        auth_mid_status: Option<u16>,
        /// Última longitud de auth recibida (con el relleno a par
        /// ya aplicado): para probar que un auth de longitud impar
        /// se envía rellenado.
        last_auth_len: Option<u32>,
        /// Últimos bytes de auth recibidos (con el relleno a par
        /// ya aplicado): para probar que el byte de relleno es
        /// 0x00 y que un fallo del status intermedio no sube nada.
        last_auth_data: Option<Vec<u8>>,
    }

    impl FakeEchoBrom {
        fn new() -> Self {
            Self {
                rx: VecDeque::new(),
                read32_stage: 0,
                soc_id_short_len: None,
                auth_stage: 0,
                auth_status: None,
                auth_mid_status: None,
                last_auth_len: None,
                last_auth_data: None,
            }
        }

        fn response(opcode: u8) -> &'static [u8] {
            match opcode {
                // hwcode 0x0766, subcode 0x0000.
                CMD_GET_HW_CODE => &[0x07, 0x66, 0x00, 0x00],
                // sub 0x8A00, ver 0xCA00, sw 0x0000, status 0.
                CMD_GET_HW_SW_VER => &[0x8A, 0x00, 0xCA, 0x00, 0x00, 0x00, 0x00, 0x00],
                // target config 0x000000E5 (SBC y DAA, sin SLA) + status 0.
                CMD_GET_TARGET_CONFIG => &[0x00, 0x00, 0x00, 0xE5, 0x00, 0x00],
                CMD_GET_BROM_VER => &[0x05],
                CMD_GET_PRELOADER_VER => &[0xFE],
                // longitud 16 + ME ID + status 0.
                CMD_GET_ME_ID => &[
                    0x00, 0x00, 0x00, 0x10, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17,
                    0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F, 0x00, 0x00,
                ],
                // longitud 32 + SOC ID + status 0.
                CMD_GET_SOC_ID => &[
                    0x00, 0x00, 0x00, 0x20, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27,
                    0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33,
                    0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F,
                    0x00, 0x00,
                ],
                _ => &[],
            }
        }
    }

    impl BromTransport for FakeEchoBrom {
        fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
            if data.len() == 1 {
                let opcode = data[0];
                if opcode != CMD_GET_BROM_VER && opcode != CMD_GET_PRELOADER_VER {
                    self.rx.push_back(opcode);
                }
                if opcode == CMD_READ32 {
                    self.read32_stage = 1;
                }
                if opcode == CMD_SEND_AUTH {
                    self.auth_stage = 1;
                }
                if opcode == CMD_GET_SOC_ID {
                    if let Some(short) = self.soc_id_short_len {
                        self.rx.extend(short.to_be_bytes());
                        self.rx.extend([0xAA; 32]);
                        self.rx.extend([0x00, 0x00]);
                    } else {
                        self.rx.extend(Self::response(opcode));
                    }
                } else {
                    self.rx.extend(Self::response(opcode));
                }
            } else if self.auth_stage == 1 {
                // Longitud del auth: eco íntegro, como un
                // parámetro; detrás va el status intermedio (0,
                // o el forzado por el test). La próxima
                // escritura son los datos.
                assert_eq!(data.len(), 4, "la longitud son 4 bytes BE");
                self.last_auth_len = Some(u32::from_be_bytes([
                    data[0], data[1], data[2], data[3],
                ]));
                self.rx.extend(data);
                let mid = self.auth_mid_status.unwrap_or(0);
                self.rx.extend(mid.to_be_bytes());
                self.auth_stage = 2;
            } else if self.auth_stage == 2 {
                // Datos del auth: no se ecoan; el BROM contesta
                // la palabra CRC (0 aquí) y el status final (0,
                // o el forzado por el test).
                self.last_auth_data = Some(data.to_vec());
                self.rx.extend([0x00, 0x00]);
                let status = self.auth_status.unwrap_or(0);
                self.rx.extend(status.to_be_bytes());
                self.auth_stage = 0;
            } else {
                // Parámetros (SEND_DA/JUMP_DA): eco íntegro.
                self.rx.extend(data);
                if self.read32_stage == 1 {
                    self.read32_stage = 2;
                } else if self.read32_stage == 2 {
                    // Segunda palabra de parámetros (cantidad):
                    // tras su eco van status, datos y status final.
                    self.read32_stage = 0;
                    let dwords =
                        u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                    self.rx.extend([0x00, 0x00]);
                    for i in 0..dwords {
                        self.rx.extend((0x1000_0000u32 + i).to_be_bytes());
                    }
                    self.rx.extend([0x00, 0x00]);
                }
            }
            Ok(())
        }

        fn write_timeout(
            &mut self,
            data: &[u8],
            _timeout: Duration,
        ) -> Result<(), ChannelError> {
            self.write(data)
        }

        fn write_zlp(&mut self) -> Result<(), ChannelError> {
            Ok(())
        }

        fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
            if self.rx.len() < needed {
                return Err(ChannelError::Protocol(format!(
                    "short read: got {} of {} bytes",
                    self.rx.len(),
                    needed
                )));
            }
            Ok(self.rx.drain(..needed).collect())
        }

        fn read_exact_timeout(
            &mut self,
            needed: usize,
            _timeout: Duration,
        ) -> Result<Vec<u8>, ChannelError> {
            self.read_exact(needed)
        }

        fn max_packet_size(&self) -> usize {
            512
        }
    }

    #[test]
    fn read32_echoes_params_and_statuses_like_mtkclient() {
        // mtkclient (mtk_preloader.py `read`): eco del opcode,
        // eco de dirección y cantidad, status, datos, status.
        // Cualquier lectura de más o de menos desalinea la cola
        // y los valores salen mal, así que este test fija el flujo.
        let mut fake = FakeEchoBrom::new();
        let mut proto = BromProto::new(&mut fake, true);
        let words = proto.read32(0x1000_0000, 3).expect("read32");
        assert_eq!(words, vec![0x1000_0000, 0x1000_0001, 0x1000_0002]);
        // Sin dwords no se habla con el equipo.
        let empty = proto.read32(0x1000_0000, 0).expect("read32 vacio");
        assert!(empty.is_empty());
    }

    #[test]
    fn send_auth_sends_opcode_length_data_and_status() {
        // SEND_AUTH 0xE2 (mtkclient): eco del opcode, eco de la
        // longitud, status intermedio, datos sin eco, ZLP,
        // palabra CRC y status final 0. Cualquier lectura de más
        // o de menos desalinea la cola y el status sale mal, así
        // que este test fija el flujo.
        let mut fake = FakeEchoBrom::new();
        let mut proto = BromProto::new(&mut fake, true);
        proto
            .send_auth(&[0x01, 0x02, 0x03, 0x04])
            .expect("send_auth");
        // La cola quedó vacía: todo lo que el BROM mandó se leyó.
        assert!(fake.rx.is_empty(), "quedaron bytes sin leer");
    }

    #[test]
    fn send_auth_rejects_empty_auth() {
        let mut fake = FakeEchoBrom::new();
        let mut proto = BromProto::new(&mut fake, true);
        let error = proto.send_auth(&[]).expect_err("empty auth must fail");
        assert!(
            error.to_string().contains("empty auth file"),
            "error inesperado: {error}"
        );
    }

    #[test]
    fn send_auth_reports_nonzero_status() {
        // Un auth no válido para el equipo: el BROM contesta
        // status 0x7017 y send_auth debe fallar con ese valor.
        let mut fake = FakeEchoBrom::new();
        fake.auth_status = Some(0x7017);
        let mut proto = BromProto::new(&mut fake, true);
        let error = proto
            .send_auth(&[0x01, 0x02])
            .expect_err("0x7017 must fail");
        assert!(
            error.to_string().contains("0x7017"),
            "error inesperado: {error}"
        );
    }

    #[test]
    fn send_auth_refuses_when_mid_status_is_error() {
        // Status intermedio >= 0xFF: el BROM no quiere los datos
        // y send_auth debe fallar antes de subir nada.
        let mut fake = FakeEchoBrom::new();
        fake.auth_mid_status = Some(0x1D0C);
        let mut proto = BromProto::new(&mut fake, true);
        let error = proto
            .send_auth(&[0x01, 0x02])
            .expect_err("mid status 0x1D0C must fail");
        assert!(
            error.to_string().contains("0x1d0c"),
            "error inesperado: {error}"
        );
        // No se subió ningún byte del auth.
        assert!(fake.last_auth_data.is_none(), "subió datos pese al fallo");
    }

    #[test]
    fn send_auth_pads_odd_length_auth() {
        // mtkclient rellena con un 0x00 si la longitud es impar;
        // la longitud enviada es la ya rellenada (3 -> 4).
        let mut fake = FakeEchoBrom::new();
        let mut proto = BromProto::new(&mut fake, true);
        proto
            .send_auth(&[0x01, 0x02, 0x03])
            .expect("send_auth impar");
        assert_eq!(fake.last_auth_len, Some(4));
        // El byte de relleno es 0x00.
        assert_eq!(fake.last_auth_data, Some(vec![0x01, 0x02, 0x03, 0x00]));
    }

    #[test]
    fn soc_id_rejects_short_length() {
        // Un equipo que anuncia len < 32: el chequeo antiguo
        // (solo len > 32) leía 32 bytes igual y el status
        // terminaba dentro del ID. Ahora debe fallar antes de
        // leer el identificador.
        let mut fake = FakeEchoBrom::new();
        fake.soc_id_short_len = Some(16);
        let mut proto = BromProto::new(&mut fake, true);
        let error = proto.soc_id().expect_err("len 16 no es un SOC ID");
        assert!(
            matches!(error, ChannelError::Protocol(_)),
            "debe ser error de protocolo"
        );
    }

    #[test]
    fn serial_echo_brom_chip_info_parses_hw_code_0766() {
        let mut fake = FakeEchoBrom::new();
        let mut proto = BromProto::new(&mut fake, true);
        let info = proto.chip_info().expect("chip_info");
        assert_eq!(info.hw_code, 0x0766);
        assert_eq!(info.hw_sub_code, 0x0000);
        assert_eq!(info.hw_sw_sub_code, 0x8A00);
        assert_eq!(info.hw_ver, 0xCA00);
        assert_eq!(info.sw_ver, 0x0000);
        let config = info.target_config.expect("target config");
        assert_eq!(config.raw, 0x0000_00E5);
        assert!(config.secure_boot);
        assert!(!config.sla);
        assert!(config.daa);
        assert_eq!(info.brom_version, Some(0x05));
        assert_eq!(info.preloader_version, Some(0xFE));
        // Misma secuencia que el job serie: chip_info, target_config, me_id, soc_id.
        let standalone = proto.target_config().expect("target config");
        assert_eq!(standalone.raw, 0x0000_00E5);
        let me_id = proto.me_id().expect("me id");
        assert_eq!(me_id, FAKE_ME_ID);
        let soc_id = proto.soc_id().expect("soc id");
        assert_eq!(soc_id, FAKE_SOC_ID);
    }

    #[test]
    fn serial_brom_without_echo_misreads_hw_code_as_fd07() {
        // El log real del A125U1 por COM23 (2026-11-23): sin
        // consumir el eco, el primer byte leído es el opcode y
        // todo lo demás sale desplazado. Este test fija el
        // comportamiento viejo para que el flag no se pierda.
        let mut fake = FakeEchoBrom::new();
        let mut proto = BromProto::new(&mut fake, false);
        let info = proto.chip_info().expect("chip_info");
        assert_eq!(info.hw_code, 0xFD07);
        assert_eq!(info.hw_sub_code, 0x6600);
        assert_eq!(info.hw_ver, 0x8A00);
        assert_eq!(info.sw_ver, 0xCA00);
        assert_eq!(info.target_config.map(|c| c.raw), Some(0x0000_D800));
        assert_eq!(info.brom_version, Some(0xE5));
        assert_eq!(info.preloader_version, Some(0x00));
        let standalone = proto.target_config().expect("target config");
        assert_eq!(standalone.raw, 0x0005_FED8);
        let error = proto.me_id().expect_err("me id debe fallar sin eco");
        assert!(
            error.to_string().contains("15007744"),
            "error inesperado: {error}"
        );
    }

    #[test]
    fn both_sessions_implement_mtk_info_session() {
        // Comprobación en compilación: `read_mtk_info` acepta
        // las dos sesiones (USB y serie) y la sesión unificada
        // sin duplicar lógica.
        fn assert_info_session<T: MtkInfoSession>() {}
        assert_info_session::<BromSession>();
        assert_info_session::<BromSerialSession>();
        assert_info_session::<MtkBromSession>();
    }

    #[test]
    fn chip_name_knows_mt6765() {
        // Verificado en hardware: A125U1 por COM23, hw 0x0766.
        assert_eq!(chip_name(0x0766), Some("MT6765"));
    }

    #[test]
    fn chip_details_knows_mt6765() {
        // AndroidUtility en el A125U1 y Pandora en el A037U.
        let details = chip_details(0x0766).expect("MT6765 details");
        assert_eq!(details.pid, "Helio A25/G25/P22/G35/P35");
        assert_eq!(details.uid, "cervino");
        assert_eq!(details.ver, "CHIP_VER_E1");
        assert!(chip_details(0x6789).is_none());
    }

    /// Transporte falso que nunca contesta: acepta las escrituras
    /// (como un puerto cuyo driver las traga) pero cada lectura
    /// falla como si agotase su timeout (short read). Es el Redmi
    /// 12C del log 2026-11-30: el puerto COM283 existe, el
    /// handshake escribe, y el teléfono no devuelve ningún eco
    /// (posible modo META, que saca un VCOM igual y no habla
    /// BROM). Sin hardware: el falso reproduce el silencio.
    struct FakeSilentBrom;

    impl BromTransport for FakeSilentBrom {
        fn write(&mut self, _data: &[u8]) -> Result<(), ChannelError> {
            Ok(())
        }

        fn write_timeout(
            &mut self,
            data: &[u8],
            _timeout: Duration,
        ) -> Result<(), ChannelError> {
            self.write(data)
        }

        fn write_zlp(&mut self) -> Result<(), ChannelError> {
            Ok(())
        }

        fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
            Err(ChannelError::Protocol(format!(
                "short read: got 0 of {needed} bytes"
            )))
        }

        fn read_exact_timeout(
            &mut self,
            needed: usize,
            _timeout: Duration,
        ) -> Result<Vec<u8>, ChannelError> {
            self.read_exact(needed)
        }

        fn max_packet_size(&self) -> usize {
            512
        }
    }

    /// Config de handshake serie contra el falso silencioso, con
    /// los intentos y el plazo que pida el test. La etiqueta del
    /// puerto es la del log real (COM283) para que los tests
    /// comprueben que el error la lleva.
    fn silent_handshake_config(attempts: u32, overall_timeout: Duration) -> HandshakeConfig {
        HandshakeConfig {
            attempts,
            byte_timeout: Duration::from_millis(20),
            restart_on_mismatch: true,
            retry_delay: Duration::from_millis(10),
            max_bytes_per_attempt: 64,
            overall_timeout,
            port_label: "COM283 (serial, 115200 baud 8N1)".to_string(),
        }
    }

    /// El flag de cancelación es global y los tests corren en
    /// paralelo en un mismo proceso: los tests de este bloque
    /// que lo tocan se serializan con este mutex para que el
    /// Stop de uno no contamine el otro (el resto de tests no
    /// mira el flag durante un handshake).
    static HANDSHAKE_CANCEL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_handshake_cancel_tests() -> std::sync::MutexGuard<'static, ()> {
        HANDSHAKE_CANCEL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn silent_handshake_fails_with_timeout_error_in_bounded_time() {
        // Plazo total corto (200 ms) con 1000 intentos: sin el
        // plazo, el falso silencioso tardaría minutos en agotar
        // los intentos. El test MIDE el tiempo: tiene que fallar
        // con el error de plazo, con el puerto en el mensaje, en
        // mucho menos de 2 s.
        use crate::core::cancel::clear_cancel;
        let _guard = lock_handshake_cancel_tests();
        clear_cancel();
        let mut fake = FakeSilentBrom;
        let mut proto = BromProto::new(&mut fake, true);
        let started = Instant::now();
        let error = proto
            .handshake_with_attempts(silent_handshake_config(1000, Duration::from_millis(200)))
            .expect_err("silent phone must fail");
        let elapsed = started.elapsed();
        let text = error.to_string();
        assert!(text.contains("timed out"), "error inesperado: {text}");
        assert!(text.contains("COM283"), "el error debe decir el puerto: {text}");
        assert!(text.contains("did not answer"), "error inesperado: {text}");
        assert!(
            elapsed < Duration::from_secs(2),
            "el plazo no acotó el handshake: tardó {elapsed:?}"
        );
        clear_cancel();
    }

    #[test]
    fn silent_handshake_aborts_promptly_when_stop_is_requested() {
        // El Stop llega a mitad del handshake, desde otro hilo,
        // como el botón Stop de la GUI (log 2026-11-30: 40
        // pulsaciones sin efecto). Con 1000 intentos y plazo
        // largo, sin el chequeo tardaría minutos; con Stop tiene
        // que salir con Cancelled en mucho menos de 5 s. El test
        // MIDE el tiempo.
        use crate::core::cancel::{clear_cancel, request_cancel};
        let _guard = lock_handshake_cancel_tests();
        clear_cancel();
        let canceller = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(150));
            request_cancel();
        });
        let mut fake = FakeSilentBrom;
        let mut proto = BromProto::new(&mut fake, true);
        let started = Instant::now();
        let error = proto
            .handshake_with_attempts(silent_handshake_config(1000, Duration::from_secs(60)))
            .expect_err("Stop must abort the handshake");
        let elapsed = started.elapsed();
        let _ = canceller.join();
        clear_cancel();
        assert!(
            matches!(error, ChannelError::Cancelled),
            "error inesperado: {error}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "el Stop no paró el handshake pronto: tardó {elapsed:?}"
        );
    }

    #[test]
    fn silent_handshake_reports_no_answer_within_bounded_time() {
        // Pocos intentos (3) y plazo largo: el handshake agota
        // los intentos y el error debe decir el puerto, que el
        // teléfono no contestó y qué revisar — en tiempo acotado
        // (el test MIDE el tiempo: sin el tope de intentos ni
        // el plazo, un teléfono en silencio colgaba el job).
        use crate::core::cancel::clear_cancel;
        let _guard = lock_handshake_cancel_tests();
        clear_cancel();
        let mut fake = FakeSilentBrom;
        let mut proto = BromProto::new(&mut fake, true);
        let started = Instant::now();
        let error = proto
            .handshake_with_attempts(silent_handshake_config(3, Duration::from_secs(60)))
            .expect_err("silent phone must fail");
        let elapsed = started.elapsed();
        let text = error.to_string();
        assert!(text.contains("3 attempts"), "error inesperado: {text}");
        assert!(text.contains("COM283"), "el error debe decir el puerto: {text}");
        assert!(text.contains("did not answer"), "error inesperado: {text}");
        assert!(
            text.contains("BROM/Preloader mode"),
            "el error debe decir qué revisar: {text}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "el handshake sin respuesta tardó {elapsed:?}"
        );
        clear_cancel();
    }
}
