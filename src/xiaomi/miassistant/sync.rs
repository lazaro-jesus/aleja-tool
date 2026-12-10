#![allow(dead_code)]
// xiaomi/miassistant/sync.rs — List Files / Pull File
// (fase 3): protocolo sync v2 de ADB sobre el servicio
// `sync:`.
//
// Protocolo: MiForge / MiAssistantTool (Apache 2.0,
// https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a
// partir del protocolo; no se copió código ni comentarios
// de Python.
//
//   - `LIS2` + u32 longitud + ruta → entradas `DNT2` de 76
//     bytes fijos (modo u32 en offset 24, tamaño u64 en 40,
//     mtime u64 en 56, longitud del nombre u32 en 72,
//     nombre a continuación), terminadas en `DONE` o `FAIL`.
//   - `RCV2` + u32 longitud + ruta + u32 0 + u32 0 →
//     bloques `DATA` + u32 longitud + datos, hasta `DONE`
//     o `FAIL`.
//
// Límite de ruta: 1024 bytes. Inactividad máx.: 30 s.
//
// Los paquetes ADB pueden llegar fragmentados: un mensaje
// sync puede venir partido en varios WRTE, y un solo WRTE
// puede traer varios mensajes sync (o medio mensaje y el
// inicio del siguiente). Por eso `SyncStream` acumula el
// contenido de los WRTE en un búfer interno y `read_exact`
// sirve desde ahí por longitud, sin asumir jamás un
// paquete por mensaje sync.
//
// El Pull File escribe por streaming en `<destino>.part` y
// renombra al final: nunca deja ficheros a medias; si
// falla (o el usuario cancela), borra el `.part`.
//
// Wipe EFS NO va en esta fase (va en la última, confirmado
// por Lachi 2026-12-09): no se implementa ni se ofrece aquí.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::cancel_requested;

use super::adb::{AdbConnection, AdbPacket, CMD_CLSE, CMD_OKAY, CMD_WRTE};
use super::types::MiAssistantError;

/// Inactividad máxima en el canal sync (30 s, como miasst).
pub const SYNC_IDLE_LIMIT: Duration = Duration::from_secs(30);
/// Longitud máxima de una ruta sync, en bytes (1024).
pub const MAX_SYNC_PATH: usize = 1024;
/// Cabecera fija de una entrada `DNT2`, en bytes.
pub const DNT2_HEADER_LEN: usize = 76;
/// Tope de seguridad para el mensaje de un `FAIL`: los
/// mensajes del teléfono son texto corto; una longitud
/// mayor es un equipo hablando de otra cosa.
const MAX_FAIL_MESSAGE_LEN: usize = 4096;
/// Pausa entre reintentos de lectura cuando el canal no
/// avanza (sin bloquear el Stop mucho rato).
const SYNC_POLL_DELAY: Duration = Duration::from_millis(10);

/// Una entrada de un listado sync (`DNT2`): un fichero o
/// un directorio del teléfono.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncEntry {
    /// Nombre, sin la ruta (p. ej. `last_install`).
    pub name: String,
    /// Modo Unix (con el tipo en los bits altos: directorio
    /// si `is_dir_mode(mode)`).
    pub mode: u32,
    /// Tamaño en bytes (0 en directorios).
    pub size: u64,
    /// Fecha de modificación, segundos desde epoch.
    pub mtime: u64,
}

/// True si el modo es de directorio (`S_IFDIR`, 0o040000
/// en los bits de tipo `S_IFMT` 0o170000).
pub fn is_dir_mode(mode: u32) -> bool {
    mode & 0o170000 == 0o040000
}

