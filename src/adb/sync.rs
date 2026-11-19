// adb/sync.rs — Protocolo sync: de ADB (push/pull/list/stat), con Rust y nusb 0.2.9
//
// Encima de AdbStream (adb.rs): abre el servicio "sync:" con
// AdbConnection::open_service("sync:") y habla el protocolo binario
// de transferencia de archivos de adbd. Solo std: este módulo no
// usa nusb directamente.
//
// Qué hace:
// - SyncClient: list_dir(), stat(), recv(), send() y quit() sobre un
//   único stream "sync:" (varias operaciones seguidas, mismo stream).
// - Lector con búfer: un WRTE puede traer medio mensaje sync o varios
//   mensajes a la vez; el cliente junta los bytes y lee exactamente
//   lo que pide cada respuesta.
// - Deadline por operación (60 s por defecto, con variantes
//   _with_timeout) para transferencias largas.
//
// Qué NO hace:
// - No implementa sync v2 (STA2/LIS2/DNT2, SND2/RCV2, sendrecv_v2 ni
//   compresión): solo v1, que lo soportan todos los dispositivos.
//   La v2 vive en sync2.rs (SyncClientV2, opt-in) y la v1 de aquí
//   queda intacta como comportamiento por defecto.
// - recv() guarda el archivo entero en memoria; para archivos muy
//   grandes usa recv_to_writer().
// - No hay shell v2 ni otros servicios: eso vive en adb.rs.
//
// Protocolo (verificado contra las fuentes de abajo):
// - Cada mensaje sync es: id de 4 bytes ASCII + entero de 4 bytes
//   little-endian ("length", con usos distintos según el mensaje) +
//   payload de esa longitud. Todos los enteros son little-endian.
// - Peticiones: LIST/STAT/RECV van con [id][len(path)][path];
//   SEND va con [SEND][len]["path,mode"] (modo en DECIMAL, por
//   ejemplo 33188 para 0o100644); DATA va con [DATA][len][trozo]
//   (trozos de 64 KiB como máximo); el DONE del SEND va con
//   [DONE][mtime] sin payload; QUIT va con [QUIT][0].
// - Respuestas: STAT devuelve un registro fijo de 16 bytes
//   [STAT][mode][size][time]; LIST devuelve registros DENT de 20
//   bytes [DENT][mode][size][time][namelen] + nombre, y termina con
//   un registro DONE también de 20 bytes (id DONE, resto a cero);
//   RECV devuelve trozos DATA y termina con [DONE][0] (8 bytes, el
//   valor se ignora); tras el DONE del SEND el teléfono responde
//   [OKAY][0] o [FAIL][len][mensaje]. FAIL es siempre
//   [FAIL][len][mensaje].
// - El campo `id` de SyncEntry es la palabra id del registro como
//   número ("DENT" = 0x544e4544, "STAT" = 0x54415453).
// - Tamaños y tiempos son u32: archivos de más de 4 GiB y fechas
//   más allá de 2038 no caben en sync v1.
// - Sobre read_all_until(): NO se usa aquí a propósito. Ese método
//   lee hasta que el teléfono cierra el stream (CLSE), pero en sync
//   el stream sigue abierto entre operaciones: lo que marca el final
//   es DONE, no CLSE. Por eso el cliente lee bytes exactos con
//   deadline, operación a operación.
//
// Fuentes:
// - AOSP SYNC.TXT (packages/modules/adb/SYNC.TXT): encuadre de 8
//   bytes, DENT, SEND con modo decimal, DONE del SEND con mtime,
//   trozos DATA de 64 KiB como máximo.
// - Chromium python-adb, adb/filesync_protocol.py: Stat lee '<4I'
//   (16 bytes), List lee '<5I' (20 bytes por registro DENT y por el
//   DONE final), Pull lee '<2I' (DATA/DONE de 8 bytes), Push manda
//   SEND como "path,mode" decimal y DONE con size=mtime.
// - AOSP file_sync_service.cpp / file_sync_client.cpp: do_list
//   escribe el DONE como un dent completo (sizeof(msg.dent)),
//   handle_send_file lee el mtime de DONE (msg.data.size) y responde
//   OKAY, SendSyncFail manda [FAIL][len][mensaje].
// - adbhandbook.com, "Inside the adb protocol": resumen del sync
//   (STAT/LIST/RECV/SEND, DONE con mtime, tope de 64 KiB, v2).
//
// Cargo.toml: no hace falta ninguna dependencia nueva, solo std.
//
// Uso mínimo en main.rs:
//   mod adb;
//   ...
//   let mut sync = adb::sync::SyncClient::open(&mut connection)?;
//   for entry in sync.list_dir("/sdcard")? {
//       println!("{} mode={:o} size={}", entry.name, entry.mode, entry.size);
//   }
//   let data = sync.recv("/sdcard/foto.jpg")?;
//   sync.send(&data, "/sdcard/copia.jpg", 0o100644)?;
//   sync.quit()?;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::adb::{AdbConnection, AdbStream};
use crate::core::bulk_channel::ChannelError;
use crate::core::dry_run::DryRun;

