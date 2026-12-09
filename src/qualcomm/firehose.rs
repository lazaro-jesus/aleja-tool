// Firehose: XML por bulk tras subir el loader con Sahara.
// <configure>, <program>, <read>, <erase>, <patch>... El equipo
// responde con líneas <log> y un <response value="ACK"|"NAK">.

use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nusb::DeviceInfo;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::parse_gpt_lenient;
use crate::core::partition_names::{is_critical_partition_name, is_userdata_name};
use crate::mtk::da::{
    default_backup_dir, sha256_hex, write_partition_backup_bytes, write_partition_backup_stream,
    BACKUP_WHOLE_READ_LIMIT,
};

use super::transport::{EdlChannel, EdlTransport};
use super::vip::{VipSession, VipState, VipTables, VIP_STARTUP_DRAIN_TIMEOUT};

const FIREHOSE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const FIREHOSE_GREETING_TIMEOUT: Duration = Duration::from_secs(5);
const FIREHOSE_SHORT_TIMEOUT: Duration = Duration::from_secs(5);
const FIREHOSE_SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const FIREHOSE_FINAL_TIMEOUT: Duration = Duration::from_secs(30);
const FIREHOSE_DATA_TIMEOUT: Duration = Duration::from_secs(30);
/// ACK final de <program>: el programador solo lo manda cuando
/// termina de escribir en flash, y una partición grande tarda
/// minutos; qdl espera 120 s (program.c) y no 30 s.
const FIREHOSE_PROGRAM_FINAL_TIMEOUT: Duration = Duration::from_secs(120);

/// Texto que devuelve un programmer Firehose que exige autenticación
/// EDL antes de aceptar comandos (SharpEDLClient usb.cs, `edlAuthErr`;
/// la errata "recevied" es del original). Se detecta en
/// read_xml_response() para dar un error claro en vez de un NAK genérico.
pub const FIREHOSE_PRE_AUTH_NAK: &str =
    "error: only nop and sig tag can be recevied before authentication";
/// Tamaño de trozo de las lecturas por streaming (backup y
/// verificación tras programar): 1 MiB, el payload negociado
/// habitual, para no cargar la partición entera en RAM.
const FIREHOSE_STREAM_CHUNK_BYTES: usize = 1024 * 1024;
/// Bytes que se releen tras un borrado para comprobar que la
/// partición quedó a cero (mismo spot-check de 4 KiB que el
/// borrado MTK).
const FIREHOSE_ERASE_SPOT_CHECK_BYTES: usize = 4 * 1024;

/// Particiones Qualcomm críticas: perder su contenido deja
/// el equipo sin arranque o sin módem/calibración. La lista
/// genérica de core::partition_names (preloader, pgpt,
/// seccfg, ...) no las cubre — en GPT de Qualcomm no existe
/// "boot" como crítico, pero aquí sí — así que van aparte:
///
/// - `xbl`: primary bootloader; sin él el equipo no pasa del
///   PBL (ROM) y solo EDL lo recupera.
/// - `xbl_config`: configuración del XBL (partición de
///   arranque de la que depende el XBL).
/// - `abl`: Android bootloader (fastboot); sin él no hay
///   fastboot ni arranque normal.
/// - `boot`: kernel + ramdisk; programar un boot malo deja el
///   equipo sin arrancar (recuperable por EDL, pero es la
///   partición que más se flashea por error).
/// - `modem`: firmware de la banda base; sin él no hay red
///   móvil.
/// - `fsg`: copia dorada de los datos de calibración del
///   módem; perderla (junto a modemst1/2) puede significar
///   perder el IMEI y la calibración sin vuelta.
/// - `fsc`: datos del sistema de ficheros del módem, misma
///   familia que `fsg`.
///
/// `program()`/`erase()` las rechazan salvo confirmación
/// explícita (ver `program_critical()`/`erase_critical()`):
/// son el objetivo rutinario de un flasheo EDL, así que no
/// se prohíben del todo, pero nunca se tocan con solo la
/// confirmación genérica.
pub const CRITICAL_EDL_PARTITION_NAMES: &[&str] =
    &["xbl", "xbl_config", "abl", "boot", "modem", "fsg", "fsc"];

/// `true` si `name` es una partición crítica para EDL: una
/// de CRITICAL_EDL_PARTITION_NAMES o una de la lista genérica
/// de core::partition_names. Sin distinguir mayúsculas y sin
/// espacios alrededor, como el helper genérico.
pub fn is_critical_edl_partition_name(name: &str) -> bool {
    let name = name.trim();
    CRITICAL_EDL_PARTITION_NAMES
        .iter()
        .any(|critical| name.eq_ignore_ascii_case(critical))
        || is_critical_partition_name(name)
}

/// Por qué una partición es crítica, en una frase, para
/// enseñarlo en la confirmación de la GUI. `None` si no es
/// crítica.
pub fn edl_critical_reason(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "xbl" => Some("XBL, the primary bootloader: without it the phone cannot boot past the PBL ROM code."),
        "xbl_config" => Some("XBL config: the XBL depends on it to boot."),
        "abl" => Some("ABL, the Android bootloader (fastboot): without it there is no fastboot and no normal boot."),
        "boot" => Some("boot (kernel + ramdisk): a bad boot image leaves the phone unable to boot."),
        "modem" => Some("modem (baseband firmware): without it there is no mobile network."),
        "fsg" => Some("FSG, the golden copy of the modem calibration data: losing it can mean losing IMEI and calibration."),
        "fsc" => Some("FSC, modem filesystem data, in the same family as FSG."),
        _ if is_critical_partition_name(name) => Some(
            "critical partition from the shared list: losing it leaves the phone unbootable or without IMEI/calibration.",
        ),
        _ => None,
    }
}

/// Qué copia de seguridad toca antes de escribir/borrar una
/// partición EDL (regla del proyecto: copia exacta antes de
/// escribir/borrar cualquier partición, userdata excluida).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdlBackupPlan {
    /// Userdata: excluida de la copia obligatoria por la
    /// regla del proyecto; se escribe/borra sin copia.
    SkipUserdata,
    /// Partición pequeña: se lee entera con read_partition()
    /// y se guarda con write_partition_backup_bytes().
    WholeRead,
    /// Partición grande (por encima de
    /// BACKUP_WHOLE_READ_LIMIT, 16 MiB, el mismo tope que
    /// MTK): se vuelca por trozos con read_raw_sectors() y
    /// write_partition_backup_stream(), sin cargarla en RAM.
    Stream,
}

/// El plan de copia para una partición (función pura, para
/// probar la decisión sin hardware).
pub fn edl_backup_plan(partition_label: &str, size_bytes: u64) -> EdlBackupPlan {
    if is_userdata_name(partition_label) {
        EdlBackupPlan::SkipUserdata
    } else if size_bytes <= BACKUP_WHOLE_READ_LIMIT {
        EdlBackupPlan::WholeRead
    } else {
        EdlBackupPlan::Stream
    }
}

/// Información de la copia de seguridad tomada antes de una
/// escritura/borrado (la que el job enseña en la salida).
#[derive(Debug, Clone)]
pub struct EdlBackupInfo {
    /// Ruta del .bin escrito (misma carpeta y nombre que los
    /// backups MTK: %LOCALAPPDATA%\ALEJA Tool\
    /// partition-backups\{nombre}-{YYYYMMDD-HHMMSS}.bin).
    pub path: PathBuf,
    /// SHA-256 del contenido volcado (del sidecar .json).
    pub sha256: String,
    /// Tamaño en bytes de la partición volcada.
    pub size: u64,
}

/// Comprueba una relectura tras programar: el SHA-256 y la
/// longitud leídos deben ser los de la imagen programada
/// (con su relleno de ceros a sector). Si difieren, error de
/// verificación con la ruta de la copia para restaurar.
fn check_readback(
    expected_sha256: &str,
    expected_len: usize,
    actual_sha256: &str,
    actual_len: usize,
    backup: Option<&EdlBackupInfo>,
) -> Result<(), ChannelError> {
    if expected_len != actual_len || expected_sha256 != actual_sha256 {
        let restore = match backup {
            Some(info) => format!(
                " Restore the previous contents from the backup at {} (sha256 {}).",
                info.path.display(),
                info.sha256
            ),
            None => {
                " No backup was taken (userdata is excluded from automatic backups).".to_string()
            }
        };
        return Err(ChannelError::Protocol(format!(
            "program verification failed: read back {actual_len} bytes with sha256 {actual_sha256}, expected {expected_len} bytes with sha256 {expected_sha256}.{restore}"
        )));
    }
    Ok(())
}

/// `true` si todos los bytes son cero (spot-check tras un
/// borrado: la zona leída debe estar a cero).
fn spot_check_zero(data: &[u8]) -> bool {
    data.iter().all(|byte| *byte == 0)
}

/// Lector por trozos de una partición Firehose, para el
/// backup por streaming de particiones grandes: cada
/// read() devuelve lo que quede del trozo en curso (1 MiB)
/// y pide el siguiente con read_raw_sectors() cuando se
/// agota. Implementa `Read` para pasarlo tal cual a
/// write_partition_backup_stream(), que ya exige leer
/// exactamente `size` bytes (corto o largo es error).
struct PartitionChunkReader<'a> {
    session: &'a mut FirehoseSession,
    physical_partition_number: u32,
    next_sector: u64,
    sectors_left: u64,
    sector_size: usize,
    buf: Vec<u8>,
    pos: usize,
}

impl<'a> PartitionChunkReader<'a> {
    fn new(session: &'a mut FirehoseSession, part: &Partition, sector_size: usize) -> Self {
        Self {
            session,
            physical_partition_number: part.physical_partition_number,
            next_sector: part.start_sector,
            sectors_left: part.num_sectors,
            sector_size,
            buf: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for PartitionChunkReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.buf.len() {
            if self.sectors_left == 0 {
                return Ok(0);
            }
            let chunk_sectors = ((FIREHOSE_STREAM_CHUNK_BYTES / self.sector_size).max(1)) as u64;
            let take = self.sectors_left.min(chunk_sectors);
            let data = self
                .session
                .read_raw_sectors(
                    self.physical_partition_number,
                    self.next_sector,
                    take,
                    self.sector_size,
                )
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::Other, error.to_string())
                })?;
            let want = take as usize * self.sector_size;
            if data.len() != want {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!(
                        "short Firehose read: got {} bytes, expected {want}",
                        data.len()
                    ),
                ));
            }
            self.next_sector += take;
            self.sectors_left -= take;
            self.buf = data;
            self.pos = 0;
        }
        let available = self.buf.len() - self.pos;
        let take = available.min(out.len());
        out[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
        self.pos += take;
        Ok(take)
    }
}

/// Una partición del GPT.
#[derive(Debug, Clone)]
pub struct Partition {
    pub label: String,
    pub start_sector: u64,
    pub num_sectors: u64,
    pub physical_partition_number: u32,
}

impl Partition {
    pub fn size_bytes(&self, sector_size: usize) -> u64 {
        self.num_sectors * sector_size as u64
    }
}

/// Configuración de una sesión Firehose.
#[derive(Debug, Clone)]
pub struct FirehoseConfig {
    /// Tipo de memoria: "emmc", "ufs", "spinor" o "nand". Si el equipo
    /// rechaza el configure con "Not support configure MemoryName",
    /// se reintenta una vez con el otro de emmc/ufs.
    pub memory_name: String,
    /// Tamaño máximo de payload ofrecido al equipo (1 MiB por defecto).
    /// El equipo puede negociar otro con MaxPayloadSizeToTargetInBytesSupported.
    pub max_payload_size: usize,
    /// Pide al equipo un ACK cada N paquetes de datos crudos durante
    /// program/read (atributo AckRawDataEveryNumPackets del
    /// <configure>). None = no se manda (comportamiento actual).
    /// SharpEDLClient FIREHOSE_CONFIG (Firehose_pkts.cs, líneas 9-18)
    /// lo lista junto a MaxPayloadSizeToTargetInBytes. Con VIP activo,
    /// solo ponerlo si el plan se generó con ese mismo valor.
    pub ack_raw_data_every_num_packets: Option<u32>,
    pub skip_storage_init: bool,
    /// Tamaño de sector en bytes. 0 = auto-detectar por GPT (512, y si
    /// no cuadra, 4096); si sabes que tu UFS es de 4096, ponlo directo.
    /// Con VIP activo no hay auto-detección (el sondeo no está en
    /// la tabla de digests): pon aquí el valor de generación.
    pub sector_size: usize,
    /// Tablas de digests VIP (vip.rs): carpeta con
    /// DigestsToSign.bin.mbn + ChainedTableOfDigests<N>.bin,
    /// firmadas por el OEM para este plan exacto. None = sin VIP.
    /// Solo se usan si el programmer anuncia VIP en sus logs de
    /// arranque; si se dan y el programmer no lo anuncia, se
    /// ignoran con un aviso (ver FirehoseSession::vip_warning).
    /// Carga la carpeta con VipTables::load(dir) y ponla aquí.
    pub vip_tables: Option<VipTables>,
}

