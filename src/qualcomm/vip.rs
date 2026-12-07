// VIP — Validated Image Programming (Firehose digest tables).
//
// Cuando el secure boot está fusionado y el programmer se compiló
// con VIP, el programmer exige una tabla firmada de digests SHA-256
// (un digest por cada paquete host->dispositivo) antes de aceptar
// el primer paquete Firehose, y tablas encadenadas cada cierto
// número de paquetes. Sin la tabla correcta el equipo rechaza el
// paquete y se detiene: un paquete rechazado no se puede recuperar,
// hay que volver a entrar en EDL y empezar de cero.
//
// Esto NO es "Sahara VIP": no hay nada de VIP en Sahara (la
// verificación de la firma del programmer en Sahara solo se ve
// como un status distinto de 0 en END_OF_IMAGE, y eso lo trata
// sahara.rs). Tampoco es la autenticación de servidor OEM (Xiaomi
// EDL Auth, OPPO): esa es propietaria, sin protocolo público, y
// no se puede implementar.
//
// Fuente primaria (leída 2026-12-02, qualcomm/qdl master,
// BSD-3-Clause): src/vip.c, src/vip.h, src/firehose.c
// (firehose_vip_send_table, firehose_detect_and_configure,
// firehose_try_configure) y docs/vip.md. Verificado en fuente
// primaria en esta lectura:
// - MAX_CHAINED_FILES = 32 (vip.h:53) — ya NO es solo una
//   afirmación de UltronTool PROTOCOL.md §5.1.
// - Enum de estado (vip.h:38-50): VIP_DISABLED, VIP_INIT,
//   VIP_SEND_NEXT_TABLE, VIP_SEND_DATA, VIP_MAX.
// - vip_transfer_send_raw (vip.c:739-811): el fichero entero se
//   lee a un búfer y se envía en UNA sola escritura qdl_write
//   (la capa USB puede trocear, pero a nivel VIP no hay chunks).
// - vip_transfer_handle_tables (vip.c:814-903): en VIP_INIT envía
//   la tabla firmada, frames_sent = 0, frames_left = 53,
//   fh_parse_status = true; en VIP_SEND_NEXT_TABLE envía la
//   encadenada que toca, frames_sent = 0, frames_left = 255,
//   fh_parse_status = true, chained_cur += 1; después cuenta el
//   paquete que se va a enviar (frames_sent += 1) y si llega a
//   frames_left pasa a VIP_SEND_NEXT_TABLE.
// - firehose_vip_send_table (firehose.c:767-809): tras cada envío
//   de tabla, si vip_transfer_status_check_needed() (que solo
//   devuelve fh_parse_status) espera un <response value="ACK">
//   con firehose_read(30000) y luego vip_transfer_clear_status().
//   O sea: el ACK de 30 s se espera tras CADA tabla (firmada y
//   cada encadenada), no solo tras la primera.
// - firehose_detect_and_configure (firehose.c:3204-3355): con
//   tablas, drena los logs de arranque 5 s antes de configure;
//   tablas sin anuncio del programmer -> aviso y se sigue sin
//   tablas (VIP_DISABLED); sin tablas pero con anuncio -> error
//   "programmer requires VIP, but no --vip-table-path was
//   provided" (en qdl ese error sale tras un intento de
//   configure; ALEJA lo saca ANTES de cualquier <configure>,
//   gracias al drenaje previo — ver FirehoseSession::start).
// - firehose_try_configure (firehose.c:1091-1119): con VIP activo
//   se salta el sondeo de tamaño de sector (esos reads no están
//   en la tabla de digests).
//
// Formatos (docs/vip.md + vip.c create_chained_tables):
// - DigestsToSign.bin: primeros 53 digests + SHA-256 de la
//   ChainedTableOfDigests0.bin completa (53*32+32 = 1728 B).
// - DigestsToSign.bin.mbn: lo anterior convertido a MBN (v6) y
//   FIRMADO con sectools --image-id=VIP. Es lo que va por el
//   cable; su tamaño varía (MBN envuelto) y aquí NO se valida
//   su forma interna: solo se exige que exista y no esté vacío.
// - ChainedTableOfDigests<N>.bin: 255 digests cada una; no final:
//   + SHA-256 de la siguiente tabla (255*32+32 = 8192 B); final:
//   + un byte 0x00 (k*32+1, k <= 255; llena: 8161 B).
//
// Generación offline de digests (qdl --create-digests): NO
// implementada en este lote. Necesita un replay byte-exacto del
// plan contra un transporte de simulación que auto-ACK y hashee
// cada paquete (vip_gen_chunk_init/update/store), y la firma
// posterior pertenece a la infraestructura del OEM (claves
// privadas que la herramienta no puede tener). Ver el sketch
// TODO al final de este archivo.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::core::bulk_channel::ChannelError;

