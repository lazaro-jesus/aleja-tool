// adb/sync2.rs — Protocolo sync v2 de ADB (stat/list/send/recv), con Rust y nusb 0.2.9
//
// Encima de AdbStream (adb.rs), igual que sync.rs (v1): abre el
// servicio "sync:" con AdbConnection::open_service("sync:") y habla
// el protocolo binario de transferencia de archivos de adbd. Solo
// std: este módulo no usa nusb directamente.
//
// Qué hace:
// - SyncClientV2: stat(), list_dir(), recv() y send() en v2, sobre
//   un único stream "sync:" (varias operaciones seguidas, mismo
//   stream). Opt-in: la v1 (sync.rs) queda intacta y es el
//   comportamiento por defecto.
// - Registros anchos de 64 bits (sync_stat_v2 / sync_dent_v2 de
//   file_sync_protocol.h): tamaño u64 y tiempos i64, así que ya no
//   hay el tope de 4 GiB ni el de 2038 de la v1.
// - SND2/RCV2 con flags en el cable (SyncFlags): de momento solo
//   NONE (sin compresión); pedir brotli/lz4/zstd devuelve un error
//   claro, no un fallback silencioso.
// - La misma guarda de dry-run (§13.6 punto 9) que la v1 para el
//   send: con dry-run activo se valida y se anota, sin mandar
//   nada que escriba al teléfono.
//
// Qué NO hace:
// - No hay compresión (brotli/lz4/zstd): los codecs no están en
//   Cargo.toml y no se pueden añadir (regla del proyecto). Los
//   flags existen en el cable y se validan, pero solo NONE
//   funciona. Cuando haya codec, el camino es: mandar el flag
//   en SND2/RCV2 y (des)comprimir los trozos DATA.
// - No implementa lstat v2 ("LST2"): stat v2 ("STA2") basta para
//   lo que usa la herramienta; el demonio responde LST2 solo si
//   se pide LST2.
// - recv() guarda el archivo entero en memoria; para archivos
//   muy grandes usa recv_to_writer().
//
// Protocolo (AOSP, packages/modules/adb/file_sync_protocol.h,
// verificado; SYNC.TXT no documenta la v2):
// - Cada mensaje sync es: id de 4 bytes ASCII + entero de 4 bytes
//   little-endian + payload. Todos los enteros son little-endian.
// - Peticiones: STA2/LIS2 van con [id][len(path)][path]; SND2 va
//   con [SND2][len][path] seguido, en la misma escritura, del
//   setup [SND2][mode][flags] (12 bytes, mismo id); RCV2 va con
//   [RCV2][len][path] seguido del setup [RCV2][flags] (8 bytes).
//   La ruta no puede pasar de 1024 bytes (SyncRequest).
// - Respuestas: STA2 devuelve sync_stat_v2 (72 bytes): [STA2]
//   [error][dev u64][ino u64][mode][nlink][uid][gid][size u64]
//   [atime i64][mtime i64][ctime i64]. Si error != 0, el archivo
//   no existe (errno del demonio) y stat() devuelve None, como
//   hace el cliente de AOSP (FinishStat).
// - LIS2 devuelve registros sync_dent_v2 (76 bytes): como el stat
//   más [namelen] + nombre, y termina con un registro DONE
//   también de 76 bytes (solo importa el id). El cliente de AOSP
//   no filtra por el error de cada entrada: lo expone en
//   SyncEntryV2.error y es el que llama quien decide saltarla.
// - RECVv2/SENDv2: trozos DATA de 64 KiB como máximo, igual que
//   en v1; el DONE del SEND lleva el mtime en u32 (msg.data.size,
//   como en v1); tras el DONE el teléfono responde [OKAY][0] o
//   [FAIL][len][mensaje]. Con flags NONE, los trozos DATA van sin
//   comprimir, igual que en v1.
// - Features del CNXN que abren cada operación (el cliente de
//   AOSP las comprueba con CanUseFeature): "stat_v2" para stat,
//   "ls_v2" para list, "sendrecv_v2" para send/recv. Si el
//   dispositivo no anuncia la feature, la operación devuelve un
//   error claro en vez de mandar la petición a ciegas.
// - Sobre read_all_until(): NO se usa aquí, igual que en v1: el
//   stream sigue abierto entre operaciones y lo que marca el
//   final es DONE, no CLSE. Por eso el cliente lee bytes exactos
//   con deadline, operación a operación.
//
// Fuentes:
// - AOSP file_sync_protocol.h (packages/modules/adb): structs
//   sync_stat_v2/sync_dent_v2/sync_send_v2/sync_recv_v2, ids
//   STA2/LIS2/LST2/DNT2/SND2/RCV2 y SyncFlag (None=0, Brotli=1,
//   LZ4=2, Zstd=4, DryRun=0x80000000).
// - AOSP file_sync_client.cpp (client/): SendSend2 (petición +
//   setup en una sola escritura), SendRecv2, SendStat/FinishStat
//   (error != 0 -> no existe), SendLs/FinishLsImpl (DONE como
//   dent completo, namelen <= 255, sin filtrar por error),
//   SendLargeFileCompressed (DONE con mtime u32).
// - AOSP SERVICES.TXT: el servicio "sync:" es el mismo para v1
//   y v2; la versión la elige cada petición por su id.
//
// Cargo.toml: no hace falta ninguna dependencia nueva, solo std.
//
// Uso mínimo en main.rs:
//   mod adb;
//   ...
//   let mut sync = adb::sync2::SyncClientV2::open(&mut connection)?;
//   for entry in sync.list_dir("/sdcard")? {
//       println!("{} mode={:o} size={}", entry.name, entry.mode, entry.size);
//   }
//   let data = sync.recv("/sdcard/foto.jpg")?;
//   sync.send(&data, "/sdcard/copia.jpg", 0o100644)?;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::adb::sync::{DEFAULT_SYNC_TIMEOUT, SYNC_DATA_MAX};
use crate::adb::{AdbConnection, AdbStream};
use crate::core::bulk_channel::ChannelError;
use crate::core::dry_run::DryRun;

