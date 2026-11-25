// Download Mode (Odin) de Samsung: flasheo de firmware con el
// protocolo propietario (el mismo de Odin/Heimdall). Handshake
// ODIN/LOKE, cajas de 1024 bytes, PIT y transferencia de archivos.
// (Fuentes: odin4 docs/THOR_PROTOCOL.md; samloader-rs; Heimdall.)
// Además: flasheo de .img.lz4 (frames LZ4, descompresión en el
// host con lz4_flex) y modo dry-run (core::dry_run): en dry-run
// flash()/flash_lz4()/send_pit()/erase_userdata() validan y
// anotan sin USB.
//
// Alcance de lectura: hoy Odin implementa la descarga de tabla PIT
// (0x65/0x01-0x03) y el respaldo local de ese archivo. No se debe
// confundir el PIT con el contenido de las particiones: 0x66 es la
// familia de transferencia que este modulo usa para escribir/flash;
// no hay implementado aqui un comando 0x66 de lectura ni un backup
// de contenido de particion. No agregar esa operacion sin un protocolo
// verificado, limites de tamaño y pruebas solo de lectura.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nusb::DeviceInfo;

use crate::core::bulk_channel::{find_first_device_info, ChannelError};
use crate::core::dry_run::DryRun;
use crate::core::format::human_size;
use crate::core::usb_monitor::{find_device_info, list_devices, DeviceMode, UsbDevice};
use crate::core::partition_names::{is_critical_partition_name, is_userdata_name};

use super::transport::{
    find_unique_samsung_serial_port, BulkTransport, OdinTransport, SerialTransport, TransportKind,
    ODIN_EMPTY_PACKET_TIMEOUT,
};

/// True si el texto es la respuesta LOKE del handshake:
/// "LOKE" solo, o un "FAIL" viejo seguido de LOKE (en la
/// misma lectura o acumulado de dos lecturas, samloader).
fn is_loke_reply(text: &str) -> bool {
    let text = text.trim();
    text == "LOKE" || (text.starts_with("FAIL") && text.ends_with("LOKE"))
}
const ODIN_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// Intentos del handshake ODIN/LOKE dentro de una apertura
/// (odin4 #284: algunos bootloaders 0x685d no contestan el
/// primer ODIN — NAKean el bulk OUT hasta re-armar el
/// endpoint — y el parche de OnigiriDeX reintenta 5 veces
/// con clear_halt antes de cada intento; en serie no hay
/// clear_halt, el equivalente es reescribir ODIN y dejar que
/// el teléfono complete el intercambio). Un solo intento
/// rendía el flasheo por un LOKE vacío transitorio.
const ODIN_HANDSHAKE_MAX_ATTEMPTS: u32 = 5;
/// Tiempo de espera del intento DVIF (500 ms): la cadena de
/// información llega enseguida si el teléfono la contesta; si
/// no contesta, no se espera más y se sigue con el handshake
/// ODIN normal.
const ODIN_DVIF_TIMEOUT: Duration = Duration::from_millis(500);
/// Tiempo de espera de la mayoría de comandos Odin (3 s, como samloader).
const ODIN_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// Tiempo de espera SOLO para la lectura del ACK tras los datos
/// del PIT (5 s): el teléfono valida el PIT antes de contestar y
/// esa validación puede tardar más que un comando normal (Gemini,
/// revisión 2026-11-24). Acotado a ese read_response, no se toca
/// el timeout general de 3 s. No resuelve un cuelgue real del
/// bootloader, solo da margen a una validación lenta.
const ODIN_PIT_DATA_ACK_TIMEOUT: Duration = Duration::from_secs(5);
/// Tiempo de espera del borrado de userdata (60 s, como
/// samloader-rs: session.rs nand_erase usa 60 s; borrar toda
/// la partición de usuario tarda mucho más que un comando).
const ODIN_ERASE_TIMEOUT: Duration = Duration::from_secs(60);
/// Subcomando de sesión para borrar userdata (0x64/0x07).
/// Verificado en samloader-rs (odin/src/protocol.rs,
/// SessionCommand::NandErase, magic = 7) y en libmjolnir
/// (SessionRequest.EraseUserdata = 7). odin4 documenta la
/// familia 0x64 pero no este subcomando; brokkr-flash no lo
/// implementa.
const ODIN_SESSION_ERASE_USERDATA: u32 = 0x07;
/// Pausa tras iniciar la sesión Odin, antes de configurarla (samloader).
const ODIN_SESSION_SETUP_DELAY: Duration = Duration::from_secs(3);
/// Nº de intentos de apertura/handshake Odin antes de rendirse.
/// El handshake serie es INESTABLE en hardware real (logs del
/// A505G, 2026-11-20 03:37 y 04:18 UTC: "Odin handshake
/// mismatch: expected LOKE, got ''" en el primer intento de
/// PIT y en los 3 intentos de otra sesión, y el segundo
/// intento sí abrió la sesión): un solo intento rinde el flujo
/// por un fallo transitorio. 3 intentos con pausa corta.
pub const ODIN_OPEN_MAX_ATTEMPTS: u32 = 3;
/// Pausa entre intentos de apertura/handshake Odin.
pub const ODIN_OPEN_RETRY_DELAY: Duration = Duration::from_millis(500);
/// Tiempo máximo de espera a que el equipo reaparezca en
/// Download Mode tras reiniciar a Download (0x67/0x02): el
/// equipo desaparece y re-enumera con otro DeviceId.
pub const ODIN_REAPPEAR_TIMEOUT: Duration = Duration::from_secs(30);
/// Intervalo de sondeo de la reaparición en Download Mode.
const ODIN_REAPPEAR_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Tamaño máximo de una imagen de ceros para limpiar una
/// partición (256 MiB): una imagen mayor no cabe en memoria
/// como un solo búfer y no tiene sentido como "limpieza".
/// Las particiones grandes (p. ej. super, cache) se rechazan
/// con un error claro en vez de intentar generarlas.
pub const MAX_ZERO_OVERWRITE_BYTES: u64 = 256 * 1024 * 1024;
/// Nota de honestidad: NO existe ningún comando Odin
/// verificado para borrar una partición arbitraria (por id,
/// nombre o rango). Verificado contra libmjolnir,
/// brokkr-flash, odin4 y samloader-rs: el único borrado real
/// del protocolo es el NandErase 0x64/0x07, SOLO userdata,
/// sin parámetros. Por eso este flujo NO borra: genera una
/// imagen llena de ceros del tamaño de la partición (según
/// el PIT) y la flashea por el camino normal de flasheo
/// (0x66), y se presenta siempre como "sobrescribir con
/// ceros" / "limpiar con ceros", nunca como borrado. Tampoco
/// existe ningún comando verificado de lectura por
/// partición, así que Odin NO puede leer el contenido
/// original antes: NO hay backup del contenido, solo del PIT.
pub const ZERO_OVERWRITE_NOT_AN_ERASE: &str = "This is NOT a real erase: there is no verified Odin command that erases an arbitrary partition. The selected partitions are overwritten with zeros (an all-zero image of the partition size, flashed with the normal 0x66 flash path). Odin cannot read the original content back, so there is no backup of it — only the PIT was backed up.";
/// Error cuando la selección incluye userdata: userdata NO se
/// limpia con ceros por este camino. Decisión documentada:
/// userdata se muestra deshabilitada / no seleccionable en la
/// lista, y se borra solo con su botón propio ("Download/Odin:
/// erase userdata", NandErase 0x64/0x07 con su warning propio
/// y reinicio al sistema). Nunca se le aplica una
/// sobrescritura con ceros distinta del NandErase.
pub const USERDATA_NOT_ZEROABLE_HERE: &str = "userdata cannot be overwritten with zeros from this panel: erase it only with its own button (\"Download/Odin: erase userdata\", NandErase 0x64/0x07), which factory-resets the device and reboots it to the system. Select other partitions here.";
/// Tamaño de paquete negociado con protocolo < 2 (128 KiB).
const ODIN_PACKET_SIZE_V1: usize = 0x20000;
/// Tamaño de paquete negociado con protocolo >= 2 (1 MiB).
const ODIN_PACKET_SIZE_V2: usize = 0x100000;
/// Tiempo máximo de espera por trozo con protocolo < 2 (30 s).
const ODIN_SLICE_TIMEOUT_V1: Duration = Duration::from_secs(30);
/// Tiempo máximo de espera por trozo con protocolo >= 2 (120 s).
const ODIN_SLICE_TIMEOUT_V2: Duration = Duration::from_secs(120);

// =====================================================================
// PIT (Partition Information Table)
// =====================================================================
//
// Un archivo PIT empieza con una cabecera de 28 bytes y luego N
// entradas de 132 bytes:
//   cabecera: magic u32 0x12349876 @0, nº de entradas u32 @4,
//     com_tar2 8 bytes @8, cpu_bl_id 8 bytes @0x10, lu_count u16 @0x18.
//   entrada: binary type u32 @0 (0 = AP, 1 = CP), device type u32 @4
//     (0 = OneNAND, 1 = FAT, 2 = MMC), partition id u32 @8,
//     attributes u32 @0x0C, update attributes u32 @0x10,
//     block size u32 @0x14, block count u32 @0x18, file offset u32
//     @0x1C (obsoleto), file size u32 @0x20 (obsoleto), nombre 32
//     ASCII @0x24, flash filename 32 ASCII @0x44, FOTA filename
//     32 ASCII @0x64.

/// Magic del PIT.
const PIT_MAGIC: u32 = 0x1234_9876;
/// Tamaño de la cabecera PIT.
const PIT_HEADER_SIZE: usize = 28;
/// Tamaño de cada entrada PIT.
const PIT_ENTRY_SIZE: usize = 132;
pub(crate) const PIT_DEVICE_TYPE_MMC: u32 = 2;
pub(crate) const PIT_DEVICE_TYPE_UFS: u32 = 8;
pub(crate) const PIT_MMC_BLOCK_SIZE_BYTES: u64 = 512;
pub(crate) const PIT_UFS_BLOCK_SIZE_BYTES: u64 = 4096;
/// Tamaño de un bloque de lectura/escritura PIT (500 bytes).
const PIT_BLOCK_SIZE: usize = 500;
/// Nº máximo de entradas PIT que se aceptan.
const PIT_MAX_ENTRIES: u32 = 512;

/// Una partición del PIT.
#[derive(Debug, Clone)]
pub struct PitEntry {
    /// 0 = AP (Application Processor), 1 = CP (Communication Processor).
    pub binary_type: u32,
    /// 0 = OneNAND, 1 = FAT, 2 = MMC.
    pub device_type: u32,
    pub partition_id: u32,
    pub attributes: u32,
    pub update_attributes: u32,
    /// Campo PIT heredado: en los PIT adjuntos representa el bloque inicial,
    /// no el tamaño de cada bloque. Algunas versiones de LOKE lo interpretan distinto.
    pub block_size: u32,
    /// Número de bloques de almacenamiento de la partición; su tamaño depende del dispositivo.
    pub block_count: u32,
    pub name: String,
    pub flash_filename: String,
    pub fota_filename: String,
}

impl PitEntry {
    /// True si es una partición AP (Application Processor).
    pub fn is_ap(&self) -> bool {
        self.binary_type == 0
    }

    /// True si es una partición CP (módem).
    pub fn is_cp(&self) -> bool {
        self.binary_type == 1
    }

    pub fn display(&self) -> String {
        format!(
            "{} (id={}, type={}, device={}, blocks={}, block_size/offset={})",
            self.name,
            self.partition_id,
            if self.is_ap() { "AP" } else { "CP" },
            self.device_type,
            self.block_count,
            self.block_size
        )
    }
}

/// Un archivo PIT entero: bytes originales y entradas parseadas.
#[derive(Debug, Clone)]
pub struct PitData {
    pub raw: Vec<u8>,
    pub entries: Vec<PitEntry>,
}

impl PitData {
    /// Busca una partición por nombre (p. ej. "BOOT", "SYSTEM").
    pub fn find_entry(&self, name: &str) -> Option<&PitEntry> {
        self.entries.iter().find(|e| e.name == name)
    }

    pub fn display(&self) -> String {
        let mut out = format!("PIT: {} entries\n", self.entries.len());
        for entry in &self.entries {
            out.push_str(&format!("  {}\n", entry.display()));
        }
        out
    }
}

/// True si la entrada es la partición userdata (por nombre,
/// sin distinguir mayúsculas/minúsculas e incluida la grafía
/// PMT "USRDATA": el PIT la trae en minúsculas, pero la tabla
/// PMT usa el alias).
pub fn is_userdata_partition(entry: &PitEntry) -> bool {
    is_userdata_name(&entry.name)
}

/// Particiones del PIT que se pueden seleccionar en el panel
/// de limpieza con ceros: TODAS menos userdata (ver
/// USERDATA_NOT_ZEROABLE_HERE: userdata solo se borra con su
/// botón propio, NandErase 0x64/0x07) y menos las críticas
/// (ver is_critical_partition_name: Odin no puede respaldar
/// su contenido).
pub fn zeroable_partitions(pit: &PitData) -> Vec<&PitEntry> {
    pit.entries
        .iter()
        .filter(|entry| {
            !is_userdata_partition(entry) && !is_critical_partition_name(&entry.name)
        })
        .collect()
}

/// Valida una selección de particiones por nombre contra el
/// PIT: no vacía, todos los nombres existen y ninguno es
/// userdata. Devuelve las entradas en el orden pedido (sin
/// duplicados). No toca el equipo.
pub fn validate_partition_zero_selection<'a>(
    pit: &'a PitData,
    names: &[String],
) -> Result<Vec<&'a PitEntry>, ChannelError> {
    if names.is_empty() {
        return Err(ChannelError::Protocol(
            "no partition selected: nothing to overwrite with zeros".to_string(),
        ));
    }
    let mut selected: Vec<&PitEntry> = Vec::with_capacity(names.len());
    for name in names {
        let Some(entry) = pit.find_entry(name) else {
            return Err(ChannelError::Protocol(format!(
                "no partition {name} in the PIT"
            )));
        };
        if is_userdata_partition(entry) {
            return Err(ChannelError::Protocol(
                USERDATA_NOT_ZEROABLE_HERE.to_string(),
            ));
        }
        if is_critical_partition_name(&entry.name) {
            return Err(ChannelError::Protocol(format!(
                "partition {} (id {}) is critical (bootloader, partition table, NVRAM/EFS or seccfg): refusing to overwrite with zeros; Odin cannot read its content back for a backup",
                entry.name, entry.partition_id
            )));
        }
        if !selected.iter().any(|e| e.partition_id == entry.partition_id) {
            selected.push(entry);
        }
    }
    Ok(selected)
}

/// Parsea una selección de consola ("40,41"): números de
/// partición en base 1 según el orden del PIT, separados por
/// comas, con duplicados eliminados. Valida rango y rechaza
/// userdata (ver validate_partition_zero_selection). No toca
/// el equipo.
pub fn parse_partition_selection(
    input: &str,
    pit: &PitData,
) -> Result<Vec<PitEntry>, ChannelError> {
    let mut indices: Vec<usize> = Vec::new();
    for token in input.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let number: usize = token.parse().map_err(|_| {
            ChannelError::Protocol(format!(
                "invalid partition selection {token:?}: use partition numbers separated by commas (e.g. 40,41)"
            ))
        })?;
        if number == 0 || number > pit.entries.len() {
            return Err(ChannelError::Protocol(format!(
                "partition number {number} is out of range (1..={})",
                pit.entries.len()
            )));
        }
        if !indices.contains(&(number - 1)) {
            indices.push(number - 1);
        }
    }
    if indices.is_empty() {
        return Err(ChannelError::Protocol(
            "no partition selected: nothing to overwrite with zeros".to_string(),
        ));
    }
    let names: Vec<String> = indices
        .iter()
        .map(|index| pit.entries[*index].name.clone())
        .collect();
    let selected = validate_partition_zero_selection(pit, &names)?;
    Ok(selected.into_iter().cloned().collect())
}

/// Guarda los bytes originales de un PIT en la carpeta local de backups.
pub fn save_pit_backup(pit: &PitData) -> Result<PathBuf, String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "LOCALAPPDATA is not available; cannot save PIT backup".to_string())?;
    let directory = PathBuf::from(local_app_data)
        .join("ALEJA Tool")
        .join("pit-backups");
    save_pit_backup_to(&directory, pit)
}

fn save_pit_backup_to(directory: &Path, pit: &PitData) -> Result<PathBuf, String> {
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "cannot create PIT backup directory {}: {error}",
            directory.display()
        )
    })?;
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("system clock is before UNIX epoch: {error}"))?;
    let path = directory.join(format!(
        "pit-{}-{}-{}.pit",
        elapsed.as_secs(),
        elapsed.subsec_nanos(),
        std::process::id()
    ));
    let mut created = false;
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| format!("cannot create PIT backup {}: {error}", path.display()))?;
        created = true;
        file.write_all(&pit.raw)
            .map_err(|error| format!("cannot write PIT backup {}: {error}", path.display()))?;
        file.sync_all()
            .map_err(|error| format!("cannot flush PIT backup {}: {error}", path.display()))?;
        Ok(path.clone())
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&path);
    }
    result
}

/// Lee una cadena ASCII de longitud fija, hasta el primer NUL.
fn pit_ascii(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

/// Lee un u32 little-endian de un slice de 4 bytes exactos. El
/// llamador ya comprobó la longitud (parse_pit valida el tamaño
/// antes; OdinResponse::parse exige 8 bytes), así que un fallo es
/// un error interno del llamador, nunca del equipo: se devuelve
/// como error de protocolo en vez de entrar en pánico.
fn le_u32(bytes: &[u8], what: &str) -> Result<u32, ChannelError> {
    let array: [u8; 4] = bytes.try_into().map_err(|_| {
        ChannelError::Protocol(format!(
            "short Odin field {what}: need 4 bytes, got {}",
            bytes.len()
        ))
    })?;
    Ok(u32::from_le_bytes(array))
}

/// Parsea y valida un archivo PIT. Valida: magic, nº de entradas
/// entre 1 y 512, tamaño suficiente, partition id no cero y único,
/// y nombres ASCII imprimibles sin '/' ni '\\'.
pub fn parse_pit(bytes: &[u8]) -> Result<PitData, ChannelError> {
    if bytes.len() < PIT_HEADER_SIZE {
        return Err(ChannelError::Protocol(format!(
            "PIT too short: {} bytes",
            bytes.len()
        )));
    }
    let magic = le_u32(&bytes[0..4], "PIT magic")?;
    if magic != PIT_MAGIC {
        return Err(ChannelError::Protocol(format!(
            "bad PIT magic: 0x{magic:08x} (expected 0x{PIT_MAGIC:08x})"
        )));
    }
    let count = le_u32(&bytes[4..8], "PIT entry count")?;
    if count == 0 || count > PIT_MAX_ENTRIES {
        return Err(ChannelError::Protocol(format!(
            "bad PIT entry count: {count}"
        )));
    }
    let needed = PIT_HEADER_SIZE + PIT_ENTRY_SIZE * count as usize;
    if bytes.len() < needed {
        return Err(ChannelError::Protocol(format!(
            "PIT truncated: need {} bytes, got {}",
            needed,
            bytes.len()
        )));
    }
    let mut entries = Vec::with_capacity(count as usize);
    let mut seen_ids: Vec<u32> = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
        let e = &bytes[base..base + PIT_ENTRY_SIZE];
        let entry = PitEntry {
            binary_type: le_u32(&e[0..4], "PIT binary_type")?,
            device_type: le_u32(&e[4..8], "PIT device_type")?,
            partition_id: le_u32(&e[8..12], "PIT partition_id")?,
            attributes: le_u32(&e[12..16], "PIT attributes")?,
            update_attributes: le_u32(&e[16..20], "PIT update_attributes")?,
            block_size: le_u32(&e[20..24], "PIT block_size")?,
            block_count: le_u32(&e[24..28], "PIT block_count")?,
            name: pit_ascii(&e[36..68]),
            flash_filename: pit_ascii(&e[68..100]),
            fota_filename: pit_ascii(&e[100..132]),
        };
        if entry.partition_id == 0 {
            return Err(ChannelError::Protocol(format!(
                "PIT entry {i} has partition id 0"
            )));
        }
        if seen_ids.contains(&entry.partition_id) {
            return Err(ChannelError::Protocol(format!(
                "PIT duplicate partition id {}",
                entry.partition_id
            )));
        }
        seen_ids.push(entry.partition_id);
        if entry.name.is_empty()
            || !entry
                .name
                .bytes()
                .all(|b| (0x20..=0x7e).contains(&b) && b != b'/' && b != b'\\')
        {
            return Err(ChannelError::Protocol(format!(
                "PIT entry {i} has invalid name {:?}",
                entry.name
            )));
        }
        entries.push(entry);
    }
    Ok(PitData {
        raw: bytes[..needed].to_vec(),
        entries,
    })
}

// =====================================================================
// Download Mode: protocolo Odin (el mismo de Odin/Heimdall)
// =====================================================================
//
// Handshake: el host manda "ODIN" (4 bytes ASCII) y el equipo responde
// "LOKE". Después, todo son cajas de comando de 1024 bytes y respuestas
// de 8 bytes, salvo las transferencias de datos en bruto.
//   caja de comando (1024 bytes, todo little-endian):
//     offset 0x000: id u32 (0x64 sesión, 0x65 PIT, 0x66 fichero,
//       0x67 cierre)
//     offset 0x004: data u32 (subcomando)
//     offset 0x008: intData 9 x u32 (argumentos)
//     offset 0x02C: charData 128 bytes (no se usa aquí)
//     offset 0x0AC: md5 32 bytes (reservado)
//     resto: ceros hasta 1024.
//   caja de respuesta (8 bytes):
//     offset 0: id u32 (eco del comando, o 0xFFFFFFFF si falla)
//     offset 4: ack u32 (0 = éxito; negativo = error o progreso).
// Un ack con valor INT32_MIN también es fallo.
//
// Dónde manda el código real y dónde el documento:
// - samloader-rs (topjohnwu) es código Rust probado en equipos reales
//   y es la referencia principal de este módulo.
// - odin4 THOR_PROTOCOL.md documenta lo mismo, pero su §5.2 numera mal
//   los subcomandos de flasheo del PIT (dice 0x01/0x02; el código y el
//   log real dicen 0x02/0x03) y su §6.7 dice que 0x64/0x01 resetea el
//   contador de flasheos mientras su §4.1.2 dice que 0x64/0x01 pregunta
//   el modelo. Esas dos cosas se marcan como no verificadas y NO se
//   implementa el "reset" de §6.7.

/// Tamaño de la caja de comando Odin.
const ODIN_REQUEST_SIZE: usize = 1024;
/// Tamaño de la caja de respuesta Odin.
const ODIN_RESPONSE_SIZE: usize = 8;

/// Comandos Odin (id de la caja).
const ODIN_CMD_SESSION: u32 = 0x64;
const ODIN_CMD_PIT: u32 = 0x65;
const ODIN_CMD_TRANSMIT: u32 = 0x66;
const ODIN_CMD_CLOSE: u32 = 0x67;

/// Subcomandos de transferencia LZ4 (0x66): iniciar, anunciar y
/// confirmar un slice comprimido (LOKE descomprime en el equipo).
const ODIN_TRANSMIT_LZ4_FLASH: u32 = 0x05;
const ODIN_TRANSMIT_LZ4_SLICE: u32 = 0x06;
const ODIN_TRANSMIT_LZ4_END: u32 = 0x07;
/// Único tamaño máximo de bloque LZ4 que LOKE acepta en
/// passthrough (1 MiB, verificado en samloader-rs).
const LZ4_PASSTHROUGH_BLOCK_MAX_SIZE: u64 = 1024 * 1024;

/// Respuesta de fallo del bootloader.
const ODIN_STATUS_FAIL: u32 = 0xffff_ffff;
/// ACK de trozo en streaming (tipo de respuesta 0x00, valor = índice).
const ODIN_STREAMING_CHUNK_ACK: u32 = 0x00;

/// Tamaño máximo de un slice (lo que el bootloader guarda en RAM
/// antes de escribirlo: 30 MiB, como odin4/samloader).
const ODIN_MAX_SLICE_SIZE: usize = 30 * 1024 * 1024;

/// Nombre legible de un error LOKE (ack negativo).
fn odin_loke_error_name(code: i32) -> &'static str {
    match code {
        -2 => "write protection error",
        -3 => "erase error",
        -4 => "write error",
        -5 => "authentication error",
        -6 => "size error",
        -7 => "ext4 filesystem error",
        _ => "unknown LOKE error",
    }
}

/// Respuesta de 8 bytes del bootloader.
#[derive(Debug, Clone, Copy)]
struct OdinResponse {
    response_type: u32,
    value: u32,
}

impl OdinResponse {
    fn parse(buffer: &[u8]) -> Result<Self, ChannelError> {
        if buffer.len() != ODIN_RESPONSE_SIZE {
            return Err(ChannelError::Protocol(format!(
                "bad Odin response size: {} (expected {})",
                buffer.len(),
                ODIN_RESPONSE_SIZE
            )));
        }
        Ok(Self {
            response_type: le_u32(&buffer[0..4], "Odin response type")?,
            value: le_u32(&buffer[4..8], "Odin response value")?,
        })
    }

    fn is_fail(&self) -> bool {
        self.response_type == ODIN_STATUS_FAIL
    }

    fn signed_value(&self) -> i32 {
        self.value as i32
    }
}

// =====================================================================
// LZ4 (.img.lz4 de firmware Samsung)
// =====================================================================
//
// Los .lz4 del firmware Samsung son FRAMES LZ4 (no bloques puros):
// samloader-rs (odin/src/firmware.rs, Lz4FrameHeader::parse) los
// trata como frames — magic 0x184D2204, cabecera con content_size
// opcional — y los descomprime con lz4_flex::frame::FrameDecoder;
// la herramienta `lz4` (`lz4 -d boot.img.lz4 boot.img`) hace lo
// mismo. Un bloque LZ4 puro no tiene magic ni cabecera: si el
// fichero no empieza por el magic del frame, se rechaza (no se
// intenta adivinar el tamaño de bloque).
//
// Hay DOS caminos para flashear un .lz4:
//   1. flash_lz4(): descomprime en el host y flashea por el camino
//      normal (flash() en slices de 30 MiB). Funciona siempre.
//   2. flash_lz4_compressed(): manda los bloques LZ4 tal cual y
//      LOKE los descomprime en el equipo (passthrough). Solo si el
//      equipo lo anuncia (bit 0x8000 de la respuesta a 0x64/0x00,
//      campo lz4_supported) y el frame cumple el sobre verificado
//      (ver flash_lz4_compressed): bloques de 1 MiB como máximo,
//      content size presente, bloques independientes, sin checksum
//      de bloque ni dict id. Si no cumple, error claro y el que
//      llama usa flash_lz4().
// Protocolo del passthrough (verificado en samloader-rs,
// odin/src/protocol.rs TransmitCommand, odin/src/session.rs
// send_lz4_partition y odin/src/firmware/lz4.rs compressed_slices,
// con el lado equipo simulado en odin/src/usb/mock.rs — perfiles
// extraídos de BL reales; el doc odin4 THOR_PROTOCOL.md no se pudo
// consultar esta vez, su fetch devolvió 503):
//   inicio 0x66/0x05 (en vez de 0x66/0x00), anuncio 0x66/0x06 con
//   intData[0] = tamaño comprimido EXACTO del slice (sin redondeo
//   a 128 KiB) e intData[1] = tamaño descomprimido, trozos de
//   packet_size con ACK (0x00, índice) como en el camino crudo,
//   y confirmación 0x66/0x07 con el MISMO SliceCommit que 0x66/0x03
//   pero con slice_size = tamaño DESCOMPRIMIDO. El límite de 30 MiB
//   por slice se aplica al tamaño descomprimido. La cabecera del
//   frame (15 bytes si trae content size y no trae dict id) se
//   consume y NO se manda; cada slice son bloques enteros, cada
//   bloque con su prefijo de 4 bytes (bit 0x80000000 = bloque sin
//   comprimir, se pasa tal cual); el EndMark (tamaño 0) no se
//   manda y el checksum de contenido, si lo hay, tampoco.
//   set_total_bytes() anuncia el total DESCOMPRIMIDO, igual que
//   en el camino crudo.
// El tamaño descomprimido de un slice se calcula como
// min(restante, nº_bloques * block_max_size): en el formato de
// frame LZ4 la entrada se parte en bloques llenos de
// block_max_size salvo el último, así que esa cuenta es exacta
// para frames bien formados.
//
// Formato del frame (LZ4 Frame format, verificado contra la
// especificación pública y contra samloader-rs):
//   magic u32 LE 0x184D2204 @0, FLG u8 @4, BD u8 @5,
//   [content size u64 LE si FLG bit 3], [dict id u32 si FLG bit 0],
//   header checksum u8 (xxhash32 de la cabecera, byte alto).
//   FLG: versión bits 7-6 (debe ser 01), bit 5 independencia de
//   bloque, bit 4 checksum de bloque, bit 3 content size, bit 2
//   checksum de contenido, bit 1 reservado (0), bit 0 dict id.
//   BD: bit 7 reservado (0), bits 6-4 tamaño máximo de bloque
//   (4 = 64 KiB, 5 = 256 KiB, 6 = 1 MiB, 7 = 4 MiB), bits 3-0
//   reservados (0).
// El checksum de cabecera NO se verifica aquí (no hay xxhash32
// en las dependencias); la integridad de los bloques y el
// checksum de contenido, si el frame los trae, los comprueba el
// decoder de lz4_flex durante la lectura (comportamiento de la
// librería, no re-verificado en su código fuente: hueco menor).
// Lo que sí se verifica siempre aquí: estructura de la cabecera,
// tamaño descomprimido frente al de la cabecera y frente al
// límite que pasa el que llama, y encaje en la partición PIT.
// Un frame concatenado tras otro no se detecta: el decoder se
// detiene al final del primer frame y el resto se ignora (la
// imagen descomprimida queda completa y validada en tamaño;
// documentado como hueco, no como truncado silencioso).

