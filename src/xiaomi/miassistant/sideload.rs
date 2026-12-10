#![allow(dead_code)]
// xiaomi/miassistant/sideload.rs — Flash Official Recovery
// ROM (fase 2): hash MD5+SHA1 por streaming, validación
// contra el servidor, y transferencia sideload en dos
// pasadas (el teléfono pide bloques por WRTE, en cualquier
// orden y repetidos; el host los sirve por seek).
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// Flujo de `flash_rom`:
//   1. Hashea el ZIP (MD5+SHA1, bloques de 1 MiB, sin
//      cargarlo entero en RAM) y valida con el servidor:
//      SHA1 del servidor == SHA1 local, o no se flashea.
//      Si no hay Validate para ese MD5, el fallback del
//      plan §2.4 paso 6 revalida con `pkg: ""` y busca una
//      ROM cuyo SHA1 coincida; si ninguna coincide, se
//      devuelve la lista de ROMs que sí se pueden flashear
//      (`check_roms`) y NO se transfiere nada.
//   2. Campo `Erase`: "0" no borra; "1" avisa y pide
//      confirmación; cualquier otro valor se asume que
//      borra y también pide confirmación. La confirmación
//      es un callback inyectable (la consola/GUI teclea YES
//      en la fase 4; en tests se simula). Sin confirmación,
//      no se transfiere nada.
//   3. Sideload en dos pasadas por el servicio
//      `sideload-host:<tamaño>:<chunk>:<Validate>:0`, con
//      progreso 1/2 Transferring y 2/2 Installing (capado
//      en 99% hasta el mensaje final), reintentos (3 por
//      bloque), 10 errores de E/S consecutivos que abortan,
//      900 s de inactividad total que abortan, y
//      cancelación entre bloques (nunca a mitad de un WRTE).
//      Cancelar en la pasada 1 es seguro; en la 2 puede
//      dejar el teléfono a medias y el error lo dice.
//   4. `Installation_aborted` es un aborto EN EL TELÉFONO,
//      no un fallo de transporte: se devuelve como error
//      específico que apunta a `/cache/recovery/log` (Pull
//      File, fase 3).
//
// Testeabilidad: el ciclo pedir-bloque/enviar-bloque vive
// en `run_sideload`, genérico sobre el trait mínimo
// `SideloadChannel`, que implementan `AdbConnection` y un
// fake de tests con una secuencia guionizada de bloques.
// La validación vive en `resolve_validation`, genérica
// sobre el trait `RomValidator` (el real habla con
// update.miui.com; el de tests inyecta las respuestas).
//
// Wipe EFS NO va en esta fase (va en la última, confirmado
// por Lachi 2026-12-09): no se implementa ni se ofrece aquí.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use md5::Digest as _;
use md5::Md5;
use serde_json::Value;
use sha1::Sha1;

use crate::core::cancel::cancel_requested;

use super::adb::{AdbConnection, AdbPacket, CMD_CLSE, CMD_OKAY, CMD_WRTE};
use super::server::{
    check_roms, decrypt_validate, extract_validate, pkg_rom, validate_request, RomValidation,
};
use super::types::{DeviceInfo, FlashProgress, MiAssistantError, RomCandidate};

/// Bloque de lectura del hash (1 MiB, como miasst).
pub const HASH_BLOCK_SIZE: usize = 1024 * 1024;
/// Intentos de escritura por bloque antes de abortar.
pub const MAX_WRITE_ATTEMPTS: usize = 3;
/// Errores de E/S consecutivos que abortan el flash.
pub const MAX_CONSECUTIVE_IO_ERRORS: usize = 10;
/// Inactividad total que aborta el flash (900 s).
pub const SIDELOAD_IDLE_LIMIT: Duration = Duration::from_secs(900);
/// Chunk size de reserva si el canal no anuncia ninguno.
pub const DEFAULT_SIDELOAD_CHUNK_SIZE: usize = 64 * 1024;
/// Longitud máxima del contenido de un WRTE que pide un
/// bloque: el número de bloque en ASCII. Un número de 9
/// dígitos implicaría más de 99 millones de bloques (con
/// chunks de 1 MiB, una ROM de más de 100 TB); un WRTE más
/// largo que esto es el mensaje final del teléfono, no una
/// petición de bloque.
const MAX_BLOCK_REQUEST_LEN: usize = 8;
/// Pausa entre reintentos de lectura/escritura.
const RETRY_DELAY: Duration = Duration::from_millis(300);
/// Pausa entre reintentos tras un error de lectura.
const IO_ERROR_DELAY: Duration = Duration::from_millis(100);

/// Canal mínimo que necesita el bucle de sideload: abrir
/// el servicio, leer paquetes y enviar paquetes. Lo
/// implementa `AdbConnection` (el canal real) y un fake en
/// los tests, con una secuencia guionizada de bloques.
/// Los nombres llevan el prefijo `sideload_` para no
/// chocar con los métodos inherentes de `AdbConnection`
/// (`read_packet` / `send_packet`), que hacen lo mismo.
pub trait SideloadChannel {
    /// Abre el servicio (`OPEN`) y devuelve el id local.
    fn sideload_open(&mut self, service: &str) -> Result<u32, MiAssistantError>;
    /// Lee un paquete ADB del canal.
    fn sideload_read(&mut self) -> Result<AdbPacket, MiAssistantError>;
    /// Envía un paquete ADB por el canal.
    fn sideload_send(
        &mut self,
        cmd: u32,
        arg0: u32,
        arg1: u32,
        data: &[u8],
    ) -> Result<(), MiAssistantError>;
    /// Tamaño de bloque que fija el teléfono (maxdata del
    /// CNXN de respuesta).
    fn sideload_chunk_size(&self) -> usize;
}

impl SideloadChannel for AdbConnection {
    fn sideload_open(&mut self, service: &str) -> Result<u32, MiAssistantError> {
        self.open_service(service)
    }

    fn sideload_read(&mut self) -> Result<AdbPacket, MiAssistantError> {
        self.read_packet()
    }

    fn sideload_send(
        &mut self,
        cmd: u32,
        arg0: u32,
        arg1: u32,
        data: &[u8],
    ) -> Result<(), MiAssistantError> {
        self.send_packet(cmd, arg0, arg1, data)
    }

    fn sideload_chunk_size(&self) -> usize {
        self.chunk_size()
    }
}

/// Un ROM aprobado por el servidor, listo para flashear:
/// el token Validate que viaja en el servicio sideload y
/// el campo Erase que decide si hay que avisar de borrado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedRom {
    /// Token Validate (RSA cifrado, en base64).
    pub validate: String,
    /// `Erase`: "0" no borra, "1" borra, otro = no se sabe.
    pub erase: Option<String>,
}

/// Resultado de la resolución de validación: o el ROM está
/// aprobado para este equipo, o no lo está y se devuelve la
/// lista de ROMs que sí se pueden flashear (para mostrarla
/// en vez de transferir nada).
#[derive(Clone, Debug)]
pub enum ValidationOutcome {
    Approved(ValidatedRom),
    NotApproved(Vec<RomCandidate>),
}