impl Default for FirehoseConfig {
    fn default() -> Self {
        Self {
            memory_name: "emmc".to_string(),
            max_payload_size: 1024 * 1024,
            ack_raw_data_every_num_packets: None,
            skip_storage_init: false,
            sector_size: 0,
            vip_tables: None,
        }
    }
}

/// Envuelve un comando XML en el sobre Firehose. Si ya viene con
/// "<?xml", se usa tal cual.
fn wrap_xml(inner: &str) -> String {
    if inner.trim_start().starts_with("<?xml") {
        inner.to_string()
    } else {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data>{}</data>",
            inner
        )
    }
}

/// Escapa un valor para usarlo como atributo XML.
fn escape_xml_attr(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;")
}

/// Busca el valor de un atributo en un texto XML (búsqueda simple,
/// sin parser: no hace falta un crate XML para esto).
fn xml_attr<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{}=\"", name);
    let pos = text.find(&needle)?;
    let after = &text[pos + needle.len()..];
    let end = after.find('"')?;
    Some(&after[..end])
}

/// El value del primer tag <response ...> del texto, si lo hay.
fn response_value(text: &str) -> Option<&str> {
    let start = text.find("<response")?;
    let after = &text[start..];
    xml_attr(after, "value")
}

/// Todos los valores de las líneas <log value="..."> del texto.
fn extract_logs(text: &str) -> Vec<String> {
    let mut logs = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("<log value=\"") {
        let after = &rest[pos + "<log value=\"".len()..];
        match after.find('"') {
            Some(end) => {
                logs.push(after[..end].to_string());
                rest = &after[end..];
            }
            None => break,
        }
    }
    logs
}

/// Información de almacenamiento que devuelve <getstorageinfo>,
/// parseada del JSON que viaja en una línea <log> de la respuesta
/// (SharpEDLClient: StorageInfo en SaharaStructs.cs, líneas 100-131,
/// y storage_info en RawProgram.cs). Los campos que el equipo no
/// manda quedan en 0 / cadena vacía (serde default).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StorageInfo {
    #[serde(default)]
    pub total_blocks: u64,
    #[serde(default)]
    pub block_size: u64,
    #[serde(default)]
    pub page_size: u32,
    #[serde(default)]
    pub num_physical: u32,
    #[serde(default)]
    pub manufacturer_id: u32,
    #[serde(default)]
    pub serial_num: u64,
    #[serde(default)]
    pub fw_version: String,
    #[serde(default)]
    pub mem_type: String,
    #[serde(default)]
    pub prod_name: String,
}

/// Sobre con el que viene el JSON de storage_info:
/// {"storage_info": {...}}.
#[derive(Deserialize)]
struct StorageInfoEnvelope {
    storage_info: StorageInfo,
}

/// Extrae el JSON de storage_info de una respuesta de
/// <getstorageinfo> (el JSON va en una línea <log value="...">,
/// con las comillas escapadas como &quot; en el XML) y lo parsea.
/// Devuelve error si ninguna línea <log> trae el JSON.
pub fn parse_storage_info_json(response_xml: &str) -> Result<StorageInfo, ChannelError> {
    for log in extract_logs(response_xml) {
        let unescaped = log
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&");
        let trimmed = unescaped.trim();
        if trimmed.starts_with('{') && trimmed.contains("\"storage_info\"") {
            let envelope: StorageInfoEnvelope = serde_json::from_str(trimmed).map_err(|error| {
                ChannelError::Protocol(format!("cannot parse storage_info JSON: {error}"))
            })?;
            return Ok(envelope.storage_info);
        }
    }
    Err(ChannelError::Protocol(
        "getstorageinfo response has no storage_info JSON in its <log> lines".to_string(),
    ))
}

/// Sesión Firehose: comandos XML sobre el mismo transporte bulk, una
/// vez que el loader está corriendo.
pub struct FirehoseSession {
    // Box<dyn> como OdinSession (samsung/odin): el transporte
    // real es EdlTransport, pero los tests meten un
    // FakeEdlTransport sin tocar el USB.
    transport: Box<dyn EdlChannel>,
    pub memory_name: String,
    pub skip_storage_init: bool,
    /// Tamaño de payload negociado con el equipo (configure).
    pub max_payload_size: usize,
    /// Pide al equipo un ACK cada N paquetes de datos crudos
    /// (copia de FirehoseConfig::ack_raw_data_every_num_packets;
    /// None = no se manda). Ver configure().
    pub ack_raw_data_every_num_packets: Option<u32>,
    /// Tamaño de sector en bytes (512 o 4096).
    pub sector_size: usize,
    /// El saludo inicial del programmer (texto XML con sus logs).
    pub greeting: String,
    /// Copia de seguridad tomada por el último program()/erase()
    /// (None si no tocaba copia — userdata —). El job la enseña
    /// en la salida para que se sepa desde dónde restaurar.
    last_backup: Option<EdlBackupInfo>,
    /// Sesión VIP (vip.rs): tablas cargadas, anuncio del
    /// programmer y cuenta de frames consumidos.
    vip: VipSession,
    /// Aviso VIP del arranque (Some cuando se dieron tablas pero
    /// el programmer no anunció VIP y se siguió sin ellas, como
    /// qdl: "--vip-table-path was provided but programmer did
    /// not announce VIP; continuing without it").
    pub vip_warning: Option<String>,
}

// Sesión Firehose: métodos de arranque y transporte que se conservan a propósito.
#[allow(dead_code)]
impl FirehoseSession {
    /// Sesión ya configurada sobre un transporte dado (solo tests:
    /// en producción se arranca con start()/start_on_device(),
    /// que leen el saludo y negocian el configure). Sector 512 y
    /// payload 1 MiB, los valores habituales en eMMC.
    #[cfg(test)]
    pub(crate) fn from_transport(transport: Box<dyn EdlChannel>) -> Self {
        Self {
            transport,
            memory_name: "emmc".to_string(),
            skip_storage_init: false,
            max_payload_size: 1024 * 1024,
            ack_raw_data_every_num_packets: None,
            sector_size: 512,
            greeting: String::new(),
            last_backup: None,
            vip: VipSession::new(None),
            vip_warning: None,
        }
    }

    /// Arranca Firehose sobre este transporte: lee el saludo del
    /// programmer (5 s), drena sus logs de arranque (5 s, para
    /// detectar el anuncio VIP antes de enviar nada), aplica la
    /// tabla de decisión VIP de qdl (firehose_detect_and_configure),
    /// envía <configure> con negociación de tamaño de payload, y
    /// detecta el tamaño de sector por GPT si la configuración no
    /// lo fija (salvo con VIP activo, que lo prohíbe). Si el equipo
    /// re-enumeró tras subir el loader, el saludo no llega y hay
    /// que reabrir el equipo por VID/PID y llamar a start() de nuevo.
    ///
    /// Decisión VIP (qdl firehose_detect_and_configure):
    /// - programmer anuncia VIP y no hay tablas -> error ANTES de
    ///   cualquier <configure>.
    /// - tablas y el programmer no anuncia VIP -> aviso en
    ///   vip_warning, VIP desactivado, se sigue sin tablas.
    /// - tablas + anuncio -> la tabla firmada va en crudo antes
    ///   del primer <configure> (VipSession::send_signed_table).
    pub fn start(
        transport: Box<dyn EdlChannel>,
        config: FirehoseConfig,
    ) -> Result<Self, ChannelError> {
        let mut session = Self {
            transport,
            memory_name: config.memory_name.clone(),
            skip_storage_init: config.skip_storage_init,
            max_payload_size: config.max_payload_size,
            ack_raw_data_every_num_packets: config.ack_raw_data_every_num_packets,
            sector_size: config.sector_size,
            greeting: String::new(),
            last_backup: None,
            vip: VipSession::new(config.vip_tables),
            vip_warning: None,
        };
        session.greeting = session.read_xml_text(FIREHOSE_GREETING_TIMEOUT)?;
        if session.greeting.trim().is_empty() {
            return Err(ChannelError::Protocol(
                "no Firehose greeting from device; it may have re-enumerated after the loader started, reopen it and retry".to_string(),
            ));
        }
        for log in extract_logs(&session.greeting) {
            session.vip.note_log(&log);
        }
        session.drain_startup_logs()?;
        if session.vip.programmer_requires_vip && !session.vip.has_tables() {
            return Err(ChannelError::Protocol(
                "programmer requires VIP, but no VIP digest tables were provided".to_string(),
            ));
        }
        if session.vip.has_tables() && !session.vip.programmer_requires_vip {
            session.vip.demote();
            session.vip_warning = Some(
                "VIP digest tables were provided but the programmer did not announce VIP; continuing without them".to_string(),
            );
        }
        if session.vip.state == VipState::TablesProvided {
            session.vip.send_signed_table(session.transport.as_mut())?;
        }
        session.configure()?;
        // Si el anuncio de VIP llegó tarde (en la respuesta del
        // configure) y no hay tablas, abortar como qdl: sin la
        // tabla firmada la sesión no puede seguir.
        if session.vip.programmer_requires_vip && !session.vip.has_tables() {
            return Err(ChannelError::Protocol(
                "programmer requires VIP, but no VIP digest tables were provided".to_string(),
            ));
        }
        if session.sector_size == 0 {
            if session.vip.is_active() {
                // Con VIP activo no hay sondeo: el probe no forma
                // parte de la tabla de digests y dejar el sector
                // en 0 haría dividir por cero en el primer
                // program()/read (sector_size 0 en el divisor).
                // Fallar aquí, antes de escribir nada, con el
                // mensaje que dice qué poner en la configuración.
                return Err(ChannelError::Protocol(
                    "FirehoseConfig.sector_size is 0 (auto-detect) but VIP is active: the sector-size probe is not part of the VIP digest table; set sector_size to the generation-time value (512 or 4096)".to_string(),
                ));
            }
            session.sector_size = session.probe_sector_size()?;
        }
        Ok(session)
    }

    /// Arranca Firehose sobre un equipo que ya está en modo Firehose
    /// (por ejemplo, tras un reinicio del programmer), sin pasar por
    /// Sahara.
    pub fn start_on_device(
        info: &DeviceInfo,
        config: FirehoseConfig,
    ) -> Result<Self, ChannelError> {
        Self::start(Box::new(EdlTransport::open(info)?), config)
    }

    /// Devuelve el transporte (por ejemplo, para volver a Sahara o
    /// para reintentar el arranque).
    pub fn into_transport(self) -> Box<dyn EdlChannel> {
        self.transport
    }

    /// Copia de seguridad tomada por el último program() /
    /// erase() de esta sesión (None si no tocaba copia).
    pub fn last_backup(&self) -> Option<&EdlBackupInfo> {
        self.last_backup.as_ref()
    }

    /// Estado VIP de la sesión (tablas, anuncio del programmer,
    /// frames consumidos).
    pub fn vip(&self) -> &VipSession {
        &self.vip
    }