/// Magic de un frame LZ4 (little-endian: bytes 04 22 4D 18).
pub const LZ4_FRAME_MAGIC: u32 = 0x184D_2204;
/// Magic más bajo de los frames "skippable" LZ4 (0x184D2A50).
const LZ4_SKIPPABLE_MAGIC_MIN: u32 = 0x184D_2A50;
/// Magic más alto de los frames "skippable" LZ4 (0x184D2A5F).
const LZ4_SKIPPABLE_MAGIC_MAX: u32 = 0x184D_2A5F;
/// Tamaño mínimo de una cabecera de frame LZ4 (sin opcionales).
const LZ4_FRAME_MIN_HEADER_LEN: usize = 7;
/// Tamaño del búfer de lectura durante la descompresión (64 KiB).
const LZ4_DECODE_BUFFER_SIZE: usize = 64 * 1024;

/// Lee un u32 little-endian en `at`, o None si no hay bytes.
fn le_u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Lee un u64 little-endian en `at`, o None si no hay bytes.
fn le_u64_at(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..at + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// True si los datos empiezan por el magic de un frame LZ4.
pub fn is_lz4_frame(data: &[u8]) -> bool {
    data.starts_with(&[0x04, 0x22, 0x4D, 0x18])
}

/// Info de la cabecera de un frame LZ4: lo que necesitan el
/// passthrough (longitud de cabecera, tamaño descomprimido,
/// tamaño máximo de bloque y flags) y la validación del frame.
struct Lz4FrameInfo {
    /// Longitud de la cabecera en bytes (7-19 según los opcionales).
    header_len: usize,
    /// Tamaño descomprimido que anuncia la cabecera, o None si no lo trae.
    content_size: Option<u64>,
    /// Tamaño máximo de bloque en bytes (64 KiB, 256 KiB, 1 MiB o 4 MiB).
    block_max_size: u64,
    /// FLG bit 5: bloques independientes entre sí.
    block_independent: bool,
    /// FLG bit 4: checksum por bloque.
    block_checksum: bool,
    /// FLG bit 2: checksum de contenido tras el EndMark.
    content_checksum: bool,
    /// FLG bit 0: dict id presente en la cabecera.
    has_dict_id: bool,
}

/// Parsea y valida la cabecera de un frame LZ4. Rechaza: datos
/// demasiado cortos, magic que no es de frame (incluidos los
/// frames "skippable", que no son imágenes de firmware), versión
/// distinta de 1, bits reservados a 1, id de tamaño máximo de
/// bloque reservado (0-3) y cabeceras truncadas en sus campos
/// opcionales.
fn lz4_frame_info(data: &[u8]) -> Result<Lz4FrameInfo, ChannelError> {
    if data.len() < LZ4_FRAME_MIN_HEADER_LEN {
        return Err(ChannelError::Protocol(format!(
            "LZ4 frame too short: {} bytes (need at least {})",
            data.len(),
            LZ4_FRAME_MIN_HEADER_LEN
        )));
    }
    let magic = match le_u32_at(data, 0) {
        Some(magic) => magic,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame too short: missing magic".to_string(),
            ));
        }
    };
    if (LZ4_SKIPPABLE_MAGIC_MIN..=LZ4_SKIPPABLE_MAGIC_MAX).contains(&magic) {
        return Err(ChannelError::Protocol(format!(
            "skippable LZ4 frame (magic 0x{magic:08x}) is not a firmware image"
        )));
    }
    if magic != LZ4_FRAME_MAGIC {
        return Err(ChannelError::Protocol(format!(
            "not an LZ4 frame: bad magic 0x{magic:08x} (expected 0x{LZ4_FRAME_MAGIC:08x}); raw LZ4 blocks without a frame header are not supported"
        )));
    }
    let flg = match data.get(4) {
        Some(byte) => *byte,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame too short: missing FLG byte".to_string(),
            ));
        }
    };
    let version = (flg >> 6) & 0x03;
    if version != 0x01 {
        return Err(ChannelError::Protocol(format!(
            "unsupported LZ4 frame version: {version} (expected 1)"
        )));
    }
    if flg & 0x02 != 0 {
        return Err(ChannelError::Protocol(
            "LZ4 frame has reserved FLG bit set".to_string(),
        ));
    }
    let bd = match data.get(5) {
        Some(byte) => *byte,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame too short: missing BD byte".to_string(),
            ));
        }
    };
    if bd & 0x8F != 0 {
        return Err(ChannelError::Protocol(format!(
            "LZ4 frame has reserved BD bits set: 0x{bd:02x}"
        )));
    }
    let block_max_id = (bd >> 4) & 0x07;
    let block_max_size = match block_max_id {
        4 => 64 * 1024,
        5 => 256 * 1024,
        6 => 1024 * 1024,
        7 => 4 * 1024 * 1024,
        _ => {
            return Err(ChannelError::Protocol(format!(
                "LZ4 frame has reserved block max size id: {block_max_id}"
            )));
        }
    };
    // Campos opcionales: content size (8 bytes) y dict id
    // (4 bytes), y al final 1 byte de checksum de cabecera
    // (se salta, no se verifica: ver el comentario del bloque).
    let mut pos = 6usize;
    let mut content_size = None;
    if flg & 0x08 != 0 {
        match le_u64_at(data, pos) {
            Some(size) => content_size = Some(size),
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 frame truncated: missing content size".to_string(),
                ));
            }
        }
        pos += 8;
    }
    let has_dict_id = flg & 0x01 != 0;
    if has_dict_id {
        if data.len() < pos + 4 {
            return Err(ChannelError::Protocol(
                "LZ4 frame truncated: missing dict id".to_string(),
            ));
        }
        pos += 4;
    }
    if data.len() < pos + 1 {
        return Err(ChannelError::Protocol(
            "LZ4 frame truncated: missing header checksum".to_string(),
        ));
    }
    Ok(Lz4FrameInfo {
        header_len: pos + 1,
        content_size,
        block_max_size,
        block_independent: flg & 0x20 != 0,
        block_checksum: flg & 0x10 != 0,
        content_checksum: flg & 0x04 != 0,
        has_dict_id,
    })
}

/// Tamaño descomprimido que anuncia la cabecera de un frame LZ4,
/// o None si la cabecera no lo trae. Rechaza datos que no son un
/// frame LZ4 válido (ver lz4_frame_info).
fn parse_lz4_frame_header(data: &[u8]) -> Result<Option<u64>, ChannelError> {
    Ok(lz4_frame_info(data)?.content_size)
}

/// Tamaño descomprimido que anuncia la cabecera de un frame LZ4,
/// o None si la cabecera no lo trae. Rechaza datos que no son un
/// frame LZ4 válido (ver parse_lz4_frame_header).
pub fn lz4_frame_content_size(data: &[u8]) -> Result<Option<u64>, ChannelError> {
    parse_lz4_frame_header(data)
}

/// Descomprime un frame LZ4 completo en memoria.
///
/// `max_bytes` es el límite duro de salida: si la descompresión
/// lo superaría, se aborta con error (protección contra bombas
/// de descompresión y contra cabeceras que mienten). Si la
/// cabecera trae content size, el resultado debe coincidir con
/// él exactamente; si no cuadra, error — nunca se trunca en
/// silencio ni se devuelve un prefijo.
///
/// La reserva de memoria es incremental (no se pre-reserva el
/// tamaño de la cabecera): una cabecera mentirosa no debe poder
/// pedir una reserva gigante antes de fallar.
pub fn decompress_lz4_frame(data: &[u8], max_bytes: u64) -> Result<Vec<u8>, ChannelError> {
    let header_size = parse_lz4_frame_header(data)?;
    if let Some(size) = header_size {
        if size > max_bytes {
            return Err(ChannelError::Protocol(format!(
                "LZ4 content size ({size} bytes) exceeds limit of {max_bytes} bytes"
            )));
        }
    }
    let mut decoder = lz4_flex::frame::FrameDecoder::new(std::io::Cursor::new(data));
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; LZ4_DECODE_BUFFER_SIZE];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| ChannelError::Protocol(format!("LZ4 frame decode failed: {e}")))?;
        if n == 0 {
            break;
        }
        let new_len = match (out.len() as u64).checked_add(n as u64) {
            Some(len) => len,
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 decompressed size overflow".to_string(),
                ));
            }
        };
        if new_len > max_bytes {
            return Err(ChannelError::Protocol(format!(
                "LZ4 decompressed data exceeds limit of {max_bytes} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    if let Some(size) = header_size {
        if out.len() as u64 != size {
            return Err(ChannelError::Protocol(format!(
                "LZ4 decompressed size mismatch: got {} bytes, header says {size}",
                out.len()
            )));
        }
    }
    Ok(out)
}

/// Un slice LZ4 comprimido listo para mandar al equipo: bytes
/// del frame (bloques enteros, cada uno con su prefijo de tamaño
/// de 4 bytes) y el tamaño que ocupan descomprimidos.
struct Lz4CompressedSlice<'a> {
    /// Bytes del frame: prefijo de tamaño + datos de cada bloque.
    data: &'a [u8],
    /// Tamaño descomprimido de este slice (<= 30 MiB).
    decompressed_size: usize,
}

/// Divide un frame LZ4 en slices de bloques enteros para el
/// passthrough (flash_lz4_compressed).
///
/// La cabecera del frame NO se incluye: LOKE ya sabe que es un
/// frame LZ4 por el comando 0x66/0x05 y no la necesita. Cada
/// slice agrupa tantos bloques enteros como quepan en 30 MiB
/// descomprimidos (al menos un bloque); cada bloque se copia con
/// su prefijo de 4 bytes tal cual (incluido el bit 0x80000000 de
/// bloque sin comprimir). El EndMark (tamaño 0) no se manda y
/// marca el fin del frame; el checksum de contenido, si el frame
/// lo trae, tampoco se manda (samloader-rs tampoco lo manda).
///
/// El tamaño descomprimido de un slice es
/// min(restante, nº_bloques * block_max_size): el formato de
/// frame LZ4 parte la entrada en bloques llenos de block_max_size
/// salvo el último, así que esa cuenta es exacta para frames bien
/// formados. Rechaza: frames truncados, bloques mayores que
/// block_max_size, bloques vacíos, EndMark antes de consumir todo
/// el contenido anunciado, falta de EndMark y bytes sobrantes
/// tras el frame (salvo el checksum de contenido de 4 bytes).
fn lz4_compressed_slices<'a>(
    data: &'a [u8],
    info: &Lz4FrameInfo,
) -> Result<Vec<Lz4CompressedSlice<'a>>, ChannelError> {
    let content_size = match info.content_size {
        Some(size) => size,
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 passthrough needs a frame content size".to_string(),
            ));
        }
    };
    let block_max_size = info.block_max_size as usize;
    // Al menos un bloque por slice, aunque block_max_size sea
    // mayor que el límite (aquí siempre es 1 MiB, así que son 30).
    let max_blocks = (ODIN_MAX_SLICE_SIZE / block_max_size).max(1);
    let mut pos = info.header_len;
    let mut remaining = content_size;
    let mut slices: Vec<Lz4CompressedSlice<'a>> = Vec::new();
    while remaining > 0 {
        let slice_start = pos;
        let mut blocks = 0usize;
        while blocks < max_blocks {
            let size = match le_u32_at(data, pos) {
                Some(size) => size,
                None => {
                    return Err(ChannelError::Protocol(
                        "LZ4 frame truncated: missing block size".to_string(),
                    ));
                }
            };
            if size == 0 {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 frame ends early: EndMark with {remaining} decompressed bytes left"
                )));
            }
            let block_len = (size & 0x7FFF_FFFF) as usize;
            if block_len == 0 {
                return Err(ChannelError::Protocol(
                    "LZ4 frame has an empty block".to_string(),
                ));
            }
            if block_len > block_max_size {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 block size {block_len} exceeds max block size {block_max_size}"
                )));
            }
            let block_end = match pos
                .checked_add(4)
                .and_then(|after_prefix| after_prefix.checked_add(block_len))
            {
                Some(end) if end <= data.len() => end,
                _ => {
                    return Err(ChannelError::Protocol(
                        "LZ4 frame truncated: block data missing".to_string(),
                    ));
                }
            };
            pos = block_end;
            blocks += 1;
            // Los bloques recogidos ya cubren lo que queda de
            // contenido: el resto del frame es el EndMark (y
            // quizá el checksum), no más bloques de este slice.
            // Sin este corte, el bucle seguiría leyendo hasta
            // max_blocks y chocaría con el EndMark en cualquier
            // frame cuyo último slice no tenga 30 bloques.
            if blocks as u64 * info.block_max_size >= remaining {
                break;
            }
        }
        // Tamaño descomprimido del slice (ver el comentario de
        // la función: bloques llenos salvo el último).
        let decompressed = remaining.min(blocks as u64 * info.block_max_size) as usize;
        remaining -= decompressed as u64;
        slices.push(Lz4CompressedSlice {
            data: &data[slice_start..pos],
            decompressed_size: decompressed,
        });
    }
    // EndMark: 4 bytes a cero tras el último bloque.
    match le_u32_at(data, pos) {
        Some(0) => pos += 4,
        Some(_) => {
            return Err(ChannelError::Protocol(
                "LZ4 frame has extra blocks after its content size is consumed".to_string(),
            ));
        }
        None => {
            return Err(ChannelError::Protocol(
                "LZ4 frame truncated: missing EndMark".to_string(),
            ));
        }
    }
    // Cola: solo el checksum de contenido (4 bytes) si el frame
    // lo trae; cualquier otro resto es basura o un frame
    // concatenado, que aquí se rechaza (no se ignora en silencio).
    let tail = data.len() - pos;
    if info.content_checksum {
        if tail != 4 {
            return Err(ChannelError::Protocol(format!(
                "LZ4 frame has a bad content checksum trailer: {tail} bytes left"
            )));
        }
    } else if tail != 0 {
        return Err(ChannelError::Protocol(format!(
            "trailing bytes after LZ4 frame: {tail} bytes"
        )));
    }
    Ok(slices)
}

/// Capacidad en bytes cuando se conoce el tamaño de bloque del dispositivo.
/// En MMC cada bloque es de 512 bytes; en UFS, 4096. El campo block_size/offset
/// no es una unidad de capacidad. Otros tipos quedan sin capacidad inferida.
fn partition_capacity(entry: &PitEntry) -> Result<Option<u64>, ChannelError> {
    let block_size_bytes = match entry.device_type {
        PIT_DEVICE_TYPE_MMC => PIT_MMC_BLOCK_SIZE_BYTES,
        PIT_DEVICE_TYPE_UFS => PIT_UFS_BLOCK_SIZE_BYTES,
        _ => return Ok(None),
    };
    if entry.block_count == 0 {
        Ok(None)
    } else {
        (entry.block_count as u64)
            .checked_mul(block_size_bytes)
            .map(Some)
            .ok_or_else(|| {
                ChannelError::Protocol(format!(
                    "PIT entry {} capacity overflows u64 (block_count {}, block size {})",
                    entry.name, entry.block_count, block_size_bytes
                ))
            })
    }
}

/// Valida que una imagen quepa en su partición destino: rechaza
/// imágenes vacías y las que superan la capacidad PIT. Nunca
/// trunca en silencio: si no cabe, error y no se escribe nada.
fn check_flash_bounds(entry: &PitEntry, size: u64) -> Result<(), ChannelError> {
    if size == 0 {
        return Err(ChannelError::Protocol(format!(
            "refusing to flash empty image to partition {}",
            entry.name
        )));
    }
    if let Some(capacity) = partition_capacity(entry)? {
        if size > capacity {
            return Err(ChannelError::Protocol(format!(
                "image ({} bytes) does not fit partition {} (id {}, capacity {} bytes): refusing, never truncating",
                size, entry.name, entry.partition_id, capacity
            )));
        }
    }
    Ok(())
}

/// Información del equipo en Download Mode, leída por DVIF
/// (ver `probe_download_info`): la cadena @#...@# que el
/// teléfono responde a "DVIF" antes del handshake ODIN.
/// Captura real (AndroidUtility v200, SM-A115F, 2026-11-23):
/// `@#MODEL=...;UN=...;CAPA=32;VENDOR=SAMSUNG;FWVER=3;
/// PRODUCT=...;SALES=...;VER=...;DID=...;RAND=...=@#`.
/// Todos los campos son opcionales: el teléfono puede traer
/// solo algunos, y un campo ausente no es un error.
/// RAND es un nonce aleatorio por sesión (base64 de 32 bytes),
/// no un identificador del equipo: se parsea por fidelidad con
/// el cable pero NO se muestra ni se guarda como identificador.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadInfo {
    pub model: Option<String>,
    pub un: Option<String>,
    pub capa: Option<String>,
    pub vendor: Option<String>,
    pub fwver: Option<String>,
    pub product: Option<String>,
    pub sales: Option<String>,
    pub ver: Option<String>,
    pub did: Option<String>,
    pub rand: Option<String>,
}