/// Fuente de validación inyectable: el servidor real
/// (`ServerValidator`) o un simulado en los tests. Separa
/// la lógica de resolución (`resolve_validation`) de la red.
pub trait RomValidator {
    /// Valida un MD5 concreto: la entrada `PkgRom` si trae
    /// `Validate`, o `None` si el servidor no lo aprueba.
    fn validate(
        &mut self,
        info: &DeviceInfo,
        md5: &str,
    ) -> Result<Option<RomValidation>, MiAssistantError>;
    /// Todas las validaciones de `pkg: ""` (las ROMs que el
    /// servidor ofrece para este equipo).
    fn list_validations(
        &mut self,
        info: &DeviceInfo,
    ) -> Result<Vec<RomValidation>, MiAssistantError>;
    /// Descifra un token Validate: devuelve el SHA1 aprobado
    /// por el servidor y el campo Erase que trae el token.
    fn decrypt_sha1(&self, token: &str) -> Result<(String, Option<String>), MiAssistantError>;
    /// "ROMs That Can Be Flashed" para este equipo.
    fn check_roms(&mut self, info: &DeviceInfo) -> Result<Vec<RomCandidate>, MiAssistantError>;
}

/// Validador real: habla con update.miui.com (ver server.rs).
pub struct ServerValidator;

impl RomValidator for ServerValidator {
    fn validate(
        &mut self,
        info: &DeviceInfo,
        md5: &str,
    ) -> Result<Option<RomValidation>, MiAssistantError> {
        let response = validate_request(info, md5)?;
        let Some(pkg) = pkg_rom(&response) else {
            return Ok(None);
        };
        let Some(validate) = pkg.get("Validate").and_then(Value::as_str) else {
            return Ok(None);
        };
        Ok(Some(RomValidation {
            md5: pkg
                .get("md5")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(md5.to_string())),
            validate: validate.to_string(),
            erase: pkg.get("Erase").and_then(Value::as_str).map(str::to_string),
        }))
    }

    fn list_validations(
        &mut self,
        info: &DeviceInfo,
    ) -> Result<Vec<RomValidation>, MiAssistantError> {
        let response = validate_request(info, "")?;
        Ok(extract_validate(&response).into_values().collect())
    }

    fn decrypt_sha1(&self, token: &str) -> Result<(String, Option<String>), MiAssistantError> {
        let value = decrypt_validate(token)?;
        let sha1 = value
            .get("SHA1")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let erase = value
            .get("Erase")
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok((sha1, erase))
    }

    fn check_roms(&mut self, info: &DeviceInfo) -> Result<Vec<RomCandidate>, MiAssistantError> {
        check_roms(info)
    }
}

/// Hex en minúsculas de unos bytes (el `Output` de
/// `digest` 0.11 no implementa `LowerHex` en esta versión).
fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Hashea un fichero por streaming (bloques de 1 MiB, sin
/// cargarlo entero en RAM) y devuelve `(md5_hex, sha1_hex)`
/// en minúsculas. El progreso opcional recibe
/// `(bytes_leídos, bytes_totales)`.
pub fn hash_zip(
    path: &Path,
    mut progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<(String, String), MiAssistantError> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let mut md5 = Md5::new();
    let mut sha1 = Sha1::new();
    let mut buffer = vec![0u8; HASH_BLOCK_SIZE];
    let mut read: u64 = 0;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        md5.update(&buffer[..n]);
        sha1.update(&buffer[..n]);
        read += n as u64;
        if let Some(progress) = progress.as_mut() {
            progress(read, total);
        }
    }
    Ok((
        to_hex(md5.finalize().as_slice()),
        to_hex(sha1.finalize().as_slice()),
    ))
}

/// Número total de bloques de un fichero para un chunk size
/// dado (mínimo 1, aunque el fichero esté vacío).
pub fn total_blocks(file_size: u64, chunk_size: u64) -> u64 {
    if chunk_size == 0 {
        return 1;
    }
    ((file_size + chunk_size - 1) / chunk_size).max(1)
}

/// Offset en bytes del bloque `block` (`bloque × chunk`).
pub fn block_offset(block: u64, chunk_size: u64) -> u64 {
    block * chunk_size
}

/// Tamaño real del bloque `block`: `chunk_size`, salvo el
/// último, que puede ser parcial.
pub fn block_len(block: u64, file_size: u64, chunk_size: u64) -> u64 {
    let offset = block_offset(block, chunk_size);
    if offset >= file_size {
        0
    } else {
        (file_size - offset).min(chunk_size)
    }
}

/// El número de bloque que pide el teléfono: los dígitos
/// ASCII al inicio del contenido del WRTE ("0", "1"...).
/// Sin dígitos, bloque 0 (como miasst).
pub fn parse_block_request(data: &[u8]) -> u64 {
    let mut block: u64 = 0;
    let mut found = false;
    for byte in data {
        if byte.is_ascii_digit() {
            found = true;
            block = block
                .saturating_mul(10)
                .saturating_add((byte - b'0') as u64);
        } else {
            break;
        }
    }
    if found {
        block
    } else {
        0
    }
}

/// Aviso de borrado según el campo `Erase` del servidor:
/// "0" no borra (sin aviso); "1" borra; cualquier otro
/// valor (o ausente) no se sabe → se asume que borra.
pub fn erase_warning(erase: &Option<String>) -> Option<&'static str> {
    match erase.as_deref() {
        Some("0") => None,
        Some("1") => Some("NOTICE: Data will be erased during flashing."),
        _ => Some("NOTICE: Could not determine whether this package erases data; assume it will."),
    }
}

/// Clasifica el mensaje final del teléfono: "complete" es
/// éxito; `Installation_aborted` (el caso tanzanite: 100%
/// transferencia, 99% instalación) es un aborto EN EL
/// TELÉFONO, no un fallo de transporte — el motivo está en
/// `/cache/recovery/log` (Pull File, fase 3). Sin mensaje,
/// el canal se cerró sin decir nada. Cualquier otro texto
/// también es un aborto del teléfono, con su mensaje.
pub fn classify_final_message(message: &str, phase: u8) -> Result<String, MiAssistantError> {
    let lower = message.to_lowercase();
    if lower.contains("complete") {
        return Ok(message.to_string());
    }
    if message.is_empty() {
        return Err(MiAssistantError::Protocol(
            "transfer ended without a final message from the phone (channel closed)".to_string(),
        ));
    }
    if lower.contains("installation_aborted") {
        return Err(MiAssistantError::Aborted(format!(
            "Installation_aborted at phase {phase}/2. The phone aborted the installation, this is not a USB/transport failure. Check /cache/recovery/log with Pull File (phase 3) for the reason; do not retry the same ROM blindly, try another approved ROM instead."
        )));
    }
    Err(MiAssistantError::Aborted(format!(
        "the phone reported: {message}. Check /cache/recovery/log with Pull File (phase 3) for the reason."
    )))
}

