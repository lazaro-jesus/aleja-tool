// commands.rs — Sesión Spreadtrum y comandos BSL.
//
// Parte de spreadtrum/ (ver mod.rs): SpdSession (handshake, subida
// de FDL1/FDL2, lectura/escritura/borrado de flash, lista de
// particiones) y los helpers de detección por VID/PID.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nusb::transfer::TransferError;
use nusb::{DeviceInfo, MaybeFuture};

use crate::core::usb_monitor::UsbDevice;

use super::chip::parse_chip_id;
use super::protocol::{
    build_packet, decode_frame, encode_frame, parse_packet, ChecksumMode, SpdError, SpdReply,
    BSL_CMD_CHANGE_BAUD, BSL_CMD_CONNECT, BSL_CMD_DISABLE_TRANSCODE, BSL_CMD_END_DATA,
    BSL_CMD_ERASE_FLASH, BSL_CMD_EXEC_DATA, BSL_CMD_KEEP_CHARGE, BSL_CMD_MIDST_DATA,
    BSL_CMD_NORMAL_RESET, BSL_CMD_READ_FLASH, BSL_CMD_READ_PARTITION, BSL_CMD_START_DATA,
    BSL_FLASH_CFG_ERROR, BSL_REP_ACK, BSL_REP_DOWN_SIZE_ERROR,
    BSL_REP_INCOMPATIBLE_PARTITION, BSL_REP_READ_FLASH, BSL_REP_READ_PARTITION, BSL_REP_VER,
    HDLC_FLAG,
};
use super::transport::{SpdTransport, SPD_DEFAULT_TIMEOUT, SPD_DOWNLOAD_PRODUCT_ID, SPD_VENDOR_ID};

/// Baudrate que se usa para verificar FDL2 con CHANGE_BAUD.
pub const FDL_DEFAULT_BAUD: u32 = 921600;
/// Tamaño de cada trozo MIDST_DATA al subir un FDL (UltronTool §13).
const FDL_CHUNK_SIZE: usize = 528;
/// Tamaño de cada trozo al leer flash con READ_FLASH (UltronTool §13).
const READ_CHUNK_SIZE: usize = 1024;
/// Tamaño de cada trozo MIDST_DATA al escribir flash (máximo recomendado
/// por el artículo de Opus Spreadtrum).
const WRITE_CHUNK_SIZE: usize = 1024;

/// Nombres de particiones del bootloader en la tabla FDL: borrarlas
/// deja el equipo sin arranque. La comparación es sin distinción de
/// mayúsculas (la tabla trae los nombres en minúscula, pero no se
/// fía de ello).
const SPD_CRITICAL_PARTITIONS: &[&str] = &["splloader", "uboot"];
/// Tamaño de cada trozo al leer flash para el backup y el readback
/// del borrado: read_flash() ya trocea por comando a 1 KiB; el trozo
/// exterior solo limita la RAM (sin él, el backup de una zona grande
/// viviría entero en memoria).
const ERASE_IO_CHUNK: usize = 1024 * 1024;

/// Tamaño de cada entrada de la tabla de particiones: nombre de 36 u16
/// UTF-16LE (72 bytes) + tamaño u32 LE en 0x48, stride 0x4c. Es el
/// formato de la RESPUESTA a READ_PARTITION en spd_dump
/// (partition_list: exige size % 0x4c, stride 0x4c, tamaño
/// READ32_LE(p+0x48) sin palabra alta; repartition y
/// scan_xml_partitions usan también 0x4c). El formato 0x50 con
/// palabra alta es el paquete de SELECCIÓN que manda el host
/// (select_partition: nombre + tamaño [+ palabra alta en modo 64]),
/// no la tabla: con 0x50 el parser se desalineaba 4 B por entrada y
/// la "palabra alta" leía el nombre de la entrada siguiente. Un
/// tamaño 0xFFFFFFFF en la última entrada es la convención del XML
/// de spd_dump ("hasta el final de la flash"), no un tamaño real del
/// equipo: el equipo sí reporta un tamaño, que aquí se conserva tal
/// cual.
const PARTITION_ENTRY_SIZE: usize = 0x4c;
/// Unidades UTF-16LE del nombre de partición en cada entrada.
const PARTITION_NAME_UNITS: usize = 36;

/// Fase de la sesión: en qué código está corriendo el equipo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpdStage {
    BootRom,
    Fdl1,
    Fdl2,
}

/// Una partición de la tabla que devuelve FDL2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: String,
    pub size: u64,
}

/// Desmonta la tabla de particiones que devuelve FDL2 (respuesta a
/// BSL_CMD_READ_PARTITION) en una lista de PartitionInfo.
/// Formato verificado de cada entrada: nombre de 36 unidades UTF-16LE
/// (72 bytes, terminado en 0x0000) y tamaño u32 little-endian en el
/// offset 0x48, stride 0x4c (spd_dump). Sin palabra alta: las
/// particiones mayores de 4 GiB no se pueden representar en este
/// formato y su tamaño llega truncado a u32. Las entradas con el
/// nombre vacío se saltan.
pub fn parse_partition_table(data: &[u8]) -> Vec<PartitionInfo> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset + PARTITION_ENTRY_SIZE <= data.len() {
        let entry = &data[offset..offset + PARTITION_ENTRY_SIZE];
        let units: Vec<u16> = entry[..PARTITION_NAME_UNITS * 2]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        let name = String::from_utf16_lossy(&units);
        let size =
            u32::from_le_bytes([entry[0x48], entry[0x49], entry[0x4a], entry[0x4b]]) as u64;
        if !name.is_empty() {
            out.push(PartitionInfo { name, size });
        }
        offset += PARTITION_ENTRY_SIZE;
    }
    out
}