/// Parsea la cadena de información DVIF: `@#CLAVE=valor;...=@#`.
/// Exige el envoltorio @#...@#; parte por `;` y cada par por el
/// primer `=` (el valor puede traer `=` dentro, como el padding
/// base64 de RAND); ignora pares sin `=` y claves desconocidas.
/// Devuelve None si la cadena no tiene el envoltorio o si no
/// trae ningún campo conocido.
pub fn parse_download_info(text: &str) -> Option<DownloadInfo> {
    let text = text.trim();
    let inner = text.strip_prefix("@#")?.strip_suffix("@#")?;
    let mut info = DownloadInfo::default();
    let mut known = false;
    for pair in inner.split(';') {
        let pair = pair.trim();
        if pair.is_empty() {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let slot = match key {
            "MODEL" => &mut info.model,
            "UN" => &mut info.un,
            "CAPA" => &mut info.capa,
            "VENDOR" => &mut info.vendor,
            "FWVER" => &mut info.fwver,
            "PRODUCT" => &mut info.product,
            "SALES" => &mut info.sales,
            "VER" => &mut info.ver,
            "DID" => &mut info.did,
            "RAND" => &mut info.rand,
            _ => continue,
        };
        *slot = Some(value.to_string());
        known = true;
    }
    if known {
        Some(info)
    } else {
        None
    }
}

/// Intento best-effort de leer la información del equipo por
/// DVIF: escribe "DVIF" (4 bytes ASCII, como "ODIN") y lee la
/// respuesta con timeout corto. Devuelve Some(info) solo si la
/// respuesta parsea como cadena @#...@#; en cualquier otro caso
/// (error de escritura o lectura, respuesta vacía, otra
/// respuesta) devuelve None y el llamador sigue con el
/// handshake ODIN normal, sin error.
///
/// La respuesta puede llegar partida en varias lecturas (por
/// serie, un read() devuelve lo que hay en el buffer): se
/// acumula hasta ver el cierre "=@#" o agotar el plazo. Si el
/// primer trozo no es el principio de una respuesta DVIF
/// ("@#" o un prefijo suyo, por si llegó partida a medias),
/// no es DVIF y no se sigue consumiendo: el handshake lee lo
/// suyo. El bucle también drena los restos, así el handshake
/// empieza con el buffer limpio (sin esto, el resto de la
/// DVIF lo leía el handshake como si fuera el LOKE:
/// "expected LOKE, got FWVER=..." en el flasheo del A115F
/// por COM6, 2026-11-23).
fn probe_download_info(transport: &mut Box<dyn OdinTransport>) -> Option<DownloadInfo> {
    if transport.write(b"DVIF", ODIN_DVIF_TIMEOUT).is_err() {
        return None;
    }
    let deadline = Instant::now() + ODIN_DVIF_TIMEOUT;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match transport.read_packet(remaining) {
            Ok(chunk) => {
                if chunk.is_empty() {
                    break;
                }
                if buf.is_empty() {
                    // Primer trozo: si no es el principio de
                    // una DVIF, parar sin consumir más.
                    let text = String::from_utf8_lossy(&chunk);
                    let text = text.trim_start();
                    if !text.starts_with("@#") && !"@#".starts_with(text) {
                        return None;
                    }
                }
                buf.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&buf).trim_end().ends_with("@#") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return None;
    }
    parse_download_info(&String::from_utf8_lossy(&buf))
}

/// Sesión Odin con un equipo en Download Mode.
/// Los métodos toman &mut self; una sola operación a la vez.
/// El transporte puede ser bulk USB o serie (COM): el protocolo
/// es el mismo en los dos; solo cambia por dónde viajan los bytes.
/// Progreso de un flasheo Odin en curso, para la barra de
/// progreso de la GUI y las líneas de progreso del registro.
///
/// Los tamaños son los que se muestran en el plan (el tamaño
/// del fichero para las imágenes crudas y el tamaño del .lz4
/// para las comprimidas); la fracción de la partición es
/// exacta en bytes escritos, y el total general suma esos
/// mismos tamaños. `partitions_done`/`partitions_total`
/// cuentan particiones completas (una partición que falla no
/// suma).
#[derive(Clone, Debug, Default)]
pub struct FlashProgress {
    /// Nombre de la partición que se está escribiendo ahora
    /// (nombre del PIT, p. ej. "SUPER").
    pub partition: String,
    /// Bytes ya escritos de la partición actual (en las
    /// unidades del total de la partición).
    pub partition_done_bytes: u64,
    /// Total de la partición actual (mismas unidades).
    pub partition_total_bytes: u64,
    /// Bytes ya escritos de todo el flasheo.
    pub overall_done_bytes: u64,
    /// Total de todo el flasheo (suma de los tamaños del plan).
    pub overall_total_bytes: u64,
    /// Particiones completadas.
    pub partitions_done: usize,
    /// Particiones que se van a flashear en total.
    pub partitions_total: usize,
}

impl FlashProgress {
    /// Fracción de la partición actual (0..=1; 0 si no hay total).
    pub fn partition_fraction(&self) -> f32 {
        if self.partition_total_bytes == 0 {
            0.0
        } else {
            (self.partition_done_bytes as f64 / self.partition_total_bytes as f64)
                .clamp(0.0, 1.0) as f32
        }
    }

    /// Fracción de todo el flasheo (0..=1; 0 si no hay total).
    pub fn overall_fraction(&self) -> f32 {
        if self.overall_total_bytes == 0 {
            0.0
        } else {
            (self.overall_done_bytes as f64 / self.overall_total_bytes as f64)
                .clamp(0.0, 1.0) as f32
        }
    }
}

/// Callback de progreso de flasheo: el que llama lo pone en la
/// sesión antes de flashear y la sesión lo llama por cada trozo
/// escrito (1 MiB como mucho). Debe ser barato (guardar el
/// estado y, como mucho, una línea de registro con limitación
/// propia): se ejecuta en el hilo del trabajo.
pub type FlashProgressCallback = std::sync::Arc<dyn Fn(&FlashProgress) + Send + Sync>;

/// Sink de las líneas de progreso: recibe una línea ya
/// formateada (sin salto final). La GUI la manda por su canal
/// del trabajo; la consola la registra con clog!.
pub type ProgressLineSink = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Qué registra un callback de progreso. El trabajo tar de la
/// GUI y el de la consola comparten el núcleo de deduplicación
/// y difieren solo en estos ajustes.
pub struct ProgressCallbackConfig {
    /// Avance mínimo del porcentaje entre líneas registradas:
    /// 5 en el tar de la GUI, 10 en el tar de la consola.
    pub step_percent: u64,
    /// El porcentaje y el formato usan los totales generales
    /// (tar GUI: true) en vez de solo la partición actual
    /// (tar consola: false).
    pub show_overall: bool,
    /// Registrar el primer snapshot de una partición nueva
    /// aunque quede por debajo del paso (tar GUI: true); false
    /// conserva el comportamiento exacto de la consola.
    pub log_on_partition_change: bool,
    /// A dónde va cada línea formateada.
    pub sink: ProgressLineSink,
    /// Estado compartido opcional que se actualiza en cada
    /// snapshot (la barra de progreso de la GUI lo lee en
    /// cada frame).
    pub progress_state: Option<std::sync::Arc<std::sync::Mutex<FlashProgress>>>,
}

/// Construye un FlashProgressCallback con la lógica de
/// deduplicación compartida: recuerda la última tupla
/// registrada (porcentaje, partición, hecho, hecho general)
/// y solo emite una línea cuando el snapshot difiere del
/// último Y (el porcentaje avanzó al menos `step_percent`
/// desde la última línea registrada, la partición cambió —
/// solo con `log_on_partition_change` — o el porcentaje llegó
/// a 100). La línea del 100% no se duplica: finish_partition
/// re-emite el snapshot que el último trozo ya registró.
pub(crate) fn progress_callback(config: ProgressCallbackConfig) -> FlashProgressCallback {
    let ProgressCallbackConfig {
        step_percent,
        show_overall,
        log_on_partition_change,
        sink,
        progress_state,
    } = config;
    let logged = std::sync::Arc::new(std::sync::Mutex::new((
        0u64,
        String::new(),
        0u64,
        0u64,
    )));
    std::sync::Arc::new(move |snapshot: &FlashProgress| {
        if let Some(state) = &progress_state {
            if let Ok(mut guard) = state.lock() {
                *guard = snapshot.clone();
            }
        }
        let percent = if show_overall {
            (snapshot.overall_fraction() * 100.0) as u64
        } else {
            (snapshot.partition_fraction() * 100.0) as u64
        };
        // Decidir si se registra y soltar el candado antes de
        // mandar la línea: no anidar logged -> sink (el sink de
        // la GUI bloquea su propio canal; Gemini tanda 8).
        let should_log = match logged.lock() {
            Ok(mut guard) => {
                let same_line = snapshot.partition == guard.1
                    && snapshot.partition_done_bytes == guard.2
                    && snapshot.overall_done_bytes == guard.3;
                if !same_line
                    && (log_on_partition_change && snapshot.partition != guard.1
                        || percent >= guard.0.saturating_add(step_percent)
                        || percent == 100)
                {
                    guard.0 = percent;
                    guard.1 = snapshot.partition.clone();
                    guard.2 = snapshot.partition_done_bytes;
                    guard.3 = snapshot.overall_done_bytes;
                    true
                } else {
                    false
                }
            }
            Err(_) => return,
        };
        if should_log {
            if show_overall {
                sink(&format!(
                    "  progress: {}: {} / {} ({:.0}%) — total {} / {} ({:.0}%)",
                    snapshot.partition,
                    human_size(snapshot.partition_done_bytes),
                    human_size(snapshot.partition_total_bytes),
                    snapshot.partition_fraction() * 100.0,
                    human_size(snapshot.overall_done_bytes),
                    human_size(snapshot.overall_total_bytes),
                    snapshot.overall_fraction() * 100.0,
                ));
            } else {
                sink(&format!(
                    "  progress: {}: {} / {} ({:.0}%)",
                    snapshot.partition,
                    human_size(snapshot.partition_done_bytes),
                    human_size(snapshot.partition_total_bytes),
                    snapshot.partition_fraction() * 100.0,
                ));
            }
        }
    })
}

/// Estado interno del progreso: el callback y los contadores.
/// Vive en la sesión para no cambiar la firma de flash() ni de
/// flash_firmware_slots(); el que llama lo activa con
/// set_flash_progress() antes de flashear y lo desactiva
/// después (o lo deja: sin callback no se informa nada).
struct FlashProgressTracker {
    callback: FlashProgressCallback,
    /// Total general en unidades de plan (ver FlashProgress).
    overall_total_bytes: u64,
    /// Particiones que se van a flashear en total.
    partitions_total: usize,
    /// Suma de los totales (en unidades de plan) de las
    /// particiones ya completadas.
    completed_bytes: u64,
    /// Particiones completadas.
    partitions_done: usize,
    /// Partición actual (nombre del PIT).
    partition: String,
    /// Total a escribir de la partición actual, en bytes
    /// reales (descomprimidos en el camino crudo, comprimidos
    /// en passthrough LZ4).
    written_total: u64,
    /// Bytes reales ya escritos de la partición actual.
    written_done: u64,
    /// Total a mostrar de la partición actual (unidades del
    /// plan: tamaño del .lz4 para las comprimidas, tamaño
    /// real para las crudas).
    display_total: u64,
    /// True cuando la partición actual ya terminó (su total
    /// está en completed_bytes): el snapshot sigue mostrando
    /// su display_done al 100%, pero el total general ya NO
    /// lo vuelve a sumar — sin esto, tras terminar una
    /// partición grande el total llegaba al 100% y al empezar
    /// la siguiente bajaba (bache 100%→96% tras el super,
    /// 2026-11-23).
    current_partition_finished: bool,
}

impl FlashProgressTracker {
    fn snapshot(&self) -> FlashProgress {
        // Bytes mostrados de la partición actual: los escritos
        // escalados al total del plan (en el camino crudo la
        // descompresión en el host escribe más bytes que el
        // .lz4 del plan; en passthrough es 1:1).
        let display_done = if self.written_total == 0 {
            0
        } else {
            (self.written_done as u128 * self.display_total as u128 / self.written_total as u128)
                as u64
        };
        // Nunca por encima del 100%: si el fichero cambió entre
        // el plan y el flasheo (o el escalado se pasa por un
        // redondeo), la barra y el texto se saturan en el total,
        // no lo superan (Gemini tanda 8: el texto podía pasar
        // del 100% si el total general quedaba por debajo de la
        // suma real; la contabilidad es exacta, pero el display
        // no depende de ella).
        let display_done = display_done.min(self.display_total);
        // El total general suma las particiones terminadas más
        // la actual EN CURSO; una partición ya terminada no se
        // vuelve a sumar (su total vive en completed_bytes).
        let current_done = if self.current_partition_finished {
            0
        } else {
            display_done
        };
        let overall_done = self
            .completed_bytes
            .saturating_add(current_done)
            .min(self.overall_total_bytes);
        FlashProgress {
            partition: self.partition.clone(),
            partition_done_bytes: display_done,
            partition_total_bytes: self.display_total,
            overall_done_bytes: overall_done,
            overall_total_bytes: self.overall_total_bytes,
            partitions_done: self.partitions_done,
            partitions_total: self.partitions_total,
        }
    }

    fn report(&self) {
        (self.callback)(&self.snapshot());
    }

    fn begin_partition(&mut self, partition: &str, written_total: u64, display_total: u64) {
        self.partition = partition.to_string();
        self.written_total = written_total;
        self.written_done = 0;
        self.display_total = display_total;
        self.current_partition_finished = false;
        self.report();
    }

    fn add_written(&mut self, bytes: u64) {
        self.written_done = self.written_done.saturating_add(bytes);
        self.report();
    }

    fn finish_partition(&mut self) {
        self.completed_bytes = self.completed_bytes.saturating_add(self.display_total);
        self.partitions_done += 1;
        // La partición queda al 100% en pantalla, pero su total
        // ya vive en completed_bytes: el snapshot no la vuelve
        // a sumar al total general (ver el campo).
        self.current_partition_finished = true;
        self.report();
    }
}

pub struct OdinSession {
    transport: Box<dyn OdinTransport>,
    /// Versión del protocolo negociada (1, 2, 3...). 0 antes de begin().
    pub protocol_version: u32,
    /// True si el equipo acepta descarga comprimida LZ4.
    pub lz4_supported: bool,
    /// Tamaño de trozo negociado (128 KiB o 1 MiB).
    pub packet_size: usize,
    /// Información del equipo leída por DVIF antes del
    /// handshake (None si el teléfono no contestó DVIF).
    pub download_info: Option<DownloadInfo>,
    slice_timeout: Duration,
    /// Guarda de dry-run: en dry-run, flash()/flash_lz4()/
    /// send_pit() validan y anotan sin tráfico USB. Nace
    /// DESACTIVADA (la sesión escribe de verdad por defecto).
    dry_run: DryRun,
    /// Progreso del flasheo en curso (None = nadie lo pide):
    /// el callback se llama por cada trozo escrito, con los
    /// contadores del plan (ver FlashProgress).
    flash_progress: Option<FlashProgressTracker>,
    /// Total de la sesión ya anunciado al equipo con 0x64/0x02
    /// (None = aún no se anunció): cuando está puesto, los
    /// flasheos de partición ya no anuncian su propio total.
    announced_session_total: Option<u64>,
}

/// Hueco compartido para UNA sesión Odin entre el job de
/// lectura del PIT y el de escritura con ceros (GUI).
///
/// Por qué existe (log 2026-11-20 11:44 UTC, A505G en
/// Download): el job de escritura abría OTRA sesión nueva y
/// el segundo handshake en el mismo arranque de Download no
/// contestaba ("expected LOKE, got ''"), así que no se
/// escribió nada. La sesión reabierta tras el reinicio a
/// Download se guarda aquí y el job de escritura la TOMA:
/// misma sesión, mismo arranque, sin segundo handshake.
///
/// La sesión solo vive en el hueco entre los dos jobs: el de
/// lectura la guarda y el de escritura la toma. El puerto se
/// cierra al soltar la sesión (el transporte serie cierra el
/// COM al destruirse; el bulk suelta la interfaz), así que
/// nunca queda abierto:
/// - al tomarla para escribir, el flujo termina con ella (el
///   job de escritura la cierra en todos sus caminos);
/// - al guardar otra, la anterior se descarta (drop);
/// - al descartarla a propósito (nueva lectura, cierre de
///   la GUI), se suelta con drop, sin mandar nada: un
///   end_session() a un equipo que puede ya no estar
///   bloquearía el hilo que cierra.
///
/// El hueco solo guarda sesiones, no abre ninguna: si al tomar
/// no hay ninguna, el que llama abre una nueva con reintentos
/// y lo dice en el log. Send a propósito: viaja en un Arc
/// entre el hilo de UI y los hilos de los dos jobs.
pub struct OdinSessionSlot {
    inner: std::sync::Mutex<Option<OdinSession>>,
}

impl OdinSessionSlot {
    /// Hueco vacío.
    pub fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(None),
        }
    }

    /// Candado con recuperación: si un hilo murió con el
    /// candado puesto, se sigue con el contenido (nunca se
    /// bloquea el flujo por un envenenado).
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<OdinSession>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Guarda la sesión; si ya había una guardada, se
    /// descarta (drop: el puerto se cierra) antes de guardar
    /// la nueva. Es lo que hace el job de lectura al empezar
    /// (una lectura nueva invalida la sesión anterior).
    pub fn store(&self, session: OdinSession) {
        *self.lock() = Some(session);
    }

    /// Toma la sesión guardada, si la hay; el hueco queda
    /// vacío. Quien la toma es responsable de cerrarla.
    pub fn take(&self) -> Option<OdinSession> {
        self.lock().take()
    }

    /// ¿Hay una sesión guardada (la reabierta por el job de
    /// lectura del PIT)? Solo lectura: el stepper del panel
    /// de ceros lo muestra sin tomarla.
    pub fn has_session(&self) -> bool {
        self.lock().is_some()
    }

    /// Descarta la sesión guardada, si la hay (drop: el
    /// puerto se cierra). Devuelve true si había una.
    pub fn discard(&self) -> bool {
        self.lock().take().is_some()
    }

    /// Toma la sesión guardada; si no hay ninguna, abre una
    /// nueva con `open` (el que llama pasa sus reintentos).
    /// Devuelve la sesión y true si era la guardada
    /// (reutilizada sin handshake nuevo) o false si se acaba
    /// de abrir.
    pub fn take_or_open<F>(&self, open: F) -> Result<(OdinSession, bool), ChannelError>
    where
        F: FnOnce() -> Result<OdinSession, ChannelError>,
    {
        if let Some(session) = self.take() {
            return Ok((session, true));
        }
        open().map(|session| (session, false))
    }
}

impl Default for OdinSessionSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Resultado de overwrite_partitions_with_zeros_and_reboot():
/// qué particiones se sobrescribieron con ceros (nombre y
/// bytes de ceros escritos) y si el reinicio se mandó al sistema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroOverwriteOutcome {
    /// (nombre de partición, bytes de ceros escritos), en el
    /// orden de la selección.
    pub overwritten: Vec<(String, u64)>,
    /// True si se mandó el reinicio al sistema (solo en
    /// escritura real; en dry-run siempre false).
    pub reboot_sent: bool,
    /// True si el transporte se reabrió antes de la primera
    /// escritura (serie: el puerto se cierra y se vuelve a
    /// abrir por el mismo nombre; bulk: siempre false).
    pub port_reopened: bool,
}

/// Resultado de erase_userdata_and_reboot(): el tamaño de
/// sector de borrado y si el reinicio se mandó al sistema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EraseUserdataOutcome {
    /// Tamaño de sector de borrado que contestó el equipo
    /// (0 en dry-run, sin tamaño conocido).
    pub sectors: u32,
    /// True si se mandó el reinicio al sistema (solo en
    /// borrado real; en dry-run siempre false).
    pub reboot_sent: bool,
}

impl OdinSession {
    /// Tamaño máximo de un slice de flasheo (30 MiB).
    pub const MAX_SLICE_SIZE: usize = ODIN_MAX_SLICE_SIZE;

    /// Abre el transporte Odin por USB bulk, hace el handshake
    /// ODIN/LOKE e inicia la sesión (0x64/0x00). Negocia la
    /// versión y, si es >= 2, el tamaño de trozo de 1 MiB. El
    /// equipo debe estar en Download Mode. NO hace reset USB del
    /// equipo: nusb no lo soporta en Windows (samloader sí
    /// resetea el transporte antes del handshake).
    pub fn begin(info: &DeviceInfo) -> Result<Self, ChannelError> {
        let transport = BulkTransport::open(info, TransportKind::Odin)?;
        Self::begin_with_transport(Box::new(transport))
    }

    /// Abre el transporte Odin por el puerto serie indicado
    /// (COM de Download Mode) y hace el mismo inicio de sesión
    /// que begin(). En Windows, el driver Samsung liga esa
    /// interfaz CDC ACM y el bulk USB no puede reclamarla: este
    /// es el camino que funciona ahí (brokkr-flash corre todo
    /// Odin por ese COM).
    pub fn begin_serial(port_name: &str) -> Result<Self, ChannelError> {
        let transport = SerialTransport::open(port_name)?;
        Self::begin_with_transport(Box::new(transport))
    }

    /// Inicio de sesión compartido por begin() y begin_serial():
    /// intento DVIF (best-effort), handshake ODIN/LOKE, 0x64/0x00,
    /// pausa de 3 s y 0x64/0x05 si el protocolo es >= 2. Idéntico
    /// en los dos transportes.
    pub(crate) fn begin_with_transport(mut transport: Box<dyn OdinTransport>) -> Result<Self, ChannelError> {
        // Antes del handshake: intento best-effort de leer la
        // información del equipo por DVIF (ver probe_download_info).
        // Si el teléfono no contesta o contesta otra cosa, se
        // sigue con el handshake ODIN normal, sin error.
        let download_info = probe_download_info(&mut transport);
        // Handshake: "ODIN" -> "LOKE", con reintentos (odin4
        // #284: 5 intentos de 2 s). El primer ODIN puede
        // perderse (teléfono aún enumerando, endpoint sin
        // re-armar) y el LOKE puede venir detrás de otra
        // respuesta (un "FAIL" viejo, o el resto de una DVIF):
        // por eso, si la primera lectura no es LOKE pero trae
        // algo, se lee una vez más sin reescribir ODIN antes de
        // rendir ese intento. Si tras los 5 intentos no hay
        // LOKE, el error dice si el teléfono contestó DVIF
        // (está en Download y responde, pero el handshake no
        // completó: hay que volver a entrar en Download) o si
        // no contestó a nada (no está en Download, o el puerto
        // no es el del teléfono).
        let mut last_text = String::new();
        let mut handshake_ok = false;
        for attempt in 1..=ODIN_HANDSHAKE_MAX_ATTEMPTS {
            transport.write(b"ODIN", ODIN_HANDSHAKE_TIMEOUT)?;
            let reply = transport.read_packet(ODIN_HANDSHAKE_TIMEOUT)?;
            let mut text = String::from_utf8_lossy(&reply).into_owned();
            if !is_loke_reply(&text) && !text.is_empty() {
                // El LOKE puede venir partido ("LO" + "KE") o
                // detrás de un "FAIL" viejo o del resto de una
                // respuesta anterior (p. ej. una DVIF): una
                // lectura más, sin reescribir ODIN, y se ACUMULA
                // (comparar el segundo trozo solo perdería el
                // LOKE partido).
                if let Ok(more) = transport.read_packet(Duration::from_millis(500)) {
                    text.push_str(&String::from_utf8_lossy(&more));
                }
            }
            if is_loke_reply(&text) {
                handshake_ok = true;
                break;
            }
            last_text = text;
            if attempt < ODIN_HANDSHAKE_MAX_ATTEMPTS {
                // Stop durante la apertura: no agotar los 5
                // intentos de 2 s si el usuario ya paró (la
                // apertura del flasheo tarda hasta ~39 s en un
                // teléfono en silencio; Gemini tanda 8).
                if crate::core::cancel::sleep_or_cancel(ODIN_OPEN_RETRY_DELAY) {
                    return Err(ChannelError::Cancelled);
                }
            }
        }
        if !handshake_ok {
            return Err(ChannelError::Protocol(format!(
                "Odin handshake mismatch: expected LOKE, got {last_text:?} (tras {ODIN_HANDSHAKE_MAX_ATTEMPTS} intentos). {}",
                if download_info.is_some() {
                    "El teléfono contestó DVIF pero el handshake no completó: vuelve a entrar en Download Mode y reintenta."
                } else {
                    "El teléfono no contestó ni a DVIF ni a ODIN: revisa que esté en Download Mode (pantalla Downloading...) y que el puerto sea el correcto."
                }
            )));
        }

        // Drenar restos del handshake: si el teléfono contestó
        // a dos ODIN (el primero tardío y el reintento), un
        // segundo LOKE puede quedar en el buffer y desfasar la
        // lectura de 0x64/0x00 (leer "LOKE" + 4 bytes de la
        // caja de respuesta como si fuera la respuesta entera).
        // Nada legítimo puede estar en vuelo aún (no se ha
        // enviado ninguna caja de comando), así que lo que haya
        // se descarta. Best-effort: si no hay nada, no pasa nada.
        let _ = transport.read_packet(Duration::from_millis(100));

        let mut session = Self {
            transport,
            protocol_version: 0,
            lz4_supported: false,
            packet_size: ODIN_PACKET_SIZE_V1,
            download_info,
            slice_timeout: ODIN_SLICE_TIMEOUT_V1,
            // Dry-run desactivado: la sesión nace escribiendo de
            // verdad; el que llama lo activa con set_dry_run(true).
            dry_run: DryRun::new(),
            // Sin informe de progreso: lo activa el que llama con
            // set_flash_progress() antes de flashear.
            flash_progress: None,
            // Sin total de sesión anunciado: lo anuncia el que
            // llama con announce_session_total_bytes() antes de
            // flashear varias particiones, o cada flasheo anuncia
            // su propio total si nadie lo anunció.
            announced_session_total: None,
        };

        // Iniciar sesión: 0x64/0x00, intData[0] = versión pedida.
        // samloader pide 0x05 (verificado en un log real con un
        // Galaxy S9); el documento de odin4 dice 0x7FFFFFFF.
        let value =
            session.request_and_response(ODIN_CMD_SESSION, 0x00, &[0x05], ODIN_COMMAND_TIMEOUT)?;
        // ack 0 = versión 1 (bootloaders viejos); si no, la versión va
        // en los 16 bits altos. El bit 0x8000 marca soporte LZ4.
        session.protocol_version = if value == 0 { 1 } else { value >> 16 };

        // samloader espera 3 s tras iniciar la sesión, antes de
        // configurarla. Con Stop, se sale antes (sleep_or_cancel
        // sondea el flag cada 100 ms; Gemini tanda 8).
        if crate::core::cancel::sleep_or_cancel(ODIN_SESSION_SETUP_DELAY) {
            return Err(ChannelError::Cancelled);
        }

        if session.protocol_version >= 2 {
            session.lz4_supported = (value & 0x8000) != 0;
            session.slice_timeout = ODIN_SLICE_TIMEOUT_V2;
            session.packet_size = ODIN_PACKET_SIZE_V2;
            // Fijar el tamaño de trozo: 0x64/0x05, intData[0] = 1 MiB.
            session.request_ok(
                ODIN_CMD_SESSION,
                0x05,
                &[session.packet_size as u32],
                ODIN_COMMAND_TIMEOUT,
            )?;
        }

        Ok(session)
    }

    /// Inicia una sesión con el primer equipo en Download Mode.
    /// Intenta PRIMERO el puerto serie (si hay exactamente un
    /// candidato Samsung) y, si falla, cae al USB bulk. Si ambos
    /// fallan, el error menciona los dos motivos.
    pub fn begin_first() -> Result<Self, ChannelError> {
        Self::begin_first_on_port(None)
    }

    /// Como begin_first(), pero con un puerto serie concreto
    /// (p. ej. el elegido en la barra superior de la GUI):
    /// primero ese COM y, si falla, el USB bulk. Con None es
    /// begin_first() (candidato único, luego USB).
    pub fn begin_first_on_port(port: Option<&str>) -> Result<Self, ChannelError> {
        match port {
            Some(port) => Self::begin_first_try_serial(port),
            None => {
                if let Some(port) = find_unique_samsung_serial_port() {
                    return Self::begin_first_try_serial(&port);
                }
                Self::begin_first_usb()
            }
        }
    }

    /// Intento serie de begin_first(): el COM dado y, si falla,
    /// el USB bulk, con el error combinado si ambos fallan.
    fn begin_first_try_serial(port: &str) -> Result<Self, ChannelError> {
        match Self::begin_serial(port) {
            Ok(session) => Ok(session),
            Err(serial_error) => match Self::begin_first_usb() {
                Ok(session) => Ok(session),
                Err(usb_error) => Err(ChannelError::Protocol(format!(
                    "Odin serial {port} failed: {serial_error}; USB failed: {usb_error}"
                ))),
            },
        }
    }

    /// El camino USB de begin_first(), sin intento serie previo.
    fn begin_first_usb() -> Result<Self, ChannelError> {
        let info = find_first_device_info(DeviceMode::DownloadMode)
            .ok_or_else(|| ChannelError::NotFound("no Download Mode device found".to_string()))?;
        Self::begin(&info)
    }

    /// Inicia una sesión con el equipo en Download Mode de este
    /// DeviceId (el del evento del watcher). Como begin_first():
    /// primero el puerto serie si hay un único candidato, luego
    /// el USB de este equipo; si ambos fallan, el error menciona
    /// los dos motivos.
    pub fn begin_by_id(id: nusb::DeviceId) -> Result<Self, ChannelError> {
        Self::begin_by_id_on_port(id, None)
    }

    /// Como begin_by_id(), pero con un puerto serie concreto
    /// (p. ej. el elegido en la barra superior de la GUI):
    /// primero ese COM y, si falla, el USB de este equipo. Con
    /// None es begin_by_id() (candidato único, luego USB).
    pub fn begin_by_id_on_port(
        id: nusb::DeviceId,
        port: Option<&str>,
    ) -> Result<Self, ChannelError> {
        match port {
            Some(port) => Self::begin_by_id_try_serial(id, port),
            None => {
                if let Some(port) = find_unique_samsung_serial_port() {
                    return Self::begin_by_id_try_serial(id, &port);
                }
                Self::begin_by_id_usb(id)
            }
        }
    }

    /// Intento serie de begin_by_id(): el COM dado y, si falla,
    /// el USB de este equipo, con el error combinado si ambos
    /// fallan.
    fn begin_by_id_try_serial(id: nusb::DeviceId, port: &str) -> Result<Self, ChannelError> {
        match Self::begin_serial(port) {
            Ok(session) => Ok(session),
            Err(serial_error) => match Self::begin_by_id_usb(id) {
                Ok(session) => Ok(session),
                Err(usb_error) => Err(ChannelError::Protocol(format!(
                    "Odin serial {port} failed: {serial_error}; USB failed: {usb_error}"
                ))),
            },
        }
    }