/// Resuelve la validación de un ROM (plan §2.4): primero
/// valida con el MD5 del fichero y exige SHA1 del servidor
/// == SHA1 local; si no hay Validate para ese MD5, el
/// fallback revalida con `pkg: ""` y busca una ROM cuyo
/// SHA1 coincida (revalidando con su MD5 si difiere). Si
/// ninguna coincide, devuelve `NotApproved` con la lista
/// de ROMs que sí se pueden flashear, y NO se flashea.
pub fn resolve_validation(
    info: &DeviceInfo,
    md5: &str,
    sha1: &str,
    validator: &mut dyn RomValidator,
) -> Result<ValidationOutcome, MiAssistantError> {
    if let Some(validation) = validator.validate(info, md5)? {
        let (server_sha1, erase) = validator.decrypt_sha1(&validation.validate)?;
        if server_sha1.eq_ignore_ascii_case(sha1) {
            return Ok(ValidationOutcome::Approved(ValidatedRom {
                validate: validation.validate,
                erase: erase.or(validation.erase),
            }));
        }
        return Err(MiAssistantError::Validation(format!(
            "SHA1 mismatch between the local file and the server response: the server approved this ROM but the file's SHA1 ({sha1}) does not match the approved SHA1 ({server_sha1}). The file may be corrupted or a different build; do not flash it."
        )));
    }

    // Fallback (§2.4 paso 6): el servidor no devolvió
    // Validate para este MD5; busca entre todas las ROMs
    // aprobadas una cuyo SHA1 coincida con el fichero.
    for validation in validator.list_validations(info)? {
        let Ok((server_sha1, _)) = validator.decrypt_sha1(&validation.validate) else {
            continue;
        };
        if !server_sha1.eq_ignore_ascii_case(sha1) {
            continue;
        }
        let Some(candidate_md5) = &validation.md5 else {
            continue;
        };
        if candidate_md5 == md5 {
            return Ok(ValidationOutcome::Approved(ValidatedRom {
                validate: validation.validate,
                erase: validation.erase,
            }));
        }
        let Some(pkg) = validator.validate(info, candidate_md5)? else {
            // El servidor no devolvió paquete para este
            // MD5: no es un error pelado, es NotApproved
            // con la lista de ROMs que sí se pueden
            // flashear (como el camino directo).
            return Ok(ValidationOutcome::NotApproved(validator.check_roms(info)?));
        };
        let (server_sha1, erase) = validator.decrypt_sha1(&pkg.validate)?;
        if !server_sha1.eq_ignore_ascii_case(sha1) {
            return Err(MiAssistantError::Validation(format!(
                "SHA1 mismatch between the local file and the server response after re-validating with MD5 {candidate_md5}: local SHA1 ({sha1}) does not match the approved SHA1 ({server_sha1}). Do not flash it."
            )));
        }
        return Ok(ValidationOutcome::Approved(ValidatedRom {
            validate: pkg.validate,
            erase: erase.or(pkg.erase),
        }));
    }

    Ok(ValidationOutcome::NotApproved(validator.check_roms(info)?))
}

/// Estado del bucle de transferencia: qué bloques únicos
/// se han enviado en cada pasada y en qué fase se está.
struct TransferState {
    pass1: HashSet<u64>,
    pass2: HashSet<u64>,
    phase: u8,
    last_pct: i64,
    near_end: bool,
}

impl TransferState {
    fn new() -> Self {
        Self {
            pass1: HashSet::new(),
            pass2: HashSet::new(),
            phase: 1,
            last_pct: -1,
            near_end: false,
        }
    }

    /// Registra un bloque pedido: la primera vez va a la
    /// pasada 1; si ya estaba en la 1, va a la 2 y se pasa
    /// a la fase 2. Un bloque repetido es la pasada 2: el
    /// teléfono ya lo recibió una vez y lo vuelve a pedir
    /// mientras instala. Sin esto, un bloque saltado en la
    /// pasada 1 dejaba la fase en 1 aunque el teléfono ya
    /// estuviera instalando (sin el tope del 99% y con la
    /// fase mal clasificada en los abortos).
    fn record(&mut self, block: u64, total: u64) {
        if self.pass1.insert(block) {
            if self.pass1.len() as u64 >= total {
                self.phase = 2;
            }
        } else {
            self.pass2.insert(block);
            self.phase = 2;
        }
    }

    /// Porcentaje actual: pasada 1 sobre el total, pasada 2
    /// capada en 99 hasta el mensaje final.
    fn percent(&self, total: u64) -> u8 {
        if self.phase == 2 {
            (self.pass2.len() as u64 * 100 / total).min(99) as u8
        } else {
            (self.pass1.len() as u64 * 100 / total) as u8
        }
    }

    /// Bytes ya transferidos: en la pasada 1, la suma de
    /// los bloques únicos enviados; en la 2, el fichero ya
    /// está transferido entero (el teléfono re-pide bloques
    /// mientras instala).
    fn bytes_transferred(&self, file_size: u64, chunk_size: u64) -> u64 {
        if self.phase == 2 {
            file_size
        } else {
            self.pass1
                .iter()
                .map(|block| block_len(*block, file_size, chunk_size))
                .sum()
        }
    }
}

/// Emite un `FlashProgress` si el porcentaje cambió (o se
/// fuerza), con el texto de estado de la fase.
fn emit_progress(
    state: &mut TransferState,
    total: u64,
    file_size: u64,
    chunk_size: u64,
    final_message: &str,
    progress: &mut dyn FnMut(FlashProgress),
    force: bool,
) {
    let pct = state.percent(total);
    if !force && pct as i64 == state.last_pct {
        return;
    }
    state.last_pct = pct as i64;
    if state.phase == 2 && pct >= 99 {
        state.near_end = true;
    }
    let label = if state.phase == 2 {
        "Installing"
    } else {
        "Transferring"
    };
    progress(FlashProgress {
        phase: state.phase,
        percent: pct,
        bytes_transferred: state.bytes_transferred(file_size, chunk_size),
        total_bytes: file_size,
        message: format!(
            "[step {}/2] {label} in progress ... {pct}/100%",
            state.phase
        ),
        final_message: final_message.to_string(),
    });
}

/// Error de cancelación con el aviso que toca según la
/// fase: en la 1 es seguro (el teléfono aún no instala);
/// en la 2 puede dejar el teléfono a medias.
fn cancel_error(phase: u8) -> MiAssistantError {
    if phase == 2 {
        MiAssistantError::Cancelled(
            "flash cancelled by user during installation (phase 2/2). The phone may be left half-flashed: check the phone screen and the installed version, and retry the full flash if needed."
                .to_string(),
        )
    } else {
        MiAssistantError::Cancelled(
            "flash cancelled by user during transfer (phase 1/2). The phone has not started installing, so it should still be in sideload mode; retry the flash from the start if needed."
                .to_string(),
        )
    }
}

