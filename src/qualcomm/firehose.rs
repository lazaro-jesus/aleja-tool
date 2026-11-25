// Firehose: XML por bulk tras subir el loader con Sahara.
// <configure>, <program>, <read>, <erase>, <patch>... El equipo
// responde con líneas <log> y un <response value="ACK"|"NAK">.

use std::time::{Duration, Instant};

use nusb::DeviceInfo;

use crate::core::bulk_channel::ChannelError;
use crate::core::dry_run::DryRun;
use crate::core::gpt::parse_gpt_lenient;

use super::transport::EdlTransport;

const FIREHOSE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const FIREHOSE_GREETING_TIMEOUT: Duration = Duration::from_secs(5);
const FIREHOSE_SHORT_TIMEOUT: Duration = Duration::from_secs(5);
const FIREHOSE_SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const FIREHOSE_FINAL_TIMEOUT: Duration = Duration::from_secs(30);
const FIREHOSE_DATA_TIMEOUT: Duration = Duration::from_secs(30);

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
    pub skip_storage_init: bool,
    /// Tamaño de sector en bytes. 0 = auto-detectar por GPT (512, y si
    /// no cuadra, 4096); si sabes que tu UFS es de 4096, ponlo directo.
    pub sector_size: usize,
}

impl Default for FirehoseConfig {
    fn default() -> Self {
        Self {
            memory_name: "emmc".to_string(),
            max_payload_size: 1024 * 1024,
            skip_storage_init: false,
            sector_size: 0,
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

/// Sesión Firehose: comandos XML sobre el mismo transporte bulk, una
/// vez que el loader está corriendo.
pub struct FirehoseSession {
    transport: EdlTransport,
    pub memory_name: String,
    pub skip_storage_init: bool,
    /// Tamaño de payload negociado con el equipo (configure).
    pub max_payload_size: usize,
    /// Tamaño de sector en bytes (512 o 4096).
    pub sector_size: usize,
    /// Guardia de dry-run (§13.6 punto 9): con el dry-run activo,
    /// program/erase/patch/set_bootable/power_reset validan todo y
    /// anotan la acción en el plan, sin mandar nada que escriba al
    /// equipo. Nace desactivada: solo escribe de verdad cuando el
    /// que llama pone set_dry_run(false) a conciencia.
    dry_run: DryRun,
    /// El saludo inicial del programmer (texto XML con sus logs).
    pub greeting: String,
}

// Sesión Firehose: métodos de arranque y transporte que se conservan a propósito.
#[allow(dead_code)]
impl FirehoseSession {
    /// Arranca Firehose sobre este transporte: lee el saludo del
    /// programmer (5 s), envía <configure> con negociación de tamaño
    /// de payload, y detecta el tamaño de sector por GPT si la
    /// configuración no lo fija. Si el equipo re-enumeró tras subir el
    /// loader, el saludo no llega y hay que reabrir el equipo por
    /// VID/PID y llamar a start() de nuevo.
    pub fn start(transport: EdlTransport, config: FirehoseConfig) -> Result<Self, ChannelError> {
        let mut session = Self {
            transport,
            memory_name: config.memory_name.clone(),
            skip_storage_init: config.skip_storage_init,
            max_payload_size: config.max_payload_size,
            sector_size: config.sector_size,
            dry_run: DryRun::new(),
            greeting: String::new(),
        };
        session.greeting = session.read_xml_text(FIREHOSE_GREETING_TIMEOUT)?;
        if session.greeting.trim().is_empty() {
            return Err(ChannelError::Protocol(
                "no Firehose greeting from device; it may have re-enumerated after the loader started, reopen it and retry".to_string(),
            ));
        }
        session.configure()?;
        if session.sector_size == 0 {
            session.sector_size = session.probe_sector_size();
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
        Self::start(EdlTransport::open(info)?, config)
    }

    /// Devuelve el transporte (por ejemplo, para volver a Sahara o
    /// para reintentar el arranque).
    pub fn into_transport(self) -> EdlTransport {
        self.transport
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9): con el
    /// dry-run activo, program/erase/patch/set_bootable/power_reset
    /// validan todo y anotan la acción en el plan, sin mandar nada
    /// que escriba al equipo. Desactivarlo es la confirmación
    /// explícita del que llama para escribir de verdad (§13.4).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
    }

    /// La guardia de dry-run: su plan es lo que se habría
    /// escrito/borrado, en orden, sin haber tocado el equipo.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan de dry-run en texto, una acción por línea.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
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
                    if let Some(value) = response_value(&text) {
                        if value == "ACK" {
                            return Ok(text);
                        }
                        let logs = extract_logs(&text);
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
    /// como get_storage_info) y NO tiene guarda de dry-run: la
    /// guarda vive en las operaciones destructivas con nombre
    /// (program/erase/patch/set_bootable/power_reset). Mandar un
    /// <program> o <erase> a mano con send_xml() se salta la guarda.
    pub fn send_xml(&mut self, xml: &str) -> Result<String, ChannelError> {
        self.send_xml_timeout(xml, FIREHOSE_SHORT_TIMEOUT)
    }

    /// Como send_xml(), con un timeout propio.
    pub fn send_xml_timeout(
        &mut self,
        xml: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        self.transport.write(wrap_xml(xml).as_bytes())?;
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
    /// una vez con el otro de emmc/ufs (bkerler).
    pub fn configure(&mut self) -> Result<(), ChannelError> {
        let mut memory = self.memory_name.clone();
        let mut offered = self.max_payload_size;
        let mut sends = 0;
        let mut memory_swapped = false;
        loop {
            sends += 1;
            let xml = format!(
                "<configure MemoryName=\"{}\" MaxPayloadSizeToTargetInBytes=\"{}\" Verbose=\"0\" ZlpAwareHost=\"1\" SkipStorageInit=\"{}\" />",
                escape_xml_attr(&memory),
                offered,
                if self.skip_storage_init { 1 } else { 0 }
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
    /// cuadra, devuelve 512 (el valor habitual en eMMC).
    pub fn probe_sector_size(&mut self) -> usize {
        for size in [512usize, 4096usize] {
            match self.read_raw_sectors(0, 1, 1, size) {
                Ok(data) => {
                    if data.starts_with(b"EFI PART") {
                        return size;
                    }
                }
                Err(_) => continue,
            }
        }
        512
    }

    /// Lee sectores crudos del almacenamiento: envía <read>, espera
    /// ACK (10 s), lee los datos en chunks y espera el ACK final
    /// (10 s). Tras cada chunk se consume el ZLP que envía el equipo
    /// (ver EdlTransport::drain_zlp).
    pub fn read_raw_sectors(
        &mut self,
        physical_partition_number: u32,
        start_sector: u64,
        num_sectors: u64,
        sector_size: usize,
    ) -> Result<Vec<u8>, ChannelError> {
        let xml = format!(
            "<read SECTOR_SIZE_IN_BYTES=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"{}\" start_sector=\"{}\" />",
            sector_size, num_sectors, physical_partition_number, start_sector
        );
        self.transport.write(wrap_xml(&xml).as_bytes())?;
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
    /// caben en la partición. En dry-run solo se valida y se anota
    /// la acción, sin mandar nada que escriba al equipo (la
    /// partición se resuelve leyendo el GPT, solo lectura, para
    /// poder validar que los datos caben).
    pub fn program(
        &mut self,
        partition_label: &str,
        filename: &str,
        data: &[u8],
    ) -> Result<(), ChannelError> {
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
        // Dry-run (§13.6 punto 9): la partición ya se resolvió y
        // los límites ya se validaron; se anota lo que se habría
        // escrito y se vuelve sin mandar <program> ni los datos.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "firehose program",
                format!(
                    "partition \"{partition_label}\" (LUN {}, start_sector {}, {num_sectors} sectors)",
                    part.physical_partition_number, part.start_sector
                ),
                total as u64,
            );
            return Ok(());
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
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.read_xml_response(FIREHOSE_SETUP_TIMEOUT)?;
        let mut padded = data.to_vec();
        padded.resize(total, 0);
        let chunk_sectors = (self.max_payload_size / sector_size).max(1);
        let mut offset = 0usize;
        while offset < total {
            let take = ((total - offset) / sector_size).min(chunk_sectors);
            let chunk = take * sector_size;
            self.transport.write(&padded[offset..offset + chunk])?;
            offset += chunk;
        }
        self.read_xml_response(FIREHOSE_FINAL_TIMEOUT)?;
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
    /// UFS el LUN importa. En dry-run solo se valida y se anota la
    /// acción, sin mandar nada que escriba al equipo (la partición
    /// se resuelve leyendo el GPT, solo lectura).
    pub fn erase(&mut self, partition_label: &str) -> Result<(), ChannelError> {
        let part = self.find_partition(partition_label)?;
        // Dry-run (§13.6 punto 9): la partición ya se resolvió; se
        // anota lo que se habría borrado y se vuelve sin mandar
        // <erase> al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "firehose erase",
                format!(
                    "partition \"{partition_label}\" (LUN {}, start_sector {}, {} sectors)",
                    part.physical_partition_number, part.start_sector, part.num_sectors
                ),
                part.size_bytes(self.sector_size),
            );
            return Ok(());
        }
        let xml = format!(
            "<erase PAGES_PER_BLOCK=\"0\" SECTOR_SIZE_IN_BYTES=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"{}\" start_sector=\"{}\" />",
            self.sector_size,
            part.num_sectors,
            part.physical_partition_number,
            part.start_sector
        );
        self.transport.write(wrap_xml(&xml).as_bytes())?;
        self.read_xml_response(FIREHOSE_FINAL_TIMEOUT)?;
        Ok(())
    }

    /// Aplica un patch (rawprogram patch0.xml): escribe `value` en
    /// `byte_offset` dentro del sector `start_sector` de la partición.
    /// filename es siempre "DISK" (qdl firehose.c). El parche tiene
    /// que caber en un solo sector: byte_offset + size_in_bytes no
    /// puede pasar del tamaño de sector, y size_in_bytes no puede
    /// ser 0. En dry-run solo se valida y se anota la acción, sin
    /// mandar nada que escriba al equipo (la partición se resuelve
    /// leyendo el GPT, solo lectura).
    pub fn patch(
        &mut self,
        partition_label: &str,
        byte_offset: u32,
        size_in_bytes: u32,
        value: &str,
    ) -> Result<(), ChannelError> {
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
        // Dry-run (§13.6 punto 9): la partición ya se resolvió y
        // los límites ya se validaron; se anota lo que se habría
        // parcheado y se vuelve sin mandar <patch> al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "firehose patch",
                format!(
                    "partition \"{partition_label}\" (LUN {}, start_sector {}, byte_offset {byte_offset})",
                    part.physical_partition_number, part.start_sector
                ),
                size_in_bytes as u64,
            );
            return Ok(());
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

    /// Pide la información del almacenamiento (el JSON de storage_info
    /// llega en una línea <log> de la respuesta, que se devuelve tal
    /// cual para que quien llama lo parse).
    pub fn get_storage_info(
        &mut self,
        physical_partition_number: u32,
    ) -> Result<String, ChannelError> {
        let xml = format!(
            "<getstorageinfo physical_partition_number=\"{}\" />",
            physical_partition_number
        );
        self.send_xml_timeout(&xml, FIREHOSE_FINAL_TIMEOUT)
    }

    /// Marca un LUN como arrancable (<setbootablestoragedrive>).
    /// Cambia configuración persistente del equipo, así que en
    /// dry-run solo se anota la acción, sin mandar nada.
    pub fn set_bootable(&mut self, physical_partition_number: u32) -> Result<(), ChannelError> {
        // Dry-run (§13.6 punto 9): se anota el LUN que se habría
        // marcado como arrancable y se vuelve sin mandar nada.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "firehose set_bootable",
                format!("LUN {physical_partition_number}"),
                0,
            );
            return Ok(());
        }
        let xml = format!(
            "<setbootablestoragedrive value=\"{}\" />",
            physical_partition_number
        );
        self.send_xml_timeout(&xml, FIREHOSE_SHORT_TIMEOUT)?;
        Ok(())
    }

    /// Reinicia el equipo (<power value="reset" />) y vacía los logs
    /// que queden (1 s). Después de esto, la sesión ya no sirve.
    /// No escribe flash, pero reinicia el equipo: en dry-run solo
    /// se anota la acción, sin mandar nada.
    pub fn power_reset(&mut self) -> Result<(), ChannelError> {
        // Dry-run (§13.6 punto 9): se anota el reinicio que se
        // habría pedido y se vuelve sin mandar nada al equipo.
        if self.dry_run.is_enabled() {
            self.dry_run
                .record("firehose power_reset", "reset".to_string(), 0);
            return Ok(());
        }
        self.send_xml_timeout(
            "<power value=\"reset\" DelayInSeconds=\"10\" />",
            FIREHOSE_SHORT_TIMEOUT,
        )?;
        let _ = self.read_xml_text(Duration::from_secs(1));
        Ok(())
    }
}