/// Ordena un listado como miasst: directorios primero y,
/// dentro de cada grupo, por nombre insensible a
/// mayúsculas.
pub fn sort_entries(entries: &mut [SyncEntry]) {
    entries.sort_by(|a, b| {
        (!is_dir_mode(a.mode))
            .cmp(&!is_dir_mode(b.mode))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Parsea un registro `DNT2` completo (76 bytes de
/// cabecera + nombre): valida la longitud, el tag y que
/// la longitud del nombre no sea absurda antes de leer
/// el nombre.
pub fn parse_dnt2_record(record: &[u8]) -> Result<SyncEntry, MiAssistantError> {
    if record.len() < DNT2_HEADER_LEN {
        return Err(MiAssistantError::Protocol(format!(
            "truncated DNT2 entry: got {} bytes, need at least {DNT2_HEADER_LEN}",
            record.len()
        )));
    }
    if &record[0..4] != b"DNT2" {
        return Err(MiAssistantError::Protocol(format!(
            "unexpected sync entry tag: {:?}",
            &record[0..4]
        )));
    }
    let name_len = u32::from_le_bytes(record[72..76].try_into().unwrap()) as usize;
    if name_len > MAX_SYNC_PATH {
        return Err(MiAssistantError::Protocol(format!(
            "sync entry name too long: {name_len} bytes (max {MAX_SYNC_PATH})"
        )));
    }
    if record.len() < DNT2_HEADER_LEN + name_len {
        return Err(MiAssistantError::Protocol(format!(
            "truncated DNT2 entry: name needs {name_len} bytes, got {}",
            record.len() - DNT2_HEADER_LEN
        )));
    }
    let mode = u32::from_le_bytes(record[24..28].try_into().unwrap());
    let size = u64::from_le_bytes(record[40..48].try_into().unwrap());
    let mtime = u64::from_le_bytes(record[56..64].try_into().unwrap());
    let name =
        String::from_utf8_lossy(&record[DNT2_HEADER_LEN..DNT2_HEADER_LEN + name_len]).into_owned();
    Ok(SyncEntry {
        name,
        mode,
        size,
        mtime,
    })
}

/// Canal mínimo que necesita el protocolo sync: abrir el
/// servicio, leer paquetes y enviar paquetes. Lo implementa
/// `AdbConnection` (el canal real) y un fake en los tests,
/// con una secuencia guionizada de paquetes. Los nombres
/// llevan el prefijo `sync_` para no chocar con los métodos
/// inherentes de `AdbConnection` (`read_packet` /
/// `send_packet`), que hacen lo mismo.
pub trait SyncChannel {
    /// Abre el servicio (`OPEN`) y devuelve el id local.
    fn sync_open(&mut self, service: &str) -> Result<u32, MiAssistantError>;
    /// Lee un paquete ADB del canal.
    fn sync_read(&mut self) -> Result<AdbPacket, MiAssistantError>;
    /// Envía un paquete ADB por el canal.
    fn sync_send(
        &mut self,
        cmd: u32,
        arg0: u32,
        arg1: u32,
        data: &[u8],
    ) -> Result<(), MiAssistantError>;
    /// Tamaño de bloque que fija el teléfono (maxdata del
    /// CNXN de respuesta): un bloque `DATA` mayor es error.
    fn sync_maxdata(&self) -> usize;
}

impl SyncChannel for AdbConnection {
    fn sync_open(&mut self, service: &str) -> Result<u32, MiAssistantError> {
        self.open_service(service)
    }

    fn sync_read(&mut self) -> Result<AdbPacket, MiAssistantError> {
        self.read_packet()
    }

    fn sync_send(
        &mut self,
        cmd: u32,
        arg0: u32,
        arg1: u32,
        data: &[u8],
    ) -> Result<(), MiAssistantError> {
        self.send_packet(cmd, arg0, arg1, data)
    }

    fn sync_maxdata(&self) -> usize {
        self.chunk_size()
    }
}

/// Un canal `sync:` abierto: id local y remoto, búfer de
/// bytes acumulados de los WRTE y control de inactividad.
/// El búfer es la pieza contra la fragmentación: los WRTE
/// se van añadiendo tal cual llegan (partidos o juntos) y
/// `read_exact` sirve desde el búfer por longitud.
struct SyncStream<'a, C: SyncChannel> {
    channel: &'a mut C,
    local_id: u32,
    remote_id: Option<u32>,
    closed: bool,
    buf: Vec<u8>,
    last_activity: Instant,
}

impl<'a, C: SyncChannel> SyncStream<'a, C> {
    /// Abre el servicio `sync:` y espera el `OKAY` que trae
    /// el id remoto. Si el teléfono cierra el canal, el
    /// servicio fue rechazado. La apertura tiene un límite
    /// total (`SYNC_IDLE_LIMIT`): solo el OKAY es progreso;
    /// un teléfono que mande paquetes sin parar no repone
    /// el reloj, así que no puede evitar el timeout
    /// (livelock). Al abrirse, el reloj de inactividad se
    /// pone a cero para la transferencia.
    fn open(channel: &'a mut C) -> Result<Self, MiAssistantError> {
        Self::open_with_limit(channel, SYNC_IDLE_LIMIT)
    }

    /// Como `open`, con el límite total inyectable (los
    /// tests usan un límite corto para probar el livelock
    /// sin esperar 30 s).
    fn open_with_limit(channel: &'a mut C, limit: Duration) -> Result<Self, MiAssistantError> {
        let local_id = channel.sync_open("sync:")?;
        let mut stream = Self {
            channel,
            local_id,
            remote_id: None,
            closed: false,
            buf: Vec::new(),
            last_activity: Instant::now(),
        };
        loop {
            if stream.remote_id.is_some() {
                break;
            }
            if stream.closed {
                return Err(MiAssistantError::Protocol(
                    "the device refused the sync: service".to_string(),
                ));
            }
            if cancel_requested() {
                return Err(MiAssistantError::Channel(ChannelError::Cancelled));
            }
            // El reloj solo se puso a cero al empezar: los
            // paquetes que no son el OKAY no alargan la
            // espera (ver el doc de `open`).
            if stream.last_activity.elapsed() > limit {
                return Err(MiAssistantError::Protocol(
                    "timed out while opening the sync: service".to_string(),
                ));
            }
            if !stream.pump()? {
                std::thread::sleep(SYNC_POLL_DELAY);
            }
        }
        // La apertura terminó: el reloj de inactividad
        // arranca de nuevo para la transferencia.
        stream.last_activity = Instant::now();
        Ok(stream)
    }

    /// Lee un paquete ADB y lo procesa: `OKAY` confirma
    /// (el primero trae el id remoto; se responde con
    /// otro `OKAY`, como en `adb_cmd`), `WRTE` añade sus
    /// datos al búfer y se confirma con `OKAY`, `CLSE`
    /// marca el canal como cerrado. Devuelve true si hubo
    /// actividad (un paquete de este canal) y false si fue
    /// un timeout sin paquete. Los paquetes de otro canal
    /// se ignoran.
    fn pump(&mut self) -> Result<bool, MiAssistantError> {
        let packet = match self.channel.sync_read() {
            Ok(packet) => packet,
            Err(MiAssistantError::Channel(error)) if error.is_timeout() => return Ok(false),
            Err(error) => return Err(error),
        };
        if packet.arg1 != self.local_id {
            return Ok(false);
        }
        match packet.cmd {
            CMD_OKAY => {
                if self.remote_id.is_none() {
                    self.remote_id = Some(packet.arg0);
                }
                let remote = self.remote_id.unwrap();
                self.channel
                    .sync_send(CMD_OKAY, self.local_id, remote, &[])?;
            }
            CMD_WRTE => {
                self.buf.extend_from_slice(&packet.data);
                self.channel
                    .sync_send(CMD_OKAY, self.local_id, packet.arg0, &[])?;
            }
            CMD_CLSE => {
                self.closed = true;
            }
            _ => {}
        }
        Ok(true)
    }

    /// Tamaño de bloque que fija el teléfono (maxdata del
    /// CNXN de respuesta): un bloque `DATA` mayor es error.
    fn maxdata(&self) -> usize {
        self.channel.sync_maxdata()
    }

    /// Envía datos por el canal sync (`WRTE`).
    fn write(&mut self, data: &[u8]) -> Result<(), MiAssistantError> {
        let Some(remote) = self.remote_id else {
            return Err(MiAssistantError::Protocol(
                "sync channel is not open".to_string(),
            ));
        };
        self.channel
            .sync_send(CMD_WRTE, self.local_id, remote, data)
    }

    /// Lee exactamente `n` bytes del búfer, bombeando
    /// paquetes hasta tenerlos. Si el teléfono cierra el
    /// canal antes, error; si pasan 30 s sin actividad,
    /// timeout. La cancelación se comprueba entre paquetes.
    fn read_exact(&mut self, n: usize) -> Result<Vec<u8>, MiAssistantError> {
        while self.buf.len() < n {
            if self.closed {
                return Err(MiAssistantError::Protocol(
                    "the device closed the channel before the reply was complete".to_string(),
                ));
            }
            if cancel_requested() {
                return Err(MiAssistantError::Channel(ChannelError::Cancelled));
            }
            match self.pump()? {
                true => self.last_activity = Instant::now(),
                false => {
                    if self.last_activity.elapsed() > SYNC_IDLE_LIMIT {
                        return Err(MiAssistantError::Protocol(
                            "timed out waiting for the device".to_string(),
                        ));
                    }
                    std::thread::sleep(SYNC_POLL_DELAY);
                }
            }
        }
        Ok(self.buf.drain(..n).collect())
    }

    /// Lee el mensaje de un `FAIL`: u32 longitud + texto.
    fn read_fail_message(&mut self) -> Result<String, MiAssistantError> {
        let len_bytes = self.read_exact(4)?;
        let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
        if len > MAX_FAIL_MESSAGE_LEN {
            return Err(MiAssistantError::Protocol(format!(
                "sync FAIL message too long: {len} bytes"
            )));
        }
        let message = self.read_exact(len)?;
        Ok(String::from_utf8_lossy(&message).into_owned())
    }

    /// Cierra el canal (`CLSE`); se ignora el resultado:
    /// es cortesía al terminar, no parte de la respuesta.
    fn close(&mut self) {
        if let Some(remote) = self.remote_id {
            let _ = self.channel.sync_send(CMD_CLSE, self.local_id, remote, &[]);
        }
        self.closed = true;
    }
}

/// List Files (acción 17 de miasst): lista un directorio
/// remoto con `LIS2`. Devuelve las entradas sin `.` ni
/// `..`, ordenadas como miasst (directorios primero, luego
/// por nombre insensible a mayúsculas). La ruta no puede
/// pasar de 1024 bytes.
pub fn list_files<C: SyncChannel>(
    channel: &mut C,
    path: &str,
) -> Result<Vec<SyncEntry>, MiAssistantError> {
    let raw_path = path.as_bytes();
    if raw_path.len() > MAX_SYNC_PATH {
        return Err(MiAssistantError::Protocol(format!(
            "path is too long: {} bytes (max {MAX_SYNC_PATH})",
            raw_path.len()
        )));
    }
    let mut stream = SyncStream::open(channel)?;
    let mut request = b"LIS2".to_vec();
    request.extend_from_slice(&(raw_path.len() as u32).to_le_bytes());
    request.extend_from_slice(raw_path);
    stream.write(&request)?;

    let mut entries = Vec::new();
    loop {
        if cancel_requested() {
            return Err(MiAssistantError::Channel(ChannelError::Cancelled));
        }
        let tag = stream.read_exact(4)?;
        match tag.as_slice() {
            b"DONE" => break,
            b"FAIL" => {
                let message = stream.read_fail_message()?;
                return Err(MiAssistantError::Protocol(format!(
                    "list files failed: {message}"
                )));
            }
            b"DNT2" => {
                // El tag ya se leyó: faltan 72 bytes de la
                // cabecera de 76 (la longitud del nombre
                // está en el offset 68 de este resto).
                let rest = stream.read_exact(DNT2_HEADER_LEN - 4)?;
                let name_len = u32::from_le_bytes(rest[68..72].try_into().unwrap()) as usize;
                if name_len > MAX_SYNC_PATH {
                    return Err(MiAssistantError::Protocol(format!(
                        "sync entry name too long: {name_len} bytes (max {MAX_SYNC_PATH})"
                    )));
                }
                let name = stream.read_exact(name_len)?;
                let mut record = tag;
                record.extend_from_slice(&rest);
                record.extend_from_slice(&name);
                entries.push(parse_dnt2_record(&record)?);
            }
            _ => {
                return Err(MiAssistantError::Protocol(format!(
                    "unexpected sync reply: {tag:?}"
                )));
            }
        }
    }
    stream.close();
    entries.retain(|entry| entry.name != "." && entry.name != "..");
    sort_entries(&mut entries);
    Ok(entries)
}

/// Pull File (acción 18 de miasst): baja un fichero
/// remoto con `RCV2` y lo guarda en `destino` por
/// streaming (nunca se carga entero en RAM). Escribe
/// primero en `<destino>.part` y renombra al final; si
/// falla o se cancela, borra el `.part` y no deja nada a
/// medias. El progreso opcional recibe los bytes ya
/// recibidos. Un bloque `DATA` mayor que el maxdata del
/// CNXN es error. Un `FAIL` es error con el mensaje del
/// teléfono. La cancelación se comprueba entre bloques.
/// Devuelve los bytes totales descargados.
pub fn pull_file<C: SyncChannel>(
    channel: &mut C,
    remote_path: &str,
    dest: &Path,
    progress: Option<&mut dyn FnMut(u64)>,
) -> Result<u64, MiAssistantError> {
    let raw_path = remote_path.as_bytes();
    if raw_path.len() > MAX_SYNC_PATH {
        return Err(MiAssistantError::Protocol(format!(
            "path is too long: {} bytes (max {MAX_SYNC_PATH})",
            raw_path.len()
        )));
    }
    let mut part_path = dest.as_os_str().to_os_string();
    part_path.push(".part");
    let part_path = PathBuf::from(part_path);
    let result = pull_file_inner(channel, raw_path, &part_path, dest, progress);
    if result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    result
}

fn pull_file_inner<C: SyncChannel>(
    channel: &mut C,
    raw_path: &[u8],
    part_path: &Path,
    dest: &Path,
    mut progress: Option<&mut dyn FnMut(u64)>,
) -> Result<u64, MiAssistantError> {
    let mut stream = SyncStream::open(channel)?;
    let mut request = b"RCV2".to_vec();
    request.extend_from_slice(&(raw_path.len() as u32).to_le_bytes());
    request.extend_from_slice(raw_path);
    request.extend_from_slice(&0u32.to_le_bytes());
    request.extend_from_slice(&0u32.to_le_bytes());
    stream.write(&request)?;

    // Se lee antes de usar el stream: el stream toma el
    // canal prestado y no se puede pedir nada más del
    // canal mientras viva.
    let maxdata = stream.maxdata();
    let mut out = File::create(part_path)?;
    let mut total: u64 = 0;
    loop {
        if cancel_requested() {
            return Err(MiAssistantError::Channel(ChannelError::Cancelled));
        }
        let tag = stream.read_exact(4)?;
        match tag.as_slice() {
            b"DONE" => break,
            b"FAIL" => {
                let message = stream.read_fail_message()?;
                return Err(MiAssistantError::Protocol(format!(
                    "RCV2 failed: {message}"
                )));
            }
            b"DATA" => {
                let len_bytes = stream.read_exact(4)?;
                let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
                if len > maxdata {
                    return Err(MiAssistantError::Protocol(format!(
                        "invalid RCV2 data block size ({len})"
                    )));
                }
                let data = stream.read_exact(len)?;
                out.write_all(&data)?;
                total += len as u64;
                if let Some(progress) = progress.as_mut() {
                    progress(total);
                }
            }
            _ => {
                return Err(MiAssistantError::Protocol(format!(
                    "unexpected RCV2 reply: {tag:?}"
                )));
            }
        }
    }
    stream.close();
    out.flush()?;
    drop(out);
    fs::rename(part_path, dest)?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::cancel::{clear_cancel, request_cancel};
    use std::collections::VecDeque;

    /// Canal falso: entrega una secuencia guionizada de
    /// contenidos WRTE (cada uno es un paquete) y registra
    /// todo lo enviado, para probar el sync sin hardware.
    /// El primer `sync_read` devuelve el `OKAY` de apertura
    /// (id remoto 7); cuando se acaban los trozos, devuelve
    /// `CLSE` (el teléfono cerró el canal).
    struct FakeSyncChannel {
        chunks: VecDeque<Vec<u8>>,
        sent: Vec<(u32, Vec<u8>)>,
        opened_service: Option<String>,
        maxdata: usize,
        okay_sent: bool,
    }

    impl FakeSyncChannel {
        fn new(chunks: Vec<Vec<u8>>, maxdata: usize) -> Self {
            Self {
                chunks: chunks.into_iter().collect(),
                sent: Vec::new(),
                opened_service: None,
                maxdata,
                okay_sent: false,
            }
        }

        /// Datos WRTE enviados por el host, en orden.
        fn sent_wrte(&self) -> Vec<Vec<u8>> {
            self.sent
                .iter()
                .filter(|(cmd, _)| *cmd == CMD_WRTE)
                .map(|(_, data)| data.clone())
                .collect()
        }
    }

    impl SyncChannel for FakeSyncChannel {
        fn sync_open(&mut self, service: &str) -> Result<u32, MiAssistantError> {
            self.opened_service = Some(service.to_string());
            Ok(1)
        }

        fn sync_read(&mut self) -> Result<AdbPacket, MiAssistantError> {
            if !self.okay_sent {
                self.okay_sent = true;
                return Ok(AdbPacket {
                    cmd: CMD_OKAY,
                    arg0: 7,
                    arg1: 1,
                    data: Vec::new(),
                });
            }
            match self.chunks.pop_front() {
                Some(data) => Ok(AdbPacket {
                    cmd: CMD_WRTE,
                    arg0: 7,
                    arg1: 1,
                    data,
                }),
                None => Ok(AdbPacket {
                    cmd: CMD_CLSE,
                    arg0: 7,
                    arg1: 1,
                    data: Vec::new(),
                }),
            }
        }

        fn sync_send(
            &mut self,
            cmd: u32,
            _arg0: u32,
            _arg1: u32,
            data: &[u8],
        ) -> Result<(), MiAssistantError> {
            self.sent.push((cmd, data.to_vec()));
            Ok(())
        }

        fn sync_maxdata(&self) -> usize {
            self.maxdata
        }
    }

    /// Un registro `DNT2` completo (76 bytes + nombre).
    fn dnt2(mode: u32, size: u64, mtime: u64, name: &str) -> Vec<u8> {
        let mut record = vec![0u8; DNT2_HEADER_LEN];
        record[0..4].copy_from_slice(b"DNT2");
        record[24..28].copy_from_slice(&mode.to_le_bytes());
        record[40..48].copy_from_slice(&size.to_le_bytes());
        record[56..64].copy_from_slice(&mtime.to_le_bytes());
        record[72..76].copy_from_slice(&(name.len() as u32).to_le_bytes());
        record.extend_from_slice(name.as_bytes());
        record
    }

    fn fail_reply(message: &str) -> Vec<u8> {
        let mut out = b"FAIL".to_vec();
        out.extend_from_slice(&(message.len() as u32).to_le_bytes());
        out.extend_from_slice(message.as_bytes());
        out
    }

    fn data_reply(data: &[u8]) -> Vec<u8> {
        let mut out = b"DATA".to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    /// Parte un stream en trozos de `size` bytes (para
    /// probar la fragmentación: cada trozo es un WRTE).
    fn chunked(stream: &[u8], size: usize) -> Vec<Vec<u8>> {
        stream.chunks(size).map(|chunk| chunk.to_vec()).collect()
    }

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("aleja-miassistant-sync-test-{name}"))
    }

    #[test]
    fn parse_dnt2_record_reads_mode_size_mtime_name() {
        let record = dnt2(0o100644, 1234, 1_700_000_000, "last_install");
        let entry = parse_dnt2_record(&record).unwrap();
        assert_eq!(entry.name, "last_install");
        assert_eq!(entry.mode, 0o100644);
        assert_eq!(entry.size, 1234);
        assert_eq!(entry.mtime, 1_700_000_000);
        assert!(!is_dir_mode(entry.mode));
        assert!(is_dir_mode(0o040755));
        assert!(!is_dir_mode(0o120777));
    }

    #[test]
    fn parse_dnt2_record_rejects_truncated_bad_tag_and_absurd_name() {
        let record = dnt2(0o100644, 10, 0, "abc");
        assert!(parse_dnt2_record(&record[..40]).is_err());
        let mut bad_tag = record.clone();
        bad_tag[0..4].copy_from_slice(b"XXXX");
        assert!(parse_dnt2_record(&bad_tag).is_err());
        // Longitud de nombre absurda: el registro dice
        // 4 GiB pero solo trae 76 bytes.
        let mut absurd = vec![0u8; DNT2_HEADER_LEN];
        absurd[0..4].copy_from_slice(b"DNT2");
        absurd[72..76].copy_from_slice(&u32::MAX.to_le_bytes());
        let error = parse_dnt2_record(&absurd).unwrap_err();
        assert!(error.to_string().contains("too long"));
        // Dice 10 bytes de nombre pero solo trae 3.
        let mut short_name = vec![0u8; DNT2_HEADER_LEN];
        short_name[0..4].copy_from_slice(b"DNT2");
        short_name[72..76].copy_from_slice(&10u32.to_le_bytes());
        short_name.extend_from_slice(b"abc");
        assert!(parse_dnt2_record(&short_name).is_err());
    }

    #[test]
    fn list_files_returns_sorted_entries_without_dot_entries() {
        clear_cancel();
        let mut stream = Vec::new();
        stream.extend_from_slice(&dnt2(0o100644, 10, 100, "B.txt"));
        stream.extend_from_slice(&dnt2(0o100644, 20, 200, "a.txt"));
        stream.extend_from_slice(&dnt2(0o040755, 0, 300, "zdir"));
        stream.extend_from_slice(&dnt2(0o100644, 30, 400, "C.txt"));
        stream.extend_from_slice(&dnt2(0o040755, 0, 0, "."));
        stream.extend_from_slice(&dnt2(0o040755, 0, 0, ".."));
        stream.extend_from_slice(b"DONE");
        let (entries_result, channel) = list_files_retry_channel(vec![stream], "/cache/");
        let entries = entries_result.unwrap();
        assert_eq!(channel.opened_service.as_deref(), Some("sync:"));
        // La petición es LIS2 + longitud + ruta.
        let mut expected_request = b"LIS2".to_vec();
        expected_request.extend_from_slice(&7u32.to_le_bytes());
        expected_request.extend_from_slice(b"/cache/");
        assert_eq!(channel.sent_wrte(), vec![expected_request]);
        // Directorios primero, luego por nombre sin
        // distinguir mayúsculas; sin `.` ni `..`.
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["zdir", "a.txt", "B.txt", "C.txt"]
        );
        assert_eq!(entries[0].mode, 0o040755);
        assert_eq!(entries[1].size, 20);
        assert_eq!(entries[1].mtime, 200);
        clear_cancel();
    }

    #[test]
    fn list_files_fail_returns_phone_message() {
        clear_cancel();
        let error =
            list_files_retry(vec![fail_reply("No such file or directory")], "/nope/").unwrap_err();
        assert!(matches!(error, MiAssistantError::Protocol(_)));
        assert!(error.to_string().contains("No such file or directory"));
        clear_cancel();
    }

    #[test]
    fn list_files_rejects_path_over_1024_bytes_without_opening() {
        clear_cancel();
        let mut channel = FakeSyncChannel::new(vec![], 1024 * 1024);
        let long_path = format!("/{}", "a".repeat(1024));
        assert!(list_files(&mut channel, &long_path).is_err());
        assert_eq!(channel.opened_service, None);
        // 1024 bytes exactos sí se aceptan (la apertura
        // falla después por falta de guion, pero el intento
        // de abrir demuestra que la longitud pasó).
        let exact_path = format!("/{}", "a".repeat(1023));
        assert_eq!(exact_path.len(), 1024);
        let (_, exact_channel) = list_files_retry_channel(vec![], &exact_path);
        assert_eq!(exact_channel.opened_service.as_deref(), Some("sync:"));
        clear_cancel();
    }

    #[test]
    fn list_files_truncated_entry_is_an_error() {
        clear_cancel();
        // Una cabecera DNT2 a medias y luego el teléfono
        // cierra el canal: la respuesta quedó incompleta.
        let mut stream = dnt2(0o100644, 10, 0, "abc");
        stream.truncate(40);
        let error = list_files_retry(vec![stream], "/cache/").unwrap_err();
        assert!(error.to_string().contains("closed the channel"));
        clear_cancel();
    }

    #[test]
    fn list_files_with_one_byte_fragments_parses_the_same() {
        clear_cancel();
        let mut stream = Vec::new();
        stream.extend_from_slice(&dnt2(0o100644, 10, 100, "B.txt"));
        stream.extend_from_slice(&dnt2(0o040755, 0, 300, "zdir"));
        stream.extend_from_slice(b"DONE");
        let expected = list_files_retry(vec![stream.clone()], "/cache/").unwrap();
        let got = list_files_retry(chunked(&stream, 1), "/cache/").unwrap();
        assert_eq!(got, expected);
        assert_eq!(
            got.iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["zdir", "B.txt"]
        );
        clear_cancel();
    }

    #[test]
    fn pull_file_writes_exact_content_and_renames_part() {
        clear_cancel();
        let mut stream = Vec::new();
        stream.extend_from_slice(&data_reply(b"hello "));
        stream.extend_from_slice(&data_reply(b"world"));
        stream.extend_from_slice(b"DONE");
        let dest = temp_path("pull-ok");
        let part = temp_path("pull-ok.part");
        let _ = fs::remove_file(&dest);
        let _ = fs::remove_file(&part);
        let (result, channel, seen) =
            pull_file_retry_progress(vec![stream], "/cache/recovery/log", &dest, 1024 * 1024);
        let total = result.unwrap();
        assert_eq!(total, 11);
        assert_eq!(seen, vec![6, 11]);
        assert_eq!(fs::read(&dest).unwrap(), b"hello world");
        assert!(!part.exists(), "the .part file must be renamed away");
        // La petición es RCV2 + longitud + ruta + 0 + 0.
        let mut expected_request = b"RCV2".to_vec();
        expected_request.extend_from_slice(&19u32.to_le_bytes());
        expected_request.extend_from_slice(b"/cache/recovery/log");
        expected_request.extend_from_slice(&0u32.to_le_bytes());
        expected_request.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(channel.sent_wrte(), vec![expected_request]);
        let _ = fs::remove_file(&dest);
        clear_cancel();
    }

    #[test]
    fn pull_file_with_one_byte_fragments_parses_the_same() {
        clear_cancel();
        let mut stream = Vec::new();
        stream.extend_from_slice(&data_reply(b"abc"));
        stream.extend_from_slice(&data_reply(b"defgh"));
        stream.extend_from_slice(b"DONE");
        let dest = temp_path("pull-frag");
        let _ = fs::remove_file(&dest);
        let total = pull_file_retry(
            chunked(&stream, 1),
            "/cache/recovery/log",
            &dest,
            1024 * 1024,
        )
        .unwrap();
        assert_eq!(total, 8);
        assert_eq!(fs::read(&dest).unwrap(), b"abcdefgh");
        let _ = fs::remove_file(&dest);
        clear_cancel();
    }

    /// Ejecuta `pull_file` con un canal que devuelve
    /// `chunks` y devuelve su error. Si el error es
    /// Cancelled, es interferencia de otro test en paralelo:
    /// la cancelación es un flag global compartido por todos
    /// los tests y este test nunca la pide, así que un
    /// Cancelled aquí solo puede venir de otro test que la
    /// puso a la vez. Se limpia el flag y se reintenta, hasta
    /// 10 veces, con una pausa corta entre intentos. Sin el
    /// reintento el test es flaky: en CI falló una vez con
    /// `Channel(Cancelled)` en vez del FAIL del teléfono.
    fn pull_file_fail_error(chunks: Vec<Vec<u8>>, path: &str, dest: &Path) -> MiAssistantError {
        for _ in 0..10 {
            clear_cancel();
            let mut channel = FakeSyncChannel::new(chunks.clone(), 1024 * 1024);
            match pull_file(&mut channel, path, dest, None) {
                Ok(_) => panic!("expected pull_file to fail"),
                Err(MiAssistantError::Channel(ChannelError::Cancelled)) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => return error,
            }
        }
        panic!("pull_file failed with Cancelled 10 times in a row");
    }

    /// Como `pull_file_fail_error`, pero para `list_files`:
    /// si el error es Cancelled, es interferencia de otro
    /// test en paralelo y se reintenta con el flag limpio.
    /// Este test llama a `list_files` dos veces seguidas, así
    /// que sin el reintento es el que más flakea del módulo.
    fn list_files_retry(
        chunks: Vec<Vec<u8>>,
        path: &str,
    ) -> Result<Vec<SyncEntry>, MiAssistantError> {
        for _ in 0..10 {
            clear_cancel();
            let mut channel = FakeSyncChannel::new(chunks.clone(), 1024 * 1024);
            match list_files(&mut channel, path) {
                Err(MiAssistantError::Channel(ChannelError::Cancelled)) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return result,
            }
        }
        panic!("list_files failed with Cancelled 10 times in a row");
    }

    /// Como `pull_file_fail_error`, pero devuelve el
    /// resultado en vez del error: para los tests que
    /// esperan que el pull tenga éxito (o un error
    /// concreto que no sea Cancelled). `maxdata` es el
    /// tamaño máximo de bloque del canal falso.
    fn pull_file_retry(
        chunks: Vec<Vec<u8>>,
        path: &str,
        dest: &Path,
        maxdata: usize,
    ) -> Result<u64, MiAssistantError> {
        for _ in 0..10 {
            clear_cancel();
            let mut channel = FakeSyncChannel::new(chunks.clone(), maxdata);
            match pull_file(&mut channel, path, dest, None) {
                Err(MiAssistantError::Channel(ChannelError::Cancelled)) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return result,
            }
        }
        panic!("pull_file failed with Cancelled 10 times in a row");
    }

    /// Como `list_files_retry`, pero devuelve también el
    /// canal usado, para los tests que comprueban lo que
    /// se envió (petición, servicio abierto).
    fn list_files_retry_channel(
        chunks: Vec<Vec<u8>>,
        path: &str,
    ) -> (Result<Vec<SyncEntry>, MiAssistantError>, FakeSyncChannel) {
        for _ in 0..10 {
            clear_cancel();
            let mut channel = FakeSyncChannel::new(chunks.clone(), 1024 * 1024);
            match list_files(&mut channel, path) {
                Err(MiAssistantError::Channel(ChannelError::Cancelled)) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return (result, channel),
            }
        }
        panic!("list_files failed with Cancelled 10 times in a row");
    }

    /// Como `pull_file_retry`, pero con el callback de
    /// progreso y devolviendo el canal usado y el progreso
    /// visto. `seen` se crea nuevo en cada intento para que
    /// el progreso de un intento cancelado no se duplique.
    fn pull_file_retry_progress(
        chunks: Vec<Vec<u8>>,
        path: &str,
        dest: &Path,
        maxdata: usize,
    ) -> (Result<u64, MiAssistantError>, FakeSyncChannel, Vec<u64>) {
        for _ in 0..10 {
            clear_cancel();
            let mut channel = FakeSyncChannel::new(chunks.clone(), maxdata);
            let mut seen = Vec::new();
            let result = pull_file(
                &mut channel,
                path,
                dest,
                Some(&mut |received| seen.push(received)),
            );
            match result {
                Err(MiAssistantError::Channel(ChannelError::Cancelled)) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return (result, channel, seen),
            }
        }
        panic!("pull_file failed with Cancelled 10 times in a row");
    }

    /// Como `pull_file_fail_error`, pero para
    /// `SyncStream::open_with_limit`: si la apertura
    /// devuelve Cancelled, es interferencia de otro test
    /// en paralelo (este test nunca pide cancelar) y se
    /// reintenta con un canal nuevo y el flag limpio.
    /// `make_channel` crea un canal nuevo en cada intento:
    /// el intento cancelado ya consumió parte de su guion.
    fn open_with_limit_retry_error<C: SyncChannel>(
        make_channel: impl Fn() -> C,
        limit: Duration,
    ) -> MiAssistantError {
        for _ in 0..10 {
            clear_cancel();
            let mut channel = make_channel();
            match SyncStream::open_with_limit(&mut channel, limit) {
                Ok(_) => panic!("expected open_with_limit to fail"),
                Err(MiAssistantError::Channel(ChannelError::Cancelled)) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => return error,
            }
        }
        panic!("open failed with Cancelled 10 times in a row");
    }

    #[test]
    fn pull_file_fail_removes_part_and_creates_nothing() {
        clear_cancel();
        let mut stream = Vec::new();
        stream.extend_from_slice(&data_reply(b"partial"));
        stream.extend_from_slice(&fail_reply("Permission denied"));
        let dest = temp_path("pull-fail");
        let part = temp_path("pull-fail.part");
        let _ = fs::remove_file(&dest);
        let _ = fs::remove_file(&part);
        let error = pull_file_fail_error(vec![stream], "/cache/recovery/log", &dest);
        assert!(matches!(error, MiAssistantError::Protocol(_)));
        assert!(error.to_string().contains("RCV2 failed: Permission denied"));
        assert!(!dest.exists());
        assert!(!part.exists(), "a failed pull must not leave a .part file");
        clear_cancel();
    }

    #[test]
    fn pull_file_fail_before_any_data_removes_part() {
        clear_cancel();
        let dest = temp_path("pull-fail-early");
        let part = temp_path("pull-fail-early.part");
        let _ = fs::remove_file(&dest);
        let error = pull_file_fail_error(vec![fail_reply("No such file")], "/nope", &dest);
        assert!(matches!(error, MiAssistantError::Protocol(_)));
        assert!(error.to_string().contains("RCV2 failed: No such file"));
        assert!(!dest.exists());
        assert!(!part.exists());
        clear_cancel();
    }

    #[test]
    fn pull_file_rejects_data_block_larger_than_maxdata() {
        clear_cancel();
        // maxdata 4, pero el teléfono manda un bloque DATA
        // de 5 bytes: error, sin dejar .part.
        let mut stream = Vec::new();
        stream.extend_from_slice(&data_reply(b"12345"));
        stream.extend_from_slice(b"DONE");
        let dest = temp_path("pull-big-block");
        let part = temp_path("pull-big-block.part");
        let _ = fs::remove_file(&dest);
        let error = pull_file_retry(vec![stream], "/cache/recovery/log", &dest, 4).unwrap_err();
        assert!(error.to_string().contains("invalid RCV2 data block size"));
        assert!(!dest.exists());
        assert!(!part.exists());
        clear_cancel();
    }

    #[test]
    fn pull_file_cancel_between_blocks_removes_part() {
        clear_cancel();
        let mut stream = Vec::new();
        stream.extend_from_slice(&data_reply(b"abc"));
        stream.extend_from_slice(&data_reply(b"def"));
        stream.extend_from_slice(b"DONE");
        let mut channel = FakeSyncChannel::new(vec![stream], 1024 * 1024);
        let dest = temp_path("pull-cancel");
        let part = temp_path("pull-cancel.part");
        let _ = fs::remove_file(&dest);
        // El usuario pulsa Stop tras el primer bloque: la
        // cancelación se comprueba entre bloques y el .part
        // (que ya tiene 3 bytes) se borra.
        let error = pull_file(
            &mut channel,
            "/cache/recovery/log",
            &dest,
            Some(&mut |received| {
                if received >= 3 {
                    request_cancel();
                }
            }),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            MiAssistantError::Channel(ChannelError::Cancelled)
        ));
        assert!(!dest.exists());
        assert!(!part.exists());
        clear_cancel();
    }

    /// Canal que nunca manda el OKAY de apertura: devuelve
    /// WRTE vacíos sin parar (un teléfono que habla sin
    /// abrir el canal) y al final cierra. La apertura debe
    /// agotar su límite total aunque haya actividad
    /// constante.
    struct NeverOpeningChannel {
        remaining: usize,
    }

    impl SyncChannel for NeverOpeningChannel {
        fn sync_open(&mut self, _service: &str) -> Result<u32, MiAssistantError> {
            Ok(1)
        }

        fn sync_read(&mut self) -> Result<AdbPacket, MiAssistantError> {
            if self.remaining == 0 {
                return Ok(AdbPacket {
                    cmd: CMD_CLSE,
                    arg0: 7,
                    arg1: 1,
                    data: Vec::new(),
                });
            }
            self.remaining -= 1;
            Ok(AdbPacket {
                cmd: CMD_WRTE,
                arg0: 7,
                arg1: 1,
                data: Vec::new(),
            })
        }

        fn sync_send(
            &mut self,
            _cmd: u32,
            _arg0: u32,
            _arg1: u32,
            _data: &[u8],
        ) -> Result<(), MiAssistantError> {
            Ok(())
        }

        fn sync_maxdata(&self) -> usize {
            1024 * 1024
        }
    }

    #[test]
    fn open_times_out_despite_constant_packets() {
        clear_cancel();
        // Un teléfono que manda WRTE sin parar y nunca el
        // OKAY: la apertura debe agotar su límite total.
        // Sin el arreglo, cada paquete reponía el reloj de
        // inactividad y la espera no terminaba nunca
        // (livelock). El reintento cubre la interferencia
        // de otro test en paralelo: si este devuelve
        // Cancelled, otro test puso el flag global a la vez
        // y se reintenta con un canal nuevo.
        let error = open_with_limit_retry_error(
            || NeverOpeningChannel {
                remaining: 100_000_000,
            },
            Duration::from_millis(100),
        );
        assert!(error.to_string().contains("timed out while opening"));
        clear_cancel();
    }
}