/// Bucle de transferencia sideload en dos pasadas, genérico
/// sobre el canal (`SideloadChannel`) y el lector del ZIP
/// (`Read + Seek`, por streaming, sin cargar el ZIP).
///
/// El teléfono pide bloques por WRTE con el número en
/// ASCII; el host hace seek a `bloque × chunk_size` y
/// envía ese bloque (máx. `chunk_size` bytes) con WRTE +
/// OKAY. Los bloques pueden llegar en cualquier orden y
/// repetidos. Devuelve el mensaje final del teléfono si
/// contiene "complete"; si no, error (ver
/// `classify_final_message`).
///
/// La cancelación se comprueba ENTRE bloques, nunca a
/// mitad de un WRTE. Hasta 3 intentos de escritura por
/// bloque; 10 errores de E/S consecutivos abortan (salvo
/// cerca del final, donde se avisa de que el teléfono
/// probablemente ya salió del modo sideload); 900 s de
/// inactividad total abortan.
pub fn run_sideload<C: SideloadChannel, R: Read + Seek>(
    channel: &mut C,
    file: &mut R,
    file_size: u64,
    chunk_size: usize,
    validate: &str,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<String, MiAssistantError> {
    if chunk_size == 0 {
        return Err(MiAssistantError::Protocol(
            "sideload chunk size is 0".to_string(),
        ));
    }
    if cancel_requested() {
        return Err(cancel_error(1));
    }
    let chunk = chunk_size as u64;
    let total = total_blocks(file_size, chunk);
    let service = format!("sideload-host:{file_size}:{chunk_size}:{validate}:0");
    let local_id = channel.sideload_open(&service)?;

    let mut state = TransferState::new();
    emit_progress(&mut state, total, file_size, chunk, "", progress, true);

    let mut final_message = String::new();
    let mut overshoot = false;
    let mut io_errors = 0usize;
    let mut last_activity = Instant::now();

    loop {
        let packet = match channel.sideload_read() {
            Ok(packet) => packet,
            Err(MiAssistantError::Channel(error)) if error.is_timeout() => {
                let idle = last_activity.elapsed();
                if idle > SIDELOAD_IDLE_LIMIT {
                    return Err(MiAssistantError::Protocol(format!(
                        "no response from the device for {} seconds. Aborting.",
                        idle.as_secs()
                    )));
                }
                std::thread::sleep(IO_ERROR_DELAY);
                continue;
            }
            Err(error) => {
                io_errors += 1;
                if io_errors >= MAX_CONSECUTIVE_IO_ERRORS {
                    if state.near_end {
                        return Err(MiAssistantError::Protocol(format!(
                            "the device stopped responding near the end of the installation ({error}). It probably left sideload mode; check the phone screen and the installed version."
                        )));
                    }
                    return Err(MiAssistantError::Protocol(format!(
                        "repeated USB read errors ({error}). Aborting."
                    )));
                }
                std::thread::sleep(IO_ERROR_DELAY);
                continue;
            }
        };
        io_errors = 0;
        last_activity = Instant::now();

        // Paquetes de otro canal: se ignoran.
        if packet.arg1 != local_id {
            continue;
        }

        if packet.cmd == CMD_CLSE {
            if !packet.data.is_empty() {
                final_message = String::from_utf8_lossy(&packet.data).into_owned();
            }
            break;
        }

        // Datos más largos que un número de bloque: el
        // mensaje final (ver `MAX_BLOCK_REQUEST_LEN`).
        if packet.data.len() > MAX_BLOCK_REQUEST_LEN {
            final_message = String::from_utf8_lossy(&packet.data).into_owned();
            break;
        }

        if packet.cmd == CMD_OKAY {
            let _ = channel.sideload_send(CMD_OKAY, packet.arg1, packet.arg0, &[]);
            continue;
        }

        if packet.cmd != CMD_WRTE {
            continue;
        }

        // Cancelación entre bloques, nunca a mitad de un WRTE.
        if cancel_requested() {
            return Err(cancel_error(state.phase));
        }

        let block = parse_block_request(&packet.data);
        let offset = block_offset(block, chunk);
        if offset > file_size {
            overshoot = true;
            break;
        }
        let to_write = block_len(block, file_size, chunk);
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; to_write as usize];
        file.read_exact(&mut buf)?;

        let mut attempt = 0;
        loop {
            match channel.sideload_send(CMD_WRTE, packet.arg1, packet.arg0, &buf) {
                Ok(()) => match channel.sideload_send(CMD_OKAY, packet.arg1, packet.arg0, &[]) {
                    Ok(()) => break,
                    Err(error) => {
                        attempt += 1;
                        if attempt >= MAX_WRITE_ATTEMPTS {
                            return Err(MiAssistantError::Protocol(format!(
                                "could not send block {block} ({error}). Aborting."
                            )));
                        }
                        std::thread::sleep(RETRY_DELAY);
                    }
                },
                Err(error) => {
                    attempt += 1;
                    if attempt >= MAX_WRITE_ATTEMPTS {
                        return Err(MiAssistantError::Protocol(format!(
                            "could not send block {block} ({error}). Aborting."
                        )));
                    }
                    std::thread::sleep(RETRY_DELAY);
                }
            }
        }

        state.record(block, total);
        emit_progress(&mut state, total, file_size, chunk, "", progress, false);
    }

    if overshoot && final_message.is_empty() {
        return Err(MiAssistantError::Protocol(format!(
            "device requested block beyond the end of the file (file is {file_size} bytes)"
        )));
    }
    let final_message = classify_final_message(&final_message, state.phase)?;
    // Éxito: el progreso llega al 100% en la fase en curso.
    progress(FlashProgress {
        phase: state.phase,
        percent: 100,
        bytes_transferred: file_size,
        total_bytes: file_size,
        message: format!(
            "[step {}/2] {} in progress ... 100/100%",
            state.phase,
            if state.phase == 2 {
                "Installing"
            } else {
                "Transferring"
            }
        ),
        final_message: final_message.clone(),
    });
    Ok(final_message)
}