/// Construye el paquete de selección de partición de spd_dump
/// (select_partition, spd_dump.c L1486-1524): nombre de 36 u16
/// UTF-16LE (72 bytes, terminado en NUL) + tamaño u32 LE, y en
/// modo 64 bits la palabra alta u32 LE + 8 bytes a cero (payload
/// 76 u 88 bytes). El nombre admite como mucho 35 caracteres: la
/// unidad 36 es el terminador. Solo ASCII (copy_to_wstr escribe
/// bytes como u16; un carácter no ASCII se corrompería).
fn select_partition_packet(
    name: &str,
    size: u64,
    mode64: bool,
    command: u16,
) -> Result<Vec<u8>, SpdError> {
    if name.is_empty() {
        return Err(SpdError::Protocol(
            "partition name is empty".to_string(),
        ));
    }
    if name.chars().count() > 35 {
        return Err(SpdError::Protocol(format!(
            "partition name '{name}' is too long (max 35 characters)"
        )));
    }
    if !name.is_ascii() {
        return Err(SpdError::Protocol(format!(
            "partition name '{name}' is not ASCII"
        )));
    }
    let mut payload = vec![0u8; 72];
    for (i, unit) in name.encode_utf16().enumerate() {
        payload[i * 2..i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    payload.extend_from_slice(&(size as u32).to_le_bytes());
    if mode64 {
        payload.extend_from_slice(&((size >> 32) as u32).to_le_bytes());
        payload.extend_from_slice(&[0u8; 8]);
    }
    build_packet(command, &payload)
}

/// Valida un rango de borrado contra la tabla de particiones que
/// anuncia FDL2, sin tocar el equipo.
///
/// La tabla solo trae nombre y tamaño por partición, sin dirección:
/// el layout se deriva como contiguo desde el offset 0 (las
/// particiones van seguidas en el orden de la tabla; es el mismo
/// layout que spd_dump escribe en su XML y que `repartition`
/// aplica). Cada partición cubre [inicio, inicio + tamaño), con
/// inicio = suma de los tamaños anteriores, en u64 con aritmética
/// comprobada: dirección y tamaño son u32 tecleados a mano y su
/// suma en u32 puede envolver.
///
/// Rechaza: tamaño cero, tabla vacía (sin tabla no se puede
/// validar), tamaños que no son múltiplos de 1024 bytes (misma
/// comprobación que spd_dump, commit 6ba15ed: la tabla podría venir
/// en sectores de 4 KiB y entonces los offsets no cuadran), rangos
/// fuera de la tabla y rangos que tocan una partición crítica
/// (splloader/uboot). Un rango puede cruzar de una partición no
/// crítica a otra y puede empezar a mitad de partición: solo se
/// comprueba que caiga dentro de la tabla y no toque el bootloader.
///
/// Las direcciones de feature phone (ID de bloque 0x8000000x) y la
/// base mapeada (0x10000000 en SC6531E) NO son offsets de este
/// layout: quedan rechazadas como fuera de tabla. Si hace falta
/// borrar por esas vías, habrá que añadir una excepción explícita.
pub fn validate_erase_range(
    address: u32,
    size: u32,
    partitions: &[PartitionInfo],
) -> Result<(), SpdError> {
    if size == 0 {
        return Err(SpdError::Protocol("erase size is zero".to_string()));
    }
    if partitions.is_empty() {
        return Err(SpdError::Protocol(
            "partition table is empty: cannot validate the erase range without it".to_string(),
        ));
    }
    // Misma comprobación que spd_dump (commit 6ba15ed): si algún
    // tamaño no es múltiplo de 1024, la unidad no es el byte
    // (probablemente sectores de 4 KiB) y los offsets derivados no
    // valen nada.
    let size_mask = partitions
        .iter()
        .fold(0u64, |mask, part| mask | part.size);
    if size_mask & 0x3ff != 0 {
        return Err(SpdError::Protocol(
            "partition table sizes are not multiples of 1024 bytes: the table may use 4K sectors (see partition_list_4k in spd_dump); refusing to validate the erase range".to_string(),
        ));
    }
    let range_start = u64::from(address);
    let range_end = range_start.checked_add(u64::from(size)).ok_or_else(|| {
        SpdError::Protocol("erase range overflows".to_string())
    })?;
    // Layout contiguo desde 0, con aritmética comprobada.
    let mut part_start: u64 = 0;
    let mut total: u64 = 0;
    for part in partitions {
        total = total.checked_add(part.size).ok_or_else(|| {
            SpdError::Protocol("partition table sizes overflow".to_string())
        })?;
        let part_end = part_start.checked_add(part.size).ok_or_else(|| {
            SpdError::Protocol("partition table sizes overflow".to_string())
        })?;
        if part_start < range_end && range_start < part_end {
            let name = part.name.to_ascii_lowercase();
            if SPD_CRITICAL_PARTITIONS.contains(&name.as_str()) {
                return Err(SpdError::Protocol(format!(
                    "erase range 0x{address:08x} (+{size} bytes) overlaps the bootloader partition '{}': refusing to erase the bootloader",
                    part.name
                )));
            }
        }
        part_start = part_end;
    }
    if range_start >= total || range_end > total {
        return Err(SpdError::Protocol(format!(
            "erase range 0x{address:08x} (+{size} bytes) is outside the partition table (total {total} bytes)"
        )));
    }
    Ok(())
}

/// Una sesión con un equipo Unisoc / Spreadtrum en modo descarga.
/// Guarda el transporte, el checksum de la fase actual y si el
/// transcode va activado. Solo una sesión a la vez por equipo.
pub struct SpdSession {
    transport: SpdTransport,
    checksum: ChecksumMode,
    transcode: bool,
    stage: SpdStage,
    version: Option<String>,
    /// ID del chip (de "CHIP ID = 0x..." en la versión que devuelve
    /// el equipo tras FDL1). None si la versión no lo trae. Ver chip.rs.
    chip_id: Option<u32>,
    timeout: Duration,
    /// Permite ignorar BSL_FLASH_CFG_ERROR (0xA4) tras END_DATA en
    /// write_flash(). Solo para FDLs de feature phone (SC6531E).
    /// Nace en false: sin confirmación de que el chip es ese, 0xA4
    /// es un error (ver set_ignore_flash_cfg_error).
    ignore_flash_cfg_error: bool,
}

// Sesión FDL: métodos de conexión y ajuste de la superficie del protocolo.
#[allow(dead_code)]
impl SpdSession {
    /// Conecta con el equipo: abre el transporte, hace CHECK_BAUD
    /// (espera "SPRD3") y CONNECT. Hay que llamarlo en cuanto aparece
    /// el 1782:4d00: el BootROM solo responde unos ~20 s.
    pub fn connect(info: &DeviceInfo) -> Result<Self, SpdError> {
        let transport = SpdTransport::open(info)?;
        let mut session = Self {
            transport,
            checksum: ChecksumMode::Xmodem,
            transcode: true,
            stage: SpdStage::BootRom,
            version: None,
            chip_id: None,
            timeout: SPD_DEFAULT_TIMEOUT,
            ignore_flash_cfg_error: false,
        };
        session.check_baud()?;
        session.send_connect()?;
        Ok(session)
    }

    /// Conecta con el primer equipo en modo descarga (1782:4d00).
    pub fn connect_first() -> Result<Self, SpdError> {
        let info = find_spreadtrum_download_info().ok_or_else(|| {
            SpdError::Protocol("no Spreadtrum download device (1782:4d00) found".to_string())
        })?;
        Self::connect(&info)
    }

    /// Versión que devolvió el equipo en el último handshake
    /// ("SPRD3" en BootROM, "Spreadtrum Boot Block version 1.1" en FDL1).
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// ID del chip ("CHIP ID = 0x...") que trajo la versión del último
    /// handshake tras FDL1. None si la versión no lo trae. Ver chip.rs:
    /// con el ID se derivan las direcciones base de RAM y firmware.
    pub fn chip_id(&self) -> Option<u32> {
        self.chip_id
    }

    /// En qué código está corriendo el equipo ahora mismo.
    pub fn stage(&self) -> SpdStage {
        self.stage
    }

    /// Si el transcode (escape HDLC) va activado.
    pub fn transcode(&self) -> bool {
        self.transcode
    }

    /// Cambia el timeout de las transferencias y de las respuestas.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Activa o desactiva el transcode solo en el lado del host.
    /// Para desactivarlo también en el dispositivo, usar
    /// disable_transcode() (manda BSL_CMD_DISABLE_TRANSCODE = 0x21
    /// y espera ACK; en el ejemplo del Tiger T310 de spd_dump se
    /// manda tras subir FDL2).
    pub fn set_transcode(&mut self, enabled: bool) {
        self.transcode = enabled;
    }

    /// Permite ignorar BSL_FLASH_CFG_ERROR (0xA4) tras END_DATA en
    /// write_flash(). Solo para FDLs de feature phone (SC6531E),
    /// donde END_DATA puede devolver 0xA4 aunque la escritura
    /// salió bien. Por defecto NO se ignora: sin confirmación de
    /// que el chip es ese, 0xA4 es un error (la escritura puede
    /// no haber caído y seguir con EXEC_DATA/RESET dejaría el
    /// equipo en mal estado).
    pub fn set_ignore_flash_cfg_error(&mut self, allow: bool) {
        self.ignore_flash_cfg_error = allow;
    }

    /// CHECK_BAUD: envía bytes 0x7E "pelados" y espera la versión.
    /// Reintenta unas veces: algunos chipsets necesitan varios envíos.
    /// Si el equipo ya está en FDL1/FDL2 (sesión de otro proceso, que
    /// sobrevive al salir), el checksum XMODEM falla y se prueba con el
    /// checksum FDL antes de rendirse.
    /// `burst`: bytes 0x7E por intento — spd_dump manda 1 en BootROM
    /// y 4 tras FDL1.
    fn check_baud(&mut self) -> Result<(), SpdError> {
        self.check_baud_burst(1)
    }

    fn check_baud_burst(&mut self, burst: usize) -> Result<(), SpdError> {
        let mut last_error: Option<SpdError> = None;
        for _ in 0..5 {
            self.transport
                .write_raw(&vec![HDLC_FLAG; burst], self.timeout)?;
            match self
                .transport
                .read_frame_deadline(Instant::now() + Duration::from_secs(1))
            {
                Ok(frame) => {
                    let packet = match decode_frame(&frame, self.checksum, self.transcode) {
                        Ok(packet) => packet,
                        Err(SpdError::Checksum) => {
                            let other = match self.checksum {
                                ChecksumMode::Xmodem => ChecksumMode::Fdl,
                                ChecksumMode::Fdl => ChecksumMode::Xmodem,
                            };
                            match decode_frame(&frame, other, self.transcode) {
                                Ok(packet) => {
                                    self.checksum = other;
                                    if other == ChecksumMode::Fdl {
                                        self.stage = SpdStage::Fdl1;
                                    }
                                    packet
                                }
                                // Antes este fallo abortaba los
                                // reintentos con `?`: un paquete
                                // corrupto no es motivo para rendirse.
                                Err(error) => {
                                    last_error = Some(error);
                                    std::thread::sleep(Duration::from_millis(200));
                                    continue;
                                }
                            }
                        }
                        Err(error) => {
                            last_error = Some(error);
                            std::thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                    };
                    let (code, data) = parse_packet(&packet)?;
                    if code != BSL_REP_VER {
                        return Err(SpdError::Protocol(format!(
                            "unexpected reply to CHECK_BAUD: 0x{code:04x}"
                        )));
                    }
                    let version = String::from_utf8_lossy(&data);
                    let version = version.trim_end_matches('\0').to_string();
                    self.chip_id = parse_chip_id(&version);
                    self.version = Some(version);
                    return Ok(());
                }
                Err(error) => {
                    last_error = Some(error);
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
        Err(last_error.unwrap_or(SpdError::Timeout))
    }

    /// CONNECT (0x00): espera ACK.
    fn send_connect(&mut self) -> Result<(), SpdError> {
        let reply = self.send_command(BSL_CMD_CONNECT, &[])?;
        self.expect_ack(&reply)
    }

    /// Envía un comando BSL y devuelve su respuesta.
    fn send_command(&mut self, command: u16, payload: &[u8]) -> Result<SpdReply, SpdError> {
        self.send_command_timeout(command, payload, self.timeout)
    }

    /// Como send_command(), con un timeout propio para la respuesta.
    fn send_command_timeout(
        &mut self,
        command: u16,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<SpdReply, SpdError> {
        let packet = build_packet(command, payload)?;
        let frame = encode_frame(&packet, self.checksum, self.transcode);
        self.transport.write_raw(&frame, timeout)?;
        let raw = self
            .transport
            .read_frame_deadline(Instant::now() + timeout)?;
        let decoded = decode_frame(&raw, self.checksum, self.transcode)?;
        let (code, data) = parse_packet(&decoded)?;
        Ok(SpdReply { code, data })
    }

    /// Comprueba que la respuesta es ACK (0x80).
    fn expect_ack(&self, reply: &SpdReply) -> Result<(), SpdError> {
        match reply.code {
            BSL_REP_ACK => Ok(()),
            BSL_REP_DOWN_SIZE_ERROR => Err(SpdError::Protocol(
                "device refused: DOWN_SIZE_ERROR (0x8a)".to_string(),
            )),
            code => Err(SpdError::Protocol(format!(
                "unexpected reply code 0x{code:04x}, expected ACK (0x80)"
            ))),
        }
    }

    /// Sube un cargador (FDL1 o FDL2) a RAM: START_DATA, MIDST_DATA en
    /// trozos y END_DATA. NO ejecuta: el EXEC_DATA lo manda cada
    /// llamador, porque FDL1 lo espera con ACK y FDL2 no (spd_dump).
    fn upload_loader_data(&mut self, data: &[u8], address: u32) -> Result<(), SpdError> {
        if data.is_empty() {
            return Err(SpdError::Protocol("empty loader image".to_string()));
        }
        let mut params = Vec::with_capacity(8);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let reply = self.send_command(BSL_CMD_START_DATA, &params)?;
        self.expect_ack(&reply)?;
        for chunk in data.chunks(FDL_CHUNK_SIZE) {
            let reply = self.send_command(BSL_CMD_MIDST_DATA, chunk)?;
            self.expect_ack(&reply)?;
        }
        let reply = self.send_command(BSL_CMD_END_DATA, &[])?;
        self.expect_ack(&reply)?;
        Ok(())
    }

    /// Sube FDL1 y espera a que el equipo se re-enumere: reabre el
    /// transporte, repite el handshake y cambia al checksum FDL.
    /// La dirección de carga depende del chipset (ver cabecera).
    pub fn upload_fdl1(&mut self, data: &[u8], address: u32) -> Result<(), SpdError> {
        if self.stage != SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "upload_fdl1 needs a BootROM session".to_string(),
            ));
        }
        self.upload_loader_data(data, address)?;
        // EXEC_DATA sin parámetros y esperando ACK, como spd_dump:
        // el BootROM arranca el código nada más recibirlo.
        let reply = self.send_command(BSL_CMD_EXEC_DATA, &[])?;
        self.expect_ack(&reply)?;
        self.reconnect_after_fdl1()?;
        Ok(())
    }

    /// Reabre el transporte tras ejecutar FDL1: el equipo desaparece
    /// del USB y vuelve a aparecer como 1782:4d00. Espera hasta 15 s.
    /// Primero se prueba el transporte ACTUAL: spd_dump nunca reabre
    /// (mismo handle, CHECK_BAUD inmediato tras EXEC) y el equipo no
    /// se desconecta a nivel USB al arrancar FDL1 (mismo VID/PID), así
    /// que reabrir mientras el transporte viejo sigue con la interfaz
    /// reclamada falla con "dispositivo ocupado" durante los 15 s.
    /// Solo si el transporte actual está muerto (el equipo sí se
    /// re-enumeró) se reabre el transporte, con el mismo plazo.
    fn reconnect_after_fdl1(&mut self) -> Result<(), SpdError> {
        std::thread::sleep(Duration::from_millis(500));
        let deadline = Instant::now() + Duration::from_secs(15);
        self.checksum = ChecksumMode::Fdl;
        self.stage = SpdStage::Fdl1;
        self.version = None;
        self.chip_id = None;
        // Mismo handle: ráfaga de 4 bytes 0x7E como spd_dump tras FDL1.
        match self.check_baud_burst(4) {
            Ok(()) if self.checksum == ChecksumMode::Fdl => {
                self.send_connect()?;
                return Ok(());
            }
            Ok(()) => {
                // El EXEC tuvo ACK pero el equipo sigue contestando
                // con el checksum del BootROM: FDL1 no arrancó.
                return Err(SpdError::Protocol(
                    "FDL1 did not start: device still answers with the BootROM checksum after EXEC"
                        .to_string(),
                ));
            }
            Err(_) => {
                // El transporte actual está muerto (el equipo sí se
                // re-enumeró): se reabre abajo, con el mismo plazo.
            }
        }
        let mut last_error: Option<SpdError> = None;
        loop {
            if let Some(info) = find_spreadtrum_download_info() {
                match SpdTransport::open(&info) {
                    Ok(transport) => {
                        self.transport = transport;
                        self.checksum = ChecksumMode::Fdl;
                        self.stage = SpdStage::Fdl1;
                        self.version = None;
                        self.chip_id = None;
                        self.check_baud()?;
                        self.send_connect()?;
                        return Ok(());
                    }
                    Err(error) => last_error = Some(error),
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err(last_error.unwrap_or_else(|| {
            SpdError::Protocol("FDL1 did not re-enumerate (1782:4d00) after EXEC".to_string())
        }))
    }

    /// Sube FDL2. Tras ejecutarlo NO hay que reconectar: se lee la
    /// respuesta que llegue (si llega) durante 15 s, se tolera
    /// cualquier cosa, y se verifica la sesión con CHANGE_BAUD.
    /// La dirección de carga depende del chipset (ver cabecera).
    pub fn upload_fdl2(&mut self, data: &[u8], address: u32) -> Result<(), SpdError> {
        if self.stage != SpdStage::Fdl1 {
            return Err(SpdError::WrongStage(
                "upload_fdl2 needs an FDL1 session".to_string(),
            ));
        }
        self.upload_loader_data(data, address)?;
        // EXEC_DATA sin parámetros (spd_dump): la respuesta es
        // obligatoria en 15 s y solo vale ACK o
        // BSL_REP_INCOMPATIBLE_PARTITION (0x96, que FDL2 devuelve
        // siempre, está cableado); cualquier otro código o el
        // timeout es error. Antes se descartaba la respuesta con
        // `let _ =` y CHANGE_BAUD podía dar ACK contra un FDL1 que
        // no entiende los comandos siguientes, dejando stage en Fdl2.
        let packet = build_packet(BSL_CMD_EXEC_DATA, &[])?;
        let frame = encode_frame(&packet, self.checksum, self.transcode);
        self.transport.write_raw(&frame, self.timeout)?;
        let raw = self
            .transport
            .read_frame_deadline(Instant::now() + Duration::from_secs(15))?;
        let decoded = decode_frame(&raw, self.checksum, self.transcode)?;
        let (code, _data) = parse_packet(&decoded)?;
        match code {
            BSL_REP_ACK | BSL_REP_INCOMPATIBLE_PARTITION => {}
            code => {
                return Err(SpdError::Protocol(format!(
                    "unexpected reply to FDL2 EXEC_DATA: 0x{code:04x} (expected ACK or INCOMPATIBLE_PARTITION)"
                )));
            }
        }
        self.change_baud(FDL_DEFAULT_BAUD)?;
        self.stage = SpdStage::Fdl2;
        Ok(())
    }

    /// KEEP_CHARGE: pide al equipo que siga cargando mientras FDL está
    /// activo. En spd_dump es opt-in y se manda tras el CONNECT
    /// posterior a FDL1. Espera ACK.
    pub fn keep_charge(&mut self) -> Result<(), SpdError> {
        let reply = self.send_command(BSL_CMD_KEEP_CHARGE, &[])?;
        self.expect_ack(&reply)
    }

    /// DISABLE_TRANSCODE: desactiva el escape HDLC en el dispositivo
    /// y en el host (en el ejemplo del Tiger T310 de spd_dump se manda
    /// tras subir FDL2, antes de listar particiones). Espera ACK.
    pub fn disable_transcode(&mut self) -> Result<(), SpdError> {
        let reply = self.send_command(BSL_CMD_DISABLE_TRANSCODE, &[])?;
        self.expect_ack(&reply)?;
        self.transcode = false;
        Ok(())
    }

    /// CHANGE_BAUD: pide al equipo que cambie la velocidad serie.
    /// Por USB no cambia la velocidad de transferencia, pero FDL2 lo
    /// usa como prueba de vida: si responde ACK, la sesión va bien.
    pub fn change_baud(&mut self, baud: u32) -> Result<(), SpdError> {
        let reply = self.send_command(BSL_CMD_CHANGE_BAUD, &baud.to_be_bytes())?;
        self.expect_ack(&reply)
    }

    /// Lee flash por dirección: `address` es la base o el ID de
    /// partición (por ejemplo 0x80000003 para leer flash en crudo en
    /// feature phones, o el ID de la partición en smartphones),
    /// `offset` es el desplazamiento dentro de esa zona y `length` el
    /// número de bytes. Lee en trozos de 1024 bytes. Necesita FDL1 o
    /// FDL2 corriendo; el BootROM solo no sabe leer flash.
    ///
    /// Semántica de longitud como spd_dump (read_flash): si el equipo
    /// devuelve MÁS bytes de los pedidos es error fatal ("unexpected
    /// length"); si devuelve MENOS, se acepta la lectura parcial y se
    /// para (el llamador recibe los bytes leídos, que pueden ser menos
    /// que `length`). Un llamador que necesite la longitud exacta
    /// (backup antes de escribir/borrar) debe comprobarla él mismo.
    pub fn read_flash(
        &mut self,
        address: u32,
        offset: u32,
        length: usize,
    ) -> Result<Vec<u8>, SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "read_flash needs FDL1 or FDL2 running".to_string(),
            ));
        }
        let mut out = Vec::with_capacity(length.min(1 << 20));
        let mut remaining = length;
        let mut current_offset = offset;
        while remaining > 0 {
            let chunk_len = remaining.min(READ_CHUNK_SIZE);
            let mut params = Vec::with_capacity(12);
            params.extend_from_slice(&address.to_be_bytes());
            params.extend_from_slice(&(chunk_len as u32).to_be_bytes());
            params.extend_from_slice(&current_offset.to_be_bytes());
            let reply = self.send_command(BSL_CMD_READ_FLASH, &params)?;
            if reply.code != BSL_REP_READ_FLASH {
                return Err(SpdError::Protocol(format!(
                    "unexpected reply to READ_FLASH: 0x{:04x}",
                    reply.code
                )));
            }
            if reply.data.len() > chunk_len {
                return Err(SpdError::Protocol(format!(
                    "unexpected READ_FLASH length: got {} bytes, asked {}",
                    reply.data.len(),
                    chunk_len
                )));
            }
            let nread = reply.data.len();
            out.extend_from_slice(&reply.data);
            current_offset = current_offset.checked_add(nread as u32).ok_or_else(|| {
                SpdError::Protocol("READ_FLASH offset overflow".to_string())
            })?;
            remaining -= nread;
            if nread < chunk_len {
                // Lectura parcial: spd_dump para aquí y devuelve lo
                // leído, en vez de dar error.
                break;
            }
        }
        Ok(out)
    }

    /// Escribe flash por dirección con START_DATA / MIDST_DATA /
    /// END_DATA. En FDL2, START_DATA borra antes la zona destino
    /// (partición), así que no hace falta borrar por separado.
    /// En feature phones la dirección tiene que estar en el rango
    /// donde el chip mapea la flash (0x10000000 en SC6531E).
    /// Escribir vía FDL1 no está verificado: en spd_dump todas las
    /// operaciones de flash corren tras subir FDL2, y el borrado
    /// previo a escribir es comportamiento de FDL2.
    /// No verifica lo escrito: el llamador debe leer de vuelta y
    /// comparar. Operación destructiva, úsala con cuidado.
    /// No hay límite de tamaño que validar aquí: el tamaño de la
    /// flash no se conoce en esta sesión (no hay tabla de
    /// particiones por dirección), así que el llamador debe
    /// comprobar que la dirección y el tamaño caben en su zona.
    pub fn write_flash(&mut self, address: u32, data: &[u8]) -> Result<(), SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "write_flash needs FDL1 or FDL2 running".to_string(),
            ));
        }
        if data.is_empty() {
            return Err(SpdError::Protocol("empty write".to_string()));
        }
        let mut params = Vec::with_capacity(8);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let reply = self.send_command(BSL_CMD_START_DATA, &params)?;
        self.expect_ack(&reply)?;
        // Cada trozo puede tardar hasta 15 s en FDL2.
        for chunk in data.chunks(WRITE_CHUNK_SIZE) {
            let reply =
                self.send_command_timeout(BSL_CMD_MIDST_DATA, chunk, Duration::from_secs(15))?;
            self.expect_ack(&reply)?;
        }
        let reply = self.send_command_timeout(BSL_CMD_END_DATA, &[], Duration::from_secs(15))?;
        match reply.code {
            BSL_REP_ACK => Ok(()),
            BSL_FLASH_CFG_ERROR => {
                if self.ignore_flash_cfg_error {
                    // Solo FDLs de feature phone (ver
                    // set_ignore_flash_cfg_error): END_DATA puede
                    // devolver 0xa4 aunque la escritura salió bien.
                    Ok(())
                } else {
                    Err(SpdError::Protocol(
                        "END_DATA returned BSL_FLASH_CFG_ERROR (0x00a4): flash config rejected, write may not have landed".to_string(),
                    ))
                }
            }
            code => Err(SpdError::Protocol(format!(
                "unexpected reply to END_DATA: 0x{code:04x}"
            ))),
        }
    }

    /// Borra una zona de flash por dirección y tamaño.
    ///
    /// Comando BSL_CMD_ERASE_FLASH = 0x0A (spd_cmd.h, "Erase an area
    /// of flash"; la cabecera de ese fichero lo documenta como
    /// BSL_ERASE_FLASH(u32 addr, u32 size)); payload dirección +
    /// tamaño en big-endian, igual que READ_FLASH y START_DATA.
    /// Respuesta esperada: ACK (0x80), la regla general del protocolo
    /// (Opus: casi todos los comandos devuelven ACK; solo la lectura
    /// de flash tiene código propio, 0x93). Un rechazo llega como
    /// DOWN_SIZE_ERROR (0x8A) y expect_ack() lo convierte en error.
    /// Necesita FDL1 o FDL2 corriendo; el BootROM no borra flash.
    /// La dirección es la misma que en read_flash(): un ID de
    /// partición (p. ej. 0x80000003 en feature phones) o la dirección
    /// donde el chip mapea la flash (0x10000000 en SC6531E). El
    /// borrado por NOMBRE de partición no está implementado: spd_dump
    /// lo resuelve por nombre, pero el formato del payload con el
    /// nombre no se verificó (spd_cmd.h solo documenta la forma por
    /// dirección); para borrar por nombre, primero partition_list()
    /// y luego erase() con la dirección y el tamaño que correspondan.
    /// Operación destructiva. Sin verificación de
    /// readback en este módulo: el ACK es la confirmación del equipo,
    /// y el llamador debe leer de vuelta la zona para confirmar el
    /// borrado. El timeout de 30 s es conservador (borrar una zona
    /// grande tarda segundos) y no está verificado en hardware:
    /// es lo primero que hay que ajustar en la prueba real.
    /// Primitiva sin guardas: los flujos de consola y GUI usan
    /// erase_guarded() (validación contra la tabla, backup .bak y
    /// readback a cero); esta función solo manda ERASE_FLASH.
    pub fn erase(&mut self, address: u32, size: u32) -> Result<(), SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "erase needs FDL1 or FDL2 running".to_string(),
            ));
        }
        if size == 0 {
            return Err(SpdError::Protocol("erase size is zero".to_string()));
        }
        let mut params = Vec::with_capacity(8);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&size.to_be_bytes());
        let reply =
            self.send_command_timeout(BSL_CMD_ERASE_FLASH, &params, Duration::from_secs(30))?;
        self.expect_ack(&reply)
    }

    /// Borra una partición por NOMBRE, como spd_dump
    /// (erase_partition): selecciona la partición con
    /// select_partition(nombre, 0, 0, ERASE_FLASH) y espera ACK.
    /// Es la vía que usa spd_dump para borrar por nombre; la vía por
    /// dirección (erase()) necesita resolver antes el nombre a
    /// dirección/tamaño con la tabla. Sin las guardas de
    /// erase_guarded(): sin validación contra la tabla, sin backup y
    /// sin readback — el llamador debe respaldar antes si hace falta.
    /// Operación destructiva. Necesita FDL1 o FDL2 corriendo.
    pub fn erase_partition_by_name(&mut self, name: &str) -> Result<(), SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "erase_partition_by_name needs FDL1 or FDL2 running".to_string(),
            ));
        }
        let packet = select_partition_packet(name, 0, false, BSL_CMD_ERASE_FLASH)?;
        let frame = encode_frame(&packet, self.checksum, self.transcode);
        self.transport.write_raw(&frame, self.timeout)?;
        let raw = self
            .transport
            .read_frame_deadline(Instant::now() + self.timeout)?;
        let decoded = decode_frame(&raw, self.checksum, self.transcode)?;
        let (code, _data) = parse_packet(&decoded)?;
        match code {
            BSL_REP_ACK => Ok(()),
            BSL_REP_DOWN_SIZE_ERROR => Err(SpdError::Protocol(
                "device refused: DOWN_SIZE_ERROR (0x8a)".to_string(),
            )),
            code => Err(SpdError::Protocol(format!(
                "unexpected reply to erase partition '{name}': 0x{code:04x}"
            ))),
        }
    }

    /// Ruta del backup de un borrado: en el directorio actual,
    /// `spd_erase_0x{address:08x}_{size}.bak`, misma convención que
    /// spd_write (`<fichero>.bak` junto al fichero). El borrado no
    /// tiene fichero de origen, así que el nombre se deriva de la
    /// zona borrada.
    pub fn erase_backup_path(address: u32, size: u32) -> PathBuf {
        PathBuf::from(format!("spd_erase_0x{address:08x}_{size}.bak"))
    }

    /// Borra una zona de flash con las tres guardas del TOP 10
    /// ítem 2: valida el rango contra la tabla de particiones,
    /// respalda la zona antes de borrar y verifica con readback que
    /// quedó a cero o a 0xFF (flash borrada).
    ///
    /// 1. Lee la tabla con partition_list() y valida dirección y
    ///    tamaño con validate_erase_range(): rechaza el bootloader
    ///    (splloader/uboot) y los rangos fuera de tabla. Sin tabla
    ///    no hay borrado (fail-closed).
    /// 2. Lee la zona por trozos de 1 MiB y la guarda en
    ///    `backup_path` (misma convención que spd_write:
    ///    `<...>.bak`); si la lectura o la escritura del backup
    ///    falla, no se borra nada.
    /// 3. Borra con erase().
    /// 4. Relee la zona por trozos y exige que esté toda a cero: si
    ///    no lo está, o si el readback falla, devuelve error (el
    ///    borrado ya se mandó: el mensaje dice que hay que
    ///    restaurar el backup antes de reiniciar).
    ///
    /// Devuelve los bytes respaldados. El backup
    /// puede pesar lo mismo que la zona borrada: hace falta ese
    /// espacio libre en disco.
    pub fn erase_guarded(
        &mut self,
        address: u32,
        size: u32,
        backup_path: &Path,
    ) -> Result<u64, SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "erase needs FDL1 or FDL2 running".to_string(),
            ));
        }
        let partitions = self.partition_list()?;
        validate_erase_range(address, size, &partitions)?;
        // Backup por trozos (fail-closed): si no se puede leer la
        // zona o guardar la copia, no se borra nada. read_flash()
        // puede devolver una lectura parcial (spd_dump): aquí la
        // longitud exacta es obligatoria, o el backup quedaría corto.
        let mut backup_file = File::create(backup_path).map_err(|error| {
            SpdError::Protocol(format!(
                "could not save backup {}: {error}",
                backup_path.display()
            ))
        })?;
        let mut done: u64 = 0;
        while done < u64::from(size) {
            let chunk = (u64::from(size) - done).min(ERASE_IO_CHUNK as u64);
            let offset = u32::try_from(done).map_err(|_| {
                SpdError::Protocol("erase offset does not fit in u32".to_string())
            })?;
            let data = self
                .read_flash(address, offset, chunk as usize)
                .map_err(|error| {
                    SpdError::Protocol(format!(
                        "backup read failed, nothing erased: {error}"
                    ))
                })?;
            if data.len() as u64 != chunk {
                return Err(SpdError::Protocol(format!(
                    "backup read is short: got {} of {} bytes, nothing erased",
                    data.len(),
                    chunk
                )));
            }
            backup_file.write_all(&data).map_err(|error| {
                SpdError::Protocol(format!(
                    "could not save backup {}: {error}",
                    backup_path.display()
                ))
            })?;
            done += chunk;
        }
        self.erase(address, size).map_err(|error| {
            SpdError::Protocol(format!(
                "erase failed: {error}; the backup is at {}",
                backup_path.display()
            ))
        })?;
        // Readback por trozos: la zona borrada tiene que estar a
        // cero o a 0xFF (la flash NAND/NOR borrada lee 0xFF, no
        // 0x00; spd_dump no verifica el borrado). Si no lo está, el
        // borrado ya se mandó: error real (no aviso) y el mensaje
        // pide restaurar el backup antes de reiniciar.
        let mut done: u64 = 0;
        while done < u64::from(size) {
            let chunk = (u64::from(size) - done).min(ERASE_IO_CHUNK as u64);
            let offset = u32::try_from(done).map_err(|_| {
                SpdError::Protocol("erase offset does not fit in u32".to_string())
            })?;
            let data = self
                .read_flash(address, offset, chunk as usize)
                .map_err(|error| {
                    SpdError::Protocol(format!(
                        "erase sent, but the readback failed: {error}; restore the backup at {} if the erase did not land",
                        backup_path.display()
                    ))
                })?;
            if data.len() as u64 != chunk {
                return Err(SpdError::Protocol(format!(
                    "erase sent, but the readback is short: got {} of {} bytes; restore the backup at {} before rebooting",
                    data.len(),
                    chunk,
                    backup_path.display()
                )));
            }
            if data.iter().any(|byte| *byte != 0 && *byte != 0xff) {
                return Err(SpdError::Protocol(format!(
                    "erase sent, but the readback is NOT all zeros or all 0xFF: the erase may not have landed; restore the backup at {} before rebooting",
                    backup_path.display()
                )));
            }
            done += chunk;
        }
        Ok(u64::from(size))
    }

    /// Devuelve la tabla de particiones que anuncia FDL2.
    ///
    /// Comando BSL_CMD_READ_PARTITION = 0x2D (spd_cmd.h, "Partition
    /// list"), enviado sin parámetros, como en spd_dump (diff del
    /// commit 6ba15ed: encode_msg(BSL_CMD_READ_PARTITION, NULL, 0)).
    /// Respuesta esperada: BSL_REP_READ_PARTITION = 0xBA (spd_cmd.h),
    /// con la tabla en crudo como payload; cada entrada se desmonta
    /// con parse_partition_table() (nombre UTF-16LE de 36 unidades +
    /// tamaño u32 LE en 0x48, stride 0x4c). Necesita FDL1 o FDL2
    /// corriendo; en la práctica es FDL2 quien contesta la tabla.
    /// Es solo lectura. Ojo con la unidad del
    /// tamaño: en la mayoría de equipos el campo es en bytes, pero
    /// hay tablas que usan sectores de 4K (spd_dump tiene el comando
    /// partition_list_4k para esos casos y avisa "Wrong unit size");
    /// si los tamaños salen sospechosamente pequeños o no múltiplos
    /// de 1024, no fiarse de la tabla sin contrastarla con la GPT.
    /// El timeout de 15 s es conservador y no está verificado en
    /// hardware.
    pub fn partition_list(&mut self) -> Result<Vec<PartitionInfo>, SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "partition_list needs FDL1 or FDL2 running".to_string(),
            ));
        }
        let reply =
            self.send_command_timeout(BSL_CMD_READ_PARTITION, &[], Duration::from_secs(15))?;
        match reply.code {
            BSL_REP_READ_PARTITION => Ok(parse_partition_table(&reply.data)),
            BSL_REP_DOWN_SIZE_ERROR => Err(SpdError::Protocol(
                "device refused: DOWN_SIZE_ERROR (0x8a)".to_string(),
            )),
            code => Err(SpdError::Protocol(format!(
                "unexpected reply to READ_PARTITION: 0x{code:04x}"
            ))),
        }
    }

    /// Reinicia el equipo al modo normal (NORMAL_RESET). El equipo
    /// puede reiniciarse antes de responder: si no llega el ACK en
    /// 2 s, o si se desconecta, se da por bueno igualmente.
    pub fn reset(&mut self) -> Result<(), SpdError> {
        let packet = build_packet(BSL_CMD_NORMAL_RESET, &[])?;
        let frame = encode_frame(&packet, self.checksum, self.transcode);
        self.transport.write_raw(&frame, self.timeout)?;
        match self
            .transport
            .read_frame_deadline(Instant::now() + Duration::from_secs(2))
        {
            Ok(raw) => {
                let decoded = decode_frame(&raw, self.checksum, self.transcode)?;
                let (code, _data) = parse_packet(&decoded)?;
                if code == BSL_REP_ACK {
                    Ok(())
                } else {
                    Err(SpdError::Protocol(format!(
                        "unexpected reply to NORMAL_RESET: 0x{code:04x}"
                    )))
                }
            }
            Err(SpdError::Timeout) => Ok(()),
            Err(SpdError::Transfer(TransferError::Disconnected)) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// True si el dispositivo es Spreadtrum / Unisoc (cualquier PID).
// Detección de equipo Spreadtrum por VID: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn is_spreadtrum_device(device: &UsbDevice) -> bool {
    device.vendor_id == SPD_VENDOR_ID
}

/// True si el dispositivo está en modo descarga (BootROM / FDL).
// Detección del modo descarga SPD: se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn is_spreadtrum_download_mode(device: &UsbDevice) -> bool {
    device.vendor_id == SPD_VENDOR_ID && device.product_id == SPD_DOWNLOAD_PRODUCT_ID
}