    /// Drena los logs de arranque del programmer hasta
    /// VIP_STARTUP_DRAIN_TIMEOUT (qdl firehose_detect_and_configure
    /// drena 5 s cuando hay tablas, antes de configure: la tabla
    /// VIP solo se puede enviar una vez por sesión y un envío
    /// prematuro la dejaría consumida antes de que el programmer
    /// la pida). ALEJA drena siempre, para que el error de "el
    /// programmer exige VIP pero no hay tablas" salga ANTES de
    /// cualquier <configure> aunque el marcador llegue en un log
    /// posterior al saludo. Cada log pasa por vip.note_log(); un
    /// paquete con <response> se devuelve al transporte con
    /// unread() y corta el drenaje: las respuestas no son logs de
    /// arranque y las leerá quien las espera.
    fn drain_startup_logs(&mut self) -> Result<(), ChannelError> {
        let deadline = Instant::now() + VIP_STARTUP_DRAIN_TIMEOUT;
        loop {
            match self.transport.try_read_packet(FIREHOSE_POLL_INTERVAL)? {
                Some(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    if text.contains("<response") {
                        self.transport.unread(bytes);
                        return Ok(());
                    }
                    for log in extract_logs(&text) {
                        self.vip.note_log(&log);
                    }
                    if !text.is_empty() {
                        self.greeting.push_str(&text);
                    }
                    if Instant::now() >= deadline {
                        return Ok(());
                    }
                }
                None => {
                    if Instant::now() >= deadline {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Texto para los errores de verificación: desde dónde
    /// restaurar, o que no se tomó copia (userdata).
    fn backup_hint(&self) -> String {
        match &self.last_backup {
            Some(info) => format!(
                " Restore the previous contents from the backup at {} (sha256 {}).",
                info.path.display(),
                info.sha256
            ),
            None => {
                " No backup was taken (userdata is excluded from automatic backups).".to_string()
            }
        }
    }

    /// Copia de seguridad de `part` antes de escribirla o
    /// borrarla, con la misma convención que los backups MTK
    /// (mismo directorio %LOCALAPPDATA%\ALEJA Tool\
    /// partition-backups y mismo nombre
    /// {nombre}-{YYYYMMDD-HHMMSS}.bin + sidecar .json con
    /// SHA-256, vía write_partition_backup_bytes/stream, que
    /// nunca sobrescriben). Si la copia falla, error: el
    /// llamador aborta sin tocar el equipo. Userdata no se
    /// copia (regla del proyecto) y devuelve Ok(None).
    fn backup_partition_before_write(
        &mut self,
        part: &Partition,
    ) -> Result<Option<EdlBackupInfo>, ChannelError> {
        // Con VIP activo, prohibido: la lectura de backup no está
        // en la tabla de digests y desincronizaría la sesión (qdl
        // firehose.c: los reads fuera del plan no están en la
        // tabla). program_inner()/erase_inner() no la llaman con
        // VIP activo; este guarda cubre cualquier otro camino.
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot take a backup read while VIP is active: backup reads are not part of the VIP digest table".to_string(),
            ));
        }
        let size = part.size_bytes(self.sector_size);
        let address = part
            .start_sector
            .checked_mul(self.sector_size as u64)
            .ok_or_else(|| {
                ChannelError::Protocol(format!(
                    "partition \"{}\" start sector {} overflows with sector size {}",
                    part.label, part.start_sector, self.sector_size
                ))
            })?;
        match edl_backup_plan(&part.label, size) {
            EdlBackupPlan::SkipUserdata => Ok(None),
            EdlBackupPlan::WholeRead => {
                let data = self.read_partition(&part.label)?;
                let dir = default_backup_dir("partition-backups").map_err(|error| {
                    ChannelError::Protocol(format!(
                        "cannot locate backup directory, refusing to write partition \"{}\" without a backup: {error}",
                        part.label
                    ))
                })?;
                let info = write_partition_backup_bytes(&dir, &part.label, address, None, &data)
                    .map_err(|error| {
                        ChannelError::Protocol(format!(
                            "backup of partition \"{}\" failed, refusing to write: {error}",
                            part.label
                        ))
                    })?;
                Ok(Some(EdlBackupInfo {
                    path: info.path,
                    sha256: info.sha256,
                    size: info.size,
                }))
            }
            EdlBackupPlan::Stream => {
                let dir = default_backup_dir("partition-backups").map_err(|error| {
                    ChannelError::Protocol(format!(
                        "cannot locate backup directory, refusing to write partition \"{}\" without a backup: {error}",
                        part.label
                    ))
                })?;
                let mut reader = PartitionChunkReader::new(self, part, self.sector_size);
                let info = write_partition_backup_stream(
                    &dir,
                    &part.label,
                    address,
                    None,
                    &mut reader,
                    size,
                )
                .map_err(|error| {
                    ChannelError::Protocol(format!(
                        "backup of partition \"{}\" failed, refusing to write: {error}",
                        part.label
                    ))
                })?;
                Ok(Some(EdlBackupInfo {
                    path: info.path,
                    sha256: info.sha256,
                    size: info.size,
                }))
            }
        }
    }

    /// Verificación tras programar: relee `num_sectors`
    /// sectores desde el inicio de la partición, por trozos
    /// de 1 MiB, y compara el SHA-256 con el de la imagen
    /// programada (con su relleno de ceros a sector). Si
    /// difiere, error con la ruta de la copia.
    fn verify_programmed(
        &mut self,
        part: &Partition,
        expected_sha256: &str,
        num_sectors: u64,
    ) -> Result<(), ChannelError> {
        // Con VIP activo, prohibido: la relectura de verificación
        // no está en la tabla de digests y desincronizaría la
        // sesión (mismo motivo que el backup). program_inner()
        // no la llama con VIP activo; este guarda cubre
        // cualquier otro camino.
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot verify by readback while VIP is active: verification reads are not part of the VIP digest table".to_string(),
            ));
        }
        let backup_hint = self.backup_hint();
        let expected_len = num_sectors as usize * self.sector_size;
        let mut hasher = Sha256::new();
        let mut remaining = num_sectors;
        let mut sector = part.start_sector;
        let mut actual_len = 0usize;
        let chunk_sectors = ((FIREHOSE_STREAM_CHUNK_BYTES / self.sector_size).max(1)) as u64;
        while remaining > 0 {
            let take = remaining.min(chunk_sectors);
            let data = self
                .read_raw_sectors(part.physical_partition_number, sector, take, self.sector_size)
                .map_err(|error| {
                    ChannelError::Protocol(format!(
                        "program verification read failed for partition \"{}\": {error}; the program command was acknowledged but the result could not be confirmed.{backup_hint}",
                        part.label
                    ))
                })?;
            actual_len += data.len();
            hasher.update(&data);
            sector += take;
            remaining -= take;
        }
        let actual_sha256: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        check_readback(
            expected_sha256,
            expected_len,
            &actual_sha256,
            actual_len,
            self.last_backup.as_ref(),
        )
    }

    /// Comprobación puntual tras borrar: relee los primeros
    /// 4 KiB de la partición y exige que estén a cero. Si no
    /// lo están (o la relectura falla), error con la ruta de
    /// la copia: el borrado ya se mandó, pero no se da por
    /// bueno sin confirmar.
    fn verify_erased(&mut self, part: &Partition) -> Result<(), ChannelError> {
        // Con VIP activo, prohibido por el mismo motivo que
        // verify_programmed: la relectura no está en la tabla de
        // digests. erase_inner() no la llama con VIP activo.
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot verify erase by readback while VIP is active: verification reads are not part of the VIP digest table".to_string(),
            ));
        }
        let size = part.size_bytes(self.sector_size);
        if size == 0 {
            return Ok(());
        }
        let backup_hint = self.backup_hint();
        let check_len = (FIREHOSE_ERASE_SPOT_CHECK_BYTES as u64).min(size) as usize;
        let sectors = check_len.div_ceil(self.sector_size) as u64;
        let data = self
            .read_raw_sectors(
                part.physical_partition_number,
                part.start_sector,
                sectors,
                self.sector_size,
            )
            .map_err(|error| {
                ChannelError::Protocol(format!(
                    "erase verification read failed for partition \"{}\": {error}; the erase command was acknowledged but the result could not be confirmed.{backup_hint}",
                    part.label
                ))
            })?;
        let checked = &data[..check_len.min(data.len())];
        if !spot_check_zero(checked) {
            return Err(ChannelError::Protocol(format!(
                "erase verification failed: the first {check_len} bytes of partition \"{}\" are not zero after erase.{backup_hint}",
                part.label
            )));
        }
        Ok(())
    }

    /// Lee texto XML hasta encontrar un documento completo (</data>)
    /// o hasta el timeout. Devuelve lo acumulado aunque no haya
    /// respuesta (sirve para el saludo, que son solo logs).
    fn read_xml_text(&mut self, timeout: Duration) -> Result<String, ChannelError> {
        let deadline = Instant::now() + timeout;
        let mut text = String::new();
        loop {
            match self.transport.try_read_packet(FIREHOSE_POLL_INTERVAL)? {
                Some(bytes) => {
                    text.push_str(&String::from_utf8_lossy(&bytes));
                    if text.contains("</data>") {
                        return Ok(text);
                    }
                }
                None => {
                    if Instant::now() >= deadline {
                        if text.is_empty() {
                            return Err(ChannelError::Protocol(
                                "timed out waiting for Firehose XML".to_string(),
                            ));
                        }
                        return Ok(text);
                    }
                }
            }
        }
    }

    /// Lee respuestas XML hasta encontrar un <response value="ACK"|"NAK">
    /// o hasta el timeout. Con ACK devuelve todo el texto acumulado
    /// (logs incluidos); con NAK devuelve error con los logs.
    fn read_xml_response(&mut self, timeout: Duration) -> Result<String, ChannelError> {
        let deadline = Instant::now() + timeout;
        let mut text = String::new();
        loop {
            match self.transport.try_read_packet(FIREHOSE_POLL_INTERVAL)? {
                Some(bytes) => {
                    text.push_str(&String::from_utf8_lossy(&bytes));
                    // El marcador VIP se busca en cada <log> que se
                    // lee, como qdl firehose_read(): el anuncio
                    // puede llegar en cualquier respuesta, no solo
                    // en el saludo.
                    for log in extract_logs(&text) {
                        self.vip.note_log(&log);
                    }
                    if let Some(value) = response_value(&text) {
                        if value == "ACK" {
                            return Ok(text);
                        }
                        let logs = extract_logs(&text);
                        if logs
                            .iter()
                            .any(|log| log.to_lowercase().contains(FIREHOSE_PRE_AUTH_NAK))
                        {
                            return Err(ChannelError::Protocol(
                                "programmer requires EDL authentication: it only accepts nop/sig before auth — this loader needs a server-signed auth (Xiaomi/OPPO EDL auth), which has no public protocol; supply an authorized loader or programmer"
                                    .to_string(),
                            ));
                        }
                        return Err(ChannelError::Protocol(format!(
                            "firehose NAK{}",
                            if logs.is_empty() {
                                String::new()
                            } else {
                                format!(": {}", logs.join("; "))
                            }
                        )));
                    }
                }
                None => {
                    if Instant::now() >= deadline {
                        return Err(ChannelError::Protocol(format!(
                            "timed out waiting for Firehose response after {}s: {}",
                            timeout.as_secs(),
                            text
                        )));
                    }
                }
            }
        }
    }

    /// Envía un comando XML y devuelve la respuesta completa (logs +
    /// <response>). El comando puede ser solo el tag interno
    /// ("<program ... />") o el documento entero. Espera ACK (5 s);
    /// con NAK devuelve error con los logs del equipo.
    ///
    /// Ojo: este es el canal genérico (también sirve para lecturas
    /// como get_storage_info). Mandar un <program> o <erase> a
    /// mano con send_xml() se salta las guardas de las
    /// operaciones destructivas con nombre
    /// (program/erase/patch/set_bootable/power_reset).
    pub fn send_xml(&mut self, xml: &str) -> Result<String, ChannelError> {
        self.send_xml_timeout(xml, FIREHOSE_SHORT_TIMEOUT)
    }

    /// Como send_xml(), con un timeout propio. Cada escritura va
    /// envuelta en vip.before_packet()/after_packet(): con VIP
    /// activo cada paquete consume un digest y, al llegar a 53 /
    /// 53+255k, before_packet() envía antes la siguiente tabla
    /// encadenada.
    pub fn send_xml_timeout(
        &mut self,
        xml: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(xml).as_bytes())?;
        self.vip.after_packet();
        self.read_xml_response(timeout)
    }

    /// Prueba de vida: <nop /> y espera ACK.
    pub fn nop(&mut self) -> Result<(), ChannelError> {
        self.send_xml("<nop />")?;
        Ok(())
    }

    /// Envía <configure> y negocia el tamaño de payload: si el equipo
    /// propone otro MaxPayloadSizeToTargetInBytesSupported, se reenvía
    /// una vez con ese tamaño (qdl firehose.c). Si rechaza el
    /// MemoryName con "Not support configure MemoryName", se reintenta
    /// una vez con el otro de emmc/ufs (bkerler). Con VIP activo, en
    /// cambio, va por configure_once(): EXACTAMENTE un envío, sin
    /// reintento por renegociación ni fallback de MemoryName.
    pub fn configure(&mut self) -> Result<(), ChannelError> {
        if self.vip.is_active() {
            return self.configure_once();
        }
        let mut memory = self.memory_name.clone();
        let mut offered = self.max_payload_size;
        let mut sends = 0;
        let mut memory_swapped = false;
        loop {
            sends += 1;
            let ack = match self.ack_raw_data_every_num_packets {
                Some(n) => format!(" AckRawDataEveryNumPackets=\"{}\"", n),
                None => String::new(),
            };
            let xml = format!(
                "<configure MemoryName=\"{}\" MaxPayloadSizeToTargetInBytes=\"{}\" Verbose=\"0\" ZlpAwareHost=\"1\" SkipStorageInit=\"{}\"{} />",
                escape_xml_attr(&memory),
                offered,
                if self.skip_storage_init { 1 } else { 0 },
                ack
            );
            self.transport.write(wrap_xml(&xml).as_bytes())?;
            match self.read_configure_response(FIREHOSE_SHORT_TIMEOUT) {
                Ok(negotiated) => {
                    if negotiated != offered && sends < 2 {
                        offered = negotiated;
                        continue;
                    }
                    self.max_payload_size = negotiated;
                    self.memory_name = memory;
                    return Ok(());
                }
                Err(error) => {
                    if !memory_swapped && error.to_string().to_lowercase().contains("not support") {
                        let other = if memory == "emmc" {
                            "ufs"
                        } else if memory == "ufs" {
                            "emmc"
                        } else {
                            return Err(error);
                        };
                        memory = other.to_string();
                        memory_swapped = true;
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }

    /// Envía <configure> EXACTAMENTE una vez (VIP activo): sin
    /// reintento por renegociación de payload ni fallback de
    /// MemoryName (qdl docs/vip.md: el tamaño de payload de
    /// generación debe ser el de ejecución; un segundo configure
    /// consumiría otro digest y desincronizaría la tabla). El
    /// tamaño que propone el equipo se guarda como negociado,
    /// pero NO se reenvía.
    fn configure_once(&mut self) -> Result<(), ChannelError> {
        let ack = match self.ack_raw_data_every_num_packets {
            Some(n) => format!(" AckRawDataEveryNumPackets=\"{}\"", n),
            None => String::new(),
        };
        let xml = format!(
            "<configure MemoryName=\"{}\" MaxPayloadSizeToTargetInBytes=\"{}\" Verbose=\"0\" ZlpAwareHost=\"1\" SkipStorageInit=\"{}\"{} />",
            escape_xml_attr(&self.memory_name),
            self.max_payload_size,
            if self.skip_storage_init { 1 } else { 0 },
            ack
        );
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.vip.after_packet();
        let negotiated = self.read_configure_response(FIREHOSE_SHORT_TIMEOUT)?;
        self.max_payload_size = negotiated;
        Ok(())
    }

    /// Lee la respuesta de un configure: exige ACK y devuelve el
    /// tamaño de payload que dice el equipo (Supported si lo da, si no
    /// el MaxPayloadSizeToTargetInBytes de la respuesta).
    fn read_configure_response(&mut self, timeout: Duration) -> Result<usize, ChannelError> {
        let text = self.read_xml_response(timeout)?;
        if let Some(supported) = xml_attr(&text, "MaxPayloadSizeToTargetInBytesSupported") {
            if let Ok(size) = supported.parse::<usize>() {
                return Ok(size);
            }
        }
        if let Some(size) = xml_attr(&text, "MaxPayloadSizeToTargetInBytes") {
            if let Ok(size) = size.parse::<usize>() {
                return Ok(size);
            }
        }
        Err(ChannelError::Protocol(
            "configure response without MaxPayloadSizeToTargetInBytes".to_string(),
        ))
    }

    /// Detecta el tamaño de sector leyendo el sector 1 (cabecera GPT,
    /// "EFI PART") con 512 y, si no cuadra, con 4096. Si ninguno
    /// cuadra, devuelve 512 (el valor habitual en eMMC). Con VIP
    /// activo, prohibido: esos reads no están en la tabla de
    /// digests (qdl firehose_try_configure los salta con VIP).
    pub fn probe_sector_size(&mut self) -> Result<usize, ChannelError> {
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot probe the sector size while VIP is active: probe reads are not part of the VIP digest table (set FirehoseConfig.sector_size to the generation-time value)".to_string(),
            ));
        }
        for size in [512usize, 4096usize] {
            match self.read_raw_sectors(0, 1, 1, size) {
                Ok(data) => {
                    if data.starts_with(b"EFI PART") {
                        return Ok(size);
                    }
                }
                Err(_) => continue,
            }
        }
        Ok(512)
    }

    /// Lee sectores crudos del almacenamiento: envía <read>, espera
    /// ACK (10 s), lee los datos en chunks y espera el ACK final
    /// (30 s). Tras cada chunk se consume el ZLP que envía el equipo
    /// (ver EdlTransport::drain_zlp).
    pub fn read_raw_sectors(
        &mut self,
        physical_partition_number: u32,
        start_sector: u64,
        num_sectors: u64,
        sector_size: usize,
    ) -> Result<Vec<u8>, ChannelError> {
        // El sector 0 dividiría por cero al calcular los
        // trozos (max_payload_size / sector_size); start()
        // ya garantiza sector_size != 0, pero esta función
        // es pública y el guarda cubre el uso directo.
        if sector_size == 0 {
            return Err(ChannelError::Protocol(
                "read_raw_sectors: sector_size must not be 0".to_string(),
            ));
        }
        let xml = format!(
            "<read SECTOR_SIZE_IN_BYTES=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"{}\" start_sector=\"{}\" />",
            sector_size, num_sectors, physical_partition_number, start_sector
        );
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.vip.after_packet();
        self.read_xml_response(FIREHOSE_SETUP_TIMEOUT)?;
        let total = num_sectors as usize * sector_size;
        let mut out = Vec::with_capacity(total);
        let chunk_sectors = (self.max_payload_size / sector_size).max(1);
        let mut remaining = num_sectors as usize;
        while remaining > 0 {
            let take = remaining.min(chunk_sectors);
            let want = take * sector_size;
            let chunk = self.transport.read_exact(want, FIREHOSE_DATA_TIMEOUT)?;
            out.extend_from_slice(&chunk);
            remaining -= take;
            self.transport.drain_zlp()?;
        }
        self.read_xml_response(FIREHOSE_FINAL_TIMEOUT)?;
        Ok(out)
    }

    /// Lee memoria del equipo (<peek address64="..." size_in_bytes="..."/>):
    /// mismo patrón que read_raw_sectors (ACK, bytes crudos, ACK final).
    /// Útil para leer registros o identidad sin tocar el flash (p. ej.
    /// la dirección del CPUID o del secure-boot, cuando se conoce).
    /// Con VIP activo, prohibido en v1 como el resto de lecturas fuera
    /// del plan generado.
    /// NOTA: la referencia solo da el nombre del comando (Firehose.cs:
    /// PEEK / PEEKCPUID, Firehose_pkts.cs: pkt_peekMem); el patrón
    /// ACK-datos-ACK se reconstruye del read_raw_sectors de este
    /// archivo. Verificar en hardware antes de usar.
    pub fn peek(&mut self, address: u64, size: u32) -> Result<Vec<u8>, ChannelError> {
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot peek memory while VIP is active: peek reads are not part of the VIP digest table in v1".to_string(),
            ));
        }
        if size == 0 {
            return Err(ChannelError::Protocol(
                "peek size must not be 0".to_string(),
            ));
        }
        let xml = format!(
            "<peek address64=\"{}\" size_in_bytes=\"{}\" />",
            address, size
        );
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.vip.after_packet();
        self.read_xml_response(FIREHOSE_SETUP_TIMEOUT)?;
        let chunk = self
            .transport
            .read_exact(size as usize, FIREHOSE_DATA_TIMEOUT)?;
        self.transport.drain_zlp()?;
        self.read_xml_response(FIREHOSE_FINAL_TIMEOUT)?;
        Ok(chunk)
    }

    /// Lee el GPT de un LUN (34 sectores: MBR + cabecera + entradas)
    /// y devuelve sus particiones. El parseo es el laxo de
    /// core::gpt (parse_gpt_lenient), compatible con el que tenía
    /// este archivo: solo la PGPT, sin validar CRCs, hasta 512
    /// entradas de al menos 56 bytes. Las entradas sin nombre se
    /// saltan, como antes.
    pub fn read_gpt(
        &mut self,
        physical_partition_number: u32,
    ) -> Result<Vec<Partition>, ChannelError> {
        // Con VIP activo, prohibido en v1: las lecturas del GPT
        // no forman parte del plan generado (y por tanto no están
        // en la tabla de digests); la resolución de particiones
        // debe venir del plan generado (pendiente).
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot read the GPT while VIP is active: GPT reads are not part of the VIP digest table in v1 (resolve partitions from the generated plan instead)".to_string(),
            ));
        }
        let data = self.read_raw_sectors(physical_partition_number, 0, 34, self.sector_size)?;
        let table = parse_gpt_lenient(&data, self.sector_size)
            .map_err(|error| ChannelError::Protocol(error.to_string()))?;
        let sector_size = self.sector_size as u64;
        Ok(table
            .partitions
            .into_iter()
            .filter(|partition| !partition.name.is_empty())
            .map(|partition| Partition {
                label: partition.name,
                start_sector: partition.first_lba,
                // size_bytes es (last - first + 1) * sector y ya se
                // comprobó sin desbordes al parsear: dividir es exacto.
                num_sectors: partition.size_bytes / sector_size,
                physical_partition_number,
            })
            .collect())
    }

    /// Busca una partición por su etiqueta en los LUN 0..8 (primero
    /// coincidencia exacta, si no, sin distinguir mayúsculas). Los
    /// LUN que fallan se saltan.
    pub fn find_partition(&mut self, label: &str) -> Result<Partition, ChannelError> {
        for lun in 0..8u32 {
            if let Ok(parts) = self.read_gpt(lun) {
                if let Some(part) = parts
                    .iter()
                    .find(|p| p.label == label)
                    .or_else(|| parts.iter().find(|p| p.label.eq_ignore_ascii_case(label)))
                {
                    return Ok(part.clone());
                }
            }
        }
        Err(ChannelError::NotFound(format!(
            "partition \"{}\" not found in GPT (LUNs 0-7)",
            label
        )))
    }

    /// Escribe datos en una partición (por etiqueta): envía <program>,
    /// espera ACK (10 s), envía los datos en chunks de como máximo el
    /// payload negociado (el último sector se rellena con ceros) y
    /// espera el ACK final (30 s, como qdl). Falla si los datos no
    /// caben en la partición (la partición se resuelve leyendo
    /// el GPT, solo lectura, para poder validar que los datos
    /// caben).
    ///
    /// Antes de escribir, toma una copia de seguridad exacta de
    /// la partición (misma convención que MTK) y aborta si la
    /// copia falla; tras escribir, relee la partición y compara
    /// SHA-256 y longitud con la imagen programada. La copia
    /// queda en `last_backup()`. Userdata no se copia (regla
    /// del proyecto).
    ///
    /// Guarda de críticas: una partición crítica (xbl,
    /// xbl_config, abl, boot, modem, fsg, fsc, o la lista
    /// genérica) se rechaza aquí; solo `program_critical()`
    /// la escribe, y solo se llama tras la doble confirmación
    /// de la GUI.
    pub fn program(
        &mut self,
        partition_label: &str,
        filename: &str,
        data: &[u8],
    ) -> Result<(), ChannelError> {
        self.program_inner(partition_label, filename, data, false)
    }

    /// Como `program()`, pero para una partición crítica: el
    /// llamador afirma que el usuario ya la confirmó dos veces
    /// (aviso en el panel + ventana de confirmación con el
    /// motivo). La copia de seguridad y la verificación
    /// posterior se hacen igual.
    pub fn program_critical(
        &mut self,
        partition_label: &str,
        filename: &str,
        data: &[u8],
    ) -> Result<(), ChannelError> {
        self.program_inner(partition_label, filename, data, true)
    }

    fn program_inner(
        &mut self,
        partition_label: &str,
        filename: &str,
        data: &[u8],
        critical_confirmed: bool,
    ) -> Result<(), ChannelError> {
        self.last_backup = None;
        // Con VIP activo, programar por etiqueta no funciona en
        // v1: resolver la partición exige leer el GPT y esas
        // lecturas no están en la tabla de digests (ver
        // read_gpt). La vía futura es resolver la partición
        // desde el plan generado, sin leer el GPT en la sesión.
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot program by partition label while VIP is active: partition resolution needs GPT reads, which are not part of the VIP digest table in v1 (resolve the partition from the generated plan instead)".to_string(),
            ));
        }
        let part = self.find_partition(partition_label)?;
        let sector_size = self.sector_size;
        let num_sectors = data.len().div_ceil(sector_size) as u64;
        if num_sectors > part.num_sectors {
            return Err(ChannelError::Protocol(format!(
                "image ({} sectors) is larger than partition \"{}\" ({} sectors)",
                num_sectors, partition_label, part.num_sectors
            )));
        }
        // Datos con relleno de ceros hasta un número entero de sectores.
        let total = num_sectors as usize * sector_size;
        if !critical_confirmed && is_critical_edl_partition_name(&part.label) {
            let reason = edl_critical_reason(&part.label).unwrap_or("critical partition");
            return Err(ChannelError::Protocol(format!(
                "refusing to program critical partition \"{}\": {reason} Confirm it explicitly (program_critical) after double confirmation.",
                part.label
            )));
        }
        // Copia de seguridad antes de escribir: si falla, se
        // aborta sin mandar nada al equipo. Con VIP activo no se
        // hace (prohibida: la lectura no está en la tabla de
        // digests; en v1 program_inner() ya rechazó arriba, este
        // guarda cubre el día en que la resolución venga del
        // plan generado).
        if !self.vip.is_active() {
            self.last_backup = self.backup_partition_before_write(&part)?;
        }
        let xml = format!(
            "<program SECTOR_SIZE_IN_BYTES=\"{}\" file_sector_offset=\"0\" filename=\"{}\" label=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"{}\" start_sector=\"{}\" />",
            sector_size,
            escape_xml_attr(filename),
            escape_xml_attr(partition_label),
            num_sectors,
            part.physical_partition_number,
            part.start_sector
        );
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.vip.after_packet();
        self.read_xml_response(FIREHOSE_SETUP_TIMEOUT)?;
        let mut padded = data.to_vec();
        padded.resize(total, 0);
        let expected_sha256 = sha256_hex(&padded);
        let chunk_sectors = (self.max_payload_size / sector_size).max(1);
        let mut offset = 0usize;
        while offset < total {
            let take = ((total - offset) / sector_size).min(chunk_sectors);
            let chunk = take * sector_size;
            self.vip.before_packet(self.transport.as_mut())?;
            self.transport.write(&padded[offset..offset + chunk])?;
            self.vip.after_packet();
            offset += chunk;
        }
        self.read_xml_response(FIREHOSE_PROGRAM_FINAL_TIMEOUT)?;
        // Verificación: releer y comparar SHA-256/longitud con
        // la imagen programada (con su relleno a sector). Con VIP
        // activo no se hace (prohibida, mismo motivo que la copia).
        if !self.vip.is_active() {
            self.verify_programmed(&part, &expected_sha256, num_sectors)?;
        }
        Ok(())
    }

    /// Lee una partición entera (por etiqueta, según el GPT) y
    /// devuelve sus bytes. Ojo: la partición entera queda en RAM;
    /// vale para boot o modem, no para leer userdata entera (usa
    /// read_raw_sectors() por trozos para eso).
    pub fn read_partition(&mut self, partition_label: &str) -> Result<Vec<u8>, ChannelError> {
        let part = self.find_partition(partition_label)?;
        self.read_raw_sectors(
            part.physical_partition_number,
            part.start_sector,
            part.num_sectors,
            self.sector_size,
        )
    }

    /// Borra una partición (por etiqueta): envía <erase> y espera ACK
    /// (30 s). qdl no manda physical_partition_number en erase; aquí
    /// sí se manda (el programmer lo ignora si no lo usa) porque en
    /// UFS el LUN importa (la partición se resuelve leyendo el
    /// GPT, solo lectura).
    ///
    /// Antes de borrar, toma una copia de seguridad exacta de
    /// la partición (misma convención que MTK) y aborta si la
    /// copia falla; tras borrar, relee los primeros 4 KiB y
    /// exige que estén a cero. La copia queda en
    /// `last_backup()`. Userdata no se copia (regla del
    /// proyecto).
    ///
    /// Guarda de críticas: igual que `program()`: una
    /// partición crítica se rechaza aquí; solo
    /// `erase_critical()` la borra, tras doble confirmación.
    pub fn erase(&mut self, partition_label: &str) -> Result<(), ChannelError> {
        self.erase_inner(partition_label, false)
    }

    /// Como `erase()`, pero para una partición crítica: el
    /// llamador afirma que el usuario ya la confirmó dos veces
    /// (aviso en el panel + ventana de confirmación con el
    /// motivo). La copia de seguridad y la comprobación
    /// posterior se hacen igual.
    pub fn erase_critical(&mut self, partition_label: &str) -> Result<(), ChannelError> {
        self.erase_inner(partition_label, true)
    }

    fn erase_inner(
        &mut self,
        partition_label: &str,
        critical_confirmed: bool,
    ) -> Result<(), ChannelError> {
        self.last_backup = None;
        // Con VIP activo, borrar por etiqueta no funciona en v1,
        // por el mismo motivo que program_inner(): resolver la
        // partición exige leer el GPT.
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot erase by partition label while VIP is active: partition resolution needs GPT reads, which are not part of the VIP digest table in v1 (resolve the partition from the generated plan instead)".to_string(),
            ));
        }
        let part = self.find_partition(partition_label)?;
        if !critical_confirmed && is_critical_edl_partition_name(&part.label) {
            let reason = edl_critical_reason(&part.label).unwrap_or("critical partition");
            return Err(ChannelError::Protocol(format!(
                "refusing to erase critical partition \"{}\": {reason} Confirm it explicitly (erase_critical) after double confirmation.",
                part.label
            )));
        }
        // Copia de seguridad antes de borrar: si falla, se
        // aborta sin mandar nada al equipo. Con VIP activo no se
        // hace (prohibida, mismo motivo que en program_inner()).
        if !self.vip.is_active() {
            self.last_backup = self.backup_partition_before_write(&part)?;
        }
        let xml = format!(
            "<erase PAGES_PER_BLOCK=\"0\" SECTOR_SIZE_IN_BYTES=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"{}\" start_sector=\"{}\" />",
            self.sector_size,
            part.num_sectors,
            part.physical_partition_number,
            part.start_sector
        );
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.vip.after_packet();
        self.read_xml_response(FIREHOSE_FINAL_TIMEOUT)?;
        // Comprobación puntual: los primeros 4 KiB deben estar
        // a cero tras el borrado. Con VIP activo no se hace
        // (prohibida, mismo motivo que la copia).
        if !self.vip.is_active() {
            self.verify_erased(&part)?;
        }
        Ok(())
    }

    /// Aplica un patch (rawprogram patch0.xml): escribe `value` en
    /// `byte_offset` dentro del sector `start_sector` de la partición.
    /// filename es siempre "DISK" (qdl firehose.c). El parche tiene
    /// que caber en un solo sector: byte_offset + size_in_bytes no
    /// puede pasar del tamaño de sector, y size_in_bytes no puede
    /// ser 0 (la partición se resuelve leyendo el GPT, solo
    /// lectura).
    pub fn patch(
        &mut self,
        partition_label: &str,
        byte_offset: u32,
        size_in_bytes: u32,
        value: &str,
    ) -> Result<(), ChannelError> {
        // Con VIP activo, el parche por etiqueta no funciona en
        // v1, por el mismo motivo que program_inner(): resolver
        // la partición exige leer el GPT.
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot patch by partition label while VIP is active: partition resolution needs GPT reads, which are not part of the VIP digest table in v1 (resolve the partition from the generated plan instead)".to_string(),
            ));
        }
        let part = self.find_partition(partition_label)?;
        if size_in_bytes == 0 {
            return Err(ChannelError::Protocol(
                "patch size_in_bytes must not be 0".to_string(),
            ));
        }
        if byte_offset as u64 + size_in_bytes as u64 > self.sector_size as u64 {
            return Err(ChannelError::Protocol(format!(
                "patch (byte_offset {byte_offset} + {size_in_bytes} bytes) exceeds one sector ({} bytes)",
                self.sector_size
            )));
        }
        let xml = format!(
            "<patch SECTOR_SIZE_IN_BYTES=\"{}\" byte_offset=\"{}\" filename=\"DISK\" physical_partition_number=\"{}\" size_in_bytes=\"{}\" start_sector=\"{}\" value=\"{}\" />",
            self.sector_size,
            byte_offset,
            part.physical_partition_number,
            size_in_bytes,
            part.start_sector,
            escape_xml_attr(value)
        );
        self.send_xml_timeout(&xml, FIREHOSE_SHORT_TIMEOUT)?;
        Ok(())
    }

    /// Programa `data` en sectores absolutos (rawprogram): sin
    /// resolver por etiqueta GPT. `num_sectors` se deriva de
    /// `data.len()` redondeado al tamaño de sector, como en
    /// `program_inner()`. Escribe xbl/GPT sin copia de
    /// seguridad previa y sin verificación posterior: el equipo
    /// ya está brickeado (debrick) y no hay GPT válida que
    /// leer. Por eso exige confirmación crítica explícita del
    /// llamador (`critical_confirmed`, doble confirmación como
    /// `program_critical()`): sin ella se rechaza. Con VIP
    /// activo, error (mismo motivo que `program_inner()` en
    /// v1: el flujo rawprogram no está en la tabla de digests).
    /// La etiqueta del <program> es el nombre del fichero: no
    /// hay partición que nombrar.
    pub fn program_raw_sectors(
        &mut self,
        physical_partition_number: u32,
        start_sector: u64,
        filename: &str,
        data: &[u8],
        critical_confirmed: bool,
    ) -> Result<(), ChannelError> {
        if !critical_confirmed {
            return Err(ChannelError::Protocol(
                "refusing to program raw sectors without explicit critical confirmation: rawprogram writes xbl/GPT with no backup (program_raw_sectors needs double confirmation, like program_critical)".to_string(),
            ));
        }
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot program raw sectors while VIP is active: the rawprogram flow is not part of the VIP digest table in v1".to_string(),
            ));
        }
        if self.sector_size == 0 {
            return Err(ChannelError::Protocol(
                "cannot program raw sectors: sector_size is 0 (session not started)".to_string(),
            ));
        }
        if data.is_empty() {
            return Err(ChannelError::Protocol(
                "cannot program raw sectors: empty image".to_string(),
            ));
        }
        // Sin copia de seguridad: lo que hubiera de una
        // operación anterior no vale para esta escritura.
        self.last_backup = None;
        let sector_size = self.sector_size;
        let num_sectors = data.len().div_ceil(sector_size) as u64;
        let total = num_sectors as usize * sector_size;
        let xml = format!(
            "<program SECTOR_SIZE_IN_BYTES=\"{}\" file_sector_offset=\"0\" filename=\"{}\" label=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"{}\" start_sector=\"{}\" />",
            sector_size,
            escape_xml_attr(filename),
            escape_xml_attr(filename),
            num_sectors,
            physical_partition_number,
            start_sector
        );
        self.vip.before_packet(self.transport.as_mut())?;
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.vip.after_packet();
        self.read_xml_response(FIREHOSE_SETUP_TIMEOUT)?;
        let mut padded = data.to_vec();
        padded.resize(total, 0);
        let chunk_sectors = (self.max_payload_size / sector_size).max(1);
        let mut offset = 0usize;
        while offset < total {
            let take = ((total - offset) / sector_size).min(chunk_sectors);
            let chunk = take * sector_size;
            self.vip.before_packet(self.transport.as_mut())?;
            self.transport.write(&padded[offset..offset + chunk])?;
            self.vip.after_packet();
            offset += chunk;
        }
        self.read_xml_response(FIREHOSE_PROGRAM_FINAL_TIMEOUT)?;
        Ok(())
    }

    /// Aplica un parche en sector absoluto (patch XML con
    /// `filename="DISK"`): escribe `value` en `byte_offset`
    /// dentro del sector `start_sector`. `value` se pasa tal
    /// cual al programmer: las expresiones
    /// `NUM_DISK_SECTORS-6.` y `CRC32(2,4096)` las evalúa el
    /// propio programmer, no el host — no evaluarlas aquí.
    /// Mismas guardas que `patch()` (un solo sector,
    /// `size_in_bytes != 0`) y mismo régimen de confirmación
    /// crítica que `program_raw_sectors()` (todo lo que toca
    /// es GPT: sin doble confirmación se rechaza). Con VIP
    /// activo, error (mismo motivo que `patch()` en v1).
    pub fn patch_raw_sectors(
        &mut self,
        physical_partition_number: u32,
        start_sector: u64,
        byte_offset: u32,
        size_in_bytes: u32,
        value: &str,
        critical_confirmed: bool,
    ) -> Result<(), ChannelError> {
        if !critical_confirmed {
            return Err(ChannelError::Protocol(
                "refusing to patch raw sectors without explicit critical confirmation: rawprogram patches GPT with no backup (patch_raw_sectors needs double confirmation, like program_critical)".to_string(),
            ));
        }
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot patch raw sectors while VIP is active: the rawprogram flow is not part of the VIP digest table in v1".to_string(),
            ));
        }
        if size_in_bytes == 0 {
            return Err(ChannelError::Protocol(
                "patch size_in_bytes must not be 0".to_string(),
            ));
        }
        if byte_offset as u64 + size_in_bytes as u64 > self.sector_size as u64 {
            return Err(ChannelError::Protocol(format!(
                "patch (byte_offset {byte_offset} + {size_in_bytes} bytes) exceeds one sector ({} bytes)",
                self.sector_size
            )));
        }
        let xml = format!(
            "<patch SECTOR_SIZE_IN_BYTES=\"{}\" byte_offset=\"{}\" filename=\"DISK\" physical_partition_number=\"{}\" size_in_bytes=\"{}\" start_sector=\"{}\" value=\"{}\" />",
            self.sector_size,
            byte_offset,
            physical_partition_number,
            size_in_bytes,
            start_sector,
            escape_xml_attr(value)
        );
        self.send_xml_timeout(&xml, FIREHOSE_SHORT_TIMEOUT)?;
        Ok(())
    }

    /// Pide la información del almacenamiento (el JSON de storage_info
    /// llega en una línea <log> de la respuesta, que se devuelve tal
    /// cual para que quien llama lo parse).
    pub fn get_storage_info(
        &mut self,
        physical_partition_number: u32,
    ) -> Result<String, ChannelError> {
        // Con VIP activo, prohibido en v1: <getstorageinfo> no
        // forma parte del plan generado (y por tanto no está en
        // la tabla de digests).
        if self.vip.is_active() {
            return Err(ChannelError::Protocol(
                "cannot request storage info while VIP is active: getstorageinfo is not part of the VIP digest table in v1".to_string(),
            ));
        }
        let xml = format!(
            "<getstorageinfo physical_partition_number=\"{}\" />",
            physical_partition_number
        );
        self.send_xml_timeout(&xml, FIREHOSE_FINAL_TIMEOUT)
    }

    /// Como get_storage_info(), pero con el JSON ya parseado en
    /// StorageInfo. Hereda la guarda VIP de get_storage_info().
    pub fn get_storage_info_typed(
        &mut self,
        physical_partition_number: u32,
    ) -> Result<StorageInfo, ChannelError> {
        let text = self.get_storage_info(physical_partition_number)?;
        parse_storage_info_json(&text)
    }

    /// Marca un LUN como arrancable (<setbootablestoragedrive>).
    /// Cambia configuración persistente del equipo.
    pub fn set_bootable(&mut self, physical_partition_number: u32) -> Result<(), ChannelError> {
        let xml = format!(
            "<setbootablestoragedrive value=\"{}\" />",
            physical_partition_number
        );
        self.send_xml_timeout(&xml, FIREHOSE_SHORT_TIMEOUT)?;
        Ok(())
    }

    /// Reinicia el equipo (<power value="reset" />) y vacía los logs
    /// que queden (1 s). Después de esto, la sesión ya no sirve.
    /// No escribe flash, pero reinicia el equipo.
    pub fn power_reset(&mut self) -> Result<(), ChannelError> {
        self.send_xml_timeout(
            "<power value=\"reset\" DelayInSeconds=\"10\" />",
            FIREHOSE_SHORT_TIMEOUT,
        )?;
        let _ = self.read_xml_text(Duration::from_secs(1));
        Ok(())
    }

    /// Reinicia el equipo de vuelta a EDL (<power value="reset_to_edl" />).
    /// Después de esto, la sesión ya no sirve.
    /// NOTA: la cadena exacta del valor no está en el fuente público
    /// de referencia (Firehose.cs: Reset_To_Edl es un stub); es la
    /// forma habitual de Firehose. Verificar en hardware antes de usar.
    pub fn power_reset_to_edl(&mut self) -> Result<(), ChannelError> {
        self.send_xml_timeout("<power value=\"reset_to_edl\" />", FIREHOSE_SHORT_TIMEOUT)?;
        let _ = self.read_xml_text(Duration::from_secs(1));
        Ok(())
    }

    /// Reinicio parcial del programmer (<power value="partial_reset" />):
    /// reinicia el programmer sin reiniciar el equipo. Solo en
    /// programmers que lo anuncian (SharpEDLClient usb.cs:
    /// isSupportPartialReset). Después de esto, la sesión ya no sirve.
    /// NOTA: igual que reset_to_edl, la cadena exacta del valor no
    /// está en el fuente público de referencia (stub); verificar en
    /// hardware antes de usar.
    pub fn power_partial_reset(&mut self) -> Result<(), ChannelError> {
        self.send_xml_timeout("<power value=\"partial_reset\" />", FIREHOSE_SHORT_TIMEOUT)?;
        let _ = self.read_xml_text(Duration::from_secs(1));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::transport::FakeEdlTransport;
    use super::*;
    use crate::mtk::da::sha256_hex;
    use std::sync::{Arc, Mutex};

    #[test]
    fn critical_edl_names_are_all_critical() {
        for name in CRITICAL_EDL_PARTITION_NAMES {
            assert!(
                is_critical_edl_partition_name(name),
                "{name} must be critical"
            );
        }
        // Los 7 nombres que pide la revisión están en la lista.
        for name in ["xbl", "xbl_config", "abl", "boot", "modem", "fsg", "fsc"] {
            assert!(
                CRITICAL_EDL_PARTITION_NAMES.contains(&name),
                "{name} must be in CRITICAL_EDL_PARTITION_NAMES"
            );
        }
    }

    #[test]
    fn critical_edl_check_is_case_and_space_insensitive() {
        assert!(is_critical_edl_partition_name("XBL"));
        assert!(is_critical_edl_partition_name(" Boot "));
        assert!(is_critical_edl_partition_name("MoDem"));
        assert!(is_critical_edl_partition_name("FSG"));
        assert!(is_critical_edl_partition_name("xbl_config"));
    }

    #[test]
    fn critical_edl_check_also_covers_the_shared_list() {
        // La lista genérica (preloader, pgpt, seccfg, ...) también
        // protege en EDL aunque no sea de Qualcomm.
        assert!(is_critical_edl_partition_name("preloader"));
        assert!(is_critical_edl_partition_name("PGPT"));
        assert!(is_critical_edl_partition_name("seccfg"));
        assert!(is_critical_edl_partition_name("nvram"));
    }

    #[test]
    fn critical_edl_check_rejects_non_critical_names() {
        for name in [
            "system", "vendor", "super", "frp", "userdata", "persist", "",
        ] {
            assert!(
                !is_critical_edl_partition_name(name),
                "{name:?} must not be critical"
            );
        }
    }

    #[test]
    fn critical_reason_names_the_risk_for_each_edl_name() {
        for name in CRITICAL_EDL_PARTITION_NAMES {
            let reason = edl_critical_reason(name);
            assert!(reason.is_some(), "{name} must have a reason");
            assert!(!reason.expect("reason").is_empty());
        }
        assert!(edl_critical_reason("system").is_none());
        assert!(edl_critical_reason("userdata").is_none());
        // La lista genérica también tiene motivo.
        assert!(edl_critical_reason("preloader").is_some());
    }

    #[test]
    fn backup_plan_skips_userdata_at_any_size() {
        assert_eq!(edl_backup_plan("userdata", 0), EdlBackupPlan::SkipUserdata);
        assert_eq!(
            edl_backup_plan("userdata", 64 * 1024 * 1024 * 1024),
            EdlBackupPlan::SkipUserdata
        );
        assert_eq!(
            edl_backup_plan("USRDATA", 1024),
            EdlBackupPlan::SkipUserdata
        );
    }

    #[test]
    fn backup_plan_reads_small_partitions_whole_and_streams_large_ones() {
        assert_eq!(edl_backup_plan("boot", 1024), EdlBackupPlan::WholeRead);
        assert_eq!(
            edl_backup_plan("boot", BACKUP_WHOLE_READ_LIMIT),
            EdlBackupPlan::WholeRead
        );
        assert_eq!(
            edl_backup_plan("super", BACKUP_WHOLE_READ_LIMIT + 1),
            EdlBackupPlan::Stream
        );
        assert_eq!(
            edl_backup_plan("super", 4 * 1024 * 1024 * 1024),
            EdlBackupPlan::Stream
        );
    }

    #[test]
    fn readback_check_accepts_matching_hash_and_length() {
        let data = b"boot image bytes";
        let hash = sha256_hex(data);
        assert!(check_readback(&hash, data.len(), &hash, data.len(), None).is_ok());
    }

    #[test]
    fn readback_check_rejects_a_different_hash_and_names_the_backup() {
        let backup = EdlBackupInfo {
            path: PathBuf::from("C:\\backups\\boot-20261126-120000.bin"),
            sha256: "aa".to_string(),
            size: 16,
        };
        let error = check_readback(
            &sha256_hex(b"expected"),
            8,
            &sha256_hex(b"actual"),
            8,
            Some(&backup),
        )
        .expect_err("a different hash must fail verification");
        let message = error.to_string();
        assert!(message.contains("verification failed"), "{message}");
        assert!(message.contains("boot-20261126-120000.bin"), "{message}");
    }

    #[test]
    fn readback_check_rejects_a_different_length() {
        let hash = sha256_hex(b"same bytes");
        let error = check_readback(&hash, 10, &hash, 11, None)
            .expect_err("a different length must fail verification");
        assert!(error.to_string().contains("verification failed"));
    }

    #[test]
    fn readback_check_without_backup_says_there_is_none() {
        let error = check_readback(&sha256_hex(b"expected"), 8, &sha256_hex(b"actual"), 8, None)
            .expect_err("a different hash must fail verification");
        assert!(error.to_string().contains("No backup was taken"));
    }

    #[test]
    fn spot_check_zero_only_accepts_zero_bytes() {
        assert!(spot_check_zero(&[]));
        assert!(spot_check_zero(&[0, 0, 0, 0]));
        assert!(spot_check_zero(&vec![0u8; 4096]));
        assert!(!spot_check_zero(&[0, 0, 1, 0]));
        assert!(!spot_check_zero(&[1]));
    }

    // --- XML puro (helpers de firehose.rs) ---

    #[test]
    fn wrap_xml_wraps_bare_commands_and_passes_full_documents_through() {
        assert_eq!(
            wrap_xml("<nop />"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><nop /></data>"
        );
        let doc = "<?xml version=\"1.0\"?><data><nop /></data>";
        assert_eq!(wrap_xml(doc), doc);
        // Con espacios delante también se reconoce como documento.
        assert_eq!(wrap_xml(&format!("  {doc}")), format!("  {doc}"));
    }

    #[test]
    fn escape_xml_attr_escapes_ampersand_and_quote() {
        assert_eq!(escape_xml_attr("plain"), "plain");
        assert_eq!(escape_xml_attr("a&b"), "a&amp;b");
        assert_eq!(escape_xml_attr("say \"hi\""), "say &quot;hi&quot;");
        assert_eq!(escape_xml_attr("a&\"b"), "a&amp;&quot;b");
    }

    #[test]
    fn xml_attr_finds_values_and_returns_none_when_absent() {
        let text = "<response value=\"ACK\" MaxPayloadSizeToTargetInBytes=\"1048576\" />";
        assert_eq!(xml_attr(text, "value"), Some("ACK"));
        assert_eq!(
            xml_attr(text, "MaxPayloadSizeToTargetInBytes"),
            Some("1048576")
        );
        assert_eq!(xml_attr(text, "missing"), None);
        assert_eq!(xml_attr("", "value"), None);
        // El primer atributo con ese nombre gana.
        assert_eq!(
            xml_attr("<a value=\"first\" value=\"second\" />", "value"),
            Some("first")
        );
    }

    #[test]
    fn response_value_reads_ack_nak_and_none() {
        assert_eq!(
            response_value("<data><response value=\"ACK\" /></data>"),
            Some("ACK")
        );
        assert_eq!(
            response_value("<data><log value=\"x\" /><response value=\"NAK\" /></data>"),
            Some("NAK")
        );
        assert_eq!(response_value("<data><log value=\"x\" /></data>"), None);
        assert_eq!(response_value(""), None);
    }

    #[test]
    fn extract_logs_collects_all_log_lines() {
        let text = concat!(
            "<data>",
            "<log value=\"first\" />",
            "<log value=\"second: with spaces\" />",
            "<response value=\"ACK\" />",
            "</data>"
        );
        assert_eq!(
            extract_logs(text),
            vec!["first".to_string(), "second: with spaces".to_string()]
        );
        assert!(extract_logs("<data><response value=\"ACK\" /></data>").is_empty());
        assert!(extract_logs("").is_empty());
    }

    #[test]
    fn partition_size_bytes_multiplies_sectors() {
        let part = Partition {
            label: "system".to_string(),
            start_sector: 100,
            num_sectors: 8,
            physical_partition_number: 0,
        };
        assert_eq!(part.size_bytes(512), 4096);
        assert_eq!(part.size_bytes(4096), 32768);
        let empty = Partition {
            label: "x".to_string(),
            start_sector: 0,
            num_sectors: 0,
            physical_partition_number: 0,
        };
        assert_eq!(empty.size_bytes(512), 0);
    }

    // --- Flujo Firehose con transporte falso ---

    /// Candado para los tests que tocan LOCALAPPDATA: la
    /// variable es global del proceso y los tests corren en
    /// paralelo, así que estos tres se serializan entre sí.
    static BACKUP_ENV_LOCK: Mutex<()> = Mutex::new(());

    fn ack_packet() -> Vec<u8> {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><response value=\"ACK\" /></data>"
            .to_vec()
    }

    fn ack_with_payload_size(size: usize) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><response value=\"ACK\" MaxPayloadSizeToTargetInBytes=\"{size}\" MaxPayloadSizeToTargetInBytesSupported=\"{size}\" /></data>"
        )
        .into_bytes()
    }

    fn nak_packet(message: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><log value=\"{message}\" /><response value=\"NAK\" /></data>"
        )
        .into_bytes()
    }

    fn greeting_packet() -> Vec<u8> {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><log value=\"Firehose version 1.0\" /></data>"
            .to_vec()
    }

    /// GPT mínima de 34 sectores (sector 512) con estas entradas
    /// (nombre, primer LBA, nº de sectores), según el layout UEFI
    /// que parsea core::gpt (parse_gpt_lenient no valida CRCs):
    /// cabecera "EFI PART" en LBA1, array de entradas en LBA2,
    /// entradas de 128 bytes con el nombre en UTF-16LE en +56.
    fn gpt_bytes(entries: &[(&str, u64, u64)]) -> Vec<u8> {
        const SECTOR: usize = 512;
        let mut data = vec![0u8; 34 * SECTOR];
        let header = SECTOR;
        data[header..header + 8].copy_from_slice(b"EFI PART");
        data[header + 12..header + 16].copy_from_slice(&92u32.to_le_bytes());
        data[header + 24..header + 32].copy_from_slice(&1u64.to_le_bytes());
        data[header + 72..header + 80].copy_from_slice(&2u64.to_le_bytes());
        data[header + 80..header + 84].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        data[header + 84..header + 88].copy_from_slice(&128u32.to_le_bytes());
        for (index, (name, first_lba, num_sectors)) in entries.iter().enumerate() {
            let entry = 2 * SECTOR + index * 128;
            data[entry..entry + 16].copy_from_slice(&[1u8; 16]);
            data[entry + 32..entry + 40].copy_from_slice(&first_lba.to_le_bytes());
            data[entry + 40..entry + 48]
                .copy_from_slice(&(first_lba + num_sectors - 1).to_le_bytes());
            for (i, unit) in name.encode_utf16().enumerate() {
                data[entry + 56 + i * 2..entry + 58 + i * 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        data
    }

    /// Guion de respuestas enlatadas: paquetes XML en orden y
    /// flujo de bytes exactos (datos crudos de read_raw_sectors)
    /// en orden. Cada `raw_read`/`gpt_read` consume un ACK de
    /// setup, los datos y un ACK final, como el equipo real.
    #[derive(Default)]
    struct Script {
        packets: Vec<Vec<u8>>,
        exact: Vec<u8>,
    }

    impl Script {
        fn new() -> Self {
            Self::default()
        }

        fn packet(mut self, packet: Vec<u8>) -> Self {
            self.packets.push(packet);
            self
        }

        fn raw_read(mut self, data: &[u8]) -> Self {
            self.packets.push(ack_packet());
            self.exact.extend_from_slice(data);
            self.packets.push(ack_packet());
            self
        }

        fn gpt_read(self, entries: &[(&str, u64, u64)]) -> Self {
            self.raw_read(&gpt_bytes(entries))
        }

        fn fake(self) -> FakeEdlTransport {
            FakeEdlTransport::new(self.packets, self.exact)
        }
    }

    fn session_from_script(script: Script) -> (FirehoseSession, Arc<Mutex<Vec<u8>>>) {
        let fake = script.fake();
        let written = fake.written_handle();
        (FirehoseSession::from_transport(Box::new(fake)), written)
    }

    fn written_text(written: &Arc<Mutex<Vec<u8>>>) -> String {
        String::from_utf8_lossy(&written.lock().expect("written")).into_owned()
    }

    /// Carpeta temporal de backups para los tests de flujo
    /// completo: LOCALAPPDATA apuntando a un temp dir propio,
    /// para no escribir en la carpeta real de backups. Se
    /// borra al final de cada test que la usa.
    fn temp_backup_root(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aleja-edl-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("LOCALAPPDATA", &dir);
        dir
    }

    fn remove_backup(info: &EdlBackupInfo, root: &std::path::Path) {
        let _ = std::fs::remove_file(&info.path);
        let _ = std::fs::remove_file(info.path.with_extension("json"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn start_reads_greeting_and_configures() {
        let script = Script::new()
            .packet(greeting_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let session = FirehoseSession::start(
            Box::new(fake),
            FirehoseConfig {
                sector_size: 512,
                ..FirehoseConfig::default()
            },
        )
        .expect("start");
        assert!(session.greeting.contains("Firehose version 1.0"));
        assert_eq!(session.max_payload_size, 1024 * 1024);
        assert_eq!(session.memory_name, "emmc");
        assert_eq!(session.sector_size, 512);
        assert!(written_text(&written).contains("<configure"));
    }

    #[test]
    fn start_negotiates_smaller_payload_size() {
        let script = Script::new()
            .packet(greeting_packet())
            .packet(ack_with_payload_size(512 * 1024))
            .packet(ack_with_payload_size(512 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let session = FirehoseSession::start(
            Box::new(fake),
            FirehoseConfig {
                sector_size: 512,
                ..FirehoseConfig::default()
            },
        )
        .expect("start");
        assert_eq!(session.max_payload_size, 512 * 1024);
        // El configure se reenvía una vez con el tamaño negociado.
        assert_eq!(written_text(&written).matches("<configure").count(), 2);
        assert!(written_text(&written).contains("MaxPayloadSizeToTargetInBytes=\"524288\""));
    }

    #[test]
    fn start_retries_configure_with_other_memory_name() {
        let script = Script::new()
            .packet(greeting_packet())
            .packet(nak_packet("Not support configure MemoryName"))
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let session = FirehoseSession::start(
            Box::new(fake),
            FirehoseConfig {
                sector_size: 512,
                ..FirehoseConfig::default()
            },
        )
        .expect("start");
        assert_eq!(session.memory_name, "ufs");
        let text = written_text(&written);
        assert!(text.contains("MemoryName=\"emmc\""));
        assert!(text.contains("MemoryName=\"ufs\""));
    }

    #[test]
    fn start_fails_when_no_greeting_arrives() {
        // Sin paquetes enlatados el saludo agota sus 5 s: este
        // test tarda ~5 s a propósito (es el único con espera).
        let fake = FakeEdlTransport::new(vec![], vec![]);
        let error = FirehoseSession::start(Box::new(fake), FirehoseConfig::default())
            .err()
            .expect("no greeting must fail");
        assert!(
            error
                .to_string()
                .contains("timed out waiting for Firehose XML"),
            "{error}"
        );
    }

    #[test]
    fn send_xml_returns_ack_text_with_logs() {
        let script = Script::new().packet(
            b"<?xml version=\"1.0\"?><data><log value=\"hello\" /><response value=\"ACK\" /></data>"
                .to_vec(),
        );
        let (mut session, written) = session_from_script(script);
        let text = session.send_xml("<nop />").expect("nop");
        assert!(text.contains("hello"));
        assert!(text.contains("ACK"));
        assert!(written_text(&written).contains("<nop />"));
    }

    #[test]
    fn send_xml_reports_nak_with_logs() {
        let script = Script::new().packet(nak_packet("sector 5 is bad"));
        let (mut session, _) = session_from_script(script);
        let error = session.send_xml("<nop />").expect_err("NAK must fail");
        assert!(
            error.to_string().contains("firehose NAK: sector 5 is bad"),
            "{error}"
        );
    }

    #[test]
    fn read_raw_sectors_returns_data_between_acks() {
        let data: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        let script = Script::new().raw_read(&data);
        let (mut session, written) = session_from_script(script);
        let out = session.read_raw_sectors(0, 100, 2, 512).expect("read");
        assert_eq!(out, data);
        let text = written_text(&written);
        assert!(text.contains("<read"));
        assert!(text.contains("start_sector=\"100\""));
        assert!(text.contains("num_partition_sectors=\"2\""));
    }

    #[test]
    fn read_raw_sectors_fails_on_nak_setup() {
        let script = Script::new().packet(nak_packet("read failed"));
        let (mut session, _) = session_from_script(script);
        let error = session
            .read_raw_sectors(0, 0, 2, 512)
            .expect_err("NAK on <read> must fail");
        assert!(
            error.to_string().contains("firehose NAK: read failed"),
            "{error}"
        );
    }

    #[test]
    fn probe_sector_size_finds_512_from_gpt_header() {
        let mut sector = vec![0u8; 512];
        sector[..8].copy_from_slice(b"EFI PART");
        let script = Script::new().raw_read(&sector);
        let (mut session, _) = session_from_script(script);
        assert_eq!(session.probe_sector_size().expect("probe 512"), 512);
    }

    #[test]
    fn probe_sector_size_falls_back_to_4096() {
        let junk = vec![0xAAu8; 512];
        let mut sector = vec![0u8; 4096];
        sector[..8].copy_from_slice(b"EFI PART");
        let script = Script::new().raw_read(&junk).raw_read(&sector);
        let (mut session, _) = session_from_script(script);
        assert_eq!(session.probe_sector_size().expect("probe 4096"), 4096);
    }

    #[test]
    fn find_partition_finds_label_and_is_case_insensitive() {
        let script = Script::new().gpt_read(&[("system", 100, 8), ("boot", 200, 16)]);
        let (mut session, _) = session_from_script(script);
        let part = session.find_partition("BOOT").expect("boot");
        assert_eq!(part.label, "boot");
        assert_eq!(part.start_sector, 200);
        assert_eq!(part.num_sectors, 16);
        assert_eq!(part.physical_partition_number, 0);
    }

    #[test]
    fn find_partition_errors_when_label_missing() {
        let mut script = Script::new().gpt_read(&[("system", 100, 8)]);
        for _ in 0..7 {
            script = script.packet(nak_packet("no gpt here"));
        }
        let (mut session, _) = session_from_script(script);
        let error = session
            .find_partition("modem")
            .expect_err("modem is not in the GPT");
        assert!(error.to_string().contains("modem"), "{error}");
    }

    #[test]
    fn read_partition_returns_whole_partition() {
        let data: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
        let script = Script::new().gpt_read(&[("boot", 200, 16)]).raw_read(&data);
        let (mut session, _) = session_from_script(script);
        let out = session.read_partition("boot").expect("read boot");
        assert_eq!(out, data);
    }

    #[test]
    fn program_final_ack_timeout_is_120_seconds() {
        // El ACK final de <program> llega cuando el programador
        // termina de escribir en flash (una partición grande
        // tarda minutos): qdl espera 120 s (program.c), no los
        // 30 s del resto de ACKs finales. El fake no simula un
        // ACK lento sin esperar el timeout entero, así que el
        // valor queda fijado aquí y el uso en program_inner()
        // se verifica por inspección contra qdl.
        assert_eq!(FIREHOSE_PROGRAM_FINAL_TIMEOUT.as_secs(), 120);
    }

    #[test]
    fn program_rejects_critical_partition_before_backup() {
        let script = Script::new().gpt_read(&[("xbl", 10, 4), ("system", 100, 8)]);
        let (mut session, written) = session_from_script(script);
        let error = session
            .program("xbl", "xbl.img", &[1, 2, 3])
            .expect_err("xbl is critical");
        assert!(
            error
                .to_string()
                .contains("refusing to program critical partition"),
            "{error}"
        );
        // La partición se resolvió por GPT, pero no se mandó
        // <program> ni se tomó copia (no hay <read> de backup:
        // solo la lectura de la GPT).
        let text = written_text(&written);
        assert!(text.contains("<read"));
        assert!(!text.contains("<program"));
    }

    #[test]
    fn program_critical_writes_verifies_and_backs_up() {
        let _env_guard = BACKUP_ENV_LOCK.lock().expect("backup env lock");
        let root = temp_backup_root("program");
        let old_contents = vec![0xAAu8; 4096];
        let image = vec![0x55u8; 1000];
        let mut padded = image.clone();
        padded.resize(1024, 0);
        let script = Script::new()
            .gpt_read(&[("system", 100, 8)])
            .gpt_read(&[("system", 100, 8)])
            .raw_read(&old_contents)
            .packet(ack_packet())
            .packet(ack_packet())
            .raw_read(&padded);
        let (mut session, written) = session_from_script(script);
        session
            .program_critical("system", "system.img", &image)
            .expect("program system");
        let backup = session
            .last_backup()
            .expect("a backup must have been taken");
        assert_eq!(backup.size, 4096);
        assert_eq!(
            std::fs::read(&backup.path).expect("backup file"),
            old_contents
        );
        let text = written_text(&written);
        assert!(text.contains("<program"));
        assert!(text.contains("label=\"system\""));
        assert!(text.contains("num_partition_sectors=\"2\""));
        // Los datos programados van en el cable, con el relleno
        // de ceros hasta el sector completo.
        let raw = written.lock().expect("written").clone();
        assert!(raw.windows(image.len()).any(|w| w == image.as_slice()));
        remove_backup(backup, &root);
    }

    #[test]
    fn erase_rejects_critical_partition() {
        let script = Script::new().gpt_read(&[("modem", 50, 8)]);
        let (mut session, written) = session_from_script(script);
        let error = session.erase("modem").expect_err("modem is critical");
        assert!(
            error
                .to_string()
                .contains("refusing to erase critical partition"),
            "{error}"
        );
        assert!(!written_text(&written).contains("<erase"));
    }

    #[test]
    fn erase_writes_backup_and_spot_checks_zero() {
        let _env_guard = BACKUP_ENV_LOCK.lock().expect("backup env lock");
        let root = temp_backup_root("erase");
        let old_contents = vec![0xBBu8; 8192];
        let zeros = vec![0u8; 4096];
        let script = Script::new()
            .gpt_read(&[("frp", 50, 16)])
            .gpt_read(&[("frp", 50, 16)])
            .raw_read(&old_contents)
            .packet(ack_packet())
            .raw_read(&zeros);
        let (mut session, written) = session_from_script(script);
        session.erase("frp").expect("erase frp");
        let backup = session
            .last_backup()
            .expect("a backup must have been taken");
        assert_eq!(backup.size, 8192);
        assert_eq!(
            std::fs::read(&backup.path).expect("backup file"),
            old_contents
        );
        assert!(written_text(&written).contains("<erase"));
        remove_backup(backup, &root);
    }

    #[test]
    fn erase_fails_verification_when_not_zero() {
        let _env_guard = BACKUP_ENV_LOCK.lock().expect("backup env lock");
        let root = temp_backup_root("erase-bad");
        let old_contents = vec![0xBBu8; 8192];
        let mut not_zero = vec![0u8; 4096];
        not_zero[100] = 1;
        let script = Script::new()
            .gpt_read(&[("frp", 50, 16)])
            .gpt_read(&[("frp", 50, 16)])
            .raw_read(&old_contents)
            .packet(ack_packet())
            .raw_read(&not_zero);
        let (mut session, _) = session_from_script(script);
        let error = session.erase("frp").expect_err("spot-check must fail");
        assert!(
            error.to_string().contains("erase verification failed"),
            "{error}"
        );
        // La copia sí se tomó antes de borrar: queda para restaurar.
        let backup = session
            .last_backup()
            .expect("a backup must have been taken");
        remove_backup(backup, &root);
    }

    #[test]
    fn patch_rejects_zero_size_and_overflow() {
        // Cada patch() resuelve la partición por GPT: dos
        // lecturas enlatadas.
        let script = Script::new()
            .gpt_read(&[("system", 100, 8)])
            .gpt_read(&[("system", 100, 8)]);
        let (mut session, _) = session_from_script(script);
        let error = session
            .patch("system", 0, 0, "1")
            .expect_err("size 0 must fail");
        assert!(error.to_string().contains("must not be 0"), "{error}");
        let error = session
            .patch("system", 500, 100, "1")
            .expect_err("500 + 100 overflows one sector");
        assert!(error.to_string().contains("exceeds one sector"), "{error}");
    }

    #[test]
    fn patch_sends_patch_xml() {
        let script = Script::new()
            .gpt_read(&[("system", 100, 8)])
            .packet(ack_packet());
        let (mut session, written) = session_from_script(script);
        session.patch("system", 0, 4, "ABCD").expect("patch");
        let text = written_text(&written);
        assert!(text.contains("<patch"));
        assert!(text.contains("value=\"ABCD\""));
        assert!(text.contains("filename=\"DISK\""));
    }

    // --- VIP (vip.rs) ---

    fn vip_greeting_packet() -> Vec<u8> {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><log value=\"INFO: VIP is enabled, receiving the signed table of size 8192\" /></data>"
            .to_vec()
    }

    fn vip_tables() -> VipTables {
        VipTables {
            signed: vec![0xAAu8; 64],
            chained: vec![vec![0xBBu8; 255 * 32 + 1]],
        }
    }

    fn vip_config() -> FirehoseConfig {
        FirehoseConfig {
            sector_size: 512,
            vip_tables: Some(vip_tables()),
            ..FirehoseConfig::default()
        }
    }

    #[test]
    fn vip_start_sends_signed_table_before_first_configure() {
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let session = FirehoseSession::start(Box::new(fake), vip_config()).expect("VIP start");
        assert!(session.vip.programmer_requires_vip);
        assert!(session.vip.is_active());
        assert_eq!(session.vip.frames_sent(), 1);
        assert!(session.vip_warning.is_none());
        let raw: Vec<u8> = written.lock().expect("written").clone();
        // La tabla firmada va en crudo ANTES del primer <configure>:
        // los primeros bytes del cable son la tabla, y el
        // "<configure" (dentro de su sobre <?xml...><data>) viene
        // después.
        let configure_pos = raw
            .windows(b"<configure".len())
            .position(|w| w == b"<configure")
            .expect("configure must be written");
        assert_eq!(&raw[..64], vec![0xAAu8; 64].as_slice());
        assert!(configure_pos > 64);
        assert!(written_text(&written).contains("<configure"));
    }

    #[test]
    fn vip_start_sends_configure_exactly_once_despite_renegotiation() {
        // La respuesta propone otro payload (512 KiB): sin VIP el
        // configure se reenviaría; con VIP va EXACTAMENTE una vez.
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(512 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let session = FirehoseSession::start(Box::new(fake), vip_config()).expect("VIP start");
        assert_eq!(session.max_payload_size, 512 * 1024);
        assert_eq!(written_text(&written).matches("<configure").count(), 1);
        assert!(written_text(&written).contains("MaxPayloadSizeToTargetInBytes=\"1048576\""));
    }

    #[test]
    fn vip_start_fails_before_configure_when_no_tables() {
        // El saludo anuncia VIP pero no hay tablas: error antes
        // de escribir ningún <configure>. Este test tarda ~5 s
        // (el drenaje de logs de arranque agota su timeout).
        let script = Script::new().packet(vip_greeting_packet());
        let fake = script.fake();
        let written = fake.written_handle();
        let error = FirehoseSession::start(Box::new(fake), FirehoseConfig::default())
            .err()
            .expect("VIP without tables must fail");
        assert!(
            error
                .to_string()
                .contains("programmer requires VIP, but no VIP digest tables were provided"),
            "{error}"
        );
        assert!(!written_text(&written).contains("<configure"));
    }

    #[test]
    fn vip_start_fails_when_sector_size_is_zero() {
        // Sector 0 (auto) con VIP activo: el sondeo no forma
        // parte de la tabla de digests y dejar el sector en 0
        // dividiría por cero en el primer program()/read
        // (FIREHOSE_STREAM_CHUNK_BYTES / sector_size).
        // start() falla con el mensaje que dice qué poner en
        // la configuración, en vez de dejar la sesión rota.
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let config = FirehoseConfig {
            sector_size: 0,
            vip_tables: Some(vip_tables()),
            ..FirehoseConfig::default()
        };
        let error = FirehoseSession::start(Box::new(fake), config)
            .err()
            .expect("VIP start with sector_size 0 must fail");
        assert!(error.to_string().contains("sector_size is 0"), "{error}");
        assert!(error.to_string().contains("VIP is active"), "{error}");
    }

    #[test]
    fn read_raw_sectors_rejects_zero_sector_size() {
        // Guarda directa: sector 0 dividiría por cero al
        // calcular los trozos; el error sale antes de escribir.
        let script = Script::new();
        let fake = script.fake();
        let written = fake.written_handle();
        let mut session = FirehoseSession::from_transport(Box::new(fake));
        let error = session
            .read_raw_sectors(0, 0, 1, 0)
            .err()
            .expect("sector_size 0 must fail");
        assert!(
            error.to_string().contains("sector_size must not be 0"),
            "{error}"
        );
        assert!(written.lock().expect("written").is_empty());
    }

    #[test]
    fn vip_tables_without_announcement_warn_and_continue_without_vip() {
        // Tablas dadas pero el programmer no anuncia VIP: aviso,
        // VIP desactivado y configure normal (con renegociación).
        // El drenaje corta en cuanto ve la respuesta del
        // configure (la devuelve con unread), así que no tarda
        // los 5 s.
        let script = Script::new()
            .packet(greeting_packet())
            .packet(ack_with_payload_size(512 * 1024))
            .packet(ack_with_payload_size(512 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let session = FirehoseSession::start(Box::new(fake), vip_config()).expect("start");
        assert!(!session.vip.programmer_requires_vip);
        assert!(!session.vip.is_active());
        assert_eq!(session.vip.state, VipState::Disabled);
        assert_eq!(session.max_payload_size, 512 * 1024);
        assert_eq!(written_text(&written).matches("<configure").count(), 2);
        let warning = session
            .vip_warning
            .as_ref()
            .expect("a warning must be recorded");
        assert!(warning.contains("did not announce VIP"), "{warning}");
        // La tabla firmada nunca fue por el cable.
        assert!(!written
            .lock()
            .expect("written")
            .windows(64)
            .any(|w| w == vec![0xAAu8; 64].as_slice()));
    }

    #[test]
    fn vip_active_forbids_gpt_storage_info_and_probe() {
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let mut session = FirehoseSession::start(Box::new(fake), vip_config()).expect("VIP start");
        assert!(session.vip.is_active());
        let error = session
            .read_gpt(0)
            .expect_err("GPT reads are forbidden under VIP");
        assert!(error.to_string().contains("GPT"), "{error}");
        let error = session
            .get_storage_info(0)
            .expect_err("getstorageinfo is forbidden under VIP");
        assert!(error.to_string().contains("getstorageinfo"), "{error}");
        let error = session
            .probe_sector_size()
            .expect_err("sector probe is forbidden under VIP");
        assert!(error.to_string().contains("sector size"), "{error}");
    }

    #[test]
    fn vip_active_forbids_program_by_label() {
        // program_inner() necesita el GPT para resolver la
        // etiqueta: con VIP activo rechaza antes de mandar nada.
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let mut session = FirehoseSession::start(Box::new(fake), vip_config()).expect("VIP start");
        let error = session
            .program("system", "system.img", &[1, 2, 3])
            .expect_err("program by label is forbidden under VIP in v1");
        assert!(error.to_string().contains("VIP"), "{error}");
        assert!(!written_text(&written).contains("<program"));
    }

    #[test]
    fn vip_active_counts_frames_on_send_xml() {
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(1024 * 1024))
            .packet(ack_packet());
        let fake = script.fake();
        let mut session = FirehoseSession::start(Box::new(fake), vip_config()).expect("VIP start");
        // configure consumió el frame 1; <nop> consume el 2.
        assert_eq!(session.vip.frames_sent(), 1);
        session.nop().expect("nop");
        assert_eq!(session.vip.frames_sent(), 2);
    }

    #[test]
    fn peek_reads_memory_with_ack_data_ack() {
        // ACK, 4 bytes crudos, ACK final (mismo guion que
        // read_raw_sectors).
        let script = Script::new().raw_read(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let (mut session, written) = session_from_script(script);
        let data = session.peek(0x1000, 4).expect("peek");
        assert_eq!(data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(
            written_text(&written).contains("<peek address64=\"4096\" size_in_bytes=\"4\" />"),
            "{}",
            written_text(&written)
        );
    }

    #[test]
    fn peek_rejects_zero_size() {
        let (mut session, _) = session_from_script(Script::new());
        let error = session.peek(0x1000, 0).expect_err("size 0");
        assert!(error.to_string().contains("must not be 0"), "{error}");
    }

    #[test]
    fn peek_is_forbidden_while_vip_is_active() {
        let script = Script::new()
            .packet(vip_greeting_packet())
            .packet(ack_packet())
            .packet(ack_with_payload_size(1024 * 1024))
            .packet(ack_packet());
        let mut session =
            FirehoseSession::start(Box::new(script.fake()), vip_config()).expect("VIP start");
        assert!(session.vip.is_active());
        let error = session.peek(0x1000, 4).expect_err("VIP");
        assert!(
            error
                .to_string()
                .contains("cannot peek memory while VIP is active"),
            "{error}"
        );
    }

    #[test]
    fn pre_auth_nak_names_the_auth_problem() {
        let script = Script::new().packet(nak_packet(
            "error: only nop and sig tag can be recevied before authentication",
        ));
        let (mut session, _) = session_from_script(script);
        let error = session.nop().expect_err("pre-auth NAK");
        assert!(
            error
                .to_string()
                .contains("programmer requires EDL authentication"),
            "{error}"
        );
    }

    #[test]
    fn power_reset_to_edl_and_partial_reset_send_the_right_power_values() {
        // Cada reset espera el ACK de su <power>; el read_xml_text
        // posterior agota su segundo sin más paquetes (se ignora).
        let (mut session, written) = session_from_script(Script::new().packet(ack_packet()));
        session.power_reset_to_edl().expect("reset to edl");
        assert!(
            written_text(&written).contains("<power value=\"reset_to_edl\" />"),
            "{}",
            written_text(&written)
        );
        let (mut session, written) = session_from_script(Script::new().packet(ack_packet()));
        session.power_partial_reset().expect("partial reset");
        assert!(
            written_text(&written).contains("<power value=\"partial_reset\" />"),
            "{}",
            written_text(&written)
        );
    }

    #[test]
    fn parse_storage_info_json_parses_escaped_log_json() {
        let xml = concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data>",
            "<log value=\"{&quot;storage_info&quot;: {&quot;total_blocks&quot;: 12345, ",
            "&quot;block_size&quot;: 4096, &quot;mem_type&quot;: &quot;UFS&quot;, ",
            "&quot;prod_name&quot;: &quot;TEST&quot;}}\" />",
            "</data>",
        );
        let info = parse_storage_info_json(xml).expect("storage info");
        assert_eq!(info.total_blocks, 12345);
        assert_eq!(info.block_size, 4096);
        assert_eq!(info.mem_type, "UFS");
        assert_eq!(info.prod_name, "TEST");
        // Campos que el equipo no manda quedan en 0 / vacío.
        assert_eq!(info.page_size, 0);
        assert_eq!(info.fw_version, "");
    }

    #[test]
    fn parse_storage_info_json_rejects_responses_without_it() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><log value=\"hello\" /></data>";
        let error = parse_storage_info_json(xml).expect_err("sin storage_info");
        assert!(
            error.to_string().contains("no storage_info JSON"),
            "{error}"
        );
        let empty = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><data></data>";
        assert!(parse_storage_info_json(empty).is_err());
    }

    #[test]
    fn configure_sends_ack_raw_attribute_when_set() {
        let script = Script::new()
            .packet(greeting_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let _session = FirehoseSession::start(
            Box::new(fake),
            FirehoseConfig {
                ack_raw_data_every_num_packets: Some(8),
                sector_size: 512,
                ..FirehoseConfig::default()
            },
        )
        .expect("start");
        assert!(
            written_text(&written).contains("AckRawDataEveryNumPackets=\"8\""),
            "{}",
            written_text(&written)
        );
    }

    #[test]
    fn configure_omits_ack_raw_attribute_by_default() {
        let script = Script::new()
            .packet(greeting_packet())
            .packet(ack_with_payload_size(1024 * 1024));
        let fake = script.fake();
        let written = fake.written_handle();
        let _session = FirehoseSession::start(
            Box::new(fake),
            FirehoseConfig {
                sector_size: 512,
                ..FirehoseConfig::default()
            },
        )
        .expect("start");
        assert!(
            !written_text(&written).contains("AckRawDataEveryNumPackets"),
            "{}",
            written_text(&written)
        );
    }
}