/// Longitud máxima de una ruta en una petición sync v2
/// (SyncRequest.path_length <= 1024, file_sync_protocol.h).
pub const SYNC_V2_MAX_PATH: usize = 1024;

/// Longitud máxima del nombre en un DNT2 (NAME_MAX, como el
/// cliente de AOSP en FinishLsImpl).
const MAX_DENT_NAME_LEN: usize = 255;

/// Tope de seguridad al leer un trozo DATA (16 MiB): el protocolo
/// dice 64 KiB, pero si la cabecera trae un valor corrupto no se
/// reserva memoria sin control.
const MAX_DATA_CHUNK: usize = 16 * 1024 * 1024;

/// Tope de seguridad para mensajes de error (1 MiB).
const MAX_NAME_LEN: usize = 1024 * 1024;

/// Tamaño en bytes del registro sync_stat_v2 (72).
const STAT_V2_LEN: usize = 72;
/// Tamaño en bytes del registro sync_dent_v2 sin el nombre (76).
const DENT_V2_LEN: usize = 76;

const ID_STA2: [u8; 4] = *b"STA2";
const ID_LIS2: [u8; 4] = *b"LIS2";
const ID_SND2: [u8; 4] = *b"SND2";
const ID_RCV2: [u8; 4] = *b"RCV2";
const ID_DNT2: [u8; 4] = *b"DNT2";
const ID_DONE: [u8; 4] = *b"DONE";
const ID_DATA: [u8; 4] = *b"DATA";
const ID_OKAY: [u8; 4] = *b"OKAY";
const ID_FAIL: [u8; 4] = *b"FAIL";
const ID_QUIT: [u8; 4] = *b"QUIT";

/// Flags del setup de SND2/RCV2 (SyncFlag de file_sync_protocol.h).
/// Solo NONE funciona en este cliente: no hay codecs de compresión
/// en Cargo.toml. Pedir compresión devuelve un error claro.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncFlags(pub u32);

impl SyncFlags {
    /// Sin compresión: los trozos DATA van tal cual, como en v1.
    pub const NONE: SyncFlags = SyncFlags(0);
    /// Brotli (kSyncFlagBrotli = 1). No soportado por este cliente.
    pub const BROTLI: SyncFlags = SyncFlags(1);
    /// LZ4 (kSyncFlagLZ4 = 2). No soportado por este cliente.
    pub const LZ4: SyncFlags = SyncFlags(2);
    /// Zstd (kSyncFlagZstd = 4). No soportado por este cliente.
    pub const ZSTD: SyncFlags = SyncFlags(4);
    /// Dry-run del lado del demonio (kSyncFlagDryRun). Existe en
    /// el protocolo, pero esta herramienta usa su propia guarda
    /// de dry-run en el host (§13.6 punto 9), así que no se
    /// manda nunca: con dry-run activo no sale nada por USB.
    pub const DRY_RUN: SyncFlags = SyncFlags(0x8000_0000);

    /// True si el flag pide algún algoritmo de compresión.
    pub fn has_compression(self) -> bool {
        self.0 & (Self::BROTLI.0 | Self::LZ4.0 | Self::ZSTD.0) != 0
    }

    /// True si hay bits que no son ninguno de los definidos.
    pub fn has_unknown_bits(self) -> bool {
        self.0 & !(Self::BROTLI.0 | Self::LZ4.0 | Self::ZSTD.0 | Self::DRY_RUN.0) != 0
    }
}