/// Tiempo máximo de espera por defecto de cada operación sync (60 s).
pub const DEFAULT_SYNC_TIMEOUT: Duration = Duration::from_secs(60);

/// Tamaño máximo de un trozo DATA al enviar (SYNC_DATA_MAX, 64 KiB).
pub const SYNC_DATA_MAX: usize = 64 * 1024;

/// Tope de seguridad al leer un trozo DATA (16 MiB): el protocolo
/// dice 64 KiB, pero si la cabecera trae un valor corrupto no se
/// reserva memoria sin control.
const MAX_DATA_CHUNK: usize = 16 * 1024 * 1024;

/// Tope de seguridad para nombres y mensajes de error (1 MiB): los
/// nombres de archivo reales son de 255 bytes como mucho.
const MAX_NAME_LEN: usize = 1024 * 1024;

const ID_STAT: [u8; 4] = *b"STAT";
const ID_LIST: [u8; 4] = *b"LIST";
const ID_SEND: [u8; 4] = *b"SEND";
const ID_RECV: [u8; 4] = *b"RECV";
const ID_DENT: [u8; 4] = *b"DENT";
const ID_DONE: [u8; 4] = *b"DONE";
const ID_DATA: [u8; 4] = *b"DATA";
const ID_OKAY: [u8; 4] = *b"OKAY";
const ID_FAIL: [u8; 4] = *b"FAIL";
const ID_QUIT: [u8; 4] = *b"QUIT";

/// Una entrada de directorio (LIST) o el resultado de STAT.
/// `id` es la palabra id del registro como número: "DENT"
/// (0x544e4544) en list_dir(), "STAT" (0x54415453) en stat().
/// `mode` es el modo Unix completo (tipo + permisos), `size` el
/// tamaño en bytes y `time` la última modificación (segundos desde
/// 1970). En stat(), `name` es la ruta pedida: la respuesta no trae
/// nombre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncEntry {
    pub id: u32,
    pub mode: u32,
    pub size: u32,
    pub time: u32,
    pub name: String,
}

impl SyncEntry {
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

/// Cliente del protocolo sync: sobre un stream "sync:" abierto.
/// El stream se presta de la conexión, así que mientras el cliente
/// vive no se puede abrir otro servicio en esa conexión. Al soltar
/// el cliente sin quit(), el stream se cierra con CLSE (lo hace el
/// Drop de AdbStream); quit() es el cierre educado, con QUIT.
pub struct SyncClient<'a> {
    stream: AdbStream<'a>,
    // Bytes ya leídos del stream y aún sin consumir: un WRTE puede
    // traer medio mensaje sync o varios mensajes a la vez.
    buffer: Vec<u8>,
    timeout: Duration,
    /// Guardia de dry-run (§13.6 punto 9): con el dry-run activo,
    /// send()/send_with_mtime()/send_with_timeout() validan todo y
    /// anotan la acción en el plan, sin mandar nada que escriba al
    /// teléfono. Nace desactivada: solo sube de verdad cuando el
    /// que llama pone set_dry_run(false) a conciencia. La lectura
    /// (recv/list/stat) no necesita guarda: no escribe nada en el
    /// teléfono.
    dry_run: DryRun,
}

impl<'a> SyncClient<'a> {
    /// Abre el servicio "sync:" en esta conexión (ya autenticada) y
    /// devuelve el cliente, con el timeout por defecto (60 s).
    pub fn open(connection: &'a mut AdbConnection) -> Result<Self, ChannelError> {
        Self::open_with_timeout(connection, DEFAULT_SYNC_TIMEOUT)
    }