use super::transport::EdlChannel;

/// Marcador del log de arranque del programmer que anuncia VIP
/// (qdl firehose.c:101-146, VIP_PROGRAMMER_MARKER; se compara por
/// prefijo estable — aquí con contains, porque el log real lleva
/// un prefijo "INFO: " y un sufijo con el tamaño).
pub const VIP_PROGRAMMER_MARKER: &str = "VIP is enabled, receiving the signed table";
/// Digests (frames) que cubre la tabla firmada (qdl vip.h:
/// MAX_DIGESTS_PER_SIGNED_FILE 54 = 53 digests + 1 hash de cadena).
pub const VIP_FIRST_TABLE_FRAMES: usize = 53;
/// Digests (frames) que cubre cada tabla encadenada (qdl vip.h:
/// MAX_DIGESTS_PER_CHAINED_FILE 256 = 255 digests + 1 hash de cadena).
pub const VIP_CHAINED_TABLE_FRAMES: usize = 255;
/// Máximo de tablas encadenadas (qdl vip.h:53, MAX_CHAINED_FILES).
pub const VIP_MAX_CHAINED_TABLES: usize = 32;
/// Espera del ACK tras enviar una tabla (qdl firehose.c:790,
/// firehose_read(qdl, 30000, ...)).
pub const VIP_TABLE_ACK_TIMEOUT: Duration = Duration::from_secs(30);
/// Drenaje de los logs de arranque antes de configure (qdl
/// firehose_detect_and_configure(..., timeout_s = 5)).
pub const VIP_STARTUP_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Tamaño de un digest SHA-256.
const VIP_DIGEST_LEN: usize = 32;
/// Tamaño de una tabla encadenada no final: 255 digests + hash de
/// la siguiente tabla.
const VIP_CHAINED_TABLE_FULL_LEN: usize =
    VIP_CHAINED_TABLE_FRAMES * VIP_DIGEST_LEN + VIP_DIGEST_LEN;
/// Nombre del fichero de la tabla firmada dentro de la carpeta.
const VIP_SIGNED_TABLE_FILE: &str = "DigestsToSign.bin.mbn";
/// Prefijo de los ficheros de tablas encadenadas.
const VIP_CHAINED_TABLE_PREFIX: &str = "ChainedTableOfDigests";

/// Tablas de digests VIP cargadas de una carpeta (lo que el
/// usuario aporta: la tabla firmada la firma el OEM/vendedor, la
/// herramienta no puede generarla ni firmarla).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VipTables {
    /// Contenido íntegro de DigestsToSign.bin.mbn (MBN firmado,
    /// tamaño variable; se envía tal cual por el cable).
    pub signed: Vec<u8>,
    /// Contenido íntegro de cada ChainedTableOfDigests<N>.bin
    /// presente, en orden de N (N = 0, 1, ... sin huecos).
    pub chained: Vec<Vec<u8>>,
}