    /// El camino USB de begin_by_id(), sin intento serie previo.
    fn begin_by_id_usb(id: nusb::DeviceId) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound("device not found".to_string()))?;
        Self::begin(&info)
    }

    /// Apertura con reintentos: llama a `open` hasta
    /// `attempts` veces (mínimo 1), con una pausa corta entre
    /// intentos. El handshake serie es inestable en hardware
    /// real (A505G 2026-11-20: LOKE vacío en intentos sueltos
    /// y éxito en el siguiente): rendirse al primer fallo
    /// pierde sesiones que el segundo intento abre. Si todos
    /// fallan, el error dice cuántos intentos se hicieron y
    /// trae el último motivo.
    fn open_with_retries<F>(mut open: F, attempts: u32) -> Result<Self, ChannelError>
    where
        F: FnMut() -> Result<Self, ChannelError>,
    {
        let attempts = attempts.max(1);
        let mut last_error: Option<ChannelError> = None;
        for attempt in 1..=attempts {
            match open() {
                Ok(session) => return Ok(session),
                Err(error) => {
                    last_error = Some(error);
                    if attempt < attempts {
                        // Stop entre intentos: no seguir abriendo
                        // sesiones que el usuario ya no quiere.
                        if crate::core::cancel::sleep_or_cancel(ODIN_OPEN_RETRY_DELAY) {
                            return Err(ChannelError::Cancelled);
                        }
                    }
                }
            }
        }
        match last_error {
            Some(error) => Err(ChannelError::Protocol(format!(
                "Odin open failed after {attempts} attempts: {error}"
            ))),
            None => Err(ChannelError::Protocol(
                "Odin open failed: no attempt ran".to_string(),
            )),
        }
    }

    /// Como begin_by_id(), con reintentos del handshake
    /// (ODIN_OPEN_MAX_ATTEMPTS). Úsala en los flujos que no
    /// pueden permitirse perder la sesión por un LOKE vacío
    /// transitorio: lectura del PIT, reapertura tras el
    /// reinicio a Download, y la apertura del flasheo de
    /// firmware (cada intento reabre el puerto desde cero,
    /// con su probe DVIF y su handshake con reintentos).
    pub fn begin_by_id_with_retries(
        id: nusb::DeviceId,
        attempts: u32,
    ) -> Result<Self, ChannelError> {
        Self::begin_by_id_with_retries_on_port(id, attempts, None)
    }

    /// Como begin_by_id_with_retries(), pero con un puerto
    /// serie concreto (p. ej. el elegido en la barra superior
    /// de la GUI). Con None es begin_by_id_with_retries().
    pub fn begin_by_id_with_retries_on_port(
        id: nusb::DeviceId,
        attempts: u32,
        port: Option<&str>,
    ) -> Result<Self, ChannelError> {
        Self::open_with_retries(|| Self::begin_by_id_on_port(id, port), attempts)
    }

    /// El primer equipo en Download Mode de la lista dada, o
    /// None si no hay ninguno. Función pura para poder probar
    /// la selección sin USB; la espera la usa con listas
    /// frescas en cada sondeo.
    pub fn find_download_device(devices: &[UsbDevice]) -> Option<UsbDevice> {
        devices
            .iter()
            .find(|device| device.mode == DeviceMode::DownloadMode)
            .cloned()
    }

    /// Espera a que un equipo en Download Mode aparezca (o
    /// reaparezca tras un reinicio a Download), sondeando cada
    /// 500 ms hasta `timeout`. El equipo re-enumera con otro
    /// DeviceId, así que se devuelve el UsbDevice fresco y el
    /// que llama reabre la sesión con su id. Devuelve None si
    /// se agota el timeout o el usuario pulsa Stop (el botón
    /// Stop de la GUI pone el token de cancelación): en ese
    /// caso el que llama no borra nada y lo dice claro.
    pub fn wait_for_download_device(timeout: Duration) -> Option<UsbDevice> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(device) = Self::find_download_device(&list_devices()) {
                return Some(device);
            }
            if Instant::now() >= deadline || crate::core::cancel::cancel_requested() {
                return None;
            }
            thread::sleep(ODIN_REAPPEAR_POLL_INTERVAL);
        }
    }

    /// Descripción del transporte de esta sesión ("serial COM6"
    /// o "USB bulk"), para que la UI lo registre.
    pub fn transport_description(&self) -> String {
        self.transport.description()
    }

    /// Equipos en Download Mode conectados ahora mismo.
    pub fn find_devices() -> Vec<UsbDevice> {
        list_devices()
            .into_iter()
            .filter(|d| d.mode == DeviceMode::DownloadMode)
            .collect()
    }

    /// Activa o desactiva el paquete vacío tras las cajas de comando
    /// (por defecto desactivado; activarlo solo en equipos que lo
    /// piden, como los "Gadget Serial" de samloader, p. ej. S10).
    pub fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.transport.set_zlp_after_commands(enabled);
    }

    /// Activa o desactiva el dry-run. Desactivarlo es la
    /// confirmación explícita del que llama para escribir de
    /// verdad (§13.4, mismo patrón que DaSession/XFlashSession).
    /// En dry-run, flash(), flash_lz4(), send_pit(),
    /// erase_userdata(), erase_userdata_and_reboot() y
    /// overwrite_partitions_with_zeros_and_reboot() validan
    /// todo (límites, tamaños, partición destino) y anotan la
    /// acción en el plan, sin tráfico USB. La sesión nace con
    /// dry-run DESACTIVADO.
    ///
    /// Fuera del dry-run (no se guardan, por diseño): begin()
    /// (el handshake es necesario para crear la sesión, como en
    /// el DA), dump_pit() y device_model_code() (solo lectura),
    /// set_total_bytes() (solo actualiza el indicador de
    /// progreso del equipo) y end_session()/reboot_*/finish()
    /// (cierre y reinicio: no escriben flash, pero sí son
    /// visibles en el equipo — no se debe pedir reinicio tras
    /// un dry-run).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
    }

    /// La guarda de dry-run de esta sesión.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan acumulado del dry-run, en texto.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
    }

    /// Código de modelo del equipo (0x64/0x01). El documento de odin4
    /// dice que el ack trae el código y que el host lo muestra como
    /// "SM-<código>", pero su §6.7 dice que ese mismo comando resetea
    /// el contador de flasheos: contradicción sin verificar. Se
    /// devuelve el valor en bruto y no se usa para nada más.
    pub fn device_model_code(&mut self) -> Result<u32, ChannelError> {
        self.request_and_response(ODIN_CMD_SESSION, 0x01, &[], ODIN_COMMAND_TIMEOUT)
    }

    /// Informa al equipo del total de bytes a flashear en la sesión
    /// (0x64/0x02, tamaño de 64 bits). Solo actualiza el indicador de
    /// progreso del equipo. Para un flasheo de varias particiones,
    /// el que llama anuncia el total de TODAS con
    /// announce_session_total_bytes() una sola vez antes de
    /// flashear; este método queda como anuncio por partición
    /// (flasheos de una sola partición) y como envío de bajo nivel.
    pub fn set_total_bytes(&mut self, total_bytes: u64) -> Result<(), ChannelError> {
        self.request_ok(
            ODIN_CMD_SESSION,
            0x02,
            &[total_bytes as u32, (total_bytes >> 32) as u32],
            ODIN_COMMAND_TIMEOUT,
        )
    }

    /// Reabre el transporte de la sesión sin tocarla: la sesión
    /// Odin vive en el bootloader, el puerto es solo el tubo.
    /// Devuelve true si el transporte se reabrió de verdad
    /// (serie); false en bulk (no-op). El transporte suelta
    /// nuestro handle ANTES de abrir el nuevo (en Windows el
    /// COM es exclusivo: abrir con el viejo en mano falla
    /// siempre con acceso denegado por nuestro propio handle,
    /// log 2026-11-20 13:06 UTC), así que si la reapertura
    /// falla con acceso denegado es porque el puerto no se
    /// pudo volver a adquirir: otro programa lo tomó en ese
    /// momento o el driver no lo soltó. En ese caso la sesión
    /// quedó SIN puerto y hay que abrir una nueva con
    /// handshake; el error lo dice claro en vez de acusar a
    /// SamFw/Odin de un fallo nuestro.
    pub fn reopen_transport(&mut self) -> Result<bool, ChannelError> {
        self.transport.reopen().map_err(|error| {
            if error.is_access_denied() {
                ChannelError::Usb(format!(
                    "could not reopen the serial port: our handle was already released before re-opening, so the port could not be re-acquired — it is in use by another program or the driver has not released it yet; close SamFw, Odin or any other tool using the port and try again. The Odin session lost its port and must be opened again with a new handshake (underlying error: {error})"
                ))
            } else {
                ChannelError::Usb(format!(
                    "could not reopen the serial port: the Odin session lost its port and must be opened again with a new handshake (underlying error: {error})"
                ))
            }
        })
    }

    /// set_total_bytes con un solo reintento tras reapertura:
    /// si la primera escritura falla con acceso denegado (el
    /// handle del puerto murió en espera, log 2026-11-20 12:19
    /// UTC), reabre el transporte UNA vez y reintenta esa misma
    /// escritura una sola vez. set_total_bytes es una caja de
    /// comando idempotente (solo anuncia el total), así que
    /// reintentarla es seguro. Cualquier otro error, o un fallo
    /// del reintento, se propaga sin más intentos; las demás
    /// escrituras del flasheo no pasan por aquí y no se
    /// reintentan.
    fn set_total_bytes_with_reopen_retry(
        &mut self,
        total_bytes: u64,
    ) -> Result<(), ChannelError> {
        match self.set_total_bytes(total_bytes) {
            Ok(()) => Ok(()),
            Err(error) if error.is_access_denied() => {
                self.reopen_transport()?;
                self.set_total_bytes(total_bytes)
            }
            Err(error) => Err(error),
        }
    }

    /// Anuncia UNA sola vez el total de bytes a flashear en la
    /// sesión (0x64/0x02, tamaño de 64 bits, DESCOMPRIMIDO): el
    /// total de TODAS las particiones del plan, no el de una.
    /// Con el total anunciado, los flasheos de partición ya no
    /// re-anuncian su propio total y la barra de progreso del
    /// teléfono sigue el flasheo completo en vez de reiniciarse
    /// en cada partición (log 2026-11-23 20:40 EST: la barra del
    /// teléfono no mostraba nada mientras la herramienta marcaba
    /// SUPER al 63%). odin4 tuvo el mismo bug — set_total_bytes
    /// por fichero en modo legacy — y lo arregló igual: total
    /// global una sola vez antes de flashear (PR #20, v5.1.0);
    /// el doc THOR_PROTOCOL.md §4.1.3 lo define como "total
    /// firmware size to be transferred". Un total 0 no se
    /// anuncia (no hay nada que flashear) y anunciar dos veces
    /// el mismo total no reenvía nada. En dry-run solo anota el
    /// plan, sin tráfico.
    pub fn announce_session_total_bytes(
        &mut self,
        total_bytes: u64,
    ) -> Result<(), ChannelError> {
        if total_bytes == 0 {
            return Ok(());
        }
        if self.announced_session_total == Some(total_bytes) {
            return Ok(());
        }
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin set session total bytes",
                format!("session total {total_bytes} bytes (decompressed)"),
                total_bytes,
            );
        } else {
            self.set_total_bytes_with_reopen_retry(total_bytes)?;
        }
        self.announced_session_total = Some(total_bytes);
        Ok(())
    }

    /// Borra TODOS los datos de usuario (factory reset) con el
    /// comando de sesión 0x64/0x07 (NandErase de samloader-rs:
    /// borrado hardware de la partición userdata por UEFI
    /// EraseBlock, incluidos los metadatos de particiones
    /// dinámicas). DESTRUCTIVO e irreversible: no hay vuelta
    /// atrás y hay que hacer copia de lo importante antes. El
    /// que llama DEBE pedir confirmación explícita (ventana en
    /// la GUI, ask_yes_no en consola) antes de llamar aquí.
    /// Devuelve el tamaño de sector de borrado que contesta el
    /// equipo (valor del ack; samloader-rs lo llama "erased
    /// sectors"). En dry-run no manda nada: anota la acción en
    /// el plan y devuelve 0 (sin tamaño conocido).
    pub fn erase_userdata(&mut self) -> Result<u32, ChannelError> {
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin erase userdata",
                "userdata partition (all user data, factory reset)".to_string(),
                0,
            );
            return Ok(0);
        }
        // Stop antes de mandar el borrado: una vez enviado el
        // 0x64/0x07 no se puede interrumpir la espera (hasta
        // 60 s), el teléfono ya está borrando (Gemini tanda 8).
        if crate::core::cancel::cancel_requested() {
            return Err(ChannelError::Cancelled);
        }
        self.request_and_response(
            ODIN_CMD_SESSION,
            ODIN_SESSION_ERASE_USERDATA,
            &[],
            ODIN_ERASE_TIMEOUT,
        )
    }

    /// Borra TODOS los datos de usuario (0x64/0x07) y, si el
    /// borrado fue real, cierra la sesión y reinicia el equipo
    /// al sistema (0x67/0x01). Si el borrado falla, NO se
    /// reinicia. En dry-run no se borra ni se reinicia: solo
    /// anota el plan (lo hace erase_userdata()). El fallo del
    /// reinicio no invalida el borrado ya hecho: se refleja en
    /// reboot_sent y se devuelve el tamaño igual.
    pub fn erase_userdata_and_reboot(&mut self) -> Result<EraseUserdataOutcome, ChannelError> {
        let sectors = self.erase_userdata()?;
        if self.dry_run.is_enabled() {
            return Ok(EraseUserdataOutcome {
                sectors,
                reboot_sent: false,
            });
        }
        // Como Heimdall: la sesión se termina siempre antes de
        // reiniciar. Ambos pasos son best-effort: el borrado ya
        // se hizo, y el que llama registra el resultado.
        let _ = self.end_session();
        let reboot_sent = self.reboot_device().is_ok();
        Ok(EraseUserdataOutcome {
            sectors,
            reboot_sent,
        })
    }

    /// Sobrescribe las particiones seleccionadas con ceros,
    /// por el flujo "Download/Odin: leer PIT y limpiar
    /// particiones con ceros".
    ///
    /// ESTO NO ES UN BORRADO y nunca se presenta como tal:
    /// no existe ningún comando Odin verificado para borrar
    /// una partición arbitraria (ver
    /// ZERO_OVERWRITE_NOT_AN_ERASE). Lo que se hace es
    /// generar una imagen llena de ceros del tamaño de cada
    /// partición —tamaño tomado del PIT con
    /// partition_capacity(), blocks × 512 en MMC y × 4096 en
    /// UFS— y flashearla por el camino normal de flasheo
    /// (flash(), 0x66), con sus validaciones (check_flash_bounds).
    /// Odin no puede leer el contenido original antes, así
    /// que NO hay backup del contenido: solo del PIT, que el
    /// flujo guarda antes. DESTRUCTIVO e irreversible: el que
    /// llama DEBE pedir confirmación explícita antes.
    ///
    /// Límites defensivos (regla anti-brick): se rechaza
    /// cualquier partición con capacidad desconocida
    /// (blocks=0, como userdata, o tipo de dispositivo sin
    /// tamaño de bloque conocido) y cualquier partición de
    /// más de MAX_ZERO_OVERWRITE_BYTES (256 MiB). userdata
    /// se rechaza siempre con USERDATA_NOT_ZEROABLE_HERE:
    /// su borrado es el NandErase 0x64/0x07 de su botón
    /// propio. Toda la selección se valida ANTES de escribir
    /// nada, así que un rechazo no deja la mitad hecha.
    ///
    /// Al terminar de escribir todas las seleccionadas,
    /// cierra la sesión (0x67/0x00) y reinicia al sistema
    /// (0x67/0x01), igual que erase_userdata_and_reboot():
    /// la limpieza solo tiene efecto en el arranque normal.
    /// Si una escritura falla, NO se reinicia. Si el
    /// reinicio falla, no invalida la escritura: se refleja
    /// en reboot_sent. En dry-run valida todo, anota el plan
    /// (partición + tamaño de ceros) y no envía nada ni
    /// reinicia.
    pub fn overwrite_partitions_with_zeros_and_reboot(
        &mut self,
        entries: &[PitEntry],
    ) -> Result<ZeroOverwriteOutcome, ChannelError> {
        if entries.is_empty() {
            return Err(ChannelError::Protocol(
                "no partition selected: nothing to overwrite with zeros".to_string(),
            ));
        }
        if entries.iter().any(is_userdata_partition) {
            return Err(ChannelError::Protocol(
                USERDATA_NOT_ZEROABLE_HERE.to_string(),
            ));
        }
        if let Some(critical) = entries
            .iter()
            .find(|entry| is_critical_partition_name(&entry.name))
        {
            // Odin no puede leer el contenido para respaldarlo:
            // una crítica a cero es brick o IMEI perdido sin
            // vuelta atrás. frp y persistent no están en la
            // lista: son el objetivo del borrado FRP.
            return Err(ChannelError::Protocol(format!(
                "partition {} (id {}) is critical (bootloader, partition table, NVRAM/EFS or seccfg): refusing to overwrite with zeros; Odin cannot read its content back for a backup",
                critical.name, critical.partition_id
            )));
        }
        // Validación completa ANTES de escribir nada: tamaño
        // conocido del PIT y dentro del límite de 256 MiB.
        let mut plan: Vec<(&PitEntry, u64)> = Vec::with_capacity(entries.len());
        for entry in entries {
            let capacity = match partition_capacity(entry)? {
                Some(capacity) => capacity,
                None => {
                    return Err(ChannelError::Protocol(format!(
                        "partition {} (id {}) has unknown size (blocks=0 or unknown device type {}): refusing to overwrite with zeros; the size must come from the PIT",
                        entry.name, entry.partition_id, entry.device_type
                    )));
                }
            };
            if capacity > MAX_ZERO_OVERWRITE_BYTES {
                return Err(ChannelError::Protocol(format!(
                    "partition {} (id {}) is {} bytes, over the {} MiB zero-overwrite limit: refusing to build the zero image",
                    entry.name,
                    entry.partition_id,
                    capacity,
                    MAX_ZERO_OVERWRITE_BYTES / (1024 * 1024)
                )));
            }
            plan.push((entry, capacity));
        }
        if self.dry_run.is_enabled() {
            for (entry, size) in &plan {
                self.dry_run.record(
                    "odin overwrite partition with zeros",
                    format!(
                        "partition {} (id {}): {} zero bytes (NOT a real erase; no backup of the original content)",
                        entry.name, entry.partition_id, size
                    ),
                    *size,
                );
            }
            return Ok(ZeroOverwriteOutcome {
                overwritten: plan
                    .iter()
                    .map(|(entry, size)| (entry.name.clone(), *size))
                    .collect(),
                reboot_sent: false,
                port_reopened: false,
            });
        }
        // Reapertura proactiva del puerto (log 2026-11-20
        // 12:19 UTC, A505G): la sesión guardada mantuvo el
        // COM abierto mientras esperaba entre la lectura del
        // PIT y la escritura, y el handle se murió en ese
        // rato ("Access is denied. (os error 5)" en el primer
        // write_all). La sesión Odin vive en el bootloader;
        // el puerto es solo el tubo, así que reabrirlo no
        // requiere un nuevo handshake ODIN→LOKE. En bulk es
        // no-op (reopen() devuelve false).
        let port_reopened = self.reopen_transport()?;
        let mut overwritten: Vec<(String, u64)> = Vec::with_capacity(plan.len());
        for (entry, size) in &plan {
            // Stop entre particiones y antes de asignar el búfer
            // (hasta 256 MiB): sin esto, el Stop solo paraba
            // dentro de cada partición, no entre ellas (Gemini
            // tanda 8).
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            // La imagen entera vive en RAM, como flash() ya
            // exige la imagen cruda entera; el límite de
            // 256 MiB acota el búfer.
            let zeros = vec![0u8; *size as usize];
            if let Err(error) = self.flash(entry, &zeros) {
                // El error dice qué particiones ya se pusieron
                // a cero: sin esto, un fallo en la k-ésima no
                // dejaba saber cuáles anteriores ya perdieron
                // su contenido.
                let done = if overwritten.is_empty() {
                    "none".to_string()
                } else {
                    overwritten
                        .iter()
                        .map(|(name, size)| format!("{name} ({size} bytes)"))
                        .collect::<Vec<String>>()
                        .join(", ")
                };
                return Err(ChannelError::Protocol(format!(
                    "zero-overwrite failed on partition {} (id {}): {error}; already overwritten with zeros: {done}",
                    entry.name, entry.partition_id
                )));
            }
            overwritten.push((entry.name.clone(), *size));
        }
        // Como Heimdall: la sesión se termina siempre antes
        // de reiniciar. Ambos pasos son best-effort: la
        // escritura ya se hizo, y el que llama registra el
        // resultado.
        let _ = self.end_session();
        let reboot_sent = self.reboot_device().is_ok();
        Ok(ZeroOverwriteOutcome {
            overwritten,
            reboot_sent,
            port_reopened,
        })
    }

    /// Descarga el PIT del equipo (0x65/0x01 tamaño, bloques de 500
    /// bytes con 0x65/0x02, fin con 0x65/0x03) y lo parsea y valida.
    pub fn dump_pit(&mut self) -> Result<PitData, ChannelError> {
        let total =
            self.request_and_response(ODIN_CMD_PIT, 0x01, &[], ODIN_COMMAND_TIMEOUT)? as usize;
        if total == 0 || total > 1 << 20 {
            return Err(ChannelError::Protocol(format!(
                "bad PIT size from device: {total}"
            )));
        }
        let blocks = total.div_ceil(PIT_BLOCK_SIZE);
        let mut buffer = Vec::with_capacity(total);
        for i in 0..blocks {
            // Stop entre bloques: el volcado es rápido (24
            // bloques en un PIT típico), pero con el equipo
            // trabado cada lectura puede tardar hasta el
            // timeout; sin este chequeo el Stop no paraba el
            // volcado (Gemini tanda 8).
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            // Manda el comando sin esperar respuesta: la respuesta a
            // este subcomando SON los datos en bruto.
            self.send_command(ODIN_CMD_PIT, 0x02, &[i as u32], ODIN_COMMAND_TIMEOUT)?;
            let want = (total - buffer.len()).min(PIT_BLOCK_SIZE);
            let block = self.transport.read_exact(want, ODIN_COMMAND_TIMEOUT)?;
            buffer.extend_from_slice(&block);
        }
        // Drenaje best-effort de un posible paquete vacío final
        // (algunos equipos viejos, p. ej. Tab S2 VE, lo mandan).
        let _ = self.transport.read_packet(ODIN_EMPTY_PACKET_TIMEOUT);
        // Cierre best-effort: los datos del PIT ya están
        // completos y parse_pit los valida; si el equipo no
        // contesta el fin de transferencia, el volcado sigue
        // siendo válido. libmjolnir hace lo mismo (r3pwn y el
        // fork lineageos-infra: try/catch con "continuing
        // anyways..."). Antes, un fallo aquí descartaba un PIT
        // ya recibido y válido.
        let _ = self.request_ok(ODIN_CMD_PIT, 0x03, &[0], ODIN_COMMAND_TIMEOUT);
        parse_pit(&buffer)
    }

    /// Sube un PIT al equipo (0x65/0x00, 0x65/0x01 con el tamaño,
    /// datos en bruto, 0x65/0x02 con el tamaño). Valida el PIT antes
    /// de enviar nada. OJO: esto reescribe la tabla de particiones;
    /// un PIT incorrecto puede dejar el equipo sin arrancar.
    /// Secuencia de odin4 (odin_send_pit): el VOLCADO usa 0x01
    /// tamaño / 0x02 bloque / 0x03 fin, pero la SUBIDA usa 0x01
    /// tamaño / 0x02 fin. La versión anterior mandaba 0x02 tamaño
    /// / 0x03 fin (copiado del volcado) y el A115F lo rechazó en
    /// hardware (2026-11-23): LOKE error en 0x65/0x03 y "SECURE
    /// CHECK FAIL : PIT" en pantalla, sin escribir nada.
    /// Los tres pasos aceptan cualquier valor no negativo
    /// (odin_fail_check), no solo 0: el teléfono contesta
    /// 0x65/0x01 con el tamaño de su PIT actual (12.288 en el
    /// A115F, observado 2026-11-23) y exigir 0 ahí rompía la
    /// subida ("returned 12288 (expected 0)").
    /// Añade el paso de send_pit al error, sin duplicar el
    /// prefijo "protocol error:" cuando el error ya es de
    /// protocolo: el reintento 2026-11-24 04:04 UTC falló con
    /// "short read: got 0 of 8 bytes" sin decir en qué paso, y
    /// no se pudo saber si el teléfono se quedó mudo en
    /// 0x65/0x00, en 0x65/0x01, en el ACK de los datos o en
    /// 0x65/0x02. Con esto, el próximo log lo dice.
    fn pit_step_error(step: &str, error: ChannelError) -> ChannelError {
        match error {
            ChannelError::Protocol(message) => {
                ChannelError::Protocol(format!("{step}: {message}"))
            }
            other => ChannelError::Protocol(format!("{step}: {other}")),
        }
    }

    pub fn send_pit(&mut self, pit_bytes: &[u8]) -> Result<(), ChannelError> {
        // parse_pit también lleva el nombre del paso: es previo
        // al transporte, pero uniforma que TODO error de send_pit
        // diga de dónde sale (Gemini, revisión 2026-11-24).
        let pit = parse_pit(pit_bytes)
            .map_err(|error| Self::pit_step_error("send_pit parse PIT", error))?;
        let size = pit.raw.len() as u32;

        // En dry-run: el PIT ya está validado arriba; se anota y
        // no se manda nada al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin send_pit",
                format!("PIT with {} entries", pit.entries.len()),
                size as u64,
            );
            return Ok(());
        }

        // Los tres pasos usan request_and_response (la comprobación
        // de odin4 odin_fail_check: falla solo si el tipo no es
        // 0x65 o el valor es negativo), NO request_ok: el teléfono
        // contesta 0x65/0x01 con el tamaño de su PIT actual
        // (12.288 en el A115F) y exigir 0 ahí rompía la subida.
        let _ = self
            .request_and_response(ODIN_CMD_PIT, 0x00, &[], ODIN_COMMAND_TIMEOUT)
            .map_err(|error| Self::pit_step_error("send_pit 0x65/0x00", error))?;
        // Subcomando 0x01 con el tamaño (odin4 odin_send_pit:
        // "PitSendStart"). No es 0x02: ese es el bloque en el
        // volcado y el fin en la subida.
        let _ = self
            .request_and_response(ODIN_CMD_PIT, 0x01, &[size], ODIN_COMMAND_TIMEOUT)
            .map_err(|error| {
                Self::pit_step_error("send_pit 0x65/0x01 (PitSendStart)", error)
            })?;

        // Los datos van en UN SOLO write (odin4 odin_send_pit:
        // bulk_write_all con todo el PIT). La versión anterior
        // los troceaba en 1024 B por sugerencia de DeepSeek
        // (límite bulk en algunos drivers USB) y el reintento
        // 2026-11-24 04:04 UTC se quedó sin ACK del teléfono
        // tras los trozos; el intento 2026-11-24 03:33 UTC con
        // un solo write SÍ recibió el ACK (falló después, en el
        // subcomando, por la numeración vieja). El troceado es
        // la única diferencia del paso de datos entre ambos
        // intentos, así que se vuelve al write único,
        // odin4-exacto. El ACK se lee una sola vez al final.
        // Stop: si ya se pidió antes de empezar, no se sube nada;
        // una vez enviados los datos, el 0x65/0x02 final se manda
        // siempre (dejar el PIT a medias sería peor que terminar).
        if crate::core::cancel::cancel_requested() {
            return Err(ChannelError::Cancelled);
        }
        self.transport
            .write(&pit.raw, ODIN_COMMAND_TIMEOUT)
            .map_err(|error| {
                Self::pit_step_error("send_pit PIT data (single write)", error)
            })?;
        // Tras los datos, el equipo responde con un ACK de trozo
        // (tipo 0x00) o con una respuesta 0x65 (samloader acepta las dos).
        // La lectura usa el timeout largo (5 s, solo aquí): el
        // teléfono valida el PIT antes de contestar.
        let response = self
            .read_response(ODIN_PIT_DATA_ACK_TIMEOUT)
            .map_err(|error| Self::pit_step_error("send_pit data ACK", error))?;
        if response.is_fail() || response.signed_value() < 0 {
            return Err(ChannelError::Protocol(format!(
                "send_pit data ACK: PIT data rejected by LOKE: {} ({})",
                response.signed_value(),
                odin_loke_error_name(response.signed_value())
            )));
        }
        if response.response_type != ODIN_STREAMING_CHUNK_ACK
            && response.response_type != ODIN_CMD_PIT
        {
            return Err(ChannelError::Protocol(format!(
                "send_pit data ACK: PIT data response type mismatch: expected 0x00 or 0x65, got 0x{:x}",
                response.response_type
            )));
        }

        // Fin de la subida (odin4 "PitSendComplete"): 0x02 con
        // el tamaño. No es 0x03: ese es el fin del volcado.
        let _ = self
            .request_and_response(ODIN_CMD_PIT, 0x02, &[size], ODIN_COMMAND_TIMEOUT)
            .map_err(|error| {
                Self::pit_step_error("send_pit 0x65/0x02 (PitSendComplete)", error)
            })?;
        Ok(())
    }

    /// Activa el informe de progreso del flasheo: la sesión
    /// llama a `callback` por cada trozo escrito, con el total
    /// general y el número de particiones que el que llama ya
    /// calculó del plan (los tamaños del plan: el fichero para
    /// las crudas, el .lz4 para las comprimidas). Sin efecto
    /// en dry-run (flash() vuelve antes de informar).
    /// Desactivar con clear_flash_progress().
    pub fn set_flash_progress(
        &mut self,
        callback: FlashProgressCallback,
        overall_total_bytes: u64,
        partitions_total: usize,
    ) {
        self.flash_progress = Some(FlashProgressTracker {
            callback,
            overall_total_bytes,
            partitions_total,
            completed_bytes: 0,
            partitions_done: 0,
            partition: String::new(),
            written_total: 0,
            written_done: 0,
            display_total: 0,
            current_partition_finished: false,
        });
    }

    /// Desactiva el informe de progreso del flasheo.
    pub fn clear_flash_progress(&mut self) {
        self.flash_progress = None;
    }

    /// Flashea una partición entera: la parte en slices de como máximo
    /// 30 MiB y flashea cada slice (0x66/0x00, 0x66/0x02 con el tamaño
    /// anunciado, trozos, 0x66/0x03 para confirmar). Si la sesión no
    /// tiene ya un total anunciado (announce_session_total_bytes),
    /// antes anuncia el tamaño de esta partición con
    /// set_total_bytes(); si ya hay total de sesión, no se
    /// re-anuncia por partición.
    /// En dry-run valida el encaje en la partición y anota el plan,
    /// sin tráfico USB.
    pub fn flash(&mut self, entry: &PitEntry, data: &[u8]) -> Result<(), ChannelError> {
        self.flash_with_display_total(entry, data, data.len() as u64)
    }

    /// Como flash(), pero el total que se muestra en el progreso
    /// es `display_total` en vez del tamaño de `data`: para el
    /// camino LZ4 con descompresión en el host, donde `data` es
    /// la imagen descomprimida y el plan muestra el tamaño del
    /// .lz4. La fracción es exacta en bytes escritos; solo la
    /// cifra mostrada usa el total del plan.
    fn flash_with_display_total(
        &mut self,
        entry: &PitEntry,
        data: &[u8],
        display_total: u64,
    ) -> Result<(), ChannelError> {
        check_flash_bounds(entry, data.len() as u64)?;
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin flash",
                format!("partition {} (id {})", entry.name, entry.partition_id),
                data.len() as u64,
            );
            return Ok(());
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.begin_partition(&entry.name, data.len() as u64, display_total);
        }
        // Total de sesión ya anunciado (flash_firmware_slots):
        // no se re-anuncia por partición (odin4 tuvo el mismo
        // bug: set_total_bytes por fichero; lo arregló
        // anunciando el total global una sola vez antes de
        // flashear). Sin total de sesión, se anuncia el tamaño
        // de esta partición, como siempre.
        if self.announced_session_total.is_none() {
            self.set_total_bytes_with_reopen_retry(data.len() as u64)?;
        }
        let mut offset = 0;
        loop {
            let end = (offset + ODIN_MAX_SLICE_SIZE).min(data.len());
            let slice = &data[offset..end];
            let is_last = end >= data.len();
            self.flash_slice(entry, slice, is_last)?;
            if is_last {
                break;
            }
            offset = end;
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.finish_partition();
        }
        Ok(())
    }

    /// Flashea una partición desde un fichero .lz4 (frame LZ4):
    /// lo descomprime en el host (con validación de tamaños y
    /// límite duro por la capacidad de la partición) y flashea
    /// el resultado por el camino normal, en slices de 30 MiB.
    ///
    /// `expected_size` es el tamaño descomprimido que espera el
    /// que llama (p. ej. el del .tar.md5 o el del manifiesto),
    /// o None si no lo conoce: si se pasa y la cabecera del
    /// frame trae content size, ambos deben coincidir.
    ///
    /// En dry-run se descomprime igualmente en el host (solo
    /// CPU/RAM, sin tráfico USB) para validar el tamaño real y
    /// que el frame sea decodificable, y se anota el plan sin
    /// tocar el equipo. La imagen descomprimida entera vive en
    /// RAM, igual que flash() ya exige la imagen cruda entera.
    /// Para mandar el frame comprimido al equipo (LOKE
    /// descomprime), ver flash_lz4_compressed().
    pub fn flash_lz4(
        &mut self,
        entry: &PitEntry,
        compressed: &[u8],
        expected_size: Option<u64>,
    ) -> Result<(), ChannelError> {
        let header_size = parse_lz4_frame_header(compressed)?;
        if let (Some(expected), Some(from_header)) = (expected_size, header_size) {
            if expected != from_header {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 size mismatch: caller expects {expected} bytes, frame header says {from_header}"
                )));
            }
        }
        let known_size = expected_size.or(header_size);
        let capacity = partition_capacity(entry)?;
        // Límite duro de la descompresión: la capacidad de la
        // partición si el PIT la determina; si no, el tamaño
        // conocido (esperado o de cabecera). Sin ningún límite
        // no se descomprime: una bomba de descompresión no
        // debe poder crecer sin cota.
        let max_bytes = match (capacity, known_size) {
            (Some(cap), _) => cap,
            (None, Some(size)) => size,
            (None, None) => {
                return Err(ChannelError::Protocol(
                    "cannot bound LZ4 decompression: partition capacity is unknown and neither an expected size nor a frame content size was given"
                        .to_string(),
                ));
            }
        };
        if let (Some(cap), Some(size)) = (capacity, known_size) {
            if size > cap {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 content size ({size} bytes) does not fit partition {} (id {}, capacity {} bytes): refusing, never truncating",
                    entry.name, entry.partition_id, cap
                )));
            }
        }
        let data = decompress_lz4_frame(compressed, max_bytes)?;
        if let Some(expected) = expected_size {
            if data.len() as u64 != expected {
                return Err(ChannelError::Protocol(format!(
                    "LZ4 decompressed size mismatch: got {} bytes, expected {expected}",
                    data.len()
                )));
            }
        }
        check_flash_bounds(entry, data.len() as u64)?;
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin flash (lz4)",
                format!(
                    "partition {} (id {}), {} bytes decompressed from {} bytes compressed",
                    entry.name,
                    entry.partition_id,
                    data.len(),
                    compressed.len()
                ),
                data.len() as u64,
            );
            return Ok(());
        }
        // El progreso muestra el tamaño del .lz4 (el del plan),
        // no el de la imagen descomprimida que se escribe.
        self.flash_with_display_total(entry, &data, compressed.len() as u64)
    }

    /// True si este frame LZ4 puede mandarse comprimido con
    /// flash_lz4_compressed() en esta sesión: el equipo anuncia
    /// soporte LZ4 y el frame cumple el sobre del passthrough
    /// (content size presente, bloques de 1 MiB como máximo,
    /// independientes, sin checksum de bloque ni dict id).
    /// Un frame malformado devuelve false (el error detallado lo
    /// da flash_lz4(), que sí lo parsea de verdad).
    pub fn accepts_lz4_passthrough(&self, compressed: &[u8]) -> bool {
        if !self.lz4_supported {
            return false;
        }
        match lz4_frame_info(compressed) {
            Ok(info) => {
                info.content_size.is_some()
                    && info.block_max_size == LZ4_PASSTHROUGH_BLOCK_MAX_SIZE
                    && info.block_independent
                    && !info.block_checksum
                    && !info.has_dict_id
            }
            Err(_) => false,
        }
    }

    /// Flashea una partición desde un fichero .lz4 SIN descomprimir
    /// en el host: los bloques LZ4 se mandan tal cual y LOKE los
    /// descomprime en el equipo (0x66/0x05, 0x66/0x06, 0x66/0x07;
    /// ver el comentario del bloque LZ4). Solo si el equipo lo
    /// anuncia (lz4_supported) y el frame cumple el sobre del
    /// passthrough; si no, error claro y el que llama usa
    /// flash_lz4() (descompresión en el host), que siempre funciona.
    ///
    /// En dry-run valida todo (sobre, bloques, EndMark, encaje en
    /// la partición) y anota el plan, sin tráfico USB. La imagen
    /// descomprimida NUNCA vive en RAM en este camino: solo los
    /// slices comprimidos, que son vistas del fichero de entrada.
    pub fn flash_lz4_compressed(
        &mut self,
        entry: &PitEntry,
        compressed: &[u8],
    ) -> Result<(), ChannelError> {
        if !self.lz4_supported {
            return Err(ChannelError::Protocol(
                "device does not report LZ4 passthrough support (session flag 0x8000 clear); use flash_lz4() to decompress on the host"
                    .to_string(),
            ));
        }
        let info = lz4_frame_info(compressed)?;
        // Sobre del passthrough, verificado en samloader-rs
        // (firmware/lz4.rs exige content size, bloques
        // independientes, sin checksum de bloque ni dict id; el
        // tamaño de bloque de 1 MiB lo exige accepts_lz4_blocks).
        let content_size = match info.content_size {
            Some(size) => size,
            None => {
                return Err(ChannelError::Protocol(
                    "LZ4 frame without content size cannot be streamed compressed; use flash_lz4()"
                        .to_string(),
                ));
            }
        };
        if info.block_max_size != LZ4_PASSTHROUGH_BLOCK_MAX_SIZE {
            return Err(ChannelError::Protocol(format!(
                "LZ4 block max size {} bytes is not the 1 MiB LOKE accepts for passthrough; use flash_lz4()",
                info.block_max_size
            )));
        }
        if !info.block_independent {
            return Err(ChannelError::Protocol(
                "LZ4 frame with dependent blocks cannot be streamed compressed; use flash_lz4()"
                    .to_string(),
            ));
        }
        if info.block_checksum {
            return Err(ChannelError::Protocol(
                "LZ4 frame with block checksums cannot be streamed compressed; use flash_lz4()"
                    .to_string(),
            ));
        }
        if info.has_dict_id {
            return Err(ChannelError::Protocol(
                "LZ4 frame with dict id cannot be streamed compressed; use flash_lz4()".to_string(),
            ));
        }
        check_flash_bounds(entry, content_size)?;
        let slices = lz4_compressed_slices(compressed, &info)?;
        // Verificación: la suma de los slices debe ser el contenido
        // anunciado (defensa contra un error de contabilidad).
        let total: u64 = slices
            .iter()
            .map(|slice| slice.decompressed_size as u64)
            .sum();
        if total != content_size {
            return Err(ChannelError::Protocol(format!(
                "LZ4 slice accounting mismatch: slices sum to {total} bytes, header says {content_size}"
            )));
        }
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "odin flash (lz4 passthrough)",
                format!(
                    "partition {} (id {}), {} bytes decompressed from {} bytes compressed in {} slices",
                    entry.name,
                    entry.partition_id,
                    content_size,
                    compressed.len(),
                    slices.len()
                ),
                content_size,
            );
            return Ok(());
        }
        // Total DESCOMPRIMIDO, como en el camino crudo (samloader
        // anuncia image.uncompressed_size() también en passthrough).
        // El progreso, en cambio, muestra el tamaño comprimido
        // (el del plan): lo que se manda por el cable es el
        // .lz4, trozo a trozo. Con total de sesión ya anunciado
        // no se re-anuncia por partición (ver flash()).
        if let Some(tracker) = &mut self.flash_progress {
            tracker.begin_partition(
                &entry.name,
                compressed.len() as u64,
                compressed.len() as u64,
            );
        }
        if self.announced_session_total.is_none() {
            self.set_total_bytes_with_reopen_retry(content_size)?;
        }
        for (index, slice) in slices.iter().enumerate() {
            let is_last = index + 1 == slices.len();
            self.flash_lz4_slice(entry, slice, is_last)?;
        }
        if let Some(tracker) = &mut self.flash_progress {
            tracker.finish_partition();
        }
        Ok(())
    }

    /// Flashea un slice de como máximo 30 MiB de una partición.
    fn flash_slice(
        &mut self,
        entry: &PitEntry,
        slice: &[u8],
        is_last: bool,
    ) -> Result<(), ChannelError> {
        // Iniciar la transferencia del fichero (0x66/0x00).
        self.request_ok(ODIN_CMD_TRANSMIT, 0x00, &[], ODIN_COMMAND_TIMEOUT)?;
        // Anunciar el slice: tamaño redondeado a 128 KiB (0x66/0x02).
        let announced = (slice.len() as u32).div_ceil(0x20000) * 0x20000;
        self.request_ok(ODIN_CMD_TRANSMIT, 0x02, &[announced], ODIN_COMMAND_TIMEOUT)?;
        self.send_slice_chunks(slice)?;

        // Confirmar el slice (0x66/0x03) con el tamaño REAL del slice
        // (no el anunciado) y la entrada del PIT. Puede tardar lo que
        // tarde el bootloader en escribir, así que usa slice_timeout.
        let commit = self.slice_commit_data(entry, slice.len() as u32, is_last);
        self.request_ok(ODIN_CMD_TRANSMIT, 0x03, &commit, self.slice_timeout)
    }

    /// Flashea un slice LZ4 comprimido (ver flash_lz4_compressed):
    /// inicio 0x66/0x05, anuncio 0x66/0x06 con el tamaño comprimido
    /// EXACTO y el descomprimido, trozos con ACK como en el camino
    /// crudo, y confirmación 0x66/0x07 con el tamaño DESCOMPRIMIDO.
    fn flash_lz4_slice(
        &mut self,
        entry: &PitEntry,
        slice: &Lz4CompressedSlice<'_>,
        is_last: bool,
    ) -> Result<(), ChannelError> {
        // Iniciar la transferencia LZ4 (0x66/0x05).
        self.request_ok(
            ODIN_CMD_TRANSMIT,
            ODIN_TRANSMIT_LZ4_FLASH,
            &[],
            ODIN_COMMAND_TIMEOUT,
        )?;
        // Anunciar el slice (0x66/0x06): tamaño comprimido exacto
        // (SIN redondeo a 128 KiB) y tamaño descomprimido. El slice
        // comprimido mide como mucho ~30 MiB, así que cabe en u32.
        self.request_ok(
            ODIN_CMD_TRANSMIT,
            ODIN_TRANSMIT_LZ4_SLICE,
            &[slice.data.len() as u32, slice.decompressed_size as u32],
            ODIN_COMMAND_TIMEOUT,
        )?;
        self.send_slice_chunks(slice.data)?;

        // Confirmar el slice (0x66/0x07) con el tamaño
        // DESCOMPRIMIDO y la entrada del PIT. Puede tardar lo que
        // tarde el bootloader en descomprimir y escribir, así que
        // usa slice_timeout.
        let commit = self.slice_commit_data(entry, slice.decompressed_size as u32, is_last);
        self.request_ok(
            ODIN_CMD_TRANSMIT,
            ODIN_TRANSMIT_LZ4_END,
            &commit,
            self.slice_timeout,
        )
    }

    /// Manda `data` en trozos de packet_size, cada uno con su ACK
    /// (tipo 0x00, valor = índice). El último trozo se rellena con
    /// ceros hasta packet_size. Igual para slices crudos y LZ4.
    fn send_slice_chunks(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        for (index, chunk) in data.chunks(self.packet_size).enumerate() {
            // Stop del usuario: se comprueba por trozo (1 MiB
            // como mucho), no solo entre particiones: un super
            // de 2,5 GB son miles de trozos y el Stop no puede
            // esperar a que termine la partición (log
            // 2026-11-23 13:15 UTC: 10 Stop sin efecto durante
            // el super, y el cierre con error 31 en vez de una
            // parada limpia).
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            let mut padded = chunk.to_vec();
            padded.resize(self.packet_size, 0);
            self.transport.write(&padded, ODIN_COMMAND_TIMEOUT)?;
            let response = self.read_response(self.slice_timeout)?;
            if response.is_fail() || response.signed_value() < 0 {
                return Err(ChannelError::Protocol(format!(
                    "chunk {index} rejected by LOKE: {} ({})",
                    response.signed_value(),
                    odin_loke_error_name(response.signed_value())
                )));
            }
            if response.response_type != ODIN_STREAMING_CHUNK_ACK {
                return Err(ChannelError::Protocol(format!(
                    "chunk {index} response type mismatch: expected 0x00, got 0x{:x}",
                    response.response_type
                )));
            }
            if response.value as usize != index {
                return Err(ChannelError::Protocol(format!(
                    "chunk index mismatch: expected {index}, got {}",
                    response.value
                )));
            }
            // El trozo quedó confirmado por el equipo: suma al
            // progreso (solo se cuentan los bytes reales, sin
            // el relleno a packet_size).
            if let Some(tracker) = &mut self.flash_progress {
                tracker.add_written(chunk.len() as u64);
            }
        }
        Ok(())
    }

    /// Datos intData del commit de slice (0x66/0x03), según samloader:
    /// Unified si protocolo >= 3 o la partición es AP, LegacyModem si
    /// protocolo < 3 y la partición es CP. El documento de odin4
    /// describe además flags EFS/bootloader que samloader no tiene:
    /// no se mandan.
    fn slice_commit_data(&self, entry: &PitEntry, slice_size: u32, is_last: bool) -> Vec<u32> {
        let last = u32::from(is_last);
        if self.protocol_version >= 3 || entry.is_ap() {
            vec![
                0,
                slice_size,
                entry.binary_type,
                entry.device_type,
                entry.partition_id,
                last,
            ]
        } else {
            vec![
                1,
                slice_size,
                entry.binary_type,
                entry.device_type,
                last,
                0,
                entry.partition_id,
            ]
        }
    }

    /// Termina la sesión (0x67/0x00). No reinicia el equipo.
    pub fn end_session(&mut self) -> Result<(), ChannelError> {
        self.request_ok(ODIN_CMD_CLOSE, 0x00, &[], ODIN_COMMAND_TIMEOUT)
    }

    /// Reinicia el equipo con normalidad (0x67/0x01). No termina la
    /// sesión antes: usa finish() para eso. El equipo se va al
    /// reiniciar, así que la respuesta se lee best-effort y se ignora.
    pub fn reboot_device(&mut self) -> Result<(), ChannelError> {
        self.send_command(ODIN_CMD_CLOSE, 0x01, &[], Duration::from_millis(500))?;
        let _ = self.transport.read_packet(ODIN_EMPTY_PACKET_TIMEOUT);
        Ok(())
    }

    /// Reinicia el equipo de vuelta a Download Mode (0x67/0x02).
    /// Igual que reboot_device(): la respuesta se ignora.
    pub fn reboot_to_download(&mut self) -> Result<(), ChannelError> {
        self.send_command(ODIN_CMD_CLOSE, 0x02, &[], Duration::from_millis(500))?;
        let _ = self.transport.read_packet(ODIN_EMPTY_PACKET_TIMEOUT);
        Ok(())
    }

    /// Termina la sesión y reinicia si se pide. Como Heimdall, la
    /// sesión se termina siempre antes de reiniciar.
    /// OJO: el dry-run NO cubre el cierre ni el reinicio — finish()
    /// con reboot=true reinicia el equipo de verdad aunque el
    /// flasheo previo fuera en dry-run. Tras un dry-run, no se
    /// debe pedir reinicio: basta con end_session() (o nada).
    /// Si el cierre falla, NO se envía el reinicio: el error del
    /// cierre se devuelve tal cual. El éxito de finish(true)
    /// significa solo que la orden de reinicio se envió, nunca
    /// que el teléfono reinició (reboot_device() ignora la
    /// respuesta, best-effort: el equipo se va al reiniciar).
    pub fn finish(&mut self, reboot: bool) -> Result<(), ChannelError> {
        self.end_session()?;
        if reboot {
            self.reboot_device()?;
        }
        Ok(())
    }

    /// Termina la sesión y devuelve el equipo a Download Mode.
    pub fn finish_to_download(&mut self) -> Result<(), ChannelError> {
        let ended = self.end_session();
        self.reboot_to_download()?;
        ended
    }

    /// Manda una caja de comando de 1024 bytes (id, subcomando,
    /// intData). Si zlp_after_commands está activo y 1024 es múltiplo
    /// del paquete, manda un paquete vacío detrás (best-effort).
    fn send_command(
        &mut self,
        id: u32,
        sub: u32,
        int_data: &[u32],
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        let request = build_request_box(id, sub, int_data);
        self.transport.write(&request, timeout)?;
        if self.transport.zlp_after_commands()
            && ODIN_REQUEST_SIZE % self.transport.max_packet_size() == 0
        {
            let _ = self.transport.write_empty(ODIN_EMPTY_PACKET_TIMEOUT);
        }
        Ok(())
    }

    /// Lee una respuesta de 8 bytes. Los paquetes vacíos previos se
    /// saltan en read_exact (algunos equipos mandan un ZLP antes).
    fn read_response(&mut self, timeout: Duration) -> Result<OdinResponse, ChannelError> {
        let buffer = self.transport.read_exact(ODIN_RESPONSE_SIZE, timeout)?;
        OdinResponse::parse(&buffer)
    }

    /// Manda un comando y espera su respuesta. Comprueba: que no sea
    /// fallo (id 0xFFFFFFFF o ack INT32_MIN), que el tipo sea el del
    /// comando y que el valor no sea negativo. Devuelve el valor.
    fn request_and_response(
        &mut self,
        id: u32,
        sub: u32,
        int_data: &[u32],
        timeout: Duration,
    ) -> Result<u32, ChannelError> {
        self.send_command(id, sub, int_data, timeout)?;
        let response = self.read_response(timeout)?;
        if response.is_fail() || response.signed_value() == i32::MIN {
            return Err(ChannelError::Protocol(format!(
                "LOKE error on command 0x{id:02x}/0x{sub:02x}: {} ({})",
                response.signed_value(),
                odin_loke_error_name(response.signed_value())
            )));
        }
        if response.response_type != id {
            return Err(ChannelError::Protocol(format!(
                "Odin response type mismatch: expected 0x{id:02x}, got 0x{:x}",
                response.response_type
            )));
        }
        if response.signed_value() < 0 {
            return Err(ChannelError::Protocol(format!(
                "LOKE error on command 0x{id:02x}/0x{sub:02x}: {} ({})",
                response.signed_value(),
                odin_loke_error_name(response.signed_value())
            )));
        }
        Ok(response.value)
    }

    /// Como request_and_response, pero el valor debe ser 0.
    fn request_ok(
        &mut self,
        id: u32,
        sub: u32,
        int_data: &[u32],
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        let value = self.request_and_response(id, sub, int_data, timeout)?;
        if value != 0 {
            return Err(ChannelError::Protocol(format!(
                "Odin command 0x{id:02x}/0x{sub:02x} returned {value} (expected 0)"
            )));
        }
        Ok(())
    }
}

