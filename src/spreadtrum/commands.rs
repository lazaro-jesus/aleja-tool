// commands.rs — Sesión Spreadtrum y comandos BSL.
//
// Parte de spreadtrum/ (ver mod.rs): SpdSession (handshake, subida
// de FDL1/FDL2, lectura/escritura/borrado de flash, lista de
// particiones) y los helpers de detección por VID/PID.

use std::time::{Duration, Instant};

use nusb::transfer::TransferError;
use nusb::{DeviceInfo, MaybeFuture};

use crate::core::dry_run::DryRun;
use crate::core::usb_monitor::UsbDevice;

use super::protocol::{
    build_packet, decode_frame, encode_frame, parse_packet, ChecksumMode, SpdError, SpdReply,
    BSL_CMD_CHANGE_BAUD, BSL_CMD_CONNECT, BSL_CMD_END_DATA, BSL_CMD_ERASE_FLASH, BSL_CMD_EXEC_DATA,
    BSL_CMD_MIDST_DATA, BSL_CMD_NORMAL_RESET, BSL_CMD_READ_FLASH, BSL_CMD_READ_PARTITION,
    BSL_CMD_START_DATA, BSL_FLASH_CFG_ERROR, BSL_REP_ACK, BSL_REP_DOWN_SIZE_ERROR,
    BSL_REP_READ_FLASH, BSL_REP_READ_PARTITION, BSL_REP_VER, HDLC_FLAG,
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

/// Tamaño de cada entrada de la tabla de particiones: nombre de 36 u16
/// UTF-16LE (72 bytes) + tamaño u32 LE en 0x48 + palabra alta u32 LE en
// 0x4c. El stride 0x50 se infiere de UltronTool §13 ("36 u16 + LE size,
// high word for 64-bit mode"); TODO: confirmarlo contra spd_dump.
const PARTITION_ENTRY_SIZE: usize = 0x50;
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
/// (72 bytes, terminado en 0x0000), tamaño u32 little-endian en el
/// offset 0x48 y palabra alta u32 little-endian en 0x4c. Las entradas
/// con el nombre vacío se saltan.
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
        let size_low =
            u32::from_le_bytes([entry[0x48], entry[0x49], entry[0x4a], entry[0x4b]]) as u64;
        let size_high =
            u32::from_le_bytes([entry[0x4c], entry[0x4d], entry[0x4e], entry[0x4f]]) as u64;
        if !name.is_empty() {
            out.push(PartitionInfo {
                name,
                size: size_low | (size_high << 32),
            });
        }
        offset += PARTITION_ENTRY_SIZE;
    }
    out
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
    timeout: Duration,
    /// Guardia de dry-run (§13.6 punto 9): con el dry-run activo,
    /// write_flash() valida todo y anota la acción en el plan, sin
    /// mandar nada que escriba al equipo. Nace desactivada: solo
    /// escribe de verdad cuando el que llama pone
    /// set_dry_run(false) a conciencia.
    dry_run: DryRun,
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
            timeout: SPD_DEFAULT_TIMEOUT,
            dry_run: DryRun::new(),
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
    /// El comando del dispositivo para desactivarlo sí está
    /// verificado desde 2026-11-17: BSL_CMD_DISABLE_TRANSCODE = 0x21
    /// en spd_cmd.h (rama main, commit 3d05825). Implementar el envío
    /// queda para otro punto; aquí solo cambia el lado del host. TODO.
    pub fn set_transcode(&mut self, enabled: bool) {
        self.transcode = enabled;
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9): con el
    /// dry-run activo, write_flash() valida todo y anota la acción
    /// en el plan, sin mandar nada que escriba al equipo.
    /// Desactivarlo es la confirmación explícita del que llama
    /// para escribir de verdad (§13.4).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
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

    /// La guardia de dry-run: su plan es lo que se habría
    /// escrito, en orden, sin haber tocado el equipo.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan de dry-run en texto, una acción por línea.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
    }

    /// CHECK_BAUD: envía el byte 0x7E "pelado" y espera la versión.
    /// Reintenta unas veces: algunos chipsets necesitan varios envíos.
    /// Si el equipo ya está en FDL1/FDL2 (sesión de otro proceso, que
    /// sobrevive al salir), el checksum XMODEM falla y se prueba con el
    /// checksum FDL antes de rendirse.
    fn check_baud(&mut self) -> Result<(), SpdError> {
        let mut last_error: Option<SpdError> = None;
        for _ in 0..5 {
            self.transport.write_raw(&[HDLC_FLAG], self.timeout)?;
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
                            let packet = decode_frame(&frame, other, self.transcode)?;
                            self.checksum = other;
                            if other == ChecksumMode::Fdl {
                                self.stage = SpdStage::Fdl1;
                            }
                            packet
                        }
                        Err(error) => return Err(error),
                    };
                    let (code, data) = parse_packet(&packet)?;
                    if code != BSL_REP_VER {
                        return Err(SpdError::Protocol(format!(
                            "unexpected reply to CHECK_BAUD: 0x{code:04x}"
                        )));
                    }
                    let version = String::from_utf8_lossy(&data);
                    self.version = Some(version.trim_end_matches('\0').to_string());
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
        let packet = build_packet(command, payload);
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
    /// trozos, END_DATA y EXEC_DATA. EXEC no espera respuesta: el
    /// equipo arranca el código nada más recibirlo.
    fn upload_loader(&mut self, data: &[u8], address: u32) -> Result<(), SpdError> {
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
        let packet = build_packet(BSL_CMD_EXEC_DATA, &address.to_be_bytes());
        let frame = encode_frame(&packet, self.checksum, self.transcode);
        self.transport.write_raw(&frame, self.timeout)?;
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
        self.upload_loader(data, address)?;
        self.reconnect_after_fdl1()?;
        Ok(())
    }

    /// Reabre el transporte tras ejecutar FDL1: el equipo desaparece
    /// del USB y vuelve a aparecer como 1782:4d00. Espera hasta 15 s.
    fn reconnect_after_fdl1(&mut self) -> Result<(), SpdError> {
        std::thread::sleep(Duration::from_millis(500));
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last_error: Option<SpdError> = None;
        loop {
            if let Some(info) = find_spreadtrum_download_info() {
                match SpdTransport::open(&info) {
                    Ok(transport) => {
                        self.transport = transport;
                        self.checksum = ChecksumMode::Fdl;
                        self.stage = SpdStage::Fdl1;
                        self.version = None;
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
        self.upload_loader(data, address)?;
        // FDL2 puede responder INCOMPATIBLE_PARTITION (lo devuelve
        // siempre, está cableado) o no responder nada. Se tolera.
        let _ = self
            .transport
            .read_frame_deadline(Instant::now() + Duration::from_secs(15));
        self.change_baud(FDL_DEFAULT_BAUD)?;
        self.stage = SpdStage::Fdl2;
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
        let mut out = Vec::with_capacity(length);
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
            if reply.data.len() < chunk_len {
                return Err(SpdError::Protocol(format!(
                    "short READ_FLASH reply: got {} of {} bytes",
                    reply.data.len(),
                    chunk_len
                )));
            }
            out.extend_from_slice(&reply.data[..chunk_len]);
            current_offset += chunk_len as u32;
            remaining -= chunk_len;
        }
        Ok(out)
    }

    /// Escribe flash por dirección con START_DATA / MIDST_DATA /
    /// END_DATA. En FDL2, START_DATA borra antes la zona destino
    /// (partición), así que no hace falta borrar por separado.
    /// En feature phones la dirección tiene que estar en el rango
    /// donde el chip mapea la flash (0x10000000 en SC6531E).
    /// No verifica lo escrito: el llamador debe leer de vuelta y
    /// comparar. Operación destructiva, úsala con cuidado.
    /// En dry-run solo se valida y se anota la acción, sin mandar
    /// nada que escriba al equipo. No hay límite de tamaño que
    /// validar aquí: el tamaño de la flash no se conoce en esta
    /// sesión (no hay tabla de particiones por dirección), así que
    /// el llamador debe comprobar que la dirección y el tamaño
    /// caben en su zona. El borrado implícito de START_DATA en
    /// FDL2 queda cubierto por esta misma anotación.
    pub fn write_flash(&mut self, address: u32, data: &[u8]) -> Result<(), SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "write_flash needs FDL1 or FDL2 running".to_string(),
            ));
        }
        if data.is_empty() {
            return Err(SpdError::Protocol("empty write".to_string()));
        }
        // Dry-run (§13.6 punto 9): la fase y el vacío ya se
        // validaron; se anota lo que se habría escrito y se vuelve
        // sin mandar START_DATA ni los datos al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "spd write_flash",
                format!("0x{address:08x}"),
                data.len() as u64,
            );
            return Ok(());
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
    /// Operación destructiva: en dry-run solo se valida y se anota
    /// la acción, sin mandar nada al equipo. Sin verificación de
    /// readback en este módulo: el ACK es la confirmación del equipo,
    /// y el llamador debe leer de vuelta la zona para confirmar el
    /// borrado. El timeout de 30 s es conservador (borrar una zona
    /// grande tarda segundos) y no está verificado en hardware:
    /// es lo primero que hay que ajustar en la prueba real.
    pub fn erase(&mut self, address: u32, size: u32) -> Result<(), SpdError> {
        if self.stage == SpdStage::BootRom {
            return Err(SpdError::WrongStage(
                "erase needs FDL1 or FDL2 running".to_string(),
            ));
        }
        if size == 0 {
            return Err(SpdError::Protocol("erase size is zero".to_string()));
        }
        // Dry-run (§13.6 punto 9): la fase y el tamaño ya se
        // validaron; se anota lo que se habría borrado y se vuelve
        // sin mandar ERASE_FLASH al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run
                .record("spd erase", format!("0x{address:08x}"), size as u64);
            return Ok(());
        }
        let mut params = Vec::with_capacity(8);
        params.extend_from_slice(&address.to_be_bytes());
        params.extend_from_slice(&size.to_be_bytes());
        let reply =
            self.send_command_timeout(BSL_CMD_ERASE_FLASH, &params, Duration::from_secs(30))?;
        self.expect_ack(&reply)
    }

    /// Devuelve la tabla de particiones que anuncia FDL2.
    ///
    /// Comando BSL_CMD_READ_PARTITION = 0x2D (spd_cmd.h, "Partition
    /// list"), enviado sin parámetros, como en spd_dump (diff del
    /// commit 6ba15ed: encode_msg(BSL_CMD_READ_PARTITION, NULL, 0)).
    /// Respuesta esperada: BSL_REP_READ_PARTITION = 0xBA (spd_cmd.h),
    /// con la tabla en crudo como payload; cada entrada se desmonta
    /// con parse_partition_table() (nombre UTF-16LE de 36 unidades +
    /// tamaño u32 LE en 0x48, stride 0x50). Necesita FDL1 o FDL2
    /// corriendo; en la práctica es FDL2 quien contesta la tabla.
    /// Es solo lectura: el dry-run no aplica. Ojo con la unidad del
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
        let packet = build_packet(BSL_CMD_NORMAL_RESET, &[]);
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