/// Una entrada de directorio (LIS2/DNT2) o el resultado de STA2,
/// con los campos anchos de la v2. `id` es la palabra id del
/// registro como número ("DNT2" = 0x54324e44 en list_dir(),
/// "STA2" = 0x54324154 en stat()). `error` es el errno del
/// demonio cuando no pudo hacer stat de la entrada (0 si fue
/// bien); el cliente de AOSP no filtra por él, así que tampoco
/// se filtra aquí: el que llama decide saltar la entrada.
/// `size` es u64 y los tiempos son i64 (segundos desde 1970):
/// ya no hay tope de 4 GiB ni de 2038. En stat(), `name` es la
/// ruta pedida: la respuesta no trae nombre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncEntryV2 {
    pub id: u32,
    pub error: u32,
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub atime: i64,
    pub mtime: i64,
    pub ctime: i64,
    pub name: String,
}

impl SyncEntryV2 {
    /// True si el demonio no pudo hacer stat de esta entrada
    /// (error != 0): modo/tamaño/tiempos no son fiables.
    pub fn has_error(&self) -> bool {
        self.error != 0
    }

    /// True si es un directorio (bits de tipo 0o040000).
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }

    /// True si es un archivo regular (bits de tipo 0o100000).
    pub fn is_file(&self) -> bool {
        self.mode & 0o170000 == 0o100000
    }

    /// True si es un enlace simbólico (bits de tipo 0o120000).
    pub fn is_link(&self) -> bool {
        self.mode & 0o170000 == 0o120000
    }
}

/// Cliente del protocolo sync v2: sobre un stream "sync:" abierto.
/// El stream se presta de la conexión, así que mientras el cliente
/// vive no se puede abrir otro servicio en esa conexión. Al soltar
/// el cliente sin quit(), el stream se cierra con CLSE (lo hace el
/// Drop de AdbStream); quit() es el cierre educado, con QUIT.
/// Cada operación comprueba primero que el dispositivo anuncie su
/// feature en el CNXN ("stat_v2", "ls_v2" o "sendrecv_v2"); si no
/// la anuncia, devuelve un error claro sin mandar nada.
pub struct SyncClientV2<'a> {
    stream: AdbStream<'a>,
    // Bytes ya leídos del stream y aún sin consumir: un WRTE puede
    // traer medio mensaje sync o varios mensajes a la vez.
    buffer: Vec<u8>,
    timeout: Duration,
    // Features vistas en la identity del CNXN, guardadas al abrir
    // (el stream ya no deja preguntar a la conexión después).
    has_stat_v2: bool,
    has_ls_v2: bool,
    has_sendrecv_v2: bool,
    /// Guardia de dry-run (§13.6 punto 9): con el dry-run activo,
    /// send()/send_with_mtime()/send_with_timeout()/
    /// send_with_flags() validan todo y anotan la acción en el
    /// plan, sin mandar nada que escriba al teléfono. Nace
    /// desactivada: solo sube de verdad cuando el que llama pone
    /// set_dry_run(false) a conciencia. La lectura
    /// (recv/list/stat) no necesita guarda: no escribe nada en
    /// el teléfono.
    dry_run: DryRun,
}

impl<'a> SyncClientV2<'a> {
    /// Abre el servicio "sync:" en esta conexión (ya autenticada)
    /// y devuelve el cliente, con el timeout por defecto (60 s).
    /// No exige ninguna feature al abrir: cada operación exige
    /// la suya cuando se llama.
    pub fn open(connection: &'a mut AdbConnection) -> Result<Self, ChannelError> {
        Self::open_with_timeout(connection, DEFAULT_SYNC_TIMEOUT)
    }