/// Construye una caja de comando Odin de 1024 bytes (id @0,
/// subcomando @4, intData @8, resto ceros). Función pura para
/// poder probar la construcción del paquete sin USB; la usa
/// send_command().
fn build_request_box(id: u32, sub: u32, int_data: &[u32]) -> [u8; ODIN_REQUEST_SIZE] {
    let mut request = [0u8; ODIN_REQUEST_SIZE];
    request[0..4].copy_from_slice(&id.to_le_bytes());
    request[4..8].copy_from_slice(&sub.to_le_bytes());
    for (i, value) in int_data.iter().take(9).enumerate() {
        request[8 + i * 4..12 + i * 4].copy_from_slice(&value.to_le_bytes());
    }
    request
}

/// Transporte falso y constructor de sesiones falsas, SOLO
/// para tests (este módulo y los paneles de la GUI, que no
/// pueden fabricar un UsbDevice para probar el job entero).
/// No se compila en release.
#[cfg(test)]
pub(crate) mod fake_transport {
    use std::time::Duration;

    use super::{ChannelError, OdinSession, OdinTransport};

/// Registro de puertos "abiertos" compartido entre
/// transportes falsos: modela la exclusividad del COM en
/// Windows (CreateFile con share mode 0). Abrir un nombre que
/// ya está abierto falla con acceso denegado, como en el
/// equipo real. Es lo que la reapertura anterior no modelaba:
/// abría el COM nuevo con el viejo en mano y fallaba siempre
/// por nuestro propio handle (log 2026-11-20 13:06 UTC).
#[derive(Clone, Debug, Default)]
pub(crate) struct ExclusivePortRegistry {
    open: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

impl ExclusivePortRegistry {
    /// Marca `name` como abierto si estaba libre y devuelve su
    /// guarda; si ya estaba abierto, acceso denegado (el COM
    /// ocupado, como en Windows).
    pub(crate) fn acquire(&self, name: &str) -> Result<ExclusivePortGuard, ChannelError> {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if open.contains(name) {
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        open.insert(name.to_string());
        Ok(ExclusivePortGuard {
            name: name.to_string(),
            registry: self.clone(),
        })
    }
}

/// Guarda de un puerto "abierto": al soltarse libera el nombre
/// en el registro, como cerrar el handle del COM.
#[derive(Debug)]
pub(crate) struct ExclusivePortGuard {
    name: String,
    registry: ExclusivePortRegistry,
}

impl Drop for ExclusivePortGuard {
    fn drop(&mut self) {
        self.registry
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.name);
    }
}

/// Transporte falso con respuestas enlatadas: lo escrito se
/// guarda en un búfer compartido y las lecturas devuelven
/// las respuestas en orden.
pub(crate) struct FakeOdinTransport {
    written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    packet_replies: std::collections::VecDeque<Vec<u8>>,
    exact_replies: std::collections::VecDeque<Vec<u8>>,
    zlp_after_commands: bool,
    /// Se pone a true al soltar el transporte: los tests
    /// del slot comprueban que la sesión vieja se cierra
    /// (se suelta el puerto) al reemplazarla o descartarla.
    dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Controles de reapertura para los tests del lote de
    /// reapertura del puerto (log 2026-11-20 12:19 UTC):
    /// cuántas veces se reabrió, si la reapertura debe
    /// fallar, cuántas escrituras iniciales deben fallar con
    /// acceso denegado y qué escritura exacta (por índice)
    /// debe fallar. Los tests los mueven con controls().
    reopen_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail_reopen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fail_writes: std::sync::Arc<std::sync::Mutex<usize>>,
    fail_write_index: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
    write_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Puerto serie exclusivo que este fake mantiene abierto
    /// (None = sin modelo de exclusividad, comportamiento de
    /// antes). Con Some, reopen() suelta el handle viejo
    /// ANTES de adquirir el nuevo, igual que
    /// SerialTransport::reopen().
    port_name: Option<String>,
    port_registry: ExclusivePortRegistry,
    port_handle: Option<ExclusivePortGuard>,
}

/// Controles del transporte falso: se clonan antes de mover
/// el fake a la sesión y se conservan en el test para
/// programar fallos y leer el contador de reaperturas.
#[derive(Clone)]
pub(crate) struct FakeTransportControls {
    reopen_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail_reopen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fail_writes: std::sync::Arc<std::sync::Mutex<usize>>,
    fail_write_index: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
}

impl FakeTransportControls {
    /// Cuántas veces se llamó a reopen() desde que se creó el fake.
    pub(crate) fn reopen_count(&self) -> usize {
        self.reopen_count
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Si true, reopen() falla con acceso denegado (como un
    /// COM ocupado por SamFw/Odin).
    pub(crate) fn set_fail_reopen(&self, fail: bool) {
        self.fail_reopen
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// Las próximas `count` escrituras fallan con acceso
    /// denegado, después de quedar registradas en `written`
    /// (como un write_all real que falla).
    pub(crate) fn set_fail_writes(&self, count: usize) {
        *self.fail_writes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = count;
    }

    /// Falla solo la escritura con este índice (0 = primera
    /// tras el inicio de sesión); None lo desactiva.
    pub(crate) fn set_fail_write_index(&self, index: Option<usize>) {
        *self
            .fail_write_index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = index;
    }
}

impl Drop for FakeOdinTransport {
    fn drop(&mut self) {
        self.dropped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FakeOdinTransport {
    pub(crate) fn new(packet_replies: Vec<Vec<u8>>, exact_replies: Vec<Vec<u8>>) -> Self {
        Self {
            written: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            packet_replies: packet_replies.into(),
            exact_replies: exact_replies.into(),
            zlp_after_commands: false,
            dropped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            reopen_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fail_reopen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            fail_writes: std::sync::Arc::new(std::sync::Mutex::new(0)),
            fail_write_index: std::sync::Arc::new(std::sync::Mutex::new(None)),
            write_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            port_name: None,
            port_registry: ExclusivePortRegistry::default(),
            port_handle: None,
        }
    }

    /// Fake con un puerto serie exclusivo (COM): adquiere el
    /// nombre en el registro al construirse, como Self::open()
    /// del puerto real. El reopen() del fake suelta el handle
    /// viejo ANTES de adquirir el nuevo, igual que
    /// SerialTransport::reopen().
    pub(crate) fn with_exclusive_port(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
        port_name: &str,
        registry: ExclusivePortRegistry,
    ) -> Self {
        let handle = registry
            .acquire(port_name)
            .expect("test setup: exclusive port already held");
        let mut fake = Self::new(packet_replies, exact_replies);
        fake.port_name = Some(port_name.to_string());
        fake.port_registry = registry;
        fake.port_handle = Some(handle);
        fake
    }

    pub(crate) fn written_handle(&self) -> std::sync::Arc<std::sync::Mutex<Vec<u8>>> {
        std::sync::Arc::clone(&self.written)
    }

    pub(crate) fn dropped_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.dropped)
    }

    /// Controles de reapertura/fallos para los tests: se
    /// clonan antes de mover el fake a la sesión.
    pub(crate) fn controls(&self) -> FakeTransportControls {
        FakeTransportControls {
            reopen_count: std::sync::Arc::clone(&self.reopen_count),
            fail_reopen: std::sync::Arc::clone(&self.fail_reopen),
            fail_writes: std::sync::Arc::clone(&self.fail_writes),
            fail_write_index: std::sync::Arc::clone(&self.fail_write_index),
        }
    }
}

impl OdinTransport for FakeOdinTransport {
    fn write(&mut self, data: &[u8], _timeout: Duration) -> Result<(), ChannelError> {
        let index = self
            .write_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // La escritura queda registrada ANTES de fallar, como
        // en un write_all real que falla: el búfer muestra
        // la caja que se intentó mandar.
        self.written.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend_from_slice(data);
        let mut fail_writes = self
            .fail_writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *fail_writes > 0 {
            *fail_writes -= 1;
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        if *self
            .fail_write_index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            == Some(index)
        {
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        Ok(())
    }

    fn write_empty(&mut self, _timeout: Duration) -> Result<(), ChannelError> {
        Ok(())
    }

    fn read_packet(&mut self, _timeout: Duration) -> Result<Vec<u8>, ChannelError> {
        Ok(self.packet_replies.pop_front().unwrap_or_default())
    }

    fn read_exact(
        &mut self,
        needed: usize,
        _timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        match self.exact_replies.pop_front() {
            Some(reply) if reply.len() == needed => Ok(reply),
            Some(reply) => Err(ChannelError::Protocol(format!(
                "fake transport: canned reply has {} bytes, need {needed}",
                reply.len()
            ))),
            None => Err(ChannelError::Protocol(
                "fake transport: no canned reply left".to_string(),
            )),
        }
    }

    fn zlp_after_commands(&self) -> bool {
        self.zlp_after_commands
    }

    fn set_zlp_after_commands(&mut self, enabled: bool) {
        self.zlp_after_commands = enabled;
    }

    fn reopen(&mut self) -> Result<bool, ChannelError> {
        self.reopen_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // ORDEN (log 2026-11-20 13:06 UTC): soltar el handle
        // viejo ANTES de cualquier intento de reapertura, igual
        // que SerialTransport::reopen(). Si la reapertura falla,
        // la sesión queda SIN puerto (handle soltado, como en
        // el transporte real); el que llama lo dice claro.
        self.port_handle = None;
        if self
            .fail_reopen
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            // El error crudo del transporte (como el io error
            // de serialport al abrir un COM ocupado); es
            // reopen_transport() quien lo envuelve en el aviso
            // claro de puerto ocupado.
            return Err(ChannelError::Usb(
                "Access is denied. (os error 5)".to_string(),
            ));
        }
        // Sin puerto exclusivo no hay nada que reabrir: el
        // fake modela un bulk USB y el no-op del trait
        // devuelve false. Antes devolvía true siempre y el
        // outcome del overwrite afirmaba una reapertura que
        // nunca ocurrió (LSP, informe SOLID L1).
        let Some(name) = self.port_name.clone() else {
            return Ok(false);
        };
        self.port_handle = Some(self.port_registry.acquire(&name)?);
        Ok(true)
    }

    fn max_packet_size(&self) -> usize {
        512
    }

    fn description(&self) -> String {
        "fake".to_string()
    }
}

    /// Sesión Odin sobre un transporte falso con respuestas
    /// enlatadas (handshake real: LOKE + inicio de sesión).
    /// Devuelve la sesión, el búfer de lo escrito y el flag
    /// que se pone a true al soltar el transporte.
    pub(crate) fn session_with_replies(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        // El probe DVIF consume la primera packet_reply: anteponer
        // una respuesta vacía modela un teléfono que no contesta
        // DVIF, así los tests que pasan [LOKE] siguen funcionando
        // sin tocar cada uno.
        let mut packet_replies = packet_replies;
        packet_replies.insert(0, Vec::new());
        let fake = FakeOdinTransport::new(packet_replies, exact_replies);
        let written = fake.written_handle();
        let dropped = fake.dropped_flag();
        let session = OdinSession::begin_with_transport(Box::new(fake))
            .expect("fake session handshake must succeed");
        (session, written, dropped)
    }

    /// Como session_with_replies, pero devuelve además los
    /// controles del transporte falso (contador de
    /// reaperturas y fallos programables) para los tests del
    /// lote de reapertura del puerto.
    pub(crate) fn session_with_controls(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        FakeTransportControls,
    ) {
        // Como session_with_replies: la primera packet_reply la
        // consume el probe DVIF (vacía = teléfono que no contesta).
        let mut packet_replies = packet_replies;
        packet_replies.insert(0, Vec::new());
        let fake = FakeOdinTransport::new(packet_replies, exact_replies);
        let written = fake.written_handle();
        let dropped = fake.dropped_flag();
        let controls = fake.controls();
        let session = OdinSession::begin_with_transport(Box::new(fake))
            .expect("fake session handshake must succeed");
        (session, written, dropped, controls)
    }

    /// Como session_with_controls, pero sobre un fake con puerto
    /// serie exclusivo (COM): la sesión nace con el handle
    /// adquirido en el registro. Devuelve la sesión, el búfer
    /// de lo escrito, los controles y el registro (para que el
    /// test pueda intentar abrir el mismo puerto por otro lado).
    pub(crate) fn session_with_exclusive_port(
        packet_replies: Vec<Vec<u8>>,
        exact_replies: Vec<Vec<u8>>,
        port_name: &str,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        FakeTransportControls,
        ExclusivePortRegistry,
    ) {
        let registry = ExclusivePortRegistry::default();
        // Como session_with_replies: la primera packet_reply la
        // consume el probe DVIF (vacía = teléfono que no contesta).
        let mut packet_replies = packet_replies;
        packet_replies.insert(0, Vec::new());
        let fake = FakeOdinTransport::with_exclusive_port(
            packet_replies,
            exact_replies,
            port_name,
            registry.clone(),
        );
        let written = fake.written_handle();
        let controls = fake.controls();
        let session = OdinSession::begin_with_transport(Box::new(fake))
            .expect("fake session handshake must succeed");
        (session, written, controls, registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::fake_transport::FakeOdinTransport;

    #[test]
    fn odin_session_is_send() {
        // La sesión guardada viaja entre el hilo del job de
        // lectura y el del job de escritura (compartida en un
        // Arc<Mutex<...>>): OdinSession debe ser Send.
        fn assert_send<T: Send>() {}
        assert_send::<OdinSession>();
    }

    #[test]
    fn odin_session_slot_is_send() {
        // El hueco viaja en un Arc entre el hilo de UI y los
        // hilos de los dos jobs: debe ser Send.
        fn assert_send<T: Send>() {}
        assert_send::<OdinSessionSlot>();
        assert_send::<std::sync::Arc<OdinSessionSlot>>();
    }

    /// Sesión falsa con handshake de protocolo 2 + LZ4 y las
    /// respuestas exactas dadas (tras las dos del inicio).
    /// Cada sesión tarda ~3 s por la pausa de inicio (como
    /// los demás tests con begin_with_transport). Devuelve
    /// la sesión, el búfer de lo escrito y el flag que se
    /// pone a true al soltar el transporte.
    fn fake_session_for_slot(
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let mut replies = vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ];
        replies.extend(exact_replies);
        super::fake_transport::session_with_replies(vec![b"LOKE".to_vec()], replies)
    }

    #[test]
    fn slot_take_returns_stored_session_and_empties() {
        let slot = OdinSessionSlot::new();
        assert!(slot.take().is_none());
        let (session, _written, dropped) = fake_session_for_slot(vec![]);
        slot.store(session);
        let taken = slot.take().expect("stored session must come back");
        assert_eq!(taken.protocol_version, 2);
        assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(slot.take().is_none());
        drop(taken);
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn slot_store_replaces_and_drops_previous() {
        // Guardar otra sesión descarta la anterior (drop: el
        // puerto se cierra), nunca quedan dos guardadas.
        let slot = OdinSessionSlot::new();
        let (first, _written_first, dropped_first) = fake_session_for_slot(vec![]);
        let (second, _written_second, dropped_second) = fake_session_for_slot(vec![]);
        slot.store(first);
        slot.store(second);
        assert!(dropped_first.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!dropped_second.load(std::sync::atomic::Ordering::SeqCst));
        assert!(slot.take().is_some());
    }

    #[test]
    fn slot_discard_drops_stored_session() {
        let slot = OdinSessionSlot::new();
        assert!(!slot.discard());
        let (session, _written, dropped) = fake_session_for_slot(vec![]);
        slot.store(session);
        assert!(slot.discard());
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!slot.discard());
    }

    #[test]
    fn slot_take_or_open_uses_kept_session_without_opening() {
        // El contador de aperturas NO crece si hay sesión
        // guardada: el job de escritura no abre una nueva.
        let slot = OdinSessionSlot::new();
        let (session, _written, _dropped) = fake_session_for_slot(vec![]);
        slot.store(session);
        let opens = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opens_probe = std::sync::Arc::clone(&opens);
        let (taken, kept) = slot
            .take_or_open(|| {
                opens_probe.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err::<OdinSession, ChannelError>(ChannelError::Protocol(
                    "must not open when a session is kept".to_string(),
                ))
            })
            .expect("kept session must be returned");
        assert!(kept);
        assert_eq!(taken.protocol_version, 2);
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(slot.take().is_none());
    }

    #[test]
    fn slot_take_or_open_opens_only_when_empty() {
        // Sin sesión guardada, el fallback SÍ abre (aquí, el
        // abridor de prueba que devuelve una sesión falsa).
        let slot = OdinSessionSlot::new();
        let opens = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opens_probe = std::sync::Arc::clone(&opens);
        let (opened, kept) = slot
            .take_or_open(|| {
                opens_probe.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (session, _written, _dropped) = fake_session_for_slot(vec![]);
                Ok(session)
            })
            .expect("opener session must be returned");
        assert!(!kept);
        assert_eq!(opened.protocol_version, 2);
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Y si el abridor falla, el error sube tal cual.
        let failed: Result<(OdinSession, bool), ChannelError> =
            slot.take_or_open(|| Err(ChannelError::Protocol("no device".to_string())));
        assert!(failed.is_err());
    }

    /// Lee el búfer compartido de un transporte falso (copia):
    /// con Mutex no se puede mantener el guarda mientras se
    /// vuelve a bloquear, así que los tests trabajan con la copia.
    fn written_bytes(written: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<u8> {
        written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn pit_with_partition_fields(device_type: u32, block_size: u32, block_count: u32) -> Vec<u8> {
        let mut pit = vec![0; PIT_HEADER_SIZE + PIT_ENTRY_SIZE];
        pit[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
        pit[4..8].copy_from_slice(&1u32.to_le_bytes());

        let entry = &mut pit[PIT_HEADER_SIZE..];
        entry[4..8].copy_from_slice(&device_type.to_le_bytes());
        entry[8..12].copy_from_slice(&1u32.to_le_bytes());
        entry[20..24].copy_from_slice(&block_size.to_le_bytes());
        entry[24..28].copy_from_slice(&block_count.to_le_bytes());
        entry[36..41].copy_from_slice(b"cache");
        pit
    }

    #[test]
    fn pit_backup_preserves_the_original_bytes() {
        let bytes = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8);
        let pit = parse_pit(&bytes).unwrap();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("aleja-pit-backup-{}-{nonce}", std::process::id()));

        let backup_path = save_pit_backup_to(&directory, &pit).unwrap();
        assert_eq!(fs::read(&backup_path).unwrap(), bytes);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn parse_pit_capacity_uses_block_count_not_offset() {
        let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 49_152, 131_072);
        let parsed = parse_pit(&pit).unwrap();
        let capacity = 67_108_864u64;

        assert_eq!(
            partition_capacity(&parsed.entries[0]).unwrap(),
            Some(capacity)
        );
        assert!(check_flash_bounds(&parsed.entries[0], capacity).is_ok());
    }

    #[test]
    fn parse_pit_rejects_short_and_truncated_buffers() {
        // Vacío, cabecera a medias y cabecera sin entradas: error,
        // no pánico (los datos vienen del equipo).
        assert!(parse_pit(&[]).is_err());
        assert!(parse_pit(&[0x76, 0x98, 0x34, 0x12]).is_err());
        let mut header_only = vec![0; PIT_HEADER_SIZE];
        header_only[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
        header_only[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_pit(&header_only).is_err());
        // Una entrada truncada a la mitad también es error.
        let full = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8);
        assert!(parse_pit(&full[..PIT_HEADER_SIZE + PIT_ENTRY_SIZE / 2]).is_err());
        // Y el PIT completo sigue valiendo.
        assert!(parse_pit(&full).is_ok());
    }

    #[test]
    fn odin_response_parse_rejects_wrong_size() {
        // 8 bytes exactos o error, no pánico.
        assert!(OdinResponse::parse(&[]).is_err());
        assert!(OdinResponse::parse(&[0; 7]).is_err());
        assert!(OdinResponse::parse(&[0; 9]).is_err());
        let parsed =
            OdinResponse::parse(&[0x01, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]).unwrap();
        assert_eq!(parsed.response_type, 1);
        assert_eq!(parsed.value, 0xffff_ffff);
    }

    #[test]
    fn partition_capacity_accepts_zero_start_offset() {
        let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8);
        let parsed = parse_pit(&pit).unwrap();

        assert_eq!(partition_capacity(&parsed.entries[0]).unwrap(), Some(4_096));
    }

    #[test]
    fn parse_pit_accepts_large_mmc_partition_capacity() {
        // Valores de la partición super del PIT SM-A137F compartido:
        // block_size es el offset, block_count son sectores de 512 bytes.
        let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 1_343_488, 12_533_760);
        let parsed = parse_pit(&pit).unwrap();
        let capacity = 6_417_285_120u64;

        assert!(capacity > u32::MAX as u64);
        assert_eq!(
            partition_capacity(&parsed.entries[0]).unwrap(),
            Some(capacity)
        );
        assert!(check_flash_bounds(&parsed.entries[0], capacity).is_ok());
    }

    #[test]
    fn parse_pit_uses_ufs_block_size_for_capacity() {
        // Los PIT A156U/A165M usan device_type 8 y 1/8 de los bloques
        // que los PIT MMC muestran para particiones del mismo tamaño.
        let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_UFS, 6_144, 16_384);
        let parsed = parse_pit(&pit).unwrap();

        assert_eq!(
            partition_capacity(&parsed.entries[0]).unwrap(),
            Some(67_108_864)
        );
    }

    #[test]
    fn erase_userdata_request_box() {
        // El borrado es 0x64/0x07 sin intData: caja de 1024
        // bytes con id y subcomando en little-endian y el resto
        // a cero. Verificado en samloader-rs (NandErase, magic
        // 7) y libmjolnir (EraseUserdata = 7, Session = 0x64).
        let request = build_request_box(ODIN_CMD_SESSION, ODIN_SESSION_ERASE_USERDATA, &[]);
        assert_eq!(request.len(), ODIN_REQUEST_SIZE);
        assert_eq!(u32::from_le_bytes(request[0..4].try_into().unwrap()), 0x64);
        assert_eq!(u32::from_le_bytes(request[4..8].try_into().unwrap()), 0x07);
        assert!(request[8..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn erase_userdata_subcommand_is_seven() {
        assert_eq!(ODIN_SESSION_ERASE_USERDATA, 0x07);
        assert_eq!(ODIN_CMD_SESSION, 0x64);
    }

    #[test]
    fn finish_to_download_ends_session_and_requests_download_reboot() {
        let (mut session, written) =
            fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
        session.finish_to_download().unwrap();

        let bytes = written_bytes(&written);
        assert_eq!(written_box(&bytes, 2), (ODIN_CMD_CLOSE, 0x00));
        assert_eq!(written_box(&bytes, 3), (ODIN_CMD_CLOSE, 0x02));
    }

    /// Caja de comando en `written` en el índice `n` (tras el
    /// "ODIN" inicial de 4 bytes): devuelve (id, subcomando).
    fn written_box(bytes: &[u8], n: usize) -> (u32, u32) {
        let base = 4 + n * ODIN_REQUEST_SIZE;
        let id = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
        let sub = u32::from_le_bytes(bytes[base + 4..base + 8].try_into().unwrap());
        (id, sub)
    }

    /// Sesión falsa con handshake de protocolo 2 + LZ4 (como
    /// begin_with_transport_handshake_proto2): consume las dos
    /// respuestas del inicio y deja `exact_replies` para el
    /// resto. Devuelve la sesión y el búfer de lo escrito.
    fn fake_session_with_replies(
        exact_replies: Vec<Vec<u8>>,
    ) -> (OdinSession, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        let mut replies = vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ];
        replies.extend(exact_replies);
        let (session, written, _) =
            super::fake_transport::session_with_replies(vec![b"LOKE".to_vec()], replies);
        (session, written)
    }

    /// Entrada PIT sintética para los tests de flasheo: AP,
    /// sin límite de capacidad (device_type FAT no da
    /// capacidad en partition_capacity), nombre SUPER.
    fn super_entry() -> PitEntry {
        PitEntry {
            binary_type: 0,
            device_type: 1,
            partition_id: 7,
            attributes: 0,
            update_attributes: 0,
            block_size: 0,
            block_count: 100,
            name: "SUPER".to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        }
    }

    /// Respuestas exactas que consume un flash() de 300 B en
    /// protocolo 2 (1 slice, 1 trozo de 1 MiB): set_total,
    /// 0x66/0x00, 0x66/0x02, ACK del trozo 0, 0x66/0x03.
    fn flash_300b_replies() -> Vec<Vec<u8>> {
        vec![
            odin_response(ODIN_CMD_SESSION, 0),
            odin_response(ODIN_CMD_TRANSMIT, 0),
            odin_response(ODIN_CMD_TRANSMIT, 0),
            odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
            odin_response(ODIN_CMD_TRANSMIT, 0),
        ]
    }

    /// PIT de 9 entradas (28 + 9*132 = 1216 bytes) para los
    /// tests de send_pit.
    fn nine_entry_pit() -> Vec<u8> {
        let mut pit = vec![0u8; 28 + 9 * 132];
        pit[0..4].copy_from_slice(&0x1234_9876u32.to_le_bytes());
        pit[4..8].copy_from_slice(&9u32.to_le_bytes());
        for i in 0..9 {
            let base = 28 + i * 132;
            pit[base + 8..base + 12].copy_from_slice(&(i as u32 + 1).to_le_bytes());
            let name = format!("P{i}");
            pit[base + 36..base + 36 + name.len()].copy_from_slice(name.as_bytes());
        }
        pit
    }

    #[test]
    fn send_pit_uses_odin4_subcommands_not_dump_ones() {
        // La subida del PIT usa 0x65/0x01 con el tamaño y 0x65/0x02
        // con el tamaño (odin4 odin_send_pit). La versión anterior
        // mandaba 0x02 / 0x03 (copiado del volcado: 0x01 tamaño /
        // 0x02 bloque / 0x03 fin) y el A115F lo rechazó en hardware
        // (2026-11-23): LOKE error en 0x65/0x03 y "SECURE CHECK
        // FAIL : PIT" en pantalla, sin escribir nada.
        // PIT de 9 entradas (28 + 9*132 = 1216 bytes): más de
        // 1024, para fijar que un PIT mayor que el trozo viejo
        // va en UN SOLO write (odin4-exacto) y el ACK se lee
        // una sola vez al final.
        let pit = nine_entry_pit();
        let size = pit.len() as u32;
        // La respuesta a 0x65/0x01 es 12.288 (el tamaño del PIT
        // actual del A115F, observado en hardware 2026-11-23),
        // no 0: el paso debe aceptarla (odin_fail_check), no
        // exigir 0 como request_ok.
        let replies = vec![
            odin_response(ODIN_CMD_PIT, 0),
            odin_response(ODIN_CMD_PIT, 12288),
            odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
            odin_response(ODIN_CMD_PIT, 0),
        ];
        let (mut session, written) = fake_session_with_replies(replies);
        session.send_pit(&pit).expect("fake send_pit must succeed");
        let bytes = written_bytes(&written);
        // Cajas 0-1: inicio de sesión (0x64/0x00, 0x64/0x05).
        assert_eq!(written_box(&bytes, 2), (ODIN_CMD_PIT, 0x00));
        assert_eq!(written_box(&bytes, 3), (ODIN_CMD_PIT, 0x01));
        assert_eq!(written_int_data(&bytes, 3, 0), size);
        // Datos en bruto tras la caja 3, y caja final 0x65/0x02.
        let data_at = 4 + 4 * ODIN_REQUEST_SIZE;
        assert_eq!(&bytes[data_at..data_at + pit.len()], pit.as_slice());
        let end_at = data_at + pit.len();
        assert_eq!(box_at(&bytes, end_at), (ODIN_CMD_PIT, 0x02));
        assert_eq!(int_data_at(&bytes, end_at, 0), size);
    }

    #[test]
    fn send_pit_error_names_the_failing_step() {
        // El reintento 2026-11-24 04:04 UTC falló con "short
        // read: got 0 of 8 bytes" sin decir en qué paso de
        // send_pit se quedó mudo el teléfono. Cada paso lleva
        // su nombre en el error: aquí se acaban las respuestas
        // tras 0x65/0x01, así que el fallo debe decir
        // "send_pit data ACK".
        let pit = nine_entry_pit();
        let replies = vec![
            odin_response(ODIN_CMD_PIT, 0),
            odin_response(ODIN_CMD_PIT, 12288),
        ];
        let (mut session, _written) = fake_session_with_replies(replies);
        let error = session
            .send_pit(&pit)
            .expect_err("send_pit must fail without an ACK reply");
        assert!(
            error.to_string().contains("send_pit data ACK"),
            "error must name the step, got: {error}"
        );
    }

    #[test]
    fn send_pit_error_names_first_step_when_no_reply() {
        // Sin respuestas: el fallo debe decir "send_pit 0x65/0x00".
        let pit = nine_entry_pit();
        let (mut session, _written) = fake_session_with_replies(vec![]);
        let error = session
            .send_pit(&pit)
            .expect_err("send_pit must fail without any PIT reply");
        assert!(
            error.to_string().contains("send_pit 0x65/0x00"),
            "error must name the step, got: {error}"
        );
    }

    #[test]
    fn send_pit_error_names_final_step_when_no_reply() {
        // Respuestas hasta el ACK: el fallo debe decir
        // "send_pit 0x65/0x02 (PitSendComplete)".
        let pit = nine_entry_pit();
        let replies = vec![
            odin_response(ODIN_CMD_PIT, 0),
            odin_response(ODIN_CMD_PIT, 12288),
            odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
        ];
        let (mut session, _written) = fake_session_with_replies(replies);
        let error = session
            .send_pit(&pit)
            .expect_err("send_pit must fail without a PitSendComplete reply");
        assert!(
            error.to_string().contains("send_pit 0x65/0x02"),
            "error must name the step, got: {error}"
        );
    }

    #[test]
    fn flash_progress_reports_partition_and_overall() {
        // Un flasheo pequeño (300 B, 1 slice, 1 trozo): el
        // callback ve la partición, llega al 100% y el total
        // general coincide con el del plan.
        let data = vec![0xABu8; 300];
        let (mut session, _written) = fake_session_with_replies(flash_300b_replies());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_for_callback = std::sync::Arc::clone(&seen);
        let callback: FlashProgressCallback =
            std::sync::Arc::new(move |snapshot: &FlashProgress| {
                if let Ok(mut guard) = seen_for_callback.lock() {
                    guard.push(snapshot.clone());
                }
            });
        session.set_flash_progress(callback, data.len() as u64, 1);
        session
            .flash(&super_entry(), &data)
            .expect("fake flash must succeed");
        let seen = seen.lock().expect("progress snapshots");
        assert!(!seen.is_empty(), "the callback must fire during the flash");
        let last = seen.last().expect("at least one snapshot");
        assert_eq!(last.partition, "SUPER");
        assert_eq!(last.partition_done_bytes, 300);
        assert_eq!(last.partition_total_bytes, 300);
        assert_eq!(last.overall_done_bytes, 300);
        assert_eq!(last.overall_total_bytes, 300);
        assert_eq!(last.partitions_done, 1);
        assert_eq!(last.partitions_total, 1);
        assert!((last.partition_fraction() - 1.0).abs() < f32::EPSILON);
        assert!((last.overall_fraction() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn progress_callback_dedups_and_steps() {
        // Constructor compartido, modo consola (paso 10, solo
        // partición, sin registrar el primer trozo de una
        // partición nueva): por debajo del paso no hay línea,
        // el mismo snapshot no se repite, el 100% sale una
        // sola vez aunque finish_partition lo re-emita, y el
        // 100% también sale una vez cuando el último trozo
        // quedó por debajo del 100% (97% -> 100%).
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink_lines = std::sync::Arc::clone(&lines);
        let callback = progress_callback(ProgressCallbackConfig {
            step_percent: 10,
            show_overall: false,
            log_on_partition_change: false,
            sink: std::sync::Arc::new(move |line: &str| {
                if let Ok(mut guard) = sink_lines.lock() {
                    guard.push(line.to_string());
                }
            }),
            progress_state: None,
        });
        let mut snap = FlashProgress {
            partition: "BOOT".to_string(),
            partition_total_bytes: 100,
            ..Default::default()
        };
        snap.partition_done_bytes = 5; // 5% < 10: nada.
        callback(&snap);
        callback(&snap); // mismo snapshot: nada.
        snap.partition_done_bytes = 10; // 10%: una línea.
        callback(&snap);
        callback(&snap); // duplicado: nada.
        snap.partition_done_bytes = 97; // 97%: una línea.
        callback(&snap);
        snap.partition_done_bytes = 100; // 100%: una línea.
        callback(&snap);
        callback(&snap); // 100% repetido: nada.
        let lines = lines.lock().expect("progress lines");
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("BOOT") && lines[0].contains("(10%)"));
        assert!(lines[1].contains("BOOT") && lines[1].contains("(97%)"));
        assert!(lines[2].contains("BOOT") && lines[2].contains("(100%)"));
        // show_overall: false: ninguna línea lleva el total.
        assert!(lines.iter().all(|line| !line.contains("total")));
    }

    #[test]
    fn progress_callback_does_not_log_new_partition_first_chunk_when_disabled() {
        // Modo consola (log_on_partition_change: false): el
        // primer snapshot de una partición nueva no se
        // registra si el paso no avanzó, ni siquiera al
        // cambiar de partición.
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink_lines = std::sync::Arc::clone(&lines);
        let callback = progress_callback(ProgressCallbackConfig {
            step_percent: 10,
            show_overall: false,
            log_on_partition_change: false,
            sink: std::sync::Arc::new(move |line: &str| {
                if let Ok(mut guard) = sink_lines.lock() {
                    guard.push(line.to_string());
                }
            }),
            progress_state: None,
        });
        let mut snap = FlashProgress {
            partition: "BOOT".to_string(),
            partition_total_bytes: 100,
            ..Default::default()
        };
        snap.partition_done_bytes = 5; // 5% < 10: nada.
        callback(&snap);
        snap.partition = "SUPER".to_string(); // Cambio de partición...
        snap.partition_done_bytes = 3; // ...al 3%: tampoco nada.
        callback(&snap);
        snap.partition_done_bytes = 10; // 10%: una línea.
        callback(&snap);
        let lines = lines.lock().expect("progress lines");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("SUPER") && lines[0].contains("(10%)"));
    }

    #[test]
    fn progress_callback_logs_first_chunk_of_new_partition_when_configured() {
        // Modo GUI (paso 5, total general, primer trozo de
        // partición nueva): el primer snapshot se registra
        // aunque quede por debajo del paso, y el estado
        // compartido se actualiza en cada snapshot.
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink_lines = std::sync::Arc::clone(&lines);
        let state = std::sync::Arc::new(std::sync::Mutex::new(FlashProgress::default()));
        let callback = progress_callback(ProgressCallbackConfig {
            step_percent: 5,
            show_overall: true,
            log_on_partition_change: true,
            sink: std::sync::Arc::new(move |line: &str| {
                if let Ok(mut guard) = sink_lines.lock() {
                    guard.push(line.to_string());
                }
            }),
            progress_state: Some(std::sync::Arc::clone(&state)),
        });
        let snap = FlashProgress {
            partition: "BOOT".to_string(),
            partition_done_bytes: 1,
            partition_total_bytes: 100,
            overall_done_bytes: 1,
            overall_total_bytes: 200,
            ..Default::default()
        };
        callback(&snap);
        let lines = lines.lock().expect("progress lines");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("total"));
        assert_eq!(state.lock().expect("progress state").partition, "BOOT");
    }

    #[test]
    fn announce_session_total_sent_once_not_per_partition() {
        // Total de sesión anunciado una sola vez (0x64/0x02 con
        // el total del plan) y no re-anunciado en cada partición:
        // la barra del teléfono sigue el flasheo completo
        // (log 2026-11-23 20:40 EST; odin4 arregló el mismo bug
        // en su PR #20). Dos flasheos de 300 B con total 10 000:
        // una sola caja 0x64/0x02, con el total de sesión.
        let mut replies = vec![odin_response(ODIN_CMD_SESSION, 0)];
        replies.extend(flash_300b_replies());
        replies.extend(flash_300b_replies());
        let (mut session, written) = fake_session_with_replies(replies);
        session
            .announce_session_total_bytes(10_000)
            .expect("announce must succeed");
        session
            .announce_session_total_bytes(10_000)
            .expect("re-announcing the same total is a no-op");
        let data = vec![0xABu8; 300];
        session
            .flash(&super_entry(), &data)
            .expect("flash 1 must succeed");
        session
            .flash(&super_entry(), &data)
            .expect("flash 2 must succeed");
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2 cajas) + anuncio (1 caja) + 2
        // flasheos (0x66/0x00, 0x66/0x02, trozo de 1 MiB,
        // 0x66/0x03 cada uno): 9 cajas + 2 MiB de datos.
        assert_eq!(bytes.len(), 4 + 9 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
        // La única caja 0x64/0x02 es el anuncio, con el total
        // de sesión (10 000), no el tamaño de la partición.
        assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
        assert_eq!(written_int_data(&bytes, 2, 0), 10_000);
        assert_eq!(written_int_data(&bytes, 2, 1), 0);
        // Primer flasheo: 0x66/0x00 directo, sin 0x64/0x02.
        assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
        assert_eq!(written_box(&bytes, 4), (0x66, 0x02));
        // Segundo flasheo: 0x66/0x00 directo, sin 0x64/0x02.
        let second = 4 + 6 * ODIN_REQUEST_SIZE + 1_048_576;
        assert_eq!(box_at(&bytes, second), (0x66, 0x00));
        assert_eq!(box_at(&bytes, second + ODIN_REQUEST_SIZE), (0x66, 0x02));
    }

    #[test]
    fn announce_session_total_zero_is_noop() {
        // Un total 0 no se anuncia: no hay nada que flashear.
        let (mut session, written) = fake_session_with_replies(vec![]);
        session
            .announce_session_total_bytes(0)
            .expect("zero total is a no-op");
        let bytes = written_bytes(&written);
        // Solo el inicio: "ODIN" + 2 cajas, sin 0x64/0x02.
        assert_eq!(bytes.len(), 4 + 2 * ODIN_REQUEST_SIZE);
    }

    #[test]
    fn finish_with_reboot_closes_then_reboots_in_order() {
        // finish(true): primero el cierre (0x67/0x00) y luego
        // el reinicio (0x67/0x01), en ese orden. El éxito solo
        // dice que la orden se envió, no que el teléfono reinició.
        let (mut session, written) =
            fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
        session.finish(true).expect("finish must succeed");
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2 cajas) + cierre + reinicio.
        assert_eq!(bytes.len(), 4 + 4 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
        assert_eq!(written_box(&bytes, 3), (0x67, 0x01));
    }

    #[test]
    fn finish_with_reboot_skips_reboot_when_close_fails() {
        // Si el cierre (0x67/0x00) falla (ack no cero), NO se
        // envía el reinicio y el error del cierre se propaga
        // (bug real: finish() lo enviaba igual).
        let (mut session, written) =
            fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 1)]);
        let result = session.finish(true);
        assert!(result.is_err(), "a failed close must fail finish");
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2 cajas) + cierre: sin 0x67/0x01.
        assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
    }