impl VipTables {
    /// Carga una carpeta de tablas VIP: DigestsToSign.bin.mbn
    /// (obligatorio, no vacío) + ChainedTableOfDigests<N>.bin
    /// (N = 0.. mientras existan, como mucho
    /// VIP_MAX_CHAINED_TABLES, como qdl vip_transfer_init).
    /// Valida las formas (qdl docs/vip.md + vip.c
    /// create_chained_tables): cada encadenada salvo la última
    /// mide exactamente 8192 B; la última mide k*32+1
    /// (1 <= k <= 255). La tabla firmada no se valida por dentro
    /// (MBN v6 firmado; su forma exacta no es verificable sin
    /// las herramientas del OEM).
    pub fn load(dir: &Path) -> Result<Self, ChannelError> {
        let signed_path = dir.join(VIP_SIGNED_TABLE_FILE);
        let signed = std::fs::read(&signed_path).map_err(|error| {
            ChannelError::Protocol(format!(
                "cannot read VIP signed table {}: {error} (expected a folder with DigestsToSign.bin.mbn and ChainedTableOfDigests<N>.bin, generated for this exact flash plan and signed by the OEM/vendor)",
                signed_path.display()
            ))
        })?;
        if signed.is_empty() {
            return Err(ChannelError::Protocol(format!(
                "VIP signed table {} is empty",
                signed_path.display()
            )));
        }
        let mut chained = Vec::new();
        for index in 0..VIP_MAX_CHAINED_TABLES {
            let path: PathBuf = dir.join(format!("{VIP_CHAINED_TABLE_PREFIX}{index}.bin"));
            match std::fs::read(&path) {
                Ok(bytes) => chained.push(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => {
                    return Err(ChannelError::Protocol(format!(
                        "cannot read VIP chained table {}: {error}",
                        path.display()
                    )));
                }
            }
        }
        // Valida las formas: todas salvo la última son 8192 B
        // exactos; la última es k*32+1 (el byte final 0x00 en
        // vez del hash de la siguiente tabla).
        for (index, table) in chained.iter().enumerate() {
            let is_last = index + 1 == chained.len();
            if !is_last {
                if table.len() != VIP_CHAINED_TABLE_FULL_LEN {
                    return Err(ChannelError::Protocol(format!(
                        "VIP chained table {VIP_CHAINED_TABLE_PREFIX}{index}.bin has {} bytes, expected {VIP_CHAINED_TABLE_FULL_LEN} (non-final chained tables hold 255 digests + the next table's hash)",
                        table.len()
                    )));
                }
            } else if table.len() < VIP_DIGEST_LEN + 1
                || table.len() > VIP_CHAINED_TABLE_FRAMES * VIP_DIGEST_LEN + 1
                || (table.len() - 1) % VIP_DIGEST_LEN != 0
            {
                return Err(ChannelError::Protocol(format!(
                    "VIP chained table {VIP_CHAINED_TABLE_PREFIX}{index}.bin has {} bytes, expected k*32+1 (1 <= k <= 255) for the final chained table",
                    table.len()
                )));
            }
        }
        Ok(Self { signed, chained })
    }
}

/// Estado VIP de la sesión (nombres propios; qdl usa
/// VIP_DISABLED / VIP_INIT / VIP_SEND_NEXT_TABLE /
/// VIP_SEND_DATA en vip.h:38-50 — aquí TablesProvided cubre
/// VIP_INIT y Active cubre VIP_SEND_DATA/VIP_SEND_NEXT_TABLE,
/// porque la necesidad de la siguiente encadenada se deriva de
/// frames_sent, sin un estado aparte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VipState {
    /// Sin VIP: o no se dieron tablas, o se dieron pero el
    /// programmer nunca anunció VIP (degradado, qdl pone
    /// VIP_DISABLED y sigue sin tablas).
    Disabled,
    /// Tablas cargadas, tabla firmada aún no enviada (qdl
    /// VIP_INIT). Transición de una sola vía a Active.
    TablesProvided,
    /// Tabla firmada enviada y aceptada; cada paquete consume
    /// un digest (qdl VIP_SEND_DATA / VIP_SEND_NEXT_TABLE).
    Active,
}

/// Sesión VIP: decide cuándo va cada tabla por el cable y lleva
/// la cuenta de frames consumidos.
pub struct VipSession {
    /// Estado actual.
    pub state: VipState,
    /// True cuando algún <log> del programmer anunció VIP
    /// (marcador VIP_PROGRAMMER_MARKER). Se comprueba en cada
    /// log que se lee, como qdl firehose_read().
    pub programmer_requires_vip: bool,
    /// Paquetes (frames) ya enviados con VIP activo. Lo
    /// incrementa after_packet(); before_packet() lo usa para
    /// saber si toca la siguiente tabla encadenada.
    frames_sent: usize,
    /// Índice de la siguiente tabla encadenada a enviar.
    next_chained: usize,
    /// Tablas cargadas (None si no se dieron).
    tables: Option<VipTables>,
    /// Reflejo de qdl fh_parse_status: true justo después de
    /// enviar una tabla (firmada o encadenada), hasta que se
    /// lee su ACK. El ACK se espera en línea en el mismo
    /// envío, así que solo es true entre el write y el read.
    status_check_pending: bool,
}