/// Busca el DeviceInfo del primer equipo en modo descarga (1782:4d00).
pub fn find_spreadtrum_download_info() -> Option<DeviceInfo> {
    match nusb::list_devices().wait() {
        Ok(mut list) => list.find(|info| {
            info.vendor_id() == SPD_VENDOR_ID && info.product_id() == SPD_DOWNLOAD_PRODUCT_ID
        }),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Construye una entrada de tabla sintética con el layout de
    /// parse_partition_table (nombre UTF-16LE de 36 unidades +
    /// tamaño u32 LE en 0x48, stride 0x4c, sin palabra alta).
    fn table_entry_bytes(name: &str, size: u64) -> Vec<u8> {
        let mut entry = vec![0u8; PARTITION_ENTRY_SIZE];
        for (i, unit) in name.encode_utf16().enumerate() {
            entry[i * 2..i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        entry[0x48..0x4c].copy_from_slice(&(size as u32).to_le_bytes());
        entry
    }

    /// Tabla sintética, pasada por el parser real:
    /// splloader [0, 0x10000), uboot [0x10000, 0x30000),
    /// boot [0x30000, 0x2030000), system [0x2030000, 0x82030000),
    /// userdata [0x82030000, 0x92300000). Total 0x92300000.
    fn test_partitions() -> Vec<PartitionInfo> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("uboot", 0x20000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x2000000));
        raw.extend_from_slice(&table_entry_bytes("system", 0x80000000));
        raw.extend_from_slice(&table_entry_bytes("userdata", 0x10000000));
        parse_partition_table(&raw)
    }

    /// Mensaje del error Protocol, o pánico si no era ese error.
    fn protocol_message(result: Result<(), SpdError>) -> String {
        match result {
            Ok(()) => panic!("expected an error"),
            Err(SpdError::Protocol(message)) => message,
            Err(other) => panic!("expected a Protocol error, got {other:?}"),
        }
    }

    #[test]
    fn parse_partition_table_reads_names_and_sizes() {
        let parts = test_partitions();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0].name, "splloader");
        assert_eq!(parts[0].size, 0x10000);
        assert_eq!(parts[2].name, "boot");
        assert_eq!(parts[2].size, 0x2000000);
        // El formato 0x4c no tiene palabra alta: el tamaño es solo
        // el u32 de 0x48 (las particiones > 4 GiB llegan truncadas).
        assert_eq!(parts[4].name, "userdata");
        assert_eq!(parts[4].size, 0x10000000);
    }

    #[test]
    fn parse_partition_table_ignores_bytes_after_0x48() {
        // Regresión del stride 0x50: con el formato viejo, los
        // primeros bytes UTF-16LE del nombre de la entrada siguiente
        // se leían como "palabra alta" del tamaño y la segunda
        // entrada en adelante salía con tamaños astronómicos.
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("boot", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("system", 0x20000));
        let parts = parse_partition_table(&raw);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].size, 0x10000);
        assert_eq!(parts[1].name, "system");
        assert_eq!(parts[1].size, 0x20000);
    }

    #[test]
    fn validate_accepts_range_inside_one_partition() {
        let parts = test_partitions();
        validate_erase_range(0x30000, 0x1000, &parts).expect("range inside boot must pass");
    }

    #[test]
    fn validate_accepts_range_spanning_non_critical_partitions() {
        // De boot a system: cruza el límite, pero ninguna de las dos
        // es crítica, así que se acepta.
        let parts = test_partitions();
        validate_erase_range(0x2000000, 0x5000000, &parts)
            .expect("range across boot+system must pass");
    }

    #[test]
    fn validate_accepts_range_ending_exactly_at_table_end() {
        // Tabla con total 0x82030000 (cabe en u32): el rango que
        // termina justo en el final de la tabla es válido.
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("uboot", 0x20000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x2000000));
        raw.extend_from_slice(&table_entry_bytes("system", 0x80000000));
        let parts = parse_partition_table(&raw);
        validate_erase_range(0x8202f000, 0x1000, &parts)
            .expect("range ending exactly at the table end must pass");
    }

    #[test]
    fn validate_rejects_range_overlapping_splloader() {
        let parts = test_partitions();
        let message = protocol_message(validate_erase_range(0, 0x1000, &parts));
        assert!(message.contains("splloader"), "{message}");
        assert!(message.contains("bootloader"), "{message}");
    }

    #[test]
    fn validate_rejects_range_extending_into_uboot() {
        // Empieza dentro de uboot y se derrama en boot.
        let parts = test_partitions();
        let message = protocol_message(validate_erase_range(0x2f000, 0x2000, &parts));
        assert!(message.contains("uboot"), "{message}");
    }

    #[test]
    fn validate_rejects_critical_name_case_insensitively() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("UBOOT", 0x20000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x1000000));
        let parts = parse_partition_table(&raw);
        let message = protocol_message(validate_erase_range(0x10000, 0x1000, &parts));
        assert!(message.contains("UBOOT"), "{message}");
    }

    #[test]
    fn validate_rejects_range_starting_at_table_end() {
        // Tabla pequeña (total 0x1030000): la dirección justo en el
        // final de la tabla ya está fuera.
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("uboot", 0x20000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x1000000));
        let parts = parse_partition_table(&raw);
        let message = protocol_message(validate_erase_range(0x1030000, 0x1000, &parts));
        assert!(message.contains("outside the partition table"), "{message}");
    }

    #[test]
    fn validate_rejects_range_extending_past_table_end() {
        // Tabla con total 0x82030000: el rango se derrama 0x1000
        // más allá del final.
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("uboot", 0x20000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x2000000));
        raw.extend_from_slice(&table_entry_bytes("system", 0x80000000));
        let parts = parse_partition_table(&raw);
        let message = protocol_message(validate_erase_range(0x8202f000, 0x2000, &parts));
        assert!(message.contains("outside the partition table"), "{message}");
    }

    #[test]
    fn validate_rejects_zero_size() {
        let parts = test_partitions();
        let message = protocol_message(validate_erase_range(0x30000, 0, &parts));
        assert!(message.contains("zero"), "{message}");
    }

    #[test]
    fn validate_rejects_empty_table() {
        let message = protocol_message(validate_erase_range(0x30000, 0x1000, &[]));
        assert!(message.contains("empty"), "{message}");
    }

    #[test]
    fn validate_rejects_non_1024_multiple_sizes() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x100001));
        let parts = parse_partition_table(&raw);
        let message = protocol_message(validate_erase_range(0x10000, 0x1000, &parts));
        assert!(message.contains("4K"), "{message}");
    }

    #[test]
    fn validate_uses_checked_range_arithmetic() {
        // Tabla pequeña (total 0x1030000). En u32, 0xffff0000 +
        // 0x20000 envuelve a 0x10000 (dentro de uboot): con
        // aritmética u32 el rechazo sería por bootloader; con u64
        // el rango termina en 0x1_0001_0000, fuera de tabla.
        let mut raw = Vec::new();
        raw.extend_from_slice(&table_entry_bytes("splloader", 0x10000));
        raw.extend_from_slice(&table_entry_bytes("uboot", 0x20000));
        raw.extend_from_slice(&table_entry_bytes("boot", 0x1000000));
        let parts = parse_partition_table(&raw);
        let message = protocol_message(validate_erase_range(0xffff0000, 0x20000, &parts));
        assert!(message.contains("outside the partition table"), "{message}");
    }

    #[test]
    fn erase_backup_path_uses_address_and_size() {
        assert_eq!(
            SpdSession::erase_backup_path(0x1234, 5678),
            PathBuf::from("spd_erase_0x00001234_5678.bak")
        );
    }

    #[test]
    fn select_partition_packet_layout_matches_spd_dump() {
        // Nombre UTF-16LE de 36 unidades + tamaño u32 LE: 76 bytes
        // en modo 32 bits (spd_dump select_partition).
        let packet = select_partition_packet("system", 0x1234, false, BSL_CMD_ERASE_FLASH)
            .expect("packet");
        assert_eq!(packet.len(), 4 + 76);
        assert_eq!(&packet[4..6], b"s\0");
        assert_eq!(&packet[4 + 72..4 + 76], 0x1234u32.to_le_bytes());
        // Modo 64 bits: palabra alta + 8 ceros, 88 bytes.
        let packet64 =
            select_partition_packet("system", 0x1_0000_1234, true, BSL_CMD_ERASE_FLASH)
                .expect("packet64");
        assert_eq!(packet64.len(), 4 + 88);
        assert_eq!(&packet64[4 + 72..4 + 76], 0x1234u32.to_le_bytes());
        assert_eq!(&packet64[4 + 76..4 + 80], 1u32.to_le_bytes());
        assert_eq!(&packet64[4 + 80..4 + 88], [0u8; 8]);
    }

    #[test]
    fn select_partition_packet_rejects_bad_names() {
        let long = "a".repeat(36);
        assert!(select_partition_packet(&long, 0, false, BSL_CMD_ERASE_FLASH).is_err());
        assert!(select_partition_packet("", 0, false, BSL_CMD_ERASE_FLASH).is_err());
        assert!(select_partition_packet("sístem", 0, false, BSL_CMD_ERASE_FLASH).is_err());
        // 35 caracteres sí caben (la unidad 36 es el terminador).
        let max = "a".repeat(35);
        assert!(select_partition_packet(&max, 0, false, BSL_CMD_ERASE_FLASH).is_ok());
    }
}