    /// Como open(), con un tiempo máximo de espera propio por operación.
    pub fn open_with_timeout(
        connection: &'a mut AdbConnection,
        timeout: Duration,
    ) -> Result<Self, ChannelError> {
        let has_stat_v2 = connection.has_feature("stat_v2");
        let has_ls_v2 = connection.has_feature("ls_v2");
        let has_sendrecv_v2 = connection.has_feature("sendrecv_v2");
        let stream = connection.open_service("sync:")?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
            timeout,
            has_stat_v2,
            has_ls_v2,
            has_sendrecv_v2,
            dry_run: DryRun::new(),
        })
    }

    /// Cambia el tiempo máximo de espera por defecto de las operaciones.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Tiempo máximo de espera por defecto de las operaciones.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9): con el
    /// dry-run activo, send()/send_with_mtime()/
    /// send_with_timeout()/send_with_flags() validan todo y
    /// anotan la acción en el plan, sin mandar nada al teléfono.
    /// Desactivarlo es la confirmación explícita del que llama
    /// para subir de verdad (§13.4).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
    }

    /// La guardia de dry-run: su plan es lo que se habría subido,
    /// en orden, sin haber tocado el teléfono.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan de dry-run en texto, una acción por línea.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
    }

    /// Lee los datos de un archivo del teléfono (STA2). Devuelve
    /// None si el demonio responde con error != 0 (no existe, sin
    /// permiso...): el errno viene en `error` pero no hay forma
    /// de distinguir los casos desde fuera, así que se descarta
    /// igual que en la v1. `name` de la entrada es la ruta pedida.
    pub fn stat(&mut self, path: &str) -> Result<Option<SyncEntryV2>, ChannelError> {
        self.stat_with_timeout(path, self.timeout)
    }

    /// Como stat(), con un tiempo máximo de espera propio.
    pub fn stat_with_timeout(
        &mut self,
        path: &str,
        timeout: Duration,
    ) -> Result<Option<SyncEntryV2>, ChannelError> {
        self.require_feature(self.has_stat_v2, "stat_v2")?;
        self.check_path(path)?;
        self.check_clean()?;
        self.send_message(&ID_STA2, path.as_bytes())?;
        let deadline = Instant::now() + timeout;
        let id = self.read_id(deadline)?;
        if id == ID_STA2 {
            // El resto del sync_stat_v2 (68 bytes): error, dev,
            // ino, modo, nlink, uid, gid, tamaño, atime, mtime
            // y ctime. Todo little-endian.
            let rest = self.read_bytes(STAT_V2_LEN - 4, deadline)?;
            let entry = parse_stat_v2(&id, &rest, path)?;
            if entry.error != 0 {
                Ok(None)
            } else {
                Ok(Some(entry))
            }
        } else if id == ID_FAIL {
            let message = self.read_fail_message(deadline)?;
            Err(ChannelError::Protocol(message))
        } else {
            Err(ChannelError::Protocol(format!(
                "unexpected sync id {} in STA2",
                id_to_string(&id)
            )))
        }
    }

    /// Lista los archivos de un directorio del teléfono (LIS2).
    /// Si la ruta no existe o no es un directorio, el teléfono
    /// responde DONE enseguida y devuelve una lista vacía. Las
    /// entradas con error != 0 se devuelven igual (como hace el
    /// cliente de AOSP): el que llama las salta mirando
    /// `has_error()`.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<SyncEntryV2>, ChannelError> {
        self.list_dir_with_timeout(path, self.timeout)
    }

    /// Como list_dir(), con un tiempo máximo de espera propio.
    pub fn list_dir_with_timeout(
        &mut self,
        path: &str,
        timeout: Duration,
    ) -> Result<Vec<SyncEntryV2>, ChannelError> {
        self.require_feature(self.has_ls_v2, "ls_v2")?;
        self.check_path(path)?;
        self.check_clean()?;
        self.send_message(&ID_LIS2, path.as_bytes())?;
        let deadline = Instant::now() + timeout;
        let mut entries = Vec::new();
        loop {
            let id = self.read_id(deadline)?;
            if id == ID_DNT2 {
                // El resto del sync_dent_v2 (72 bytes): error,
                // dev, ino, modo, nlink, uid, gid, tamaño, atime,
                // mtime, ctime y namelen; detrás va el nombre.
                let rest = self.read_bytes(DENT_V2_LEN - 4, deadline)?;
                let namelen = le_u32(&rest[DENT_V2_LEN - 4 - 4..])? as usize;
                if namelen > MAX_DENT_NAME_LEN {
                    return Err(ChannelError::Protocol(format!(
                        "DNT2 name too large: {namelen} bytes"
                    )));
                }
                let name_bytes = self.read_bytes(namelen, deadline)?;
                entries.push(parse_dent_v2(&id, &rest, &name_bytes)?);
            } else if id == ID_DONE {
                // El DONE del LIS2 es un registro dent completo
                // (76 bytes): se consumen los 72 bytes restantes
                // para no dejar bytes que corrompan la siguiente
                // operación en este mismo stream.
                let _ = self.read_bytes(DENT_V2_LEN - 4, deadline)?;
                return Ok(entries);
            } else if id == ID_FAIL {
                let message = self.read_fail_message(deadline)?;
                return Err(ChannelError::Protocol(message));
            } else {
                return Err(ChannelError::Protocol(format!(
                    "unexpected sync id {} in LIS2",
                    id_to_string(&id)
                )));
            }
        }
    }

    /// Descarga un archivo entero del teléfono a memoria (RCV2,
    /// sin compresión). Para archivos muy grandes usa
    /// recv_to_writer() en su lugar.
    pub fn recv(&mut self, remote_path: &str) -> Result<Vec<u8>, ChannelError> {
        self.recv_with_timeout(remote_path, self.timeout)
    }

    /// Como recv(), con un tiempo máximo de espera propio.
    pub fn recv_with_timeout(
        &mut self,
        remote_path: &str,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::new();
        self.recv_to_writer_with_flags(remote_path, &mut out, SyncFlags::NONE, timeout)?;
        Ok(out)
    }

    /// Como recv(), pidiendo los flags dados. De momento solo
    /// SyncFlags::NONE funciona: cualquier compresión devuelve
    /// error antes de mandar nada.
    pub fn recv_with_flags(
        &mut self,
        remote_path: &str,
        flags: SyncFlags,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::new();
        self.recv_to_writer_with_flags(remote_path, &mut out, flags, timeout)?;
        Ok(out)
    }

    /// Descarga un archivo del teléfono escribiéndolo en `writer`
    /// (por ejemplo, un archivo local) a medida que llega, sin
    /// guardarlo entero en memoria. Devuelve los bytes descargados.
    pub fn recv_to_writer(
        &mut self,
        remote_path: &str,
        writer: &mut dyn std::io::Write,
    ) -> Result<u64, ChannelError> {
        self.recv_to_writer_with_flags(remote_path, writer, SyncFlags::NONE, self.timeout)
    }

    /// Como recv_to_writer(), con un tiempo máximo de espera propio.
    pub fn recv_to_writer_with_timeout(
        &mut self,
        remote_path: &str,
        writer: &mut dyn std::io::Write,
        timeout: Duration,
    ) -> Result<u64, ChannelError> {
        self.recv_to_writer_with_flags(remote_path, writer, SyncFlags::NONE, timeout)
    }

    /// Como recv_to_writer(), con los flags dados y un tiempo
    /// máximo de espera propio.
    pub fn recv_to_writer_with_flags(
        &mut self,
        remote_path: &str,
        writer: &mut dyn std::io::Write,
        flags: SyncFlags,
        timeout: Duration,
    ) -> Result<u64, ChannelError> {
        self.require_feature(self.has_sendrecv_v2, "sendrecv_v2")?;
        self.check_flags(flags)?;
        self.check_path(remote_path)?;
        self.check_clean()?;
        self.send_recv2_request(remote_path, flags)?;
        let deadline = Instant::now() + timeout;
        let mut total: u64 = 0;
        loop {
            let id = self.read_id(deadline)?;
            if id == ID_DATA {
                let len = self.read_u32(deadline)? as usize;
                if len > MAX_DATA_CHUNK {
                    return Err(ChannelError::Protocol(format!(
                        "DATA chunk too large: {len} bytes"
                    )));
                }
                let chunk = self.read_bytes(len, deadline)?;
                writer.write_all(&chunk).map_err(|error| {
                    ChannelError::Protocol(format!("write failed: {error}"))
                })?;
                total += len as u64;
            } else if id == ID_DONE {
                // El DONE del RCV2 es solo la cabecera de 8 bytes;
                // el valor se ignora (igual que en v1).
                let _ = self.read_u32(deadline)?;
                return Ok(total);
            } else if id == ID_FAIL {
                let message = self.read_fail_message(deadline)?;
                return Err(ChannelError::Protocol(message));
            } else {
                return Err(ChannelError::Protocol(format!(
                    "unexpected sync id {} in RCV2",
                    id_to_string(&id)
                )));
            }
        }
    }

    /// Sube `data` al teléfono como `remote_path`, con el modo Unix
    /// dado (incluye el tipo de archivo, por ejemplo 0o100644 para
    /// un archivo regular con rw-r--r--). La fecha de modificación
    /// que recibe el archivo es la hora actual. En dry-run solo se
    /// valida y se anota la acción, sin mandar nada al teléfono.
    pub fn send(
        &mut self,
        data: &[u8],
        remote_path: &str,
        mode: u32,
    ) -> Result<(), ChannelError> {
        let mtime = current_unix_time();
        self.send_inner(data, remote_path, mode, mtime, SyncFlags::NONE, self.timeout)
    }

    /// Como send(), con la fecha de modificación (segundos desde
    /// 1970) que recibirá el archivo en el teléfono.
    pub fn send_with_mtime(
        &mut self,
        data: &[u8],
        remote_path: &str,
        mode: u32,
        mtime: u32,
    ) -> Result<(), ChannelError> {
        self.send_inner(data, remote_path, mode, mtime, SyncFlags::NONE, self.timeout)
    }

    /// Como send(), con un tiempo máximo de espera propio para la
    /// respuesta del teléfono tras la subida. La subida en sí usa
    /// el timeout de 5 s por transferencia bulk de cada trozo.
    pub fn send_with_timeout(
        &mut self,
        data: &[u8],
        remote_path: &str,
        mode: u32,
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        let mtime = current_unix_time();
        self.send_inner(data, remote_path, mode, mtime, SyncFlags::NONE, timeout)
    }

    /// Como send(), con la fecha de modificación, los flags de
    /// SND2 y un tiempo máximo de espera propios. De momento solo
    /// SyncFlags::NONE funciona: cualquier compresión devuelve
    /// error antes de mandar nada.
    pub fn send_with_flags(
        &mut self,
        data: &[u8],
        remote_path: &str,
        mode: u32,
        mtime: u32,
        flags: SyncFlags,
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        self.send_inner(data, remote_path, mode, mtime, flags, timeout)
    }

    /// Termina el modo sync: envía QUIT y cierra el stream (CLSE).
    /// Después de esto el cliente ya no se puede usar.
    pub fn quit(&mut self) -> Result<(), ChannelError> {
        self.send_header(&ID_QUIT, 0)?;
        self.stream.close()
    }

    fn send_inner(
        &mut self,
        data: &[u8],
        remote_path: &str,
        mode: u32,
        mtime: u32,
        flags: SyncFlags,
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        self.require_feature(self.has_sendrecv_v2, "sendrecv_v2")?;
        self.check_flags(flags)?;
        self.check_path(remote_path)?;
        self.check_clean()?;
        // Dry-run (§13.6 punto 9): el stream ya se comprobó limpio
        // y la ruta y los flags ya se validaron; se anota lo que se
        // habría subido y se vuelve sin mandar SND2, DATA ni DONE
        // al teléfono. send()/send_with_mtime()/
        // send_with_timeout()/send_with_flags() pasan todos por
        // aquí, así que los cuatro quedan cubiertos con esta
        // única guarda.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "sync v2 send",
                format!("{remote_path} (mode {mode:07o})"),
                data.len() as u64,
            );
            return Ok(());
        }
        self.send_send2_request(remote_path, mode, flags)?;
        for chunk in data.chunks(SYNC_DATA_MAX) {
            self.send_message(&ID_DATA, chunk)?;
        }
        // DONE sin payload: el mtime va escondido en el campo de
        // longitud, igual que en v1 (file_sync_client.cpp lo hace
        // así también para la v2).
        self.send_header(&ID_DONE, mtime)?;
        let deadline = Instant::now() + timeout;
        let id = self.read_id(deadline)?;
        if id == ID_OKAY {
            let _ = self.read_u32(deadline)?;
            Ok(())
        } else if id == ID_FAIL {
            let message = self.read_fail_message(deadline)?;
            Err(ChannelError::Protocol(message))
        } else if id == ID_DATA {
            // Igual que en v1: un DATA tras el DONE es un fallo y
            // su contenido es el mensaje.
            let len = self.read_u32(deadline)? as usize;
            if len > MAX_NAME_LEN {
                return Err(ChannelError::Protocol(
                    "unexpected DATA after SEND DONE".to_string(),
                ));
            }
            let bytes = self.read_bytes(len, deadline)?;
            Err(ChannelError::Protocol(format!(
                "push failed: {}",
                String::from_utf8_lossy(&bytes)
            )))
        } else {
            Err(ChannelError::Protocol(format!(
                "unexpected sync id {} after SND2 DONE",
                id_to_string(&id)
            )))
        }
    }

    /// Falla si el dispositivo no anuncia la feature del CNXN que
    /// necesita la operación: mejor un error claro que mandar la
    /// petición a ciegas a un demonio que no la entiende.
    fn require_feature(&self, has: bool, feature: &str) -> Result<(), ChannelError> {
        if has {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "device does not advertise {feature}: sync v2 not supported by this device"
            )))
        }
    }

    /// Falla si los flags piden compresión (sin codec en este
    /// cliente) o traen bits desconocidos.
    fn check_flags(&self, flags: SyncFlags) -> Result<(), ChannelError> {
        if flags.has_unknown_bits() {
            return Err(ChannelError::Protocol(format!(
                "unknown sync v2 flags: 0x{:08x}",
                flags.0
            )));
        }
        if flags.has_compression() {
            return Err(ChannelError::Protocol(format!(
                "sync v2 compression flags 0x{:08x} not supported by this client (no codec available)",
                flags.0
            )));
        }
        Ok(())
    }

    /// Falla si la ruta pasa de 1024 bytes (SyncRequest).
    /// En v2 la ruta va sola (sin ",modo" detrás), así que las
    /// comas están permitidas, al contrario que en v1.
    fn check_path(&self, path: &str) -> Result<(), ChannelError> {
        if path.len() > SYNC_V2_MAX_PATH {
            Err(ChannelError::Protocol(format!(
                "sync v2 path too long: {} bytes (max {SYNC_V2_MAX_PATH})",
                path.len()
            )))
        } else {
            Ok(())
        }
    }

    /// Falla si quedaron bytes sin consumir de la operación anterior:
    /// eso es un desajuste del protocolo y la siguiente operación
    /// leería basura.
    fn check_clean(&self) -> Result<(), ChannelError> {
        if self.buffer.is_empty() {
            Ok(())
        } else {
            Err(ChannelError::Protocol(format!(
                "sync v2 stream out of sync: {} unread bytes",
                self.buffer.len()
            )))
        }
    }

    /// Envía un mensaje sync completo: [id][len][payload].
    fn send_message(&mut self, id: &[u8; 4], payload: &[u8]) -> Result<(), ChannelError> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        self.stream.write(&out)
    }

    /// Envía solo una cabecera sync de 8 bytes: [id][value], sin payload.
    fn send_header(&mut self, id: &[u8; 4], value: u32) -> Result<(), ChannelError> {
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(id);
        out.extend_from_slice(&value.to_le_bytes());
        self.stream.write(&out)
    }

    /// Envía la petición SND2 y su setup en una sola escritura
    /// (como hace el cliente de AOSP en SendSend2): [SND2][len]
    /// [path][SND2][mode][flags].
    fn send_send2_request(
        &mut self,
        path: &str,
        mode: u32,
        flags: SyncFlags,
    ) -> Result<(), ChannelError> {
        let mut out = Vec::with_capacity(8 + path.len() + 12);
        out.extend_from_slice(&ID_SND2);
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&ID_SND2);
        out.extend_from_slice(&mode.to_le_bytes());
        out.extend_from_slice(&flags.0.to_le_bytes());
        self.stream.write(&out)
    }

    /// Envía la petición RCV2 y su setup en una sola escritura
    /// (como hace el cliente de AOSP en SendRecv2): [RCV2][len]
    /// [path][RCV2][flags].
    fn send_recv2_request(&mut self, path: &str, flags: SyncFlags) -> Result<(), ChannelError> {
        let mut out = Vec::with_capacity(8 + path.len() + 8);
        out.extend_from_slice(&ID_RCV2);
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&ID_RCV2);
        out.extend_from_slice(&flags.0.to_le_bytes());
        self.stream.write(&out)
    }

    /// Lee exactamente `out.len()` bytes del stream, juntando WRTEs
    /// en el búfer interno. Si el teléfono cierra el stream o se
    /// agota el deadline, devuelve error. Ojo: si un timeout de
    /// transferencia llega con un mensaje a medias, esos bytes se
    /// pierden (la misma salvedad que en adb.rs y sync.rs); en la
    /// práctica, el teléfono responde enseguida o envía datos sin
    /// pausa durante una transferencia, así que no ocurre.
    fn read_exact(&mut self, out: &mut [u8], deadline: Instant) -> Result<(), ChannelError> {
        let mut filled = 0;
        while filled < out.len() {
            if !self.buffer.is_empty() {
                let take = (out.len() - filled).min(self.buffer.len());
                out[filled..filled + take].copy_from_slice(&self.buffer[..take]);
                self.buffer.drain(..take);
                filled += take;
                continue;
            }
            if Instant::now() >= deadline {
                return Err(ChannelError::Protocol(
                    "sync v2 operation timed out".to_string(),
                ));
            }
            match self.stream.read() {
                Ok(Some(chunk)) => self.buffer.extend_from_slice(&chunk),
                Ok(None) => {
                    return Err(ChannelError::Protocol(
                        "sync v2 stream closed by device".to_string(),
                    ));
                }
                Err(error) if error.is_timeout() => {
                    // Sin datos en esta ventana de 5 s: se sigue
                    // esperando hasta el deadline.
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Lee exactamente `len` bytes del stream.
    fn read_bytes(&mut self, len: usize, deadline: Instant) -> Result<Vec<u8>, ChannelError> {
        let mut out = vec![0u8; len];
        self.read_exact(&mut out, deadline)?;
        Ok(out)
    }

    /// Lee un entero de 4 bytes little-endian.
    fn read_u32(&mut self, deadline: Instant) -> Result<u32, ChannelError> {
        let bytes = self.read_bytes(4, deadline)?;
        le_u32(&bytes)
    }

    /// Lee un id sync de 4 bytes ASCII.
    fn read_id(&mut self, deadline: Instant) -> Result<[u8; 4], ChannelError> {
        let bytes = self.read_bytes(4, deadline)?;
        bytes_to_id(&bytes)
    }

    /// Lee el mensaje de un FAIL: [len][mensaje] tras el id.
    fn read_fail_message(&mut self, deadline: Instant) -> Result<String, ChannelError> {
        let len = self.read_u32(deadline)? as usize;
        if len > MAX_NAME_LEN {
            return Err(ChannelError::Protocol(format!(
                "FAIL message too large: {len} bytes"
            )));
        }
        let bytes = self.read_bytes(len, deadline)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Interpreta 4 bytes little-endian como u32. Falla si no son
/// exactamente 4: sin unwrap, el llamador decide el error.
fn le_u32(bytes: &[u8]) -> Result<u32, ChannelError> {
    let array: [u8; 4] = match bytes.try_into() {
        Ok(array) => array,
        Err(_) => {
            return Err(ChannelError::Protocol(format!(
                "short u32 read: {} bytes",
                bytes.len()
            )))
        }
    };
    Ok(u32::from_le_bytes(array))
}

/// Interpreta 8 bytes little-endian como u64.
fn le_u64(bytes: &[u8]) -> Result<u64, ChannelError> {
    let array: [u8; 8] = match bytes.try_into() {
        Ok(array) => array,
        Err(_) => {
            return Err(ChannelError::Protocol(format!(
                "short u64 read: {} bytes",
                bytes.len()
            )))
        }
    };
    Ok(u64::from_le_bytes(array))
}

/// Interpreta 8 bytes little-endian como i64.
fn le_i64(bytes: &[u8]) -> Result<i64, ChannelError> {
    let array: [u8; 8] = match bytes.try_into() {
        Ok(array) => array,
        Err(_) => {
            return Err(ChannelError::Protocol(format!(
                "short i64 read: {} bytes",
                bytes.len()
            )))
        }
    };
    Ok(i64::from_le_bytes(array))
}

/// Interpreta 4 bytes como id sync ([u8; 4]).
fn bytes_to_id(bytes: &[u8]) -> Result<[u8; 4], ChannelError> {
    let array: [u8; 4] = match bytes.try_into() {
        Ok(array) => array,
        Err(_) => {
            return Err(ChannelError::Protocol(format!(
                "short sync id read: {} bytes",
                bytes.len()
            )))
        }
    };
    Ok(array)
}

/// Parsea un sync_stat_v2: el id ya leído más los 68 bytes
/// restantes (error, dev, ino, modo, nlink, uid, gid, tamaño,
/// atime, mtime, ctime), todos little-endian.
fn parse_stat_v2(
    id: &[u8; 4],
    rest: &[u8],
    path: &str,
) -> Result<SyncEntryV2, ChannelError> {
    if rest.len() != STAT_V2_LEN - 4 {
        return Err(ChannelError::Protocol(format!(
            "short STA2 record: {} bytes",
            rest.len()
        )));
    }
    Ok(SyncEntryV2 {
        id: u32::from_le_bytes(*id),
        error: le_u32(&rest[0..4])?,
        dev: le_u64(&rest[4..12])?,
        ino: le_u64(&rest[12..20])?,
        mode: le_u32(&rest[20..24])?,
        nlink: le_u32(&rest[24..28])?,
        uid: le_u32(&rest[28..32])?,
        gid: le_u32(&rest[32..36])?,
        size: le_u64(&rest[36..44])?,
        atime: le_i64(&rest[44..52])?,
        mtime: le_i64(&rest[52..60])?,
        ctime: le_i64(&rest[60..68])?,
        name: path.to_string(),
    })
}

/// Parsea un sync_dent_v2: el id ya leído, los 72 bytes restantes
/// (error, dev, ino, modo, nlink, uid, gid, tamaño, atime, mtime,
/// ctime, namelen) y el nombre ya leído aparte.
fn parse_dent_v2(
    id: &[u8; 4],
    rest: &[u8],
    name_bytes: &[u8],
) -> Result<SyncEntryV2, ChannelError> {
    if rest.len() != DENT_V2_LEN - 4 {
        return Err(ChannelError::Protocol(format!(
            "short DNT2 record: {} bytes",
            rest.len()
        )));
    }
    Ok(SyncEntryV2 {
        id: u32::from_le_bytes(*id),
        error: le_u32(&rest[0..4])?,
        dev: le_u64(&rest[4..12])?,
        ino: le_u64(&rest[12..20])?,
        mode: le_u32(&rest[20..24])?,
        nlink: le_u32(&rest[24..28])?,
        uid: le_u32(&rest[28..32])?,
        gid: le_u32(&rest[32..36])?,
        size: le_u64(&rest[36..44])?,
        atime: le_i64(&rest[44..52])?,
        mtime: le_i64(&rest[52..60])?,
        ctime: le_i64(&rest[60..68])?,
        name: String::from_utf8_lossy(name_bytes).into_owned(),
    })
}

/// Un id sync de 4 bytes como texto, para los mensajes de error.
fn id_to_string(id: &[u8; 4]) -> String {
    String::from_utf8_lossy(id).into_owned()
}

/// Segundos desde 1970, o 0 si el reloj del sistema no lo sabe.
fn current_unix_time() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as u32)
        .unwrap_or(0)
}