impl VipSession {
    /// Nueva sesión: con tablas queda en TablesProvided (qdl
    /// VIP_INIT tras vip_transfer_init), sin ellas Disabled.
    pub fn new(tables: Option<VipTables>) -> Self {
        let state = if tables.is_some() {
            VipState::TablesProvided
        } else {
            VipState::Disabled
        };
        Self {
            state,
            programmer_requires_vip: false,
            frames_sent: 0,
            next_chained: 0,
            tables,
            status_check_pending: false,
        }
    }

    /// True si hay tablas cargadas (hayan sido anunciadas o no).
    pub fn has_tables(&self) -> bool {
        self.tables.is_some()
    }

    /// True si VIP está activo (tabla firmada enviada y aceptada).
    pub fn is_active(&self) -> bool {
        self.state == VipState::Active
    }

    /// Frames (paquetes) ya enviados con VIP activo.
    pub fn frames_sent(&self) -> usize {
        self.frames_sent
    }

    /// Índice de la siguiente tabla encadenada a enviar.
    pub fn next_chained(&self) -> usize {
        self.next_chained
    }

    /// Reflejo de qdl vip_transfer_status_check_needed(): true
    /// cuando se acaba de enviar una tabla y falta leer su ACK.
    pub fn status_check_needed(&self) -> bool {
        self.status_check_pending
    }

    /// Marca un <log> del programmer: si contiene el marcador
    /// VIP, el programmer exige VIP (qdl
    /// firehose_check_vip_marker, con el prefijo estable).
    pub fn note_log(&mut self, log: &str) {
        if log.contains(VIP_PROGRAMMER_MARKER) {
            self.programmer_requires_vip = true;
        }
    }

    /// Degrada a Disabled cuando se dieron tablas pero el
    /// programmer nunca anunció VIP (qdl
    /// firehose_detect_and_configure: aviso y se sigue sin
    /// tablas). Las tablas quedan cargadas pero nunca se envían.
    pub fn demote(&mut self) {
        self.state = VipState::Disabled;
    }

    /// Envía la tabla firmada en crudo, en una sola escritura
    /// (qdl vip_transfer_send_raw: un solo qdl_write del
    /// fichero entero), y espera su ACK 30 s si hace falta el
    /// chequeo de estado (qdl firehose_vip_send_table: tras
    /// cada tabla, fh_parse_status es true y se hace
    /// firehose_read(30000)). Transición de una sola vía a
    /// Active; si ya está Active, no hace nada (la tabla solo
    /// se envía una vez por sesión).
    pub fn send_signed_table(
        &mut self,
        transport: &mut dyn EdlChannel,
    ) -> Result<(), ChannelError> {
        match self.state {
            VipState::Active => Ok(()),
            VipState::Disabled => Err(ChannelError::Protocol(
                "cannot send VIP signed table: no VIP digest tables were provided".to_string(),
            )),
            VipState::TablesProvided => {
                let signed = self
                    .tables
                    .as_ref()
                    .map(|tables| tables.signed.clone())
                    .ok_or_else(|| {
                        ChannelError::Protocol(
                            "cannot send VIP signed table: no VIP digest tables were provided"
                                .to_string(),
                        )
                    })?;
                self.send_table_raw(transport, &signed)?;
                self.state = VipState::Active;
                self.frames_sent = 0;
                self.next_chained = 0;
                Ok(())
            }
        }
    }