    #[test]
    fn finish_without_reboot_sends_close_only() {
        // finish(false): solo el cierre, sin reinicio.
        let (mut session, written) =
            fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
        session.finish(false).expect("finish must succeed");
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
    }

    #[test]
    fn flash_stops_on_cancel_before_first_chunk() {
        // Stop durante un flasheo: el primer trozo ya no se
        // escribe y el error es Cancelled, no un fallo de
        // transporte (log 2026-11-23 13:15 UTC: 10 Stop sin
        // efecto durante el super).
        crate::core::cancel::clear_cancel();
        let data = vec![0xABu8; 300];
        let (mut session, _written) = fake_session_with_replies(flash_300b_replies());
        crate::core::cancel::request_cancel();
        let result = session.flash(&super_entry(), &data);
        // Limpiar el flag ANTES de afirmar: es global y un
        // test que lo deja puesto envenena los demás.
        crate::core::cancel::clear_cancel();
        assert!(
            matches!(result, Err(ChannelError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
    }

    #[test]
    fn flash_progress_fractions_handle_zero_total() {
        let empty = FlashProgress::default();
        assert_eq!(empty.partition_fraction(), 0.0);
        assert_eq!(empty.overall_fraction(), 0.0);
        let over = FlashProgress {
            partition_done_bytes: 150,
            partition_total_bytes: 100,
            overall_done_bytes: 300,
            overall_total_bytes: 200,
            ..FlashProgress::default()
        };
        assert_eq!(over.partition_fraction(), 1.0);
        assert_eq!(over.overall_fraction(), 1.0);
    }

    #[test]
    fn flash_progress_snapshot_never_exceeds_total() {
        // written_done por encima del total (fichero cambiado
        // entre el plan y el flasheo): el display se satura en
        // el total, la barra nunca pasa del 100%. Y con
        // written_total 0 no hay división por cero.
        let mut tracker = FlashProgressTracker {
            callback: std::sync::Arc::new(|_| {}),
            overall_total_bytes: 50,
            partitions_total: 1,
            completed_bytes: 0,
            partitions_done: 0,
            partition: "SUPER".to_string(),
            written_total: 100,
            written_done: 0,
            display_total: 50,
            current_partition_finished: false,
        };
        tracker.add_written(200);
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.partition_done_bytes, 50);
        assert_eq!(snapshot.overall_done_bytes, 50);
        assert_eq!(snapshot.partition_fraction(), 1.0);
        assert_eq!(snapshot.overall_fraction(), 1.0);
        let zero = FlashProgressTracker {
            callback: std::sync::Arc::new(|_| {}),
            overall_total_bytes: 0,
            partitions_total: 1,
            completed_bytes: 0,
            partitions_done: 0,
            partition: "X".to_string(),
            written_total: 0,
            written_done: 0,
            display_total: 0,
            current_partition_finished: false,
        };
        assert_eq!(zero.snapshot().partition_done_bytes, 0);
        assert_eq!(zero.snapshot().overall_done_bytes, 0);
    }

    #[test]
    fn flash_progress_overall_never_dips_after_finish_partition() {
        // Regresión del bache 2026-11-23 (log del A115F): al
        // terminar el super el total general llegaba al 100%
        // (la partición terminada se sumaba dos veces) y al
        // empezar vbmeta bajaba al 96%. El total general nunca
        // baja: tras terminar una partición vale exactamente
        // lo completado, y la partición terminada sigue al
        // 100% en pantalla.
        let mut tracker = FlashProgressTracker {
            callback: std::sync::Arc::new(|_| {}),
            overall_total_bytes: 400,
            partitions_total: 2,
            completed_bytes: 0,
            partitions_done: 0,
            partition: String::new(),
            written_total: 0,
            written_done: 0,
            display_total: 0,
            current_partition_finished: false,
        };
        tracker.begin_partition("A", 100, 100);
        tracker.add_written(100);
        assert_eq!(tracker.snapshot().overall_done_bytes, 100);
        tracker.finish_partition();
        let after_finish = tracker.snapshot();
        assert_eq!(after_finish.overall_done_bytes, 100);
        assert_eq!(after_finish.partition_done_bytes, 100);
        assert_eq!(after_finish.partitions_done, 1);
        tracker.begin_partition("B", 300, 300);
        assert_eq!(tracker.snapshot().overall_done_bytes, 100);
        tracker.add_written(150);
        assert_eq!(tracker.snapshot().overall_done_bytes, 250);
        tracker.add_written(150);
        assert_eq!(tracker.snapshot().overall_done_bytes, 400);
        tracker.finish_partition();
        let done = tracker.snapshot();
        assert_eq!(done.overall_done_bytes, 400);
        assert_eq!(done.partition_done_bytes, 300);
        assert_eq!(done.partitions_done, 2);
    }

    #[test]
    fn dump_pit_respects_cancel_before_first_block() {
        // Stop antes del volcado del PIT: no se lee ningún
        // bloque del teléfono (Gemini tanda 8).
        crate::core::cancel::clear_cancel();
        let (mut session, _written) =
            fake_session_with_replies(vec![odin_response(ODIN_CMD_PIT, 500)]);
        crate::core::cancel::request_cancel();
        let result = session.dump_pit();
        // Limpiar el flag ANTES de afirmar: es global y un
        // test que lo deja puesto envenena los demás.
        crate::core::cancel::clear_cancel();
        assert!(
            matches!(result, Err(ChannelError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
    }

    #[test]
    fn overwrite_partitions_with_zeros_respects_cancel() {
        // Stop antes de poner a cero: no se asigna el búfer
        // ni se escribe nada (Gemini tanda 8).
        crate::core::cancel::clear_cancel();
        let (mut session, _written) = fake_session_with_replies(vec![]);
        let entry = PitEntry {
            binary_type: 0,
            device_type: PIT_DEVICE_TYPE_MMC,
            partition_id: 31,
            attributes: 0,
            update_attributes: 0,
            block_size: 0,
            block_count: 100,
            name: "PERSISTENT".to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        };
        crate::core::cancel::request_cancel();
        let result =
            session.overwrite_partitions_with_zeros_and_reboot(std::slice::from_ref(&entry));
        crate::core::cancel::clear_cancel();
        assert!(
            matches!(result, Err(ChannelError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
    }

    #[test]
    fn begin_with_transport_handshake_stops_on_cancel() {
        // Con Stop pulsado, la apertura no agota los 5
        // intentos de 2 s: sale en el primer reintento con
        // Cancelled (el teléfono en silencio tardaba ~39 s
        // en rendirse; Gemini tanda 8).
        crate::core::cancel::clear_cancel();
        let fake = FakeOdinTransport::new(vec![Vec::new()], vec![]);
        crate::core::cancel::request_cancel();
        let result = OdinSession::begin_with_transport(Box::new(fake));
        crate::core::cancel::clear_cancel();
        // Sin {:?}: OdinSession no implementa Debug (el
        // transporte y el callback de progreso no lo hacen).
        match result {
            Err(ChannelError::Cancelled) => {}
            Err(error) => panic!("expected Cancelled, got error: {error}"),
            Ok(_) => panic!("expected Cancelled, got a session"),
        }
    }

    #[test]
    fn erase_and_reboot_dry_run_writes_nothing() {
        // En dry-run no se borra ni se reinicia: el helper
        // anota el plan y no manda ni la caja 0x64/0x07 ni
        // el cierre ni el reinicio.
        let (mut session, written) = fake_session_with_replies(vec![]);
        session.set_dry_run(true);
        let before = written_bytes(&written).len();
        let outcome = session.erase_userdata_and_reboot().unwrap();
        assert_eq!(outcome.sectors, 0);
        assert!(!outcome.reboot_sent);
        assert_eq!(written_bytes(&written).len(), before);
        assert!(session.dry_run_plan().contains("odin erase userdata"));
    }

    #[test]
    fn erase_and_reboot_real_sends_reboot() {
        // Borrado real: caja 0x64/0x07, cierre 0x67/0x00 y
        // reinicio 0x67/0x01, en ese orden; el tamaño de
        // sector viene del ack del borrado.
        let (mut session, written) = fake_session_with_replies(vec![
            odin_response(ODIN_CMD_SESSION, 512),
            odin_response(ODIN_CMD_CLOSE, 0),
        ]);
        let outcome = session.erase_userdata_and_reboot().unwrap();
        assert_eq!(outcome.sectors, 512);
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (0x64/0x00, 0x64/0x05) + borrado
        // (0x64/0x07) + cierre (0x67/0x00) + reinicio
        // (0x67/0x01): 5 cajas.
        assert_eq!(bytes.len(), 4 + 5 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x07));
        assert_eq!(written_box(&bytes, 3), (0x67, 0x00));
        assert_eq!(written_box(&bytes, 4), (0x67, 0x01));
    }

    #[test]
    fn erase_failure_sends_no_reboot() {
        // Si el borrado falla, no se manda ni el cierre ni
        // el reinicio: el equipo se queda en Download.
        let (mut session, written) = fake_session_with_replies(vec![odin_response(0xffff_ffff, 0)]);
        let result = session.erase_userdata_and_reboot();
        assert!(result.is_err());
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x07));
    }

    // --- Borrado por partición (PIT real del A505G) ---
    //
    // Tabla (nombre, id, bloques, offset) copiada del log real
    // 2026-11-20 03:37 UTC (A505G en Download, dump PIT por
    // serie COM6, 55 entradas). userdata: id=50, blocks=0,
    // offset=14817280 — el PIT no declara longitud fija para
    // ella, así que su capacidad queda sin inferir.

    /// Bytes de un PIT con las 55 entradas del A505G real.
    fn a505g_pit_bytes() -> Vec<u8> {
        let entries: [(&str, u32, u32, u32); 55] = [
            ("bootloader", 80, 8192, 0),
            ("pgpt", 70, 34, 0),
            ("pit", 71, 32, 34),
            ("md5hdr", 72, 8126, 66),
            ("efs", 1, 16384, 8192),
            ("sec_efs", 2, 16384, 24576),
            ("steady", 3, 8192, 40960),
            ("nvram", 4, 131072, 49152),
            ("spmfw", 5, 2048, 180224),
            ("scp1", 6, 2048, 182272),
            ("sspm_1", 7, 2048, 184320),
            ("uh", 8, 4096, 186368),
            ("tee1", 9, 4096, 190464),
            ("tzar", 10, 8192, 194560),
            ("gz1", 11, 32768, 202752),
            ("lk", 12, 4096, 235520),
            ("dtbo", 13, 16384, 239616),
            ("vbmeta", 14, 128, 256000),
            ("btd", 15, 6016, 256128),
            ("protect1", 16, 16384, 262144),
            ("protect2", 17, 16384, 278528),
            ("seccfg", 18, 16384, 294912),
            ("bota", 19, 92160, 311296),
            ("boot_para", 20, 2048, 403456),
            ("para", 21, 1024, 405504),
            ("misc", 22, 1024, 406528),
            ("expdb", 23, 40960, 407552),
            ("frp", 24, 2048, 448512),
            ("nvcfg", 25, 65536, 450560),
            ("nvdata", 26, 131072, 516096),
            ("metadata", 27, 65536, 647168),
            ("keyrefuge", 28, 32768, 712704),
            ("keydata", 29, 32768, 745472),
            ("md_udc", 30, 46288, 778240),
            ("persistent", 31, 1024, 824528),
            ("proinfo", 32, 6144, 825552),
            ("md1img", 33, 204800, 831696),
            ("param", 34, 8192, 1036496),
            ("up_param", 35, 8192, 1044688),
            ("boot", 36, 65536, 1052880),
            ("recovery", 37, 65536, 1118416),
            ("vbmeta_samsung", 38, 128, 1183952),
            ("vbmeta_vendor", 39, 128, 1184080),
            ("efuse", 40, 1024, 1184208),
            ("reserved", 41, 10800, 1185232),
            ("sec1", 42, 16384, 1196032),
            ("super", 43, 11878400, 1212416),
            ("prism", 44, 409600, 13090816),
            ("optics", 45, 49152, 13500416),
            ("cache", 46, 1032192, 13549568),
            ("carrier", 47, 92160, 14581760),
            ("omr", 48, 40960, 14673920),
            ("spu", 49, 102400, 14714880),
            ("userdata", 50, 0, 14817280),
            ("sgpt", 73, 33, 61000000),
        ];
        let mut pit = vec![0u8; PIT_HEADER_SIZE + PIT_ENTRY_SIZE * entries.len()];
        pit[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
        pit[4..8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for (i, (name, id, blocks, offset)) in entries.iter().enumerate() {
            let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
            let entry = &mut pit[base..base + PIT_ENTRY_SIZE];
            entry[0..4].copy_from_slice(&0u32.to_le_bytes());
            entry[4..8].copy_from_slice(&2u32.to_le_bytes());
            entry[8..12].copy_from_slice(&id.to_le_bytes());
            entry[20..24].copy_from_slice(&offset.to_le_bytes());
            entry[24..28].copy_from_slice(&blocks.to_le_bytes());
            entry[36..36 + name.len()].copy_from_slice(name.as_bytes());
        }
        pit
    }

    #[test]
    fn a505g_pit_parses_55_entries() {
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        assert_eq!(parsed.entries.len(), 55);
        assert_eq!(parsed.entries[0].name, "bootloader");
        assert_eq!(parsed.entries[54].name, "sgpt");
        let userdata = parsed.find_entry("userdata").unwrap();
        assert_eq!(userdata.partition_id, 50);
        assert_eq!(userdata.block_count, 0);
        assert_eq!(userdata.block_size, 14817280);
        // blocks=0: sin capacidad inferida (no es un tamaño).
        assert_eq!(partition_capacity(userdata).unwrap(), None);
        let super_entry = parsed.find_entry("super").unwrap();
        assert_eq!(super_entry.block_count, 11878400);
        assert_eq!(
            partition_capacity(super_entry).unwrap(),
            Some(11878400u64 * 512)
        );
    }

    #[test]
    fn zeroable_partitions_excludes_userdata_a505g() {
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let zeroable = zeroable_partitions(&parsed);
        assert_eq!(zeroable.len(), 54);
        assert!(zeroable.iter().all(|e| e.name != "userdata"));
        assert!(zeroable.iter().any(|e| e.name == "frp"));
        assert!(zeroable.iter().any(|e| e.name == "cache"));
    }

    #[test]
    fn is_userdata_partition_matches_usrdata_alias() {
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let userdata = parsed.find_entry("userdata").unwrap();
        assert!(is_userdata_partition(userdata));
        let mut alias = userdata.clone();
        alias.name = "USRDATA".to_string();
        assert!(is_userdata_partition(&alias));
        let mut upper = userdata.clone();
        upper.name = "USERDATA".to_string();
        assert!(is_userdata_partition(&upper));
        let mut extra = userdata.clone();
        extra.name = "USRDATA_EXTRA".to_string();
        assert!(!is_userdata_partition(&extra));
        let frp = parsed.find_entry("frp").unwrap();
        assert!(!is_userdata_partition(frp));
    }

    #[test]
    fn zeroable_partitions_excludes_usrdata_alias() {
        let mut parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        parsed
            .entries
            .iter_mut()
            .find(|e| e.name == "userdata")
            .unwrap()
            .name = "USRDATA".to_string();
        let zeroable = zeroable_partitions(&parsed);
        assert_eq!(zeroable.len(), 54);
        assert!(zeroable.iter().all(|e| e.name != "USRDATA"));
        assert!(zeroable.iter().any(|e| e.name == "frp"));
    }

    #[test]
    fn parse_partition_selection_a505g_numbers() {
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        // boot es la 40ª entrada y recovery la 41ª en el
        // orden del PIT real.
        let selected = parse_partition_selection("40,41", &parsed).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].name, "boot");
        assert_eq!(selected[1].name, "recovery");
        // Duplicados se eliminan, el orden se conserva.
        let selected = parse_partition_selection("41, 40, 40", &parsed).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].name, "recovery");
        assert_eq!(selected[1].name, "boot");
    }

    #[test]
    fn parse_partition_selection_rejects_userdata_and_bad_input() {
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        // userdata es la 54ª entrada del PIT real.
        match parse_partition_selection("54", &parsed) {
            Ok(_) => assert!(false, "userdata must not be selectable here"),
            Err(error) => assert!(
                error.to_string().contains("userdata"),
                "unexpected error: {error}"
            ),
        }
        for bad in ["", "0", "56", "x", "40,,"] {
            // "40,," tiene tokens vacíos que se saltan y deja
            // solo el 40, así que es válido: se excluye aquí
            // y se comprueba aparte.
            if bad == "40,," {
                continue;
            }
            assert!(
                parse_partition_selection(bad, &parsed).is_err(),
                "{bad:?} should be rejected"
            );
        }
        let selected = parse_partition_selection("40,,", &parsed).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].name, "boot");
    }

    #[test]
    fn validate_selection_rejects_unknown_name_and_userdata() {
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        assert!(validate_partition_zero_selection(
            &parsed,
            &["nope".to_string()]
        )
        .is_err());
        assert!(validate_partition_zero_selection(&parsed, &[]).is_err());
        match validate_partition_zero_selection(&parsed, &["userdata".to_string()]) {
            Ok(_) => assert!(false, "userdata must be rejected"),
            Err(error) => assert!(
                error.to_string().contains("erase userdata"),
                "unexpected error: {error}"
            ),
        }
        let ok = validate_partition_zero_selection(
            &parsed,
            &["cache".to_string(), "cache".to_string()],
        )
        .unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].name, "cache");
    }