/// Flash Official Recovery ROM (acción 2 de miasst):
/// hashea el ZIP, lo valida con el servidor, pide
/// confirmación si el servidor dice que borra datos (o no
/// se sabe), y lo transfiere en dos pasadas por sideload.
/// `confirm` recibe el aviso y devuelve true para seguir;
/// `progress` recibe el progreso del flash. Sin teléfono
/// real no hay forma de probar el bucle entero: los tests
/// cubren el hash, la validación y el bucle con un canal
/// falso; el flash en hardware queda para la PC de Lachi
/// (plan §6 punto 3).
pub fn flash_rom(
    conn: &mut AdbConnection,
    info: &DeviceInfo,
    zip_path: &Path,
    confirm: &mut dyn FnMut(&str) -> bool,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<String, MiAssistantError> {
    let mut validator = ServerValidator;
    flash_rom_with(conn, info, zip_path, &mut validator, confirm, progress)
}

/// Como `flash_rom`, pero con el MD5/SHA1 ya calculados
/// (la consola los calcula para mostrarlos): el ZIP se
/// hashea una sola vez.
pub fn flash_rom_prehashed(
    conn: &mut AdbConnection,
    info: &DeviceInfo,
    zip_path: &Path,
    hashes: (String, String),
    confirm: &mut dyn FnMut(&str) -> bool,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<String, MiAssistantError> {
    let mut validator = ServerValidator;
    flash_rom_with_hashes(
        conn,
        info,
        zip_path,
        Some(hashes),
        &mut validator,
        confirm,
        progress,
    )
}

/// Como `flash_rom`, con el canal y el validador
/// inyectables (para tests sin hardware ni red). Hashea el
/// ZIP como `flash_rom`.
pub fn flash_rom_with<C: SideloadChannel>(
    channel: &mut C,
    info: &DeviceInfo,
    zip_path: &Path,
    validator: &mut dyn RomValidator,
    confirm: &mut dyn FnMut(&str) -> bool,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<String, MiAssistantError> {
    flash_rom_with_hashes(channel, info, zip_path, None, validator, confirm, progress)
}

/// Como `flash_rom_with`, con el MD5/SHA1 ya calculados
/// (la consola los calcula para mostrarlos): no se vuelve
/// a hashear el ZIP. Con `None`, hashea como `flash_rom`.
pub fn flash_rom_with_hashes<C: SideloadChannel>(
    channel: &mut C,
    info: &DeviceInfo,
    zip_path: &Path,
    hashes: Option<(String, String)>,
    validator: &mut dyn RomValidator,
    confirm: &mut dyn FnMut(&str) -> bool,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<String, MiAssistantError> {
    let (md5, sha1) = match hashes {
        Some(hashes) => hashes,
        None => {
            progress(FlashProgress {
                phase: 1,
                percent: 0,
                bytes_transferred: 0,
                total_bytes: 0,
                message: "Calculating MD5/SHA1 of the ROM file...".to_string(),
                final_message: String::new(),
            });
            hash_zip(zip_path, None)?
        }
    };
    let file_size = std::fs::metadata(zip_path)?.len();
    if file_size == 0 {
        return Err(MiAssistantError::Validation(
            "the ROM file is empty".to_string(),
        ));
    }

    let validated = match resolve_validation(info, &md5, &sha1, validator)? {
        ValidationOutcome::Approved(validated) => validated,
        ValidationOutcome::NotApproved(roms) => {
            if roms.is_empty() {
                return Err(MiAssistantError::Validation(
                    "the server did not approve this ROM for this device, and no ROM can be installed on this device."
                        .to_string(),
                ));
            }
            let mut list = String::from(
                "the server did not approve this ROM for this device. ROMs that can be flashed on this device:",
            );
            for rom in &roms {
                list.push_str(&format!(
                    "\nmd5: {}\ndownload_url: {}",
                    rom.md5, rom.download_url
                ));
            }
            return Err(MiAssistantError::Validation(list));
        }
    };

    if let Some(warning) = erase_warning(&validated.erase) {
        if !confirm(warning) {
            return Err(MiAssistantError::Cancelled(
                "flash cancelled by user: data-erase confirmation declined, nothing was transferred."
                    .to_string(),
            ));
        }
    }

    let chunk_size = channel.sideload_chunk_size();
    let chunk_size = if chunk_size == 0 {
        DEFAULT_SIDELOAD_CHUNK_SIZE
    } else {
        chunk_size
    };
    let mut file = File::open(zip_path)?;
    run_sideload(
        channel,
        &mut file,
        file_size,
        chunk_size,
        &validated.validate,
        progress,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bulk_channel::ChannelError;
    use crate::core::cancel::{clear_cancel, request_cancel};
    use std::collections::{HashMap, VecDeque};
    use std::io::Cursor;

    /// Canal falso: reproduce una secuencia guionizada de
    /// lecturas y registra todo lo enviado, para probar el
    /// bucle pedir-bloque/enviar-bloque sin hardware.
    struct FakeChannel {
        script: VecDeque<FakeRead>,
        sent: Vec<(u32, u32, u32, Vec<u8>)>,
        opened_service: Option<String>,
        chunk_size: usize,
        local_id: u32,
    }

    enum FakeRead {
        Packet(AdbPacket),
        Timeout,
        IoError(String),
    }

    fn wrte_request(block: &str) -> AdbPacket {
        AdbPacket {
            cmd: CMD_WRTE,
            arg0: 99,
            arg1: 1,
            data: block.as_bytes().to_vec(),
        }
    }

    fn final_wrte(text: &str) -> AdbPacket {
        AdbPacket {
            cmd: CMD_WRTE,
            arg0: 99,
            arg1: 1,
            data: text.as_bytes().to_vec(),
        }
    }

    fn clse(final_message: &str) -> AdbPacket {
        AdbPacket {
            cmd: CMD_CLSE,
            arg0: 99,
            arg1: 1,
            data: final_message.as_bytes().to_vec(),
        }
    }

    impl FakeChannel {
        fn new(script: Vec<FakeRead>, chunk_size: usize) -> Self {
            Self {
                script: script.into_iter().collect(),
                sent: Vec::new(),
                opened_service: None,
                chunk_size,
                local_id: 1,
            }
        }

        /// Bloques enviados por WRTE, en orden de envío.
        fn sent_blocks(&self) -> Vec<Vec<u8>> {
            self.sent
                .iter()
                .filter(|(cmd, _, _, _)| *cmd == CMD_WRTE)
                .map(|(_, _, _, data)| data.clone())
                .collect()
        }
    }

    impl SideloadChannel for FakeChannel {
        fn sideload_open(&mut self, service: &str) -> Result<u32, MiAssistantError> {
            self.opened_service = Some(service.to_string());
            Ok(self.local_id)
        }

        fn sideload_read(&mut self) -> Result<AdbPacket, MiAssistantError> {
            match self.script.pop_front() {
                Some(FakeRead::Packet(packet)) => Ok(packet),
                Some(FakeRead::Timeout) => Err(MiAssistantError::Channel(ChannelError::Transfer(
                    nusb::transfer::TransferError::Cancelled,
                ))),
                Some(FakeRead::IoError(message)) => {
                    Err(MiAssistantError::Channel(ChannelError::Usb(message)))
                }
                // Sin guion: el teléfono cierra el canal.
                None => Ok(clse("")),
            }
        }

        fn sideload_send(
            &mut self,
            cmd: u32,
            arg0: u32,
            arg1: u32,
            data: &[u8],
        ) -> Result<(), MiAssistantError> {
            self.sent.push((cmd, arg0, arg1, data.to_vec()));
            Ok(())
        }

        fn sideload_chunk_size(&self) -> usize {
            self.chunk_size
        }
    }

    /// Validador falso: respuestas inyectadas, sin red.
    struct FakeValidator {
        /// Validación directa por MD5: token, SHA1, Erase.
        direct: HashMap<String, (String, String, Option<String>)>,
        /// Validaciones de `pkg: ""`: (token, SHA1, MD5, Erase).
        list: Vec<(String, String, Option<String>, Option<String>)>,
        /// SHA1 (y Erase) que descifra cada token.
        tokens: HashMap<String, (String, Option<String>)>,
        /// ROMs que devuelve `check_roms`.
        roms: Vec<RomCandidate>,
    }

    impl FakeValidator {
        fn new() -> Self {
            Self {
                direct: HashMap::new(),
                list: Vec::new(),
                tokens: HashMap::new(),
                roms: Vec::new(),
            }
        }

        fn with_token(&mut self, token: &str, sha1: &str, erase: Option<&str>) -> &mut Self {
            self.tokens.insert(
                token.to_string(),
                (sha1.to_string(), erase.map(str::to_string)),
            );
            self
        }
    }

    impl RomValidator for FakeValidator {
        fn validate(
            &mut self,
            _info: &DeviceInfo,
            md5: &str,
        ) -> Result<Option<RomValidation>, MiAssistantError> {
            Ok(self.direct.get(md5).map(|(token, _, erase)| RomValidation {
                md5: Some(md5.to_string()),
                validate: token.clone(),
                erase: erase.clone(),
            }))
        }

        fn list_validations(
            &mut self,
            _info: &DeviceInfo,
        ) -> Result<Vec<RomValidation>, MiAssistantError> {
            Ok(self
                .list
                .iter()
                .map(|(token, _, md5, erase)| RomValidation {
                    md5: md5.clone(),
                    validate: token.clone(),
                    erase: erase.clone(),
                })
                .collect())
        }

        fn decrypt_sha1(&self, token: &str) -> Result<(String, Option<String>), MiAssistantError> {
            self.tokens
                .get(token)
                .cloned()
                .ok_or_else(|| MiAssistantError::Crypto(format!("unknown test token: {token}")))
        }

        fn check_roms(
            &mut self,
            _info: &DeviceInfo,
        ) -> Result<Vec<RomCandidate>, MiAssistantError> {
            Ok(self.roms.clone())
        }
    }

    fn test_info() -> DeviceInfo {
        DeviceInfo {
            device: "tanzanite".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            sn: "ABC123".to_string(),
            codebase: "15".to_string(),
            branch: "F".to_string(),
            romzone: "1".to_string(),
            ..Default::default()
        }
    }

    fn write_temp_file(name: &str, data: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("aleja-miassistant-test-{name}"));
        std::fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn hash_zip_matches_known_md5_sha1_vectors() {
        // "abc": MD5 900150983cd24fb0d6963f7d28e17f72,
        // SHA1 a9993e364706816aba3e25717850c26c9cd0d89d.
        let path = write_temp_file("abc.zip", b"abc");
        let (md5, sha1) = hash_zip(&path, None).unwrap();
        assert_eq!(md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn hash_zip_of_empty_file_matches_known_vectors() {
        let path = write_temp_file("empty.zip", b"");
        let (md5, sha1) = hash_zip(&path, None).unwrap();
        assert_eq!(md5, "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(sha1, "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn hash_zip_streams_more_than_one_mib_in_blocks() {
        // 2,5 MiB: varios bloques de 1 MiB; el progreso
        // debe llegar al total y el hash coincidir con el
        // de una sola pasada (misma librería, otro camino).
        let mut data = Vec::with_capacity(2_621_440);
        for i in 0..2_621_440 {
            data.push((i % 251) as u8);
        }
        let path = write_temp_file("big.zip", &data);
        let mut seen = Vec::new();
        let (md5, sha1) = hash_zip(
            &path,
            Some(&mut |read, total| {
                seen.push((read, total));
            }),
        )
        .unwrap();
        assert_eq!(seen.last(), Some(&(2_621_440, 2_621_440)));
        assert!(
            seen.len() >= 3,
            "expected several 1 MiB blocks, got {}",
            seen.len()
        );
        let mut md5_once = Md5::new();
        md5_once.update(&data);
        let mut sha1_once = Sha1::new();
        sha1_once.update(&data);
        assert_eq!(md5, to_hex(md5_once.finalize().as_slice()));
        assert_eq!(sha1, to_hex(sha1_once.finalize().as_slice()));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn hash_zip_missing_file_is_an_error() {
        let path = std::env::temp_dir().join("aleja-miassistant-test-does-not-exist.zip");
        assert!(hash_zip(&path, None).is_err());
    }

    #[test]
    fn block_math_offsets_lengths_and_total() {
        assert_eq!(total_blocks(10, 4), 3);
        assert_eq!(total_blocks(8, 4), 2);
        assert_eq!(total_blocks(0, 4), 1);
        assert_eq!(total_blocks(10, 0), 1);
        assert_eq!(block_offset(0, 4), 0);
        assert_eq!(block_offset(2, 4), 8);
        assert_eq!(block_len(0, 10, 4), 4);
        assert_eq!(block_len(1, 10, 4), 4);
        assert_eq!(block_len(2, 10, 4), 2);
        assert_eq!(block_len(3, 10, 4), 0);
    }

    #[test]
    fn parse_block_request_reads_leading_digits() {
        assert_eq!(parse_block_request(b"0"), 0);
        assert_eq!(parse_block_request(b"12"), 12);
        assert_eq!(parse_block_request(b"7\x00"), 7);
        assert_eq!(parse_block_request(b""), 0);
        assert_eq!(parse_block_request(b"abc"), 0);
        assert_eq!(parse_block_request(b"3abc"), 3);
    }

    #[test]
    fn erase_warning_rules() {
        assert_eq!(erase_warning(&Some("0".to_string())), None);
        assert_eq!(
            erase_warning(&Some("1".to_string())),
            Some("NOTICE: Data will be erased during flashing.")
        );
        assert!(erase_warning(&Some("2".to_string())).is_some());
        assert!(erase_warning(&None).is_some());
    }

    #[test]
    fn classify_final_message_cases() {
        assert_eq!(
            classify_final_message("Installation complete", 2).unwrap(),
            "Installation complete"
        );
        assert_eq!(classify_final_message("complete", 1).unwrap(), "complete");
        let error = classify_final_message("Installation_aborted", 2).unwrap_err();
        assert!(matches!(error, MiAssistantError::Aborted(_)));
        assert!(error.to_string().contains("/cache/recovery/log"));
        assert!(error.to_string().contains("not a USB"));
        let error = classify_final_message("", 1).unwrap_err();
        assert!(matches!(error, MiAssistantError::Protocol(_)));
        let error = classify_final_message("some other phone text", 2).unwrap_err();
        assert!(matches!(error, MiAssistantError::Aborted(_)));
        assert!(error.to_string().contains("some other phone text"));
    }

    #[test]
    fn sideload_full_transfer_two_passes_in_order() {
        clear_cancel();
        let data: Vec<u8> = (0..10u8).collect();
        let mut file = Cursor::new(data.clone());
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(wrte_request("2")),
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(wrte_request("2")),
            FakeRead::Packet(final_wrte("Installation complete")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let result = run_sideload(&mut channel, &mut file, 10, 4, "tok", &mut |progress| {
            events.push(progress)
        });
        assert_eq!(result.unwrap(), "Installation complete");
        assert_eq!(
            channel.opened_service.as_deref(),
            Some("sideload-host:10:4:tok:0")
        );
        // Cada bloque se envió con su contenido exacto, dos
        // veces (una por pasada): 4, 4, 2 bytes.
        assert_eq!(
            channel.sent_blocks(),
            vec![
                vec![0, 1, 2, 3],
                vec![4, 5, 6, 7],
                vec![8, 9],
                vec![0, 1, 2, 3],
                vec![4, 5, 6, 7],
                vec![8, 9],
            ]
        );
        // Progreso 1/2 y luego 2/2, capado en 99, y 100 al final.
        assert!(events.iter().any(|event| event.phase == 1));
        assert!(events.iter().any(|event| event.phase == 2));
        assert!(events
            .iter()
            .filter(|event| event.phase == 2 && event.percent < 100)
            .all(|event| event.percent <= 99));
        let last = events.last().unwrap();
        assert_eq!(last.phase, 2);
        assert_eq!(last.percent, 100);
        assert_eq!(last.bytes_transferred, 10);
        assert_eq!(last.total_bytes, 10);
        assert_eq!(last.final_message, "Installation complete");
        clear_cancel();
    }

    #[test]
    fn sideload_blocks_out_of_order_and_repeated() {
        clear_cancel();
        let data: Vec<u8> = (0..10u8).collect();
        let mut file = Cursor::new(data.clone());
        // Pasada 1 desordenada y con el bloque 0 repetido
        // (la repetición ya cuenta como pasada 2).
        let script = vec![
            FakeRead::Packet(wrte_request("2")),
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(wrte_request("2")),
            FakeRead::Packet(clse("Installation complete")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let result = run_sideload(&mut channel, &mut file, 10, 4, "tok", &mut |progress| {
            events.push(progress)
        });
        assert_eq!(result.unwrap(), "Installation complete");
        // El contenido enviado es el del bloque pedido,
        // aunque el orden no sea secuencial.
        assert_eq!(
            channel.sent_blocks(),
            vec![
                vec![8, 9],
                vec![0, 1, 2, 3],
                vec![0, 1, 2, 3],
                vec![4, 5, 6, 7],
                vec![4, 5, 6, 7],
                vec![8, 9],
            ]
        );
        assert!(events.iter().any(|event| event.phase == 2));
        clear_cancel();
    }

    #[test]
    fn sideload_installation_aborted_is_a_phone_error() {
        clear_cancel();
        let data: Vec<u8> = (0..10u8).collect();
        let mut file = Cursor::new(data.clone());
        // Caso tanzanite: transferencia 100%, instalación
        // al 99% y el teléfono aborta.
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(wrte_request("2")),
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(final_wrte("Installation_aborted")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let error = run_sideload(&mut channel, &mut file, 10, 4, "tok", &mut |progress| {
            events.push(progress)
        })
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Aborted(_)));
        assert!(error.to_string().contains("Installation_aborted"));
        assert!(error.to_string().contains("/cache/recovery/log"));
        // La pasada 2 llegó al 66% (2 de 3 bloques) sin
        // pasar de 99 en ningún evento intermedio.
        assert!(events
            .iter()
            .filter(|event| event.phase == 2)
            .all(|event| event.percent <= 99));
        clear_cancel();
    }

    #[test]
    fn sideload_close_without_message_is_a_protocol_error() {
        clear_cancel();
        let data: Vec<u8> = (0..10u8).collect();
        let mut file = Cursor::new(data.clone());
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
            FakeRead::Packet(wrte_request("2")),
            FakeRead::Packet(clse("")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let error = run_sideload(&mut channel, &mut file, 10, 4, "tok", &mut |progress| {
            events.push(progress)
        })
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Protocol(_)));
        clear_cancel();
    }

    #[test]
    fn sideload_ignores_packets_from_another_channel() {
        clear_cancel();
        let data: Vec<u8> = (0..4u8).collect();
        let mut file = Cursor::new(data.clone());
        let mut foreign = wrte_request("0");
        foreign.arg1 = 77;
        let script = vec![
            FakeRead::Packet(foreign),
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(clse("Installation complete")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let result = run_sideload(&mut channel, &mut file, 4, 4, "tok", &mut |progress| {
            events.push(progress)
        });
        assert_eq!(result.unwrap(), "Installation complete");
        // Solo se envió el bloque del canal propio.
        assert_eq!(channel.sent_blocks(), vec![vec![0, 1, 2, 3]]);
        clear_cancel();
    }

    #[test]
    fn sideload_ten_consecutive_io_errors_abort() {
        clear_cancel();
        let data: Vec<u8> = (0..4u8).collect();
        let mut file = Cursor::new(data.clone());
        let script: Vec<FakeRead> = (0..10)
            .map(|_| FakeRead::IoError("read failed".to_string()))
            .collect();
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let error = run_sideload(&mut channel, &mut file, 4, 4, "tok", &mut |progress| {
            events.push(progress)
        })
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Protocol(_)));
        assert!(error.to_string().contains("repeated USB read errors"));
        assert!(channel.sent_blocks().is_empty());
        clear_cancel();
    }

    #[test]
    fn sideload_cancel_between_blocks_is_safe_in_phase_one() {
        clear_cancel();
        let data: Vec<u8> = (0..10u8).collect();
        let mut file = Cursor::new(data.clone());
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(wrte_request("1")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        request_cancel();
        let mut events = Vec::new();
        let error = run_sideload(&mut channel, &mut file, 10, 4, "tok", &mut |progress| {
            events.push(progress)
        })
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert!(error.to_string().contains("phase 1/2"));
        assert!(channel.sent_blocks().is_empty());
        clear_cancel();
    }

    #[test]
    fn resolve_validation_direct_ok() {
        let mut validator = FakeValidator::new();
        validator.with_token("tok1", "aaa", Some("0"));
        validator.direct.insert(
            "md5-local".to_string(),
            ("tok1".to_string(), "aaa".to_string(), Some("0".to_string())),
        );
        let outcome = resolve_validation(&test_info(), "md5-local", "aaa", &mut validator).unwrap();
        match outcome {
            ValidationOutcome::Approved(validated) => {
                assert_eq!(validated.validate, "tok1");
                assert_eq!(validated.erase.as_deref(), Some("0"));
            }
            ValidationOutcome::NotApproved(_) => panic!("expected Approved"),
        }
    }

    #[test]
    fn resolve_validation_sha1_mismatch_is_an_error() {
        let mut validator = FakeValidator::new();
        validator.with_token("tok1", "server-sha1", Some("0"));
        validator.direct.insert(
            "md5-local".to_string(),
            (
                "tok1".to_string(),
                "server-sha1".to_string(),
                Some("0".to_string()),
            ),
        );
        let error = resolve_validation(&test_info(), "md5-local", "local-sha1", &mut validator)
            .unwrap_err();
        assert!(matches!(error, MiAssistantError::Validation(_)));
        assert!(error.to_string().contains("SHA1 mismatch"));
    }

    #[test]
    fn resolve_validation_fallback_matches_by_sha1_with_other_md5() {
        let mut validator = FakeValidator::new();
        validator.with_token("tok-list", "local-sha1", Some("0"));
        validator.with_token("tok-reval", "local-sha1", Some("1"));
        // Sin validación directa: el fallback lista una ROM
        // con otro MD5 pero el mismo SHA1; se revalida con
        // ese MD5 y se aprueba con su token.
        validator.list.push((
            "tok-list".to_string(),
            "local-sha1".to_string(),
            Some("md5-other".to_string()),
            Some("0".to_string()),
        ));
        validator.direct.insert(
            "md5-other".to_string(),
            (
                "tok-reval".to_string(),
                "local-sha1".to_string(),
                Some("1".to_string()),
            ),
        );
        let outcome =
            resolve_validation(&test_info(), "md5-local", "local-sha1", &mut validator).unwrap();
        match outcome {
            ValidationOutcome::Approved(validated) => {
                assert_eq!(validated.validate, "tok-reval");
                assert_eq!(validated.erase.as_deref(), Some("1"));
            }
            ValidationOutcome::NotApproved(_) => panic!("expected Approved via fallback"),
        }
    }

    #[test]
    fn resolve_validation_fallback_without_match_lists_roms() {
        let mut validator = FakeValidator::new();
        validator.with_token("tok-list", "other-sha1", Some("0"));
        validator.list.push((
            "tok-list".to_string(),
            "other-sha1".to_string(),
            Some("md5-other".to_string()),
            Some("0".to_string()),
        ));
        validator.roms.push(RomCandidate {
            md5: "md5-other".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            filename: "rom.zip".to_string(),
            download_url: RomCandidate::download_url("OS2.0.210.0.VOGMIXM", "rom.zip"),
            erase_verified: false,
        });
        let outcome =
            resolve_validation(&test_info(), "md5-local", "local-sha1", &mut validator).unwrap();
        match outcome {
            ValidationOutcome::NotApproved(roms) => {
                assert_eq!(roms.len(), 1);
                assert_eq!(roms[0].md5, "md5-other");
                assert!(roms[0].download_url.contains("bigota.d.miui.com"));
            }
            ValidationOutcome::Approved(_) => panic!("expected NotApproved"),
        }
    }

    #[test]
    fn flash_rom_with_erase_zero_needs_no_confirmation() {
        clear_cancel();
        // Fichero "abc": MD5/SHA1 conocidos del test de hash.
        let path = write_temp_file("flash-erase0.zip", b"abc");
        let mut validator = FakeValidator::new();
        validator.with_token(
            "tok1",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            Some("0"),
        );
        validator.direct.insert(
            "900150983cd24fb0d6963f7d28e17f72".to_string(),
            (
                "tok1".to_string(),
                "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
                Some("0".to_string()),
            ),
        );
        // Un solo bloque (chunk 4 > fichero de 3 bytes) y
        // final "complete" por CLSE.
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(clse("Installation complete")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut confirm_calls = 0;
        let mut events = Vec::new();
        let result = flash_rom_with(
            &mut channel,
            &test_info(),
            &path,
            &mut validator,
            &mut |_| {
                confirm_calls += 1;
                true
            },
            &mut |progress| events.push(progress),
        );
        assert_eq!(result.unwrap(), "Installation complete");
        assert_eq!(confirm_calls, 0, "Erase 0 must not ask for confirmation");
        assert_eq!(channel.sent_blocks(), vec![vec![b'a', b'b', b'c']]);
        std::fs::remove_file(&path).unwrap();
        clear_cancel();
    }

    #[test]
    fn flash_rom_with_erase_one_asks_and_refuses_without_confirmation() {
        clear_cancel();
        let path = write_temp_file("flash-erase1.zip", b"abc");
        let mut validator = FakeValidator::new();
        validator.with_token(
            "tok1",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            Some("1"),
        );
        validator.direct.insert(
            "900150983cd24fb0d6963f7d28e17f72".to_string(),
            (
                "tok1".to_string(),
                "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
                Some("1".to_string()),
            ),
        );
        let script = vec![FakeRead::Packet(wrte_request("0"))];
        let mut channel = FakeChannel::new(script, 4);
        let mut confirmations = Vec::new();
        let mut events = Vec::new();
        // Sin confirmación: error y cero bytes transferidos.
        let error = flash_rom_with(
            &mut channel,
            &test_info(),
            &path,
            &mut validator,
            &mut |message| {
                confirmations.push(message.to_string());
                false
            },
            &mut |progress| events.push(progress),
        )
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert_eq!(confirmations.len(), 1);
        assert!(confirmations[0].contains("Data will be erased"));
        assert!(channel.sent_blocks().is_empty());
        assert!(channel.opened_service.is_none());

        // Con confirmación: el flash arranca y completa.
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(clse("Installation complete")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let result = flash_rom_with(
            &mut channel,
            &test_info(),
            &path,
            &mut validator,
            &mut |_| true,
            &mut |progress| events.push(progress),
        );
        assert_eq!(result.unwrap(), "Installation complete");
        assert_eq!(channel.sent_blocks(), vec![vec![b'a', b'b', b'c']]);
        std::fs::remove_file(&path).unwrap();
        clear_cancel();
    }

    #[test]
    fn flash_rom_with_unknown_erase_value_asks_for_confirmation() {
        clear_cancel();
        let path = write_temp_file("flash-eraseX.zip", b"abc");
        let mut validator = FakeValidator::new();
        validator.with_token(
            "tok1",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            Some("9"),
        );
        validator.direct.insert(
            "900150983cd24fb0d6963f7d28e17f72".to_string(),
            (
                "tok1".to_string(),
                "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
                Some("9".to_string()),
            ),
        );
        let mut channel = FakeChannel::new(vec![], 4);
        let mut confirmations = Vec::new();
        let mut events = Vec::new();
        let error = flash_rom_with(
            &mut channel,
            &test_info(),
            &path,
            &mut validator,
            &mut |message| {
                confirmations.push(message.to_string());
                false
            },
            &mut |progress| events.push(progress),
        )
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Cancelled(_)));
        assert_eq!(confirmations.len(), 1);
        assert!(confirmations[0].contains("Could not determine"));
        assert!(channel.sent_blocks().is_empty());
        std::fs::remove_file(&path).unwrap();
        clear_cancel();
    }

    #[test]
    fn flash_rom_with_not_approved_returns_the_rom_list() {
        clear_cancel();
        let path = write_temp_file("flash-nope.zip", b"abc");
        let mut validator = FakeValidator::new();
        validator.roms.push(RomCandidate {
            md5: "md5-approved".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            filename: "rom.zip".to_string(),
            download_url: RomCandidate::download_url("OS2.0.210.0.VOGMIXM", "rom.zip"),
            erase_verified: false,
        });
        let mut channel = FakeChannel::new(vec![], 4);
        let mut events = Vec::new();
        let error = flash_rom_with(
            &mut channel,
            &test_info(),
            &path,
            &mut validator,
            &mut |_| true,
            &mut |progress| events.push(progress),
        )
        .unwrap_err();
        assert!(matches!(error, MiAssistantError::Validation(_)));
        assert!(error.to_string().contains("did not approve"));
        assert!(error.to_string().contains("md5-approved"));
        assert!(error.to_string().contains("bigota.d.miui.com"));
        assert!(channel.sent_blocks().is_empty());
        assert!(channel.opened_service.is_none());
        std::fs::remove_file(&path).unwrap();
        clear_cancel();
    }

    #[test]
    fn transfer_state_skipped_block_in_pass_one_still_reaches_phase_two() {
        let mut state = TransferState::new();
        // Pasada 1 incompleta: el bloque 2 no se pidió.
        state.record(0, 3);
        state.record(1, 3);
        assert_eq!(state.phase, 1);
        // El teléfono repite el 0: ya está instalando
        // (pasada 2), aunque la 1 no completara.
        state.record(0, 3);
        assert_eq!(state.phase, 2);
        // El bloque 2, pedido por primera vez ya en la
        // pasada 2, no devuelve la fase a 1.
        state.record(2, 3);
        assert_eq!(state.phase, 2);
        // En fase 2 el porcentaje es el de la pasada 2,
        // capado en 99.
        assert_eq!(state.percent(3), 33);
        state.record(1, 3);
        state.record(2, 3);
        assert_eq!(state.percent(3), 99);
    }

    #[test]
    fn resolve_validation_revalidation_without_package_lists_roms() {
        let mut validator = FakeValidator::new();
        validator.with_token("tok-list", "local-sha1", Some("0"));
        // El fallback encuentra una ROM con el mismo SHA1
        // pero otro MD5; al revalidar con ese MD5 el
        // servidor no devuelve paquete: no es un error
        // pelado, es NotApproved con la lista de ROMs que
        // sí se pueden flashear.
        validator.list.push((
            "tok-list".to_string(),
            "local-sha1".to_string(),
            Some("md5-other".to_string()),
            Some("0".to_string()),
        ));
        validator.roms.push(RomCandidate {
            md5: "md5-other".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            filename: "rom.zip".to_string(),
            download_url: RomCandidate::download_url("OS2.0.210.0.VOGMIXM", "rom.zip"),
            erase_verified: false,
        });
        let outcome =
            resolve_validation(&test_info(), "md5-local", "local-sha1", &mut validator).unwrap();
        match outcome {
            ValidationOutcome::NotApproved(roms) => {
                assert_eq!(roms.len(), 1);
                assert_eq!(roms[0].md5, "md5-other");
            }
            ValidationOutcome::Approved(_) => panic!("expected NotApproved"),
        }
    }

    #[test]
    fn flash_rom_with_hashes_uses_the_given_hashes_without_rehashing() {
        clear_cancel();
        // El fichero es "xyz", pero los hashes que se pasan
        // son los de "abc": si la función re-hasheara, la
        // validación fallaría; con los hashes dados, el
        // servidor aprueba y se transfiere el contenido
        // real del fichero ("xyz").
        let path = write_temp_file("flash-prehashed.zip", b"xyz");
        let mut validator = FakeValidator::new();
        validator.with_token(
            "tok1",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            Some("0"),
        );
        validator.direct.insert(
            "900150983cd24fb0d6963f7d28e17f72".to_string(),
            (
                "tok1".to_string(),
                "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
                Some("0".to_string()),
            ),
        );
        let script = vec![
            FakeRead::Packet(wrte_request("0")),
            FakeRead::Packet(clse("Installation complete")),
        ];
        let mut channel = FakeChannel::new(script, 4);
        let mut events = Vec::new();
        let result = flash_rom_with_hashes(
            &mut channel,
            &test_info(),
            &path,
            Some((
                "900150983cd24fb0d6963f7d28e17f72".to_string(),
                "a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
            )),
            &mut validator,
            &mut |_| true,
            &mut |progress| events.push(progress),
        );
        assert_eq!(result.unwrap(), "Installation complete");
        assert_eq!(channel.sent_blocks(), vec![b"xyz".to_vec()]);
        // Con los hashes ya dados no se emite el evento de
        // "Calculating MD5/SHA1": no se hashea nada.
        assert!(events
            .iter()
            .all(|event| !event.message.contains("Calculating")));
        std::fs::remove_file(&path).unwrap();
        clear_cancel();
    }
}