    /// Antes de CADA paquete host->dispositivo (documento XML o
    /// chunk de datos): si el estado es TablesProvided, envía
    /// la tabla firmada primero (qdl la envía perezoso en el
    /// primer firehose_write); si está Active y se agotaron los
    /// digests de la tabla en curso (53, luego 53+255k), envía
    /// la siguiente tabla encadenada en crudo antes del paquete.
    /// Error si se agotan las tablas encadenadas: el paquete no
    /// se envía (enviarlo sin digest lo rechazaría el equipo y
    /// la sesión quedaría desincronizada sin recuperación).
    /// No cuenta el paquete: eso lo hace after_packet().
    pub fn before_packet(&mut self, transport: &mut dyn EdlChannel) -> Result<(), ChannelError> {
        match self.state {
            VipState::Disabled => Ok(()),
            VipState::TablesProvided => self.send_signed_table(transport),
            VipState::Active => {
                if self.frames_sent >= VIP_FIRST_TABLE_FRAMES {
                    let needed =
                        (self.frames_sent - VIP_FIRST_TABLE_FRAMES) / VIP_CHAINED_TABLE_FRAMES;
                    if needed >= self.next_chained {
                        // Solo puede tocar la inmediata siguiente:
                        // si needed saltó más de una, la cuenta
                        // de frames se desincronizó.
                        if needed != self.next_chained {
                            return Err(ChannelError::Protocol(format!(
                                "VIP frame accounting desynced: {} frames sent but only {} chained tables sent",
                                self.frames_sent, self.next_chained
                            )));
                        }
                        let chained = self
                            .tables
                            .as_ref()
                            .and_then(|tables| tables.chained.get(self.next_chained))
                            .ok_or_else(|| {
                                ChannelError::Protocol(format!(
                                    "VIP digest tables exhausted: frame {} needs ChainedTableOfDigests{}.bin, but no more chained tables were provided; the session cannot continue (re-enter EDL and restart with complete tables)",
                                    self.frames_sent, self.next_chained
                                ))
                            })?
                            .clone();
                        self.send_table_raw(transport, &chained)?;
                        self.next_chained += 1;
                    }
                }
                Ok(())
            }
        }
    }

    /// Después de enviar un paquete con éxito: consume un
    /// digest (qdl vip_transfer_handle_tables cuenta el paquete
    /// que se acaba de enviar). La tabla en sí no consume
    /// digest: send_table_raw no pasa por aquí.
    pub fn after_packet(&mut self) {
        if self.state == VipState::Active {
            self.frames_sent += 1;
        }
    }

    /// Envía una tabla (firmada o encadenada) en crudo, en una
    /// sola escritura, y espera su ACK 30 s (qdl
    /// vip_transfer_send_raw + firehose_vip_send_table).
    fn send_table_raw(
        &mut self,
        transport: &mut dyn EdlChannel,
        table: &[u8],
    ) -> Result<(), ChannelError> {
        transport.write(table)?;
        // qdl pone fh_parse_status = true al enviar cada tabla.
        self.status_check_pending = true;
        if self.status_check_needed() {
            self.wait_table_ack(transport)?;
            // qdl vip_transfer_clear_status() tras leer el ACK.
            self.status_check_pending = false;
        }
        Ok(())
    }

    /// Espera un <response value="ACK"> hasta
    /// VIP_TABLE_ACK_TIMEOUT (qdl firehose_read(30000,
    /// firehose_generic_parser)). NAK o timeout: error, la
    /// tabla no fue aceptada y la sesión no puede seguir.
    fn wait_table_ack(&mut self, transport: &mut dyn EdlChannel) -> Result<(), ChannelError> {
        let deadline = Instant::now() + VIP_TABLE_ACK_TIMEOUT;
        let mut text = String::new();
        loop {
            match transport.try_read_packet(Duration::from_millis(100))? {
                Some(bytes) => {
                    text.push_str(&String::from_utf8_lossy(&bytes));
                    if let Some(value) = table_ack_value(&text) {
                        if value == "ACK" {
                            return Ok(());
                        }
                        return Err(ChannelError::Protocol(format!(
                            "VIP digest table rejected by device (response value=\"{value}\"): {text}",
                        )));
                    }
                }
                None => {
                    if Instant::now() >= deadline {
                        return Err(ChannelError::Protocol(format!(
                            "timed out waiting for VIP digest table ACK after {}s",
                            VIP_TABLE_ACK_TIMEOUT.as_secs()
                        )));
                    }
                }
            }
        }
    }
}

/// El value del primer tag <response ...> del texto, si lo hay
/// (copia mínima de firehose::response_value, que es privada de
/// ese módulo; solo se usa para el ACK de la tabla VIP).
fn table_ack_value(text: &str) -> Option<&str> {
    let start = text.find("<response")?;
    let after = &text[start..];
    let needle = "value=\"";
    let pos = after.find(needle)?;
    let value = &after[pos + needle.len()..];
    let end = value.find('"')?;
    Some(&value[..end])
}