    /// Como open(), con un tiempo máximo de espera propio por operación.
    pub fn open_with_timeout(
        connection: &'a mut AdbConnection,
        timeout: Duration,
    ) -> Result<Self, ChannelError> {
        let stream = connection.open_service("sync:")?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
            timeout,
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
    /// dry-run activo, send()/send_with_mtime()/send_with_timeout()
    /// validan todo y anotan la acción en el plan, sin mandar nada
    /// que escriba al teléfono. Desactivarlo es la confirmación
    /// explícita del que llama para subir de verdad (§13.4).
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

    /// Lista los archivos de un directorio del teléfono. Si la ruta
    /// no existe o no es un directorio, el teléfono responde DONE
    /// enseguida y devuelve una lista vacía.
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<SyncEntry>, ChannelError> {
        self.list_dir_with_timeout(path, self.timeout)
    }

    /// Como list_dir(), con un tiempo máximo de espera propio.
    pub fn list_dir_with_timeout(
        &mut self,
        path: &str,
        timeout: Duration,
    ) -> Result<Vec<SyncEntry>, ChannelError> {
        self.check_clean()?;
        self.send_message(&ID_LIST, path.as_bytes())?;
        let deadline = Instant::now() + timeout;
        let mut entries = Vec::new();
        loop {
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Protocol("stopped by user".to_string()));
            }
            let id = self.read_id(deadline)?;
            if id == ID_DENT {
                let mode = self.read_u32(deadline)?;
                let size = self.read_u32(deadline)?;
                let time = self.read_u32(deadline)?;
                let namelen = self.read_u32(deadline)? as usize;
                if namelen > MAX_NAME_LEN {
                    return Err(ChannelError::Protocol(format!(
                        "DENT name too large: {namelen} bytes"
                    )));
                }
                let name_bytes = self.read_bytes(namelen, deadline)?;
                entries.push(SyncEntry {
                    id: u32::from_le_bytes(id),
                    mode,
                    size,
                    time,
                    name: String::from_utf8_lossy(&name_bytes).into_owned(),
                });
            } else if id == ID_DONE {
                // El DONE del LIST es un registro dent completo (20
                // bytes): se consumen los 16 bytes restantes (modo,
                // tamaño, tiempo y longitud del nombre, todos a cero)
                // para no dejar bytes que corrompan la siguiente
                // operación en este mismo stream.
                let _ = self.read_bytes(16, deadline)?;
                return Ok(entries);
            } else if id == ID_FAIL {
                let message = self.read_fail_message(deadline)?;
                return Err(ChannelError::Protocol(message));
            } else {
                return Err(ChannelError::Protocol(format!(
                    "unexpected sync id {} in LIST",
                    id_to_string(&id)
                )));
            }
        }
    }

    /// Lee los datos de un archivo del teléfono. Devuelve None si el
    /// teléfono responde FAIL (no existe, sin permiso...): el teléfono
    /// no distingue los casos, así que el mensaje de error se descarta.
    /// `name` de la entrada es la ruta pedida.
    pub fn stat(&mut self, path: &str) -> Result<Option<SyncEntry>, ChannelError> {
        self.stat_with_timeout(path, self.timeout)
    }

    /// Como stat(), con un tiempo máximo de espera propio.
    pub fn stat_with_timeout(
        &mut self,
        path: &str,
        timeout: Duration,
    ) -> Result<Option<SyncEntry>, ChannelError> {
        self.check_clean()?;
        self.send_message(&ID_STAT, path.as_bytes())?;
        let deadline = Instant::now() + timeout;
        let id = self.read_id(deadline)?;
        if id == ID_STAT {
            let mode = self.read_u32(deadline)?;
            let size = self.read_u32(deadline)?;
            let time = self.read_u32(deadline)?;
            Ok(Some(SyncEntry {
                id: u32::from_le_bytes(id),
                mode,
                size,
                time,
                name: path.to_string(),
            }))
        } else if id == ID_FAIL {
            let _ = self.read_fail_message(deadline)?;
            Ok(None)
        } else {
            Err(ChannelError::Protocol(format!(
                "unexpected sync id {} in STAT",
                id_to_string(&id)
            )))
        }
    }

    /// Descarga un archivo entero del teléfono a memoria. Para
    /// archivos muy grandes usa recv_to_writer() en su lugar.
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
        self.recv_to_writer_with_timeout(remote_path, &mut out, timeout)?;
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
        self.recv_to_writer_with_timeout(remote_path, writer, self.timeout)
    }

    /// Como recv_to_writer(), con un tiempo máximo de espera propio.
    pub fn recv_to_writer_with_timeout(
        &mut self,
        remote_path: &str,
        writer: &mut dyn std::io::Write,
        timeout: Duration,
    ) -> Result<u64, ChannelError> {
        self.check_clean()?;
        self.send_message(&ID_RECV, remote_path.as_bytes())?;
        let deadline = Instant::now() + timeout;
        let mut total: u64 = 0;
        loop {
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Protocol("stopped by user".to_string()));
            }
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
                // El DONE del RECV es solo la cabecera de 8 bytes; el
                // valor se ignora (SYNC.TXT). No hay payload detrás.
                let _ = self.read_u32(deadline)?;
                return Ok(total);
            } else if id == ID_FAIL {
                let message = self.read_fail_message(deadline)?;
                return Err(ChannelError::Protocol(message));
            } else {
                return Err(ChannelError::Protocol(format!(
                    "unexpected sync id {} in RECV",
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
        self.send_inner(data, remote_path, mode, mtime, self.timeout)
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
        self.send_inner(data, remote_path, mode, mtime, self.timeout)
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
        self.send_inner(data, remote_path, mode, mtime, timeout)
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
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        self.check_clean()?;
        // La ruta no puede llevar coma: el teléfono parte "path,mode"
        // por la última coma.
        if remote_path.contains(',') {
            return Err(ChannelError::Protocol(
                "remote path must not contain ','".to_string(),
            ));
        }
        // Dry-run (§13.6 punto 9): el stream ya se comprobó limpio
        // y la ruta ya se validó; se anota lo que se habría subido
        // y se vuelve sin mandar SEND, DATA ni DONE al teléfono.
        // send()/send_with_mtime()/send_with_timeout() pasan todos
        // por aquí, así que los tres quedan cubiertos con esta
        // única guarda.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "sync send",
                format!("{remote_path} (mode {mode:07o})"),
                data.len() as u64,
            );
            return Ok(());
        }
        let spec = format!("{remote_path},{mode}");
        self.send_message(&ID_SEND, spec.as_bytes())?;
        for chunk in data.chunks(SYNC_DATA_MAX) {
            if crate::core::cancel::cancel_requested() {
                return Err(ChannelError::Protocol("stopped by user".to_string()));
            }
            self.send_message(&ID_DATA, chunk)?;
        }
        // DONE sin payload: el mtime va escondido en el campo de
        // longitud (chromium lo comenta como "#youhadonejob").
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
            // El cliente de AOSP ignora el id aquí; chromium trata un
            // DATA tras el DONE como fallo y usa su contenido de
            // mensaje.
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
                "unexpected sync id {} after SEND DONE",
                id_to_string(&id)
            )))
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
                "sync stream out of sync: {} unread bytes",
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

    /// Lee exactamente `out.len()` bytes del stream, juntando WRTEs
    /// en el búfer interno. Si el teléfono cierra el stream o se
    /// agota el deadline, devuelve error. Ojo: si un timeout de
    /// transferencia llega con un mensaje a medias, esos bytes se
    /// pierden (la misma salvedad que en adb.rs); en la práctica, el
    /// teléfono responde enseguida o envía datos sin pausa durante
    /// una transferencia, así que no ocurre.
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
                    "sync operation timed out".to_string(),
                ));
            }
            match self.stream.read() {
                Ok(Some(chunk)) => self.buffer.extend_from_slice(&chunk),
                Ok(None) => {
                    return Err(ChannelError::Protocol(
                        "sync stream closed by device".to_string(),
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
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    /// Lee un id sync de 4 bytes ASCII.
    fn read_id(&mut self, deadline: Instant) -> Result<[u8; 4], ChannelError> {
        let bytes = self.read_bytes(4, deadline)?;
        Ok(bytes.try_into().unwrap())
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