    /// Respuestas enlatadas para flashear UNA partición de
    /// como mucho 1 MiB (un solo trozo): set_total_bytes,
    /// 0x66/0x00, 0x66/0x02, ACK del trozo 0 y 0x66/0x03.
    fn one_partition_flash_replies() -> Vec<Vec<u8>> {
        vec![
            odin_response(ODIN_CMD_SESSION, 0),
            odin_response(ODIN_CMD_TRANSMIT, 0),
            odin_response(ODIN_CMD_TRANSMIT, 0),
            odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
            odin_response(ODIN_CMD_TRANSMIT, 0),
        ]
    }

    /// intData[i] de la caja de comando `n` en `written`
    /// (tras el "ODIN" inicial de 4 bytes). Solo vale para
    /// cajas consecutivas: tras un trozo de datos, las cajas
    /// siguientes se desplazan (ver box_at).
    fn written_int_data(bytes: &[u8], n: usize, i: usize) -> u32 {
        let base = 4 + n * ODIN_REQUEST_SIZE + 8 + i * 4;
        u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap())
    }

    /// (id, subcomando) de la caja que empieza en el offset
    /// absoluto `offset` de `written`.
    fn box_at(bytes: &[u8], offset: usize) -> (u32, u32) {
        (
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()),
            u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()),
        )
    }

    /// intData[i] de la caja que empieza en el offset
    /// absoluto `offset` de `written`.
    fn int_data_at(bytes: &[u8], offset: usize, i: usize) -> u32 {
        let base = offset + 8 + i * 4;
        u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap())
    }

    #[test]
    fn zero_overwrite_frp_a505g_writes_only_zeros_and_reboots() {
        // frp del PIT real del A505G: id=24, blocks=2048
        // (MMC, 512 B) = 1 MiB exacto de ceros por 0x66,
        // cierre 0x67/0x00 y reinicio al sistema 0x67/0x01.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        assert_eq!(partition_capacity(&frp).unwrap(), Some(1_048_576));
        let mut replies = one_partition_flash_replies();
        replies.push(odin_response(ODIN_CMD_CLOSE, 0)); // end_session
        let (mut session, written) = fake_session_with_replies(replies);
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[frp])
            .unwrap();
        assert_eq!(outcome.overwritten, vec![("frp".to_string(), 1_048_576)]);
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2 cajas) + flasheo (set_total,
        // 0x66/0x00, 0x66/0x02, trozo de 1 MiB, 0x66/0x03)
        // + cierre + reinicio: 8 cajas + 1 MiB de datos.
        assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
        assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
        assert_eq!(written_box(&bytes, 4), (0x66, 0x02));
        assert_eq!(written_int_data(&bytes, 4, 0), 1_048_576);
        // Tras el trozo de 1 MiB: 0x66/0x03, cierre y reinicio.
        let commit = 4 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
        assert_eq!(box_at(&bytes, commit), (0x66, 0x03));
        assert_eq!(int_data_at(&bytes, commit, 1), 1_048_576);
        assert_eq!(box_at(&bytes, commit + ODIN_REQUEST_SIZE), (0x67, 0x00));
        assert_eq!(
            box_at(&bytes, commit + 2 * ODIN_REQUEST_SIZE),
            (0x67, 0x01)
        );
        // El trozo mandado al equipo es solo ceros, del
        // tamaño exacto de la partición.
        let chunk_start = 4 + 5 * ODIN_REQUEST_SIZE;
        assert!(bytes[chunk_start..chunk_start + 1_048_576]
            .iter()
            .all(|byte| *byte == 0));
    }

    #[test]
    fn zero_overwrite_persistent_a505g_512kib() {
        // persistent del PIT real del A505G: id=31,
        // blocks=1024 = 512 KiB de ceros. El trozo se
        // rellena con ceros hasta el packet_size de 1 MiB,
        // así que lo mandado sigue siendo solo ceros.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let persistent = parsed.find_entry("persistent").unwrap().clone();
        assert_eq!(partition_capacity(&persistent).unwrap(), Some(524_288));
        let mut replies = one_partition_flash_replies();
        replies.push(odin_response(ODIN_CMD_CLOSE, 0));
        let (mut session, written) = fake_session_with_replies(replies);
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[persistent])
            .unwrap();
        assert_eq!(
            outcome.overwritten,
            vec![("persistent".to_string(), 524_288)]
        );
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
        assert_eq!(written_int_data(&bytes, 4, 0), 524_288);
        let commit = 4 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
        assert_eq!(box_at(&bytes, commit), (0x66, 0x03));
        assert_eq!(int_data_at(&bytes, commit, 1), 524_288);
        let chunk_start = 4 + 5 * ODIN_REQUEST_SIZE;
        assert!(bytes[chunk_start..chunk_start + 1_048_576]
            .iter()
            .all(|byte| *byte == 0));
    }

    #[test]
    fn zero_overwrite_two_partitions_a505g() {
        // Dos particiones en una sola llamada: se flashean
        // las dos con ceros y se reinicia una sola vez al final.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let persistent = parsed.find_entry("persistent").unwrap().clone();
        let mut replies = one_partition_flash_replies();
        replies.extend(one_partition_flash_replies());
        replies.push(odin_response(ODIN_CMD_CLOSE, 0));
        let (mut session, written) = fake_session_with_replies(replies);
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[frp, persistent])
            .unwrap();
        assert_eq!(
            outcome.overwritten,
            vec![
                ("frp".to_string(), 1_048_576),
                ("persistent".to_string(), 524_288),
            ]
        );
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2) + 2 flasheos (4 cajas + trozo
        // de 1 MiB cada uno) + cierre + reinicio.
        assert_eq!(bytes.len(), 4 + 12 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
        // Cierre y reinicio, tras los dos trozos de 1 MiB.
        let close = 4 + 10 * ODIN_REQUEST_SIZE + 2 * 1_048_576;
        assert_eq!(box_at(&bytes, close), (0x67, 0x00));
        assert_eq!(box_at(&bytes, close + ODIN_REQUEST_SIZE), (0x67, 0x01));
        let first_chunk = 4 + 5 * ODIN_REQUEST_SIZE;
        let second_chunk = 4 + 9 * ODIN_REQUEST_SIZE + 1_048_576;
        assert!(bytes[first_chunk..first_chunk + 1_048_576]
            .iter()
            .all(|byte| *byte == 0));
        assert!(bytes[second_chunk..second_chunk + 1_048_576]
            .iter()
            .all(|byte| *byte == 0));
    }

    #[test]
    fn zero_overwrite_rejects_unknown_size_oversize_userdata_and_critical() {
        // Rechazos defensivos, sin enviar nada al equipo:
        // userdata (blocks=0, tamaño desconocido), super
        // (~6 GiB, sobre el límite de 256 MiB) y una entrada
        // de tipo FAT sin tamaño de bloque conocido.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let userdata = parsed.find_entry("userdata").unwrap().clone();
        let super_entry = parsed.find_entry("super").unwrap().clone();
        assert_eq!(partition_capacity(&super_entry).unwrap(), Some(6_081_740_800));
        let fat = PitEntry {
            binary_type: 0,
            device_type: 1,
            partition_id: 99,
            attributes: 0,
            update_attributes: 0,
            block_size: 0,
            block_count: 100,
            name: "fatpart".to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        };
        assert_eq!(partition_capacity(&fat).unwrap(), None);
        let (mut session, written) = fake_session_with_replies(vec![]);
        let before = written_bytes(&written).len();
        match session.overwrite_partitions_with_zeros_and_reboot(&[userdata]) {
            Ok(_) => assert!(false, "userdata must not be overwritten with zeros here"),
            Err(error) => assert!(
                error.to_string().contains("userdata"),
                "unexpected error: {error}"
            ),
        }
        match session.overwrite_partitions_with_zeros_and_reboot(&[super_entry]) {
            Ok(_) => assert!(false, "a >256 MiB partition must be rejected"),
            Err(error) => assert!(
                error.to_string().contains("256 MiB"),
                "unexpected error: {error}"
            ),
        }
        match session.overwrite_partitions_with_zeros_and_reboot(&[fat]) {
            Ok(_) => assert!(false, "a partition of unknown size must be rejected"),
            Err(error) => assert!(
                error.to_string().contains("unknown size"),
                "unexpected error: {error}"
            ),
        }
        let critical = PitEntry {
            binary_type: 0,
            device_type: 1,
            partition_id: 98,
            attributes: 0,
            update_attributes: 0,
            block_size: 4096,
            block_count: 256,
            name: "nvdata".to_string(),
            flash_filename: String::new(),
            fota_filename: String::new(),
        };
        match session.overwrite_partitions_with_zeros_and_reboot(&[critical]) {
            Ok(_) => assert!(
                false,
                "a critical partition must not be overwritten with zeros"
            ),
            Err(error) => assert!(
                error.to_string().contains("critical"),
                "unexpected error: {error}"
            ),
        }
        assert!(session
            .overwrite_partitions_with_zeros_and_reboot(&[])
            .is_err());
        assert_eq!(written_bytes(&written).len(), before);
    }

    #[test]
    fn zero_overwrite_dry_run_records_plan_and_sends_nothing() {
        // En dry-run se valida y se anota el plan (partición
        // + tamaño de ceros), sin enviar nada ni reiniciar.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let persistent = parsed.find_entry("persistent").unwrap().clone();
        let (mut session, written) = fake_session_with_replies(vec![]);
        session.set_dry_run(true);
        let before = written_bytes(&written).len();
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[frp, persistent])
            .unwrap();
        assert_eq!(
            outcome.overwritten,
            vec![
                ("frp".to_string(), 1_048_576),
                ("persistent".to_string(), 524_288),
            ]
        );
        assert!(!outcome.reboot_sent);
        assert_eq!(written_bytes(&written).len(), before);
        let plan = session.dry_run_plan();
        assert!(plan.contains("overwrite partition with zeros"));
        assert!(plan.contains("frp"));
        assert!(plan.contains("1048576"));
        assert!(plan.contains("persistent"));
        assert!(plan.contains("524288"));
        assert!(plan.contains("NOT a real erase"));
    }

    #[test]
    fn zero_overwrite_flash_failure_sends_no_reboot() {
        // Si la escritura falla, no se manda ni el cierre ni
        // el reinicio: el equipo se queda en Download.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let (mut session, written) =
            fake_session_with_replies(vec![odin_response(0xffff_ffff, 0)]);
        let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
        assert!(result.is_err());
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    }

    /// Como fake_session_with_replies, pero devuelve además
    /// los controles del transporte falso (contador de
    /// reaperturas y fallos programables).
    fn fake_session_with_controls(
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        super::fake_transport::FakeTransportControls,
    ) {
        let mut replies = vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ];
        replies.extend(exact_replies);
        let (session, written, _, controls) =
            super::fake_transport::session_with_controls(vec![b"LOKE".to_vec()], replies);
        (session, written, controls)
    }

    /// Como fake_session_with_controls, pero la sesión nace
    /// sobre un puerto serie exclusivo (COM6): modela el COM
    /// de Windows, donde abrir el mismo nombre con un handle
    /// vivo falla con acceso denegado.
    fn fake_exclusive_session_with_controls(
        exact_replies: Vec<Vec<u8>>,
    ) -> (
        OdinSession,
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        super::fake_transport::FakeTransportControls,
        super::fake_transport::ExclusivePortRegistry,
    ) {
        let mut replies = vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ];
        replies.extend(exact_replies);
        super::fake_transport::session_with_exclusive_port(
            vec![b"LOKE".to_vec()],
            replies,
            "COM6",
        )
    }

    #[test]
    fn zero_overwrite_reopens_port_before_first_write() {
        // Log 2026-11-20 12:19 UTC: la sesión guardada
        // mantuvo el COM abierto en espera y el primer
        // write_all falló con acceso denegado. Ahora el
        // overwrite reabre el puerto ANTES de la primera
        // escritura: el contador crece una vez, no hay un
        // segundo handshake (una sola cabecera "ODIN" y las
        // mismas 8 cajas + 1 MiB de datos) y el outcome lo
        // refleja.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let mut replies = one_partition_flash_replies();
        replies.push(odin_response(ODIN_CMD_CLOSE, 0));
        // Puerto exclusivo: el log 12:19 UTC era un COM, y el
        // fake sin puerto ya no afirma reaperturas (reopen()
        // devuelve false sin puerto que reabrir).
        let (mut session, written, controls, _registry) =
            fake_exclusive_session_with_controls(replies);
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[frp])
            .unwrap();
        assert!(outcome.port_reopened);
        assert_eq!(controls.reopen_count(), 1);
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    }

    #[test]
    fn zero_overwrite_retries_first_write_once_after_access_denied() {
        // El primer write tras la reapertura proactiva falla
        // con acceso denegado (el fallo del log 12:19): se
        // reabre UNA vez y se reintenta la misma caja
        // (set_total_bytes, idempotente). La segunda
        // escritura va bien: el overwrite completa, el
        // contador de reaperturas es 2 (proactiva + reintento)
        // y la caja fallida queda registrada dos veces en el
        // búfer (el intento y el reintento).
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let mut replies = one_partition_flash_replies();
        replies.push(odin_response(ODIN_CMD_CLOSE, 0));
        let (mut session, written, controls, _registry) =
            fake_exclusive_session_with_controls(replies);
        controls.set_fail_writes(1);
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[frp])
            .unwrap();
        assert!(outcome.port_reopened);
        assert_eq!(controls.reopen_count(), 2);
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2) + set_total fallido + set_total
        // reintentado + resto del flasheo: 9 cajas + 1 MiB.
        assert_eq!(bytes.len(), 4 + 9 * ODIN_REQUEST_SIZE + 1_048_576);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
        assert_eq!(written_box(&bytes, 3), (0x64, 0x02));
        assert_eq!(written_box(&bytes, 4), (0x66, 0x00));
    }

    #[test]
    fn zero_overwrite_reopen_failure_is_clear_and_writes_nothing() {
        // Si la reapertura proactiva falla (COM ocupado por
        // SamFw/Odin tras soltar nuestro handle), el error lo
        // dice claro — que la sesión quedó sin puerto y hay que
        // abrir una nueva con handshake — y no se escribe nada:
        // solo quedan las cajas del inicio de sesión.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let (mut session, written, controls) = fake_session_with_controls(vec![]);
        controls.set_fail_reopen(true);
        let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
        assert!(result.is_err());
        let message = result.unwrap_err().to_string();
        assert!(message.contains("SamFw"), "unexpected error: {message}");
        assert!(
            message.contains("lost its port"),
            "unexpected error: {message}"
        );
        assert_eq!(controls.reopen_count(), 1);
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 2 * ODIN_REQUEST_SIZE);
    }

    #[test]
    fn zero_overwrite_later_write_failure_is_not_retried() {
        // El reintento cubre SOLO la primera escritura
        // (set_total_bytes). Si falla una escritura posterior
        // (aquí la 0x66/0x00), el error se propaga sin reabrir
        // de nuevo: solo la reapertura proactiva queda contada.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let mut replies = one_partition_flash_replies();
        replies.push(odin_response(ODIN_CMD_CLOSE, 0));
        let (mut session, written, controls) = fake_session_with_controls(replies);
        // Escrituras del transporte: 0 "ODIN", 1 y 2 inicio
        // de sesión, 3 set_total_bytes, 4 la 0x66/0x00.
        controls.set_fail_write_index(Some(4));
        let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
        assert!(result.is_err());
        let message = result.unwrap_err().to_string();
        assert!(
            message.contains("Access is denied"),
            "unexpected error: {message}"
        );
        assert_eq!(controls.reopen_count(), 1);
        let bytes = written_bytes(&written);
        // "ODIN" + inicio (2) + set_total + 0x66/0x00 fallida.
        assert_eq!(bytes.len(), 4 + 4 * ODIN_REQUEST_SIZE);
        assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
    }

    #[test]
    fn plain_fake_reopen_reports_no_reopen() {
        // El fake sin puerto exclusivo modela un bulk USB: el
        // no-op del trait devuelve false. Antes devolvía true
        // y el outcome afirmaba una reapertura inexistente.
        let mut fake = super::fake_transport::FakeOdinTransport::new(vec![], vec![]);
        let controls = fake.controls();
        assert_eq!(fake.reopen().unwrap(), false);
        assert_eq!(controls.reopen_count(), 1);
    }

    #[test]
    fn exclusive_port_second_open_while_held_fails() {
        // Modelo de la exclusividad del COM en Windows: abrir
        // el mismo nombre mientras un handle está vivo falla
        // con acceso denegado. Esto es exactamente lo que hacía
        // la reapertura anterior (abrir el nuevo antes de
        // soltar el viejo): fallaba el 100% de las veces por
        // nuestro propio handle (log 2026-11-20 13:06 UTC).
        // Al soltar el primero, el nombre vuelve a estar libre.
        let registry = super::fake_transport::ExclusivePortRegistry::default();
        let first = registry.acquire("COM6").unwrap();
        let error = registry.acquire("COM6").unwrap_err();
        assert!(error.is_access_denied());
        drop(first);
        assert!(registry.acquire("COM6").is_ok());
    }

    #[test]
    fn zero_overwrite_reopens_exclusive_port_and_writes() {
        // Log 2026-11-20 13:06 UTC: las lecturas del PIT
        // funcionan siempre y la escritura nunca, porque la
        // reapertura abría el COM nuevo con el viejo en mano.
        // Con el orden corregido (soltar primero), el
        // overwrite sobre un puerto exclusivo reabre OK y la
        // escritura completa: un solo handshake, 8 cajas + 1 MiB.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let mut replies = one_partition_flash_replies();
        replies.push(odin_response(ODIN_CMD_CLOSE, 0));
        let (mut session, written, controls, _registry) =
            fake_exclusive_session_with_controls(replies);
        let outcome = session
            .overwrite_partitions_with_zeros_and_reboot(&[frp])
            .unwrap();
        assert!(outcome.port_reopened);
        assert_eq!(controls.reopen_count(), 1);
        assert!(outcome.reboot_sent);
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
        assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    }

    #[test]
    fn zero_overwrite_reopen_failure_releases_handle_and_reports_lost_port() {
        // Si la reapertura falla tras soltar nuestro handle
        // (el puerto lo tomó otro programa en ese momento),
        // la sesión queda SIN puerto: el registro ya no tiene
        // COM6 ocupado (otro puede adquirirlo) y el error dice
        // claro que la sesión se perdió y hay que abrir una
        // nueva con handshake. Nada escrito más allá del
        // inicio de sesión.
        let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
        let frp = parsed.find_entry("frp").unwrap().clone();
        let (mut session, written, controls, registry) =
            fake_exclusive_session_with_controls(vec![]);
        controls.set_fail_reopen(true);
        let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
        assert!(result.is_err());
        let message = result.unwrap_err().to_string();
        assert!(message.contains("SamFw"), "unexpected error: {message}");
        assert!(
            message.contains("lost its port"),
            "unexpected error: {message}"
        );
        assert_eq!(controls.reopen_count(), 1);
        // El handle viejo se soltó antes de fallar: el puerto
        // quedó libre en el registro.
        assert!(registry.acquire("COM6").is_ok());
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 4 + 2 * ODIN_REQUEST_SIZE);
    }

    #[test]
    fn open_with_retries_succeeds_on_third_attempt() {
        // Dos aperturas fallidas (handshake inestable) y la
        // tercera abre la sesión: el flujo no se rinde al
        // primer LOKE vacío.
        use std::cell::Cell;
        use std::rc::Rc;
        let failures = Rc::new(Cell::new(0));
        let session = OdinSession::open_with_retries(
            || {
                if failures.get() < 2 {
                    failures.set(failures.get() + 1);
                    return Err(ChannelError::Protocol(
                        "Odin handshake mismatch: expected LOKE, got \"\"".to_string(),
                    ));
                }
                let fake = FakeOdinTransport::new(
                    // Primera packet_reply vacía: la consume el
                    // probe DVIF (teléfono que no contesta DVIF).
                    vec![Vec::new(), b"LOKE".to_vec()],
                    vec![
                        odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                        odin_response(ODIN_CMD_SESSION, 0),
                    ],
                );
                OdinSession::begin_with_transport(Box::new(fake))
            },
            3,
        )
        .unwrap();
        assert_eq!(failures.get(), 2);
        assert_eq!(session.protocol_version, 2);
    }

    #[test]
    fn open_with_retries_gives_up_after_all_attempts() {
        match OdinSession::open_with_retries(
            || {
                Err::<OdinSession, ChannelError>(ChannelError::Protocol(
                    "Odin handshake mismatch: expected LOKE, got \"\"".to_string(),
                ))
            },
            3,
        ) {
            Ok(_) => assert!(false, "all attempts fail, open must fail"),
            Err(error) => assert!(
                error.to_string().contains("after 3 attempts"),
                "unexpected error: {error}"
            ),
        }
    }

    #[test]
    fn request_box_truncates_int_data_at_nine() {
        // intData solo tiene 9 huecos: lo que sobre se ignora,
        // nunca se desborda la caja.
        let request = build_request_box(0x64, 0x00, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(u32::from_le_bytes(request[8..12].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(request[40..44].try_into().unwrap()), 9);
        assert_eq!(request.len(), ODIN_REQUEST_SIZE);
    }
    /// Frame sintético para `lz4_compressed_slices`: cabecera de
    /// `header_len` ceros + un bloque por longitud dada (prefijo
    /// LE de 4 bytes + relleno) + EndMark. No descomprime nada:
    /// el divisor solo mide. El content size se pasa aparte
    /// para poder construir también frames inconsistentes.
    fn synthetic_frame(
        header_len: usize,
        block_lens: &[usize],
        content_size: u64,
    ) -> (Vec<u8>, Lz4FrameInfo) {
        let mut data = vec![0u8; header_len];
        for len in block_lens {
            data.extend_from_slice(&(*len as u32).to_le_bytes());
            data.resize(data.len() + len, 0xAB);
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        let info = Lz4FrameInfo {
            header_len,
            content_size: Some(content_size),
            block_max_size: 1024 * 1024,
            block_independent: true,
            block_checksum: false,
            content_checksum: false,
            has_dict_id: false,
        };
        (data, info)
    }

    fn split<'a>(data: &'a [u8], info: &Lz4FrameInfo) -> Vec<Lz4CompressedSlice<'a>> {
        match lz4_compressed_slices(data, info) {
            Ok(slices) => slices,
            Err(error) => {
                assert!(false, "slices failed: {error}");
                Vec::new()
            }
        }
    }

    #[test]
    fn compressed_slices_partial_last_slice() {
        // 2,5 MiB en 3 bloques: el último slice tiene menos de
        // 30 bloques y el EndMark llega enseguida. Antes del
        // corte por cobertura, el divisor seguía leyendo hasta
        // 30 bloques y chocaba con el EndMark.
        let mib = 1024 * 1024;
        let (data, info) =
            synthetic_frame(11, &[mib, mib, mib / 2], 2 * mib as u64 + mib as u64 / 2);
        let slices = split(&data, &info);
        assert_eq!(slices.len(), 1);
        assert_eq!(slices[0].decompressed_size, 2 * mib + mib / 2);
        let total: usize = slices.iter().map(|s| s.decompressed_size).sum();
        assert_eq!(total, 2 * mib + mib / 2);
    }

    #[test]
    fn compressed_slices_split_at_30_mib() {
        // 31 MiB en 31 bloques: dos slices (30 MiB + 1 MiB) y la
        // suma coincide con el content size.
        let mib = 1024 * 1024;
        let blocks = vec![mib; 31];
        let (data, info) = synthetic_frame(11, &blocks, 31 * mib as u64);
        let slices = split(&data, &info);
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0].decompressed_size, 30 * mib);
        assert_eq!(slices[1].decompressed_size, mib);
        let total: usize = slices.iter().map(|s| s.decompressed_size).sum();
        assert_eq!(total, 31 * mib);
    }

    #[test]
    fn compressed_slices_rejects_missing_endmark() {
        let mib = 1024 * 1024;
        let (mut data, info) = synthetic_frame(11, &[mib], mib as u64);
        data.truncate(data.len() - 4);
        match lz4_compressed_slices(&data, &info) {
            Ok(_) => assert!(false, "expected an error for a missing EndMark"),
            Err(_) => {}
        }
    }

    #[test]
    fn compressed_slices_rejects_extra_block_after_content() {
        // Contenido de 1 MiB en un bloque, pero hay otro bloque
        // antes del EndMark: sobra, se rechaza.
        let mib = 1024 * 1024;
        let (data, info) = synthetic_frame(11, &[mib, mib], mib as u64);
        match lz4_compressed_slices(&data, &info) {
            Ok(_) => assert!(false, "expected an error for an extra block"),
            Err(_) => {}
        }
    }

    // --- Transporte serie / begin_with_transport (sin hardware) ---

    /// Respuesta Odin de 8 bytes (id + valor, little-endian).
    fn odin_response(id: u32, value: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    /// Stream en memoria con lo escrito en un búfer compartido,
    /// para el test de framing por serie.
    struct SharedStream {
        read_data: Vec<u8>,
        read_pos: usize,
        written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl std::io::Read for SharedStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.read_pos >= self.read_data.len() {
                return Ok(0);
            }
            let n = (self.read_data.len() - self.read_pos).min(buf.len());
            buf[..n].copy_from_slice(&self.read_data[self.read_pos..self.read_pos + n]);
            self.read_pos += n;
            Ok(n)
        }
    }

    impl std::io::Write for SharedStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn begin_with_transport_handshake_proto2() {
        // Handshake con un equipo protocolo 2 + LZ4: LOKE, ack
        // 0x64/0x00 con versión 2 en los bits altos y bit 0x8000,
        // y ack 0 a 0x64/0x05. Tarda ~3 s por la pausa de
        // ODIN_SESSION_SETUP_DELAY (aceptable: es el flujo real).
        let fake = FakeOdinTransport::new(
            // Primera packet_reply vacía: la consume el probe
            // DVIF (teléfono que no contesta DVIF).
            vec![Vec::new(), b"LOKE".to_vec()],
            vec![
                odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                odin_response(ODIN_CMD_SESSION, 0),
            ],
        );
        let written = fake.written_handle();
        let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
        assert_eq!(session.protocol_version, 2);
        assert!(session.lz4_supported);
        assert_eq!(session.packet_size, ODIN_PACKET_SIZE_V2);
        assert_eq!(session.transport_description(), "fake");
        // Lo escrito: "DVIF" + "ODIN" + caja 0x64/0x00
        // (intData[0] = 5) + caja 0x64/0x05 (intData[0] = 1 MiB).
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 8 + ODIN_REQUEST_SIZE * 2);
        assert_eq!(&bytes[..4], b"DVIF");
        assert_eq!(&bytes[4..8], b"ODIN");
        let first = &bytes[8..8 + ODIN_REQUEST_SIZE];
        assert_eq!(u32::from_le_bytes(first[0..4].try_into().unwrap()), 0x64);
        assert_eq!(u32::from_le_bytes(first[4..8].try_into().unwrap()), 0x00);
        assert_eq!(u32::from_le_bytes(first[8..12].try_into().unwrap()), 0x05);
        let second = &bytes[8 + ODIN_REQUEST_SIZE..];
        assert_eq!(u32::from_le_bytes(second[0..4].try_into().unwrap()), 0x64);
        assert_eq!(u32::from_le_bytes(second[4..8].try_into().unwrap()), 0x05);
        assert_eq!(
            u32::from_le_bytes(second[8..12].try_into().unwrap()),
            0x100000
        );
    }

    #[test]
    fn begin_with_transport_handshake_mismatch() {
        // El probe DVIF consume el "NOPE" (no parsea como
        // @#...@#) y el handshake lee vacío: sigue dando
        // error "expected LOKE".
        let fake = FakeOdinTransport::new(vec![b"NOPE".to_vec()], vec![]);
        match OdinSession::begin_with_transport(Box::new(fake)) {
            Ok(_) => assert!(false, "expected a handshake mismatch error"),
            Err(error) => assert!(
                error.to_string().contains("expected LOKE"),
                "unexpected error: {error}"
            ),
        }
    }

    #[test]
    fn is_loke_reply_matches_split_and_fail_forms() {
        assert!(is_loke_reply("LOKE"));
        assert!(is_loke_reply("  LOKE\n"));
        assert!(is_loke_reply("FAILLOKE"));
        assert!(!is_loke_reply(""));
        assert!(!is_loke_reply("FAIL"));
        assert!(!is_loke_reply("NOPE"));
        // Una cola DVIF terminada en LOKE no es un LOKE: el
        // bucle lo resuelve con la lectura extra o el reintento.
        assert!(!is_loke_reply("FWVER=3;LOKE"));
    }

    #[test]
    fn begin_with_transport_handshake_retries_empty_first_read() {
        // Handshake con reintentos (odin4 #284): la primera
        // lectura del handshake sale vacía (ODIN perdido o
        // teléfono aún enumerando) y la segunda trae el LOKE:
        // la sesión abre igual, sin rendir el flujo. Tarda
        // ~3 s por la pausa de ODIN_SESSION_SETUP_DELAY.
        let fake = FakeOdinTransport::new(
            // Primera packet_reply vacía: la consume el probe
            // DVIF (teléfono que no contesta DVIF); segunda
            // vacía: primer intento de handshake sin respuesta;
            // tercera: el LOKE del segundo intento.
            vec![Vec::new(), Vec::new(), b"LOKE".to_vec()],
            vec![
                odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                odin_response(ODIN_CMD_SESSION, 0),
            ],
        );
        let written = fake.written_handle();
        let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
        assert_eq!(session.protocol_version, 2);
        // Lo escrito: "DVIF" + "ODIN" (intento 1, sin
        // respuesta) + "ODIN" (intento 2) + las dos cajas.
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), 12 + ODIN_REQUEST_SIZE * 2);
        assert_eq!(&bytes[..4], b"DVIF");
        assert_eq!(&bytes[4..8], b"ODIN");
        assert_eq!(&bytes[8..12], b"ODIN");
    }

    #[test]
    fn begin_with_transport_handshake_silent_phone_reports_no_reply() {
        // Teléfono en silencio total (ni DVIF ni ODIN, 5
        // intentos): el error sigue diciendo "expected LOKE"
        // pero añade el diagnóstico (no contestó a nada).
        // Tarda ~2 s por las pausas entre intentos.
        let fake = FakeOdinTransport::new(vec![Vec::new()], vec![]);
        match OdinSession::begin_with_transport(Box::new(fake)) {
            Ok(_) => assert!(false, "expected a handshake error"),
            Err(error) => {
                let text = error.to_string();
                assert!(text.contains("expected LOKE"), "unexpected error: {text}");
                assert!(
                    text.contains("no contestó ni a DVIF ni a ODIN"),
                    "unexpected error: {text}"
                );
            }
        }
    }

    #[test]
    fn begin_with_transport_dvif_split_across_reads() {
        // La respuesta DVIF partida en dos lecturas (lo que pasa
        // por serie: un read() devuelve lo que hay en el buffer).
        // El probe la acumula hasta el cierre "=@#", el handshake
        // lee su LOKE y la sesión abre con la info DVIF. Sin el
        // arreglo, el handshake leía el segundo trozo ("FWVER=...")
        // y fallaba con "expected LOKE" (flasheo del A115F por
        // COM6, 2026-11-23). Tarda ~3 s por la pausa de
        // ODIN_SESSION_SETUP_DELAY (aceptable: es el flujo real).
        let fake = FakeOdinTransport::new(
            vec![
                b"@#MODEL=SM-A115F;UN=00112233445566778899;CAPA=32;".to_vec(),
                format!(
                    "VENDOR=SAMSUNG;FWVER=3;PRODUCT=QX63AB;SALES=SER;VER=A115FXXS6CWK2;DID=000012345678;RAND={}=@#",
                    "A".repeat(43)
                )
                .into_bytes(),
                b"LOKE".to_vec(),
            ],
            vec![
                odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                odin_response(ODIN_CMD_SESSION, 0),
            ],
        );
        let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
        assert_eq!(session.protocol_version, 2);
        let info = session.download_info.expect("DVIF info must be present");
        assert_eq!(info.model.as_deref(), Some("SM-A115F"));
        assert_eq!(info.ver.as_deref(), Some("A115FXXS6CWK2"));
        assert_eq!(info.vendor.as_deref(), Some("SAMSUNG"));
    }

    /// Cadena DVIF con la forma de la real (valores sintéticos):
    /// todos los campos parsean, incluido RAND con su padding
    /// base64, y las claves desconocidas se ignoran.
    #[test]
    fn parse_download_info_full_string() {
        let text = format!(
            "@#MODEL=SM-A115F;UN=00112233445566778899;CAPA=32;VENDOR=SAMSUNG;FWVER=3;PRODUCT=QX63AB;SALES=SER;VER=A115FXXS6CWK2;DID=000012345678;RAND={}=@#",
            "A".repeat(43)
        );
        let info = parse_download_info(&text).expect("full DVIF string must parse");
        assert_eq!(info.model.as_deref(), Some("SM-A115F"));
        assert_eq!(info.un.as_deref(), Some("00112233445566778899"));
        assert_eq!(info.capa.as_deref(), Some("32"));
        assert_eq!(info.vendor.as_deref(), Some("SAMSUNG"));
        assert_eq!(info.fwver.as_deref(), Some("3"));
        assert_eq!(info.product.as_deref(), Some("QX63AB"));
        assert_eq!(info.sales.as_deref(), Some("SER"));
        assert_eq!(info.ver.as_deref(), Some("A115FXXS6CWK2"));
        assert_eq!(info.did.as_deref(), Some("000012345678"));
        let rand = info.rand.as_deref().expect("RAND must parse");
        assert_eq!(rand.len(), 44);
        assert!(rand.ends_with('='));
    }

    #[test]
    fn parse_download_info_rejects_without_wrapper() {
        assert!(parse_download_info("MODEL=SM-A115F;VER=A115FXXS6CWK2").is_none());
        assert!(parse_download_info("@#MODEL=SM-A115F;VER=A115FXXS6CWK2").is_none());
        assert!(parse_download_info("MODEL=SM-A115F;VER=A115FXXS6CWK2@#").is_none());
    }

    #[test]
    fn parse_download_info_empty_and_unknown_only() {
        assert!(parse_download_info("").is_none());
        assert!(parse_download_info("@#@#").is_none());
        assert!(parse_download_info("@#FOO=bar;BAZ=qux=@#").is_none());
        // Par sin `=` se ignora, pero un campo conocido basta.
        let info = parse_download_info("@#GARBAGE;MODEL=SM-A115F;NOEQUALS=@#")
            .expect("known field must parse");
        assert_eq!(info.model.as_deref(), Some("SM-A115F"));
        assert!(info.ver.is_none());
    }

    #[test]
    fn begin_with_transport_keeps_dvif_info() {
        // El teléfono contesta DVIF con la cadena @#...@# y
        // luego LOKE al handshake: la sesión guarda la info.
        // Tarda ~3 s por la pausa de inicio.
        let dvif = format!(
            "@#MODEL=SM-A115F;UN=00112233445566778899;CAPA=32;VENDOR=SAMSUNG;FWVER=3;PRODUCT=QX63AB;SALES=SER;VER=A115FXXS6CWK2;DID=000012345678;RAND={}=@#",
            "A".repeat(43)
        );
        let fake = FakeOdinTransport::new(
            vec![dvif.into_bytes(), b"LOKE".to_vec()],
            vec![
                odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                odin_response(ODIN_CMD_SESSION, 0),
            ],
        );
        let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
        let info = session
            .download_info
            .as_ref()
            .expect("DVIF info must be kept");
        assert_eq!(info.model.as_deref(), Some("SM-A115F"));
        assert_eq!(info.ver.as_deref(), Some("A115FXXS6CWK2"));
        assert_eq!(session.protocol_version, 2);
    }

    #[test]
    fn begin_with_transport_without_dvif_reply_opens_normally() {
        // El teléfono no contesta DVIF (primera lectura vacía):
        // la sesión abre igual y download_info queda en None.
        // Tarda ~3 s por la pausa de inicio.
        let fake = FakeOdinTransport::new(
            vec![Vec::new(), b"LOKE".to_vec()],
            vec![
                odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                odin_response(ODIN_CMD_SESSION, 0),
            ],
        );
        let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
        assert!(session.download_info.is_none());
        assert_eq!(session.protocol_version, 2);
    }

    #[test]
    fn framing_serial_matches_request_box() {
        // Por serie salen los mismos 1024 bytes que por bulk:
        // la caja de comando se escribe íntegra, con id,
        // subcomando e intData en little-endian y el resto a cero.
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stream = SharedStream {
            read_data: Vec::new(),
            read_pos: 0,
            written: std::sync::Arc::clone(&written),
        };
        let mut transport = SerialTransport::from_stream(Box::new(stream), "COM6");
        let request = build_request_box(ODIN_CMD_SESSION, 0x00, &[0x05]);
        transport.write(&request, ODIN_COMMAND_TIMEOUT).unwrap();
        let bytes = written_bytes(&written);
        assert_eq!(bytes.len(), ODIN_REQUEST_SIZE);
        assert_eq!(&bytes[..], &request[..]);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0x64);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0x00);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0x05);
        assert!(bytes[12..].iter().all(|byte| *byte == 0));
    }
}