// TODO (generación offline de digests, qdl --create-digests):
// Reproducir el plan entero contra un transporte de simulación
// que auto-ACK y hashee cada paquete byte-exacto con SHA-256
// (qdl vip_gen_chunk_init/update/store en vip.c), y a partir de
// DIGEST_TABLE.bin (todos los digests en orden) construir
// DigestsToSign.bin (primeros 53 + SHA-256 de la encadenada 0)
// y las ChainedTableOfDigests<N>.bin (255 digests cada una, con
// el hash de la siguiente encadenada hacia atrás, y 0x00 final
// en la última; ver vip.c create_chained_tables). El replay debe
// ejecutar EXACTAMENTE la secuencia que ejecutará la sesión real
// (mismos bytes de configure, mismos XML de program, mismo
// troceado, mismo payload): cualquier divergencia (lectura de
// backup, verificación por relectura, sondeo de sector, tamaño
// de payload renegociado) invalida la tabla. La firma posterior
// (sectools --image-id=VIP con las claves del OEM) queda FUERA
// del alcance de la herramienta: sin las claves privadas del
// OEM no se puede firmar DigestsToSign.bin.mbn.
// Sketch (no implementado en este lote):
//   pub struct VipDigestSet { pub full_table: Vec<u8>, pub to_sign: Vec<u8>, pub chained: Vec<Vec<u8>> }
//   pub fn create_digests(plan: &VipPlan, payload_size: usize, ...) -> Result<VipDigestSet, ChannelError>;

#[cfg(test)]
mod tests {
    use super::super::transport::FakeEdlTransport;
    use super::*;

    fn ack_packet() -> Vec<u8> {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><data><response value=\"ACK\" /></data>"
            .to_vec()
    }

    fn temp_vip_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aleja-vip-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp vip dir");
        dir
    }

    fn write_tables(dir: &Path, signed_len: usize, chained_lens: &[usize]) {
        std::fs::write(dir.join(VIP_SIGNED_TABLE_FILE), vec![0xABu8; signed_len])
            .expect("signed table");
        for (index, len) in chained_lens.iter().enumerate() {
            std::fs::write(
                dir.join(format!("{VIP_CHAINED_TABLE_PREFIX}{index}.bin")),
                vec![0xCDu8; *len],
            )
            .expect("chained table");
        }
    }

    #[test]
    fn marker_detection_matches_the_full_startup_line() {
        let mut session = VipSession::new(None);
        assert!(!session.programmer_requires_vip);
        session.note_log("Firehose version 1.0");
        assert!(!session.programmer_requires_vip);
        session.note_log("INFO: VIP is enabled, receiving the signed table of size 8192");
        assert!(session.programmer_requires_vip);
    }

    #[test]
    fn new_session_state_follows_tables() {
        assert_eq!(VipSession::new(None).state, VipState::Disabled);
        let tables = VipTables {
            signed: vec![1, 2, 3],
            chained: vec![],
        };
        assert_eq!(
            VipSession::new(Some(tables)).state,
            VipState::TablesProvided
        );
    }

    #[test]
    fn load_reads_signed_and_chained_tables() {
        let dir = temp_vip_dir("load");
        // Encadenada 0 no final (8192 B) + encadenada 1 final
        // con 10 digests (10*32+1).
        write_tables(&dir, 1728, &[8192, 10 * 32 + 1]);
        let tables = VipTables::load(&dir).expect("load");
        assert_eq!(tables.signed.len(), 1728);
        assert_eq!(tables.chained.len(), 2);
        assert_eq!(tables.chained[0].len(), 8192);
        assert_eq!(tables.chained[1].len(), 321);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_accepts_a_single_final_chained_table() {
        let dir = temp_vip_dir("single-final");
        write_tables(&dir, 100, &[255 * 32 + 1]);
        let tables = VipTables::load(&dir).expect("load");
        assert_eq!(tables.chained.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_accepts_no_chained_tables() {
        let dir = temp_vip_dir("no-chained");
        write_tables(&dir, 100, &[]);
        let tables = VipTables::load(&dir).expect("load");
        assert!(tables.chained.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_a_missing_signed_table() {
        let dir = temp_vip_dir("no-signed");
        let error = VipTables::load(&dir).expect_err("no signed table must fail");
        assert!(
            error.to_string().contains("DigestsToSign.bin.mbn"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_an_empty_signed_table() {
        let dir = temp_vip_dir("empty-signed");
        write_tables(&dir, 0, &[]);
        let error = VipTables::load(&dir).expect_err("empty signed table must fail");
        assert!(error.to_string().contains("empty"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_a_short_non_final_chained_table() {
        let dir = temp_vip_dir("short-mid");
        write_tables(&dir, 100, &[100, 32 + 1]);
        let error = VipTables::load(&dir).expect_err("non-final table must be 8192 B");
        assert!(error.to_string().contains("8192"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_a_misshapen_final_chained_table() {
        let dir = temp_vip_dir("bad-final");
        // Última tabla de 100 B: no es k*32+1.
        write_tables(&dir, 100, &[100]);
        let error = VipTables::load(&dir).expect_err("final table must be k*32+1");
        assert!(error.to_string().contains("k*32+1"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_rejects_a_full_size_final_chained_table() {
        let dir = temp_vip_dir("full-final");
        // Última tabla de 8192 B: serían 255 digests + hash de
        // una siguiente tabla que no existe.
        write_tables(&dir, 100, &[8192]);
        let error = VipTables::load(&dir).expect_err("final table cannot be 8192 B");
        assert!(error.to_string().contains("k*32+1"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn send_signed_table_writes_the_signed_bytes_and_goes_active_once() {
        let signed = vec![0x11u8; 64];
        let tables = VipTables {
            signed: signed.clone(),
            chained: vec![],
        };
        let mut session = VipSession::new(Some(tables));
        let mut fake = FakeEdlTransport::new(vec![ack_packet()], vec![]);
        let written = fake.written_handle();
        session
            .send_signed_table(&mut fake)
            .expect("send signed table");
        assert_eq!(session.state, VipState::Active);
        assert_eq!(session.frames_sent(), 0);
        assert!(!session.status_check_needed());
        assert_eq!(*written.lock().expect("written"), signed);
        // Segunda llamada: no reenvía (transición de una vía).
        session
            .send_signed_table(&mut fake)
            .expect("second send is a no-op");
        assert_eq!(written.lock().expect("written").len(), signed.len());
    }

    #[test]
    fn send_signed_table_without_tables_fails() {
        let mut session = VipSession::new(None);
        let mut fake = FakeEdlTransport::new(vec![], vec![]);
        let error = session
            .send_signed_table(&mut fake)
            .expect_err("no tables must fail");
        assert!(
            error.to_string().contains("no VIP digest tables"),
            "{error}"
        );
    }

    #[test]
    fn send_signed_table_rejects_a_nak() {
        let tables = VipTables {
            signed: vec![0x11u8; 64],
            chained: vec![],
        };
        let mut session = VipSession::new(Some(tables));
        let nak = b"<?xml version=\"1.0\"?><data><response value=\"NAK\" /></data>".to_vec();
        let mut fake = FakeEdlTransport::new(vec![nak], vec![]);
        let error = session
            .send_signed_table(&mut fake)
            .expect_err("NAK must fail");
        assert!(error.to_string().contains("rejected"), "{error}");
        assert_eq!(session.state, VipState::TablesProvided);
    }

    /// Sesión activa con una encadenada: 53 paquetes y el
    /// before_packet() 54 envía la encadenada antes del paquete.
    fn active_session_with_chained() -> (VipSession, Vec<u8>, Vec<u8>) {
        let signed = vec![0x11u8; 64];
        let chained0 = vec![0x22u8; 8192 - 32 + 1]; // final: 255*32+1
        let tables = VipTables {
            signed: signed.clone(),
            chained: vec![chained0.clone()],
        };
        let session = VipSession::new(Some(tables));
        (session, signed, chained0)
    }

    #[test]
    fn chained_table_is_sent_after_53_frames() {
        let (mut session, signed, chained0) = active_session_with_chained();
        // ACK de la tabla firmada + ACK de la encadenada.
        let mut fake = FakeEdlTransport::new(vec![ack_packet(), ack_packet()], vec![]);
        let written = fake.written_handle();
        session
            .send_signed_table(&mut fake)
            .expect("send signed table");
        for _ in 0..53 {
            session.before_packet(&mut fake).expect("before packet");
            session.after_packet();
        }
        assert_eq!(session.frames_sent(), 53);
        assert_eq!(session.next_chained(), 0);
        // El paquete 54: antes que él va la encadenada 0.
        session.before_packet(&mut fake).expect("before packet 54");
        session.after_packet();
        assert_eq!(session.next_chained(), 1);
        assert_eq!(session.frames_sent(), 54);
        let raw: Vec<u8> = written.lock().expect("written").clone();
        assert_eq!(raw.len(), signed.len() + chained0.len());
        assert_eq!(&raw[..signed.len()], signed.as_slice());
        assert_eq!(&raw[signed.len()..], chained0.as_slice());
    }

    #[test]
    fn no_chained_table_is_sent_before_frame_53() {
        let (mut session, signed, _chained0) = active_session_with_chained();
        let mut fake = FakeEdlTransport::new(vec![ack_packet()], vec![]);
        let written = fake.written_handle();
        session
            .send_signed_table(&mut fake)
            .expect("send signed table");
        for _ in 0..52 {
            session.before_packet(&mut fake).expect("before packet");
            session.after_packet();
        }
        // Solo la tabla firmada ha ido por el cable.
        assert_eq!(written.lock().expect("written").len(), signed.len());
    }

    #[test]
    fn before_packet_errors_when_chained_tables_run_out() {
        let tables = VipTables {
            signed: vec![0x11u8; 64],
            chained: vec![],
        };
        let mut session = VipSession::new(Some(tables));
        let mut fake = FakeEdlTransport::new(vec![ack_packet()], vec![]);
        session
            .send_signed_table(&mut fake)
            .expect("send signed table");
        for _ in 0..53 {
            session.before_packet(&mut fake).expect("before packet");
            session.after_packet();
        }
        let error = session
            .before_packet(&mut fake)
            .expect_err("no chained tables must fail at frame 53");
        assert!(error.to_string().contains("exhausted"), "{error}");
        assert_eq!(session.state, VipState::Active);
    }

    #[test]
    fn before_packet_sends_the_signed_table_when_tables_provided() {
        // Como qdl: el primer firehose_write envía la tabla
        // firmada aunque start() no la haya enviado antes.
        let tables = VipTables {
            signed: vec![0x11u8; 64],
            chained: vec![],
        };
        let mut session = VipSession::new(Some(tables));
        let mut fake = FakeEdlTransport::new(vec![ack_packet()], vec![]);
        let written = fake.written_handle();
        session.before_packet(&mut fake).expect("before packet");
        session.after_packet();
        assert_eq!(session.state, VipState::Active);
        assert_eq!(session.frames_sent(), 1);
        assert_eq!(written.lock().expect("written").len(), 64);
    }

    #[test]
    fn before_packet_is_a_noop_when_disabled() {
        let mut session = VipSession::new(None);
        let mut fake = FakeEdlTransport::new(vec![], vec![]);
        session
            .before_packet(&mut fake)
            .expect("disabled is a no-op");
        session.after_packet();
        assert_eq!(session.frames_sent(), 0);
        assert!(fake.written_handle().lock().expect("written").is_empty());
    }

    #[test]
    fn demote_disables_vip_without_sending_tables() {
        let tables = VipTables {
            signed: vec![0x11u8; 64],
            chained: vec![],
        };
        let mut session = VipSession::new(Some(tables));
        session.demote();
        assert_eq!(session.state, VipState::Disabled);
        let mut fake = FakeEdlTransport::new(vec![], vec![]);
        session
            .before_packet(&mut fake)
            .expect("demoted is a no-op");
        assert!(fake.written_handle().lock().expect("written").is_empty());
    }

    #[test]
    fn table_ack_value_reads_ack_nak_and_none() {
        assert_eq!(
            table_ack_value("<data><response value=\"ACK\" /></data>"),
            Some("ACK")
        );
        assert_eq!(
            table_ack_value("<data><log value=\"x\" /><response value=\"NAK\" /></data>"),
            Some("NAK")
        );
        assert_eq!(table_ack_value("<data><log value=\"x\" /></data>"), None);
        assert_eq!(table_ack_value(""), None);
    }

    #[test]
    fn max_chained_tables_matches_qdl() {
        // Verificado en qdl src/vip.h:53 (MAX_CHAINED_FILES 32).
        assert_eq!(VIP_MAX_CHAINED_TABLES, 32);
        assert_eq!(VIP_FIRST_TABLE_FRAMES, 53);
        assert_eq!(VIP_CHAINED_TABLE_FRAMES, 255);
    }
}
