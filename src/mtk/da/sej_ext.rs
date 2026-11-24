// mtk/da/sej_ext.rs — Extensión SEJ AES (sej_aes) para
// XFlash/XML y verificación de seccfg (V4 y V3) a través de
// ella.
//
// En el DA legacy el SEJ es el motor HACC del equipo, al que se
// llega por registros (`mtk::da::sej`). En XFlash/XML no
// hay registros: Penumbra documenta `sej_aes` como una
// extensión de la DA2 (un payload que se carga con la DA2
// parcheada): el host manda un DeviceCtrl `ExtSej` con los
// parámetros de la operación, descarga los datos a cifrar /
// descifrar, y sube el resultado. La extensión existe para
// XFlash y para XML; la de XML no tiene campos `legacy` ni
// `xor`, así que por XML solo llega el HwV4.
//
// Fuentes (referencia, no código copiado; Penumbra es AGPL-3.0
// y mtkclient GPL-3.0):
//   - Penumbra `core/src/da/xflash/exts.rs` (`sej_aes`,
//     `ExtSej = 0x0F0007`) y `core/src/da/types.rs`
//     (`SejParams`, 12 bytes).
//   - Penumbra `core/src/da/xml/exts.rs` (`ExtSej`: campos
//     `encrypt`, `ac`, `length`, `cbc`, `key_id`, `key_size`).
//   - Penumbra `core/src/da/xflash/protocol.rs` y
//     `core/src/da/xml/protocol.rs` (`set_seccfg_lock_state`:
//     XFlash prueba [Sha, SW, HWv3, HWv4]; XML solo [Sha,
//     HWv4]).
//
// ¡Ojo con los ids de extensión!: son de cada payload, no del
// protocolo. Penumbra usa ExtSej = 0x0F0007 y mtkclient
// CUSTOM_SEJ_HW = 0x0F000B, Y ADEMÁS con otro framing
// (mtkclient `xflash.py` `custom_sej_hw`: flags LE u32,
// otp 32 B, seed 8 B, aeskey 32 B, dlen LE u32, datos; la
// clave por defecto es un AES fijo del host). Aquí se usa el
// framing de Penumbra (0x0F0007); el de mtkclient solo está
// documentado, no implementado.
//
// Nombres de algoritmo: los de Penumbra, como `SeccfgAlgo`
// en `seccfg.rs` (mtkclient V3 = Penumbra HWv4, mtkclient V4
// = Penumbra HWv3, mtkclient V2 = Penumbra HW; véase `sej.rs`).
// Mapeo a parámetros de la extensión (Penumbra
// `set_seccfg_lock_state`):
//   - Hw   = anti_clone + legacy + xor
//   - HwV3 = anti_clone + legacy (sin xor)
//   - HwV4 = anti_clone (sin legacy, sin xor)
//   - Sha y SW no pasan por la extensión: se verifican en el
//     host (Sha = SHA-256 directo; SW = AES-256-CBC con la
//     clave fija, en `seccfg.rs`).
//
// Puerta de entrada: `XFlashSession::sej_aes` y
// `XmlSession::sej_aes` exigen una DA2 con extensiones
// arrancada. Se arranca con `boot_extensions` (véase
// `mtk::da::extensions`: sube el binario `da_x.bin` /
// `da_xml.bin` con BootTo, pide el ExtAck y manda el contexto
// con ExtSetupDaCtx / CMD:EXT-DA-CTX); el binario lo aporta
// el que llama (payload de Penumbra, no incluido aquí) y sin
// él el error es `DaExtError::BinaryMissing`. Sin
// extensiones arrancadas, `sej_aes` devuelve
// `SejExtError::ExtensionsNotBooted` y no se manda nada (el
// `set_extensions_booted(true)` manual solo vale si el que
// llama arrancó la DA con extensiones por su cuenta).
//
// Las funciones `write_seccfg_*` de este módulo tienen las
// mismas defensas que `write_seccfg` / `write_seccfg_v3` en
// legacy: leer y verificar el actual antes de nada,
// construir y verificar los bytes nuevos SIN escribir, no-op
// si son idénticos, dry-run que anota el plan sin escribir ni
// hacer readback, escritura por nombre de partición (la DA
// resuelve "seccfg" por sí misma, sin GPT ni direcciones) y
// relectura con restauración de los originales si el readback
// difiere. La dirección del informe es la de la GPT si el que
// llama la pasa, o 0 si la DA la resuelve por nombre (el
// host no la conoce).

use std::error::Error;
use std::fmt;

use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::{resolve_partition, GptTable};

use crate::core::partition_names::SECCFG_PARTITION_NAME;
use super::seccfg::{
    build_seccfg_bytes_with_transport, parse_seccfg_with_transport, Seccfg, SeccfgAlgo,
    SeccfgError, SeccfgLockState, SeccfgWriteReport, SECCFG_READ_LEN,
};
use super::seccfg_v3::{
    build_seccfg_v3_bytes_with_transport, parse_seccfg_v3_with_transport, SeccfgV3, SeccfgV3Error,
    SeccfgV3WriteReport, SECCFG_V3_READ_LEN,
};
use super::xflash::XFlashSession;
use super::xml::XmlSession;

/// Clave que usa el motor SEJ (Penumbra `SejKeyId`, repr u8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SejKeyId {
    SwKey = 0,
    HwKey = 1,
    HwWrappedKey = 2,
    RidKey = 3,
    CustomKey = 4,
}

impl fmt::Display for SejKeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            SejKeyId::SwKey => "SW_KEY",
            SejKeyId::HwKey => "HW_KEY",
            SejKeyId::HwWrappedKey => "HW_WRAPPED_KEY",
            SejKeyId::RidKey => "RID_KEY",
            SejKeyId::CustomKey => "CUSTOM_KEY",
        };
        f.write_str(name)
    }
}

/// Tamaño de la clave SEJ (Penumbra `KeySize`, repr u8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SejKeySize {
    Key128 = 0,
    Key192 = 1,
    Key256 = 2,
}

impl fmt::Display for SejKeySize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            SejKeySize::Key128 => "KEY_128",
            SejKeySize::Key192 => "KEY_192",
            SejKeySize::Key256 => "KEY_256",
        };
        f.write_str(name)
    }
}

/// Parámetros de la extensión sej_aes (Penumbra `SejParams`):
/// 12 bytes en el cable, en este orden: `length` LE u32,
/// `encrypt`, `anti_clone`, `xor`, `legacy`, `cbc`,
/// `key_id`, `key_size`, `reserved` (1 byte cada uno).
///
/// El layout de 12 bytes se deduce del derive `ToBytes` de
/// Penumbra (campos en orden, bool como 1 byte, sin relleno):
/// NO está verificado en el cable y es lo primero que hay que
/// comprobar en la primera prueba con hardware (si la
/// extensión rechaza los parámetros, el layout es el primer
/// sospechoso).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SejParams {
    /// Longitud de los datos en bytes (la fija `sej_aes` a
    /// `data.len()`; el que llama la deja en 0).
    pub length: u32,
    /// true = cifrar, false = descifrar.
    pub encrypt: bool,
    /// true = clave anti-clon (las variantes HW la usan).
    pub anti_clone: bool,
    /// true = XOR con la clave HACC_CFG_1 (solo Hw / V2).
    pub xor: bool,
    /// true = init legacy del motor (Hw / HwV3).
    pub legacy: bool,
    /// true = modo CBC (siempre true en seccfg).
    pub cbc: bool,
    /// Qué clave usa el motor.
    pub key_id: SejKeyId,
    /// Tamaño de la clave.
    pub key_size: SejKeySize,
    /// Reservado (0).
    pub reserved: u8,
}

impl Default for SejParams {
    /// Los valores por defecto de Penumbra (`SejParams::default`):
    /// CBC, clave SW de 256 bits, todo lo demás a false / 0.
    fn default() -> Self {
        Self {
            length: 0,
            encrypt: false,
            anti_clone: false,
            xor: false,
            legacy: false,
            cbc: true,
            key_id: SejKeyId::SwKey,
            key_size: SejKeySize::Key256,
            reserved: 0,
        }
    }
}

impl SejParams {
    /// Serializa los 12 bytes del cable.
    pub fn to_bytes(&self) -> [u8; 12] {
        let length = self.length.to_le_bytes();
        [
            length[0],
            length[1],
            length[2],
            length[3],
            self.encrypt as u8,
            self.anti_clone as u8,
            self.xor as u8,
            self.legacy as u8,
            self.cbc as u8,
            self.key_id as u8,
            self.key_size as u8,
            self.reserved,
        ]
    }

    /// Parámetros para verificar/cifrar un hash (V4) o un
    /// interior (V3) con el algoritmo dado, en la dirección
    /// dada. `xml = true` es el mapeo XML (solo HwV4 es
    /// alcanzable: la extensión XML no tiene campos `legacy`
    /// ni `xor`); `xml = false` es el mapeo XFlash (Hw, HwV3
    /// y HwV4). Sha y SW no pasan por la extensión (`None`):
    /// se hacen en el host.
    pub fn for_seccfg_algo(algo: SeccfgAlgo, encrypt: bool, xml: bool) -> Option<Self> {
        let (anti_clone, legacy, xor) = match algo {
            SeccfgAlgo::Hw => (true, true, true),
            SeccfgAlgo::HwV3 => (true, true, false),
            SeccfgAlgo::HwV4 => (true, false, false),
            SeccfgAlgo::Sha | SeccfgAlgo::Sw => return None,
        };
        if xml && algo != SeccfgAlgo::HwV4 {
            return None;
        }
        Some(Self {
            length: 0,
            encrypt,
            anti_clone,
            xor,
            legacy,
            cbc: true,
            key_id: SejKeyId::SwKey,
            key_size: SejKeySize::Key256,
            reserved: 0,
        })
    }
}

/// Errores de la extensión sej_aes y de los conectores de
/// seccfg por XFlash/XML.
#[derive(Debug)]
pub enum SejExtError {
    /// La DA2 con extensiones no está arrancada
    /// (`set_extensions_booted(true)`): no se manda nada.
    ExtensionsNotBooted,
    /// El algoritmo no es alcanzable por esta extensión
    /// (p. ej. Hw/HwV3 por XML, o Sha/SW, que van por el
    /// host). El mensaje dice cuál y por qué.
    UnsupportedAlgo(String),
    /// Los datos no son múltiplo de 16 (bloques AES) o están
    /// vacíos; el número es la longitud recibida.
    BadLength(usize),
    /// Error de transporte (canal USB / protocolo).
    Channel(ChannelError),
}

impl fmt::Display for SejExtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SejExtError::ExtensionsNotBooted => f.write_str(
                "DA extensions are not booted (call set_extensions_booted(true) after booting a DA2 with extensions)",
            ),
            SejExtError::UnsupportedAlgo(message) => {
                write!(f, "algorithm not reachable via this extension: {message}")
            }
            SejExtError::BadLength(len) => write!(
                f,
                "sej_aes data must be a non-empty multiple of 16 bytes, got {len}"
            ),
            SejExtError::Channel(error) => write!(f, "{error}"),
        }
    }
}

impl Error for SejExtError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            SejExtError::Channel(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ChannelError> for SejExtError {
    fn from(error: ChannelError) -> Self {
        SejExtError::Channel(error)
    }
}

/// Transporte SEJ por extensión: cifrar/descifrar con un
/// algoritmo de seccfg a través de `sej_aes`. Es lo que
/// `seccfg.rs` y `seccfg_v3.rs` usan para verificar con el
/// motor del equipo sin pasar por los registros (que solo
/// existen en el DA legacy).
pub trait SejAesTransport {
    /// Descifra `data` con el algoritmo dado (el host nunca
    /// pide Sha/SW por aquí: van por el host).
    fn sej_decrypt(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Vec<u8>, SejExtError>;
    /// Cifra `data` con el algoritmo dado.
    fn sej_encrypt(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Vec<u8>, SejExtError>;
}

impl SejAesTransport for XFlashSession {
    fn sej_decrypt(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Vec<u8>, SejExtError> {
        let params = SejParams::for_seccfg_algo(algo, false, false).ok_or_else(|| {
            SejExtError::UnsupportedAlgo(format!(
                "{} is not a hardware algorithm for XFlash sej_aes",
                algo.display()
            ))
        })?;
        self.sej_aes(params, data)
    }

    fn sej_encrypt(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Vec<u8>, SejExtError> {
        let params = SejParams::for_seccfg_algo(algo, true, false).ok_or_else(|| {
            SejExtError::UnsupportedAlgo(format!(
                "{} is not a hardware algorithm for XFlash sej_aes",
                algo.display()
            ))
        })?;
        self.sej_aes(params, data)
    }
}

impl SejAesTransport for XmlSession {
    fn sej_decrypt(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Vec<u8>, SejExtError> {
        let params = SejParams::for_seccfg_algo(algo, false, true).ok_or_else(|| {
            SejExtError::UnsupportedAlgo(format!(
                "{} is not reachable via the XML extension (only HwV4 is)",
                algo.display()
            ))
        })?;
        self.sej_aes(params, data)
    }

    fn sej_encrypt(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Vec<u8>, SejExtError> {
        let params = SejParams::for_seccfg_algo(algo, true, true).ok_or_else(|| {
            SejExtError::UnsupportedAlgo(format!(
                "{} is not reachable via the XML extension (only HwV4 is)",
                algo.display()
            ))
        })?;
        self.sej_aes(params, data)
    }
}

// ---------------------------------------------------------------------
// Seccfg V4 por XFlash/XML.
// ---------------------------------------------------------------------

/// Dirección del seccfg en la GPT si el que llama la pasa
/// (solo informativa: la DA resuelve "seccfg" por nombre).
/// 0 = la DA la resuelve por nombre y el host no la conoce.
fn seccfg_report_address(table: Option<&GptTable>) -> u64 {
    match table {
        Some(table) => match resolve_partition(SECCFG_PARTITION_NAME, table) {
            Ok((offset, _size)) => offset,
            Err(_) => 0,
        },
        None => 0,
    }
}

/// Lee y verifica el seccfg V4 por XFlash: la partición se
/// lee por nombre y se recorta a `SECCFG_READ_LEN` (0x200)
/// antes de parsear (la DA puede devolver la partición
/// entera). La verificación HW va por la extensión.
pub fn read_seccfg_xflash(session: &mut XFlashSession) -> Result<Seccfg, SeccfgError> {
    let raw = session
        .read_partition(SECCFG_PARTITION_NAME)
        .map_err(SeccfgError::Channel)?;
    let data: &[u8] = if raw.len() > SECCFG_READ_LEN {
        &raw[..SECCFG_READ_LEN]
    } else {
        &raw
    };
    parse_seccfg_with_transport(data, session)
}

/// Lee y verifica el seccfg V4 por XML (igual que por XFlash).
pub fn read_seccfg_xml(session: &mut XmlSession) -> Result<Seccfg, SeccfgError> {
    let raw = session
        .read_partition(SECCFG_PARTITION_NAME)
        .map_err(SeccfgError::Channel)?;
    let data: &[u8] = if raw.len() > SECCFG_READ_LEN {
        &raw[..SECCFG_READ_LEN]
    } else {
        &raw
    };
    parse_seccfg_with_transport(data, session)
}

/// ¿Coincide el readback con lo escrito? Igualdad completa
/// (longitud Y contenido), como los escritores legacy: una
/// relectura truncada que sea prefijo de los bytes nuevos NO es
/// un readback válido. Antes se comparaba solo el prefijo
/// (`back.raw != &new_bytes[..min(len)]`), así que un readback
/// corto que coincidiera en el prefijo pasaba como bueno.
/// Función pura para poder probarla sin sesión. La usan los
/// cuatro escritores XFlash/XML de seccfg; esa familia todavía
/// no tiene llamador en vivo (la GUI y la consola escriben
/// seccfg por la DA legacy), así que se marca
/// #[allow(dead_code)] hasta que la cadena XFlash/XML se
/// conecte: se prueba con tests y no es código para borrar.
#[allow(dead_code)]
pub(crate) fn readback_matches(back: &[u8], expected: &[u8]) -> bool {
    back.len() == expected.len() && back == expected
}

/// Escribe el seccfg V4 por XFlash con las mismas defensas
/// que `write_seccfg` en legacy (verificar antes de escribir,
/// no-op si es idéntico, dry-run, readback y restauración).
/// `critical` es si también se cambia el dm-verity como
/// mtkclient `create` (desbloquear + critical → 1, bloquear +
/// critical → 0), igual que en legacy. La escritura es por
/// nombre de partición.
pub fn write_seccfg_xflash(
    session: &mut XFlashSession,
    desired: SeccfgLockState,
    critical: bool,
    table: Option<&GptTable>,
) -> Result<SeccfgWriteReport, SeccfgError> {
    let address = seccfg_report_address(table);
    let current = read_seccfg_xflash(session)?;
    let new_bytes = build_seccfg_bytes_with_transport(session, &current, desired, critical)?;
    if new_bytes.as_slice() == current.raw.as_slice() {
        return Ok(SeccfgWriteReport {
            already_in_state: true,
            dry_run: false,
            algo: current.algo,
            previous_lock: current.lock,
            desired,
            address,
        });
    }
    session
        .write_partition(SECCFG_PARTITION_NAME, &new_bytes)
        .map_err(SeccfgError::Channel)?;
    if session.dry_run().is_enabled() {
        return Ok(SeccfgWriteReport {
            already_in_state: false,
            dry_run: true,
            algo: current.algo,
            previous_lock: current.lock,
            desired,
            address,
        });
    }
    let back = match read_seccfg_xflash(session) {
        Ok(back) => back,
        Err(error) => {
            let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
            return Err(match restore {
                Ok(()) => SeccfgError::ReadbackMismatch(format!(
                    "readback after write could not be verified ({error}); original bytes restored",
                )),
                Err(restore_error) => SeccfgError::RestoreFailed(format!(
                    "readback after write could not be verified ({error}); restore also failed: {restore_error}",
                )),
            });
        }
    };
    if !readback_matches(back.raw.as_slice(), &new_bytes) {
        let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgError::ReadbackMismatch(format!(
                "readback of {} bytes differs from written data; original bytes restored",
                back.raw.len()
            )),
            Err(restore_error) => SeccfgError::RestoreFailed(format!(
                "readback of {} bytes differs from written data; restore also failed: {restore_error}",
                back.raw.len()
            )),
        });
    }
    Ok(SeccfgWriteReport {
        already_in_state: false,
        dry_run: false,
        algo: current.algo,
        previous_lock: current.lock,
        desired,
        address,
    })
}

/// Escribe el seccfg V4 por XML con las mismas defensas que
/// por XFlash. Por XML solo el HwV4 es alcanzable: un seccfg
/// con interior Hw o HwV3 no se puede verificar ni re-cifrar
/// por aquí (error claro, sin escribir).
pub fn write_seccfg_xml(
    session: &mut XmlSession,
    desired: SeccfgLockState,
    critical: bool,
    table: Option<&GptTable>,
) -> Result<SeccfgWriteReport, SeccfgError> {
    let address = seccfg_report_address(table);
    let current = read_seccfg_xml(session)?;
    let new_bytes = build_seccfg_bytes_with_transport(session, &current, desired, critical)?;
    if new_bytes.as_slice() == current.raw.as_slice() {
        return Ok(SeccfgWriteReport {
            already_in_state: true,
            dry_run: false,
            algo: current.algo,
            previous_lock: current.lock,
            desired,
            address,
        });
    }
    session
        .write_partition(SECCFG_PARTITION_NAME, &new_bytes)
        .map_err(SeccfgError::Channel)?;
    if session.dry_run().is_enabled() {
        return Ok(SeccfgWriteReport {
            already_in_state: false,
            dry_run: true,
            algo: current.algo,
            previous_lock: current.lock,
            desired,
            address,
        });
    }
    let back = match read_seccfg_xml(session) {
        Ok(back) => back,
        Err(error) => {
            let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
            return Err(match restore {
                Ok(()) => SeccfgError::ReadbackMismatch(format!(
                    "readback after write could not be verified ({error}); original bytes restored",
                )),
                Err(restore_error) => SeccfgError::RestoreFailed(format!(
                    "readback after write could not be verified ({error}); restore also failed: {restore_error}",
                )),
            });
        }
    };
    if !readback_matches(back.raw.as_slice(), &new_bytes) {
        let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgError::ReadbackMismatch(format!(
                "readback of {} bytes differs from written data; original bytes restored",
                back.raw.len()
            )),
            Err(restore_error) => SeccfgError::RestoreFailed(format!(
                "readback of {} bytes differs from written data; restore also failed: {restore_error}",
                back.raw.len()
            )),
        });
    }
    Ok(SeccfgWriteReport {
        already_in_state: false,
        dry_run: false,
        algo: current.algo,
        previous_lock: current.lock,
        desired,
        address,
    })
}

// ---------------------------------------------------------------------
// Seccfg V3 por XFlash/XML.
// ---------------------------------------------------------------------

/// Lee y verifica el seccfg V3 por XFlash: la partición se
/// lee por nombre y se recorta a `SECCFG_V3_READ_LEN` (0x1A00)
/// antes de parsear. La verificación HW va por la extensión.
/// V3 no tiene variante Sha: el interior siempre va cifrado.
pub fn read_seccfg_v3_xflash(session: &mut XFlashSession) -> Result<SeccfgV3, SeccfgV3Error> {
    let raw = session
        .read_partition(SECCFG_PARTITION_NAME)
        .map_err(SeccfgV3Error::Channel)?;
    let data: &[u8] = if raw.len() > SECCFG_V3_READ_LEN {
        &raw[..SECCFG_V3_READ_LEN]
    } else {
        &raw
    };
    parse_seccfg_v3_with_transport(data, session)
}

/// Lee y verifica el seccfg V3 por XML (igual que por XFlash).
pub fn read_seccfg_v3_xml(session: &mut XmlSession) -> Result<SeccfgV3, SeccfgV3Error> {
    let raw = session
        .read_partition(SECCFG_PARTITION_NAME)
        .map_err(SeccfgV3Error::Channel)?;
    let data: &[u8] = if raw.len() > SECCFG_V3_READ_LEN {
        &raw[..SECCFG_V3_READ_LEN]
    } else {
        &raw
    };
    parse_seccfg_v3_with_transport(data, session)
}

/// Escribe el seccfg V3 por XFlash con las mismas defensas
/// que `write_seccfg_v3` en legacy (verificar antes de
/// escribir, no-op si es idéntico, dry-run, readback y
/// restauración). La escritura es por nombre de partición.
pub fn write_seccfg_v3_xflash(
    session: &mut XFlashSession,
    desired: SeccfgLockState,
    table: Option<&GptTable>,
) -> Result<SeccfgV3WriteReport, SeccfgV3Error> {
    let address = seccfg_report_address(table);
    let current = read_seccfg_v3_xflash(session)?;
    let new_bytes = build_seccfg_v3_bytes_with_transport(session, &current, desired)?;
    if new_bytes.as_slice() == current.raw.as_slice() {
        return Ok(SeccfgV3WriteReport {
            already_in_state: true,
            dry_run: false,
            algo: current.algo,
            previous_attr: current.attr,
            desired,
            address,
        });
    }
    session
        .write_partition(SECCFG_PARTITION_NAME, &new_bytes)
        .map_err(SeccfgV3Error::Channel)?;
    if session.dry_run().is_enabled() {
        return Ok(SeccfgV3WriteReport {
            already_in_state: false,
            dry_run: true,
            algo: current.algo,
            previous_attr: current.attr,
            desired,
            address,
        });
    }
    let back = match read_seccfg_v3_xflash(session) {
        Ok(back) => back,
        Err(error) => {
            let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
            return Err(match restore {
                Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                    "readback after write could not be verified ({error}); original bytes restored",
                )),
                Err(restore_error) => SeccfgV3Error::RestoreFailed(format!(
                    "readback after write could not be verified ({error}); restore also failed: {restore_error}",
                )),
            });
        }
    };
    if !readback_matches(back.raw.as_slice(), &new_bytes) {
        let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                "readback of {} bytes differs from written data; original bytes restored",
                back.raw.len()
            )),
            Err(restore_error) => SeccfgV3Error::RestoreFailed(format!(
                "readback of {} bytes differs from written data; restore also failed: {restore_error}",
                back.raw.len()
            )),
        });
    }
    Ok(SeccfgV3WriteReport {
        already_in_state: false,
        dry_run: false,
        algo: current.algo,
        previous_attr: current.attr,
        desired,
        address,
    })
}

/// Escribe el seccfg V3 por XML con las mismas defensas que
/// por XFlash. Por XML solo el HwV4 es alcanzable: un seccfg
/// con interior Hw o HwV3 no se puede verificar ni re-cifrar
/// por aquí (error claro, sin escribir).
pub fn write_seccfg_v3_xml(
    session: &mut XmlSession,
    desired: SeccfgLockState,
    table: Option<&GptTable>,
) -> Result<SeccfgV3WriteReport, SeccfgV3Error> {
    let address = seccfg_report_address(table);
    let current = read_seccfg_v3_xml(session)?;
    let new_bytes = build_seccfg_v3_bytes_with_transport(session, &current, desired)?;
    if new_bytes.as_slice() == current.raw.as_slice() {
        return Ok(SeccfgV3WriteReport {
            already_in_state: true,
            dry_run: false,
            algo: current.algo,
            previous_attr: current.attr,
            desired,
            address,
        });
    }
    session
        .write_partition(SECCFG_PARTITION_NAME, &new_bytes)
        .map_err(SeccfgV3Error::Channel)?;
    if session.dry_run().is_enabled() {
        return Ok(SeccfgV3WriteReport {
            already_in_state: false,
            dry_run: true,
            algo: current.algo,
            previous_attr: current.attr,
            desired,
            address,
        });
    }
    let back = match read_seccfg_v3_xml(session) {
        Ok(back) => back,
        Err(error) => {
            let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
            return Err(match restore {
                Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                    "readback after write could not be verified ({error}); original bytes restored",
                )),
                Err(restore_error) => SeccfgV3Error::RestoreFailed(format!(
                    "readback after write could not be verified ({error}); restore also failed: {restore_error}",
                )),
            });
        }
    };
    if !readback_matches(back.raw.as_slice(), &new_bytes) {
        let restore = session.write_partition(SECCFG_PARTITION_NAME, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                "readback of {} bytes differs from written data; original bytes restored",
                back.raw.len()
            )),
            Err(restore_error) => SeccfgV3Error::RestoreFailed(format!(
                "readback of {} bytes differs from written data; restore also failed: {restore_error}",
                back.raw.len()
            )),
        });
    }
    Ok(SeccfgV3WriteReport {
        already_in_state: false,
        dry_run: false,
        algo: current.algo,
        previous_attr: current.attr,
        desired,
        address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sej_params_to_bytes_layout() {
        // Layout deducido de Penumbra: length LE u32 y luego
        // un byte por campo, en orden.
        let params = SejParams {
            length: 32,
            encrypt: true,
            anti_clone: true,
            xor: false,
            legacy: true,
            cbc: true,
            key_id: SejKeyId::SwKey,
            key_size: SejKeySize::Key256,
            reserved: 0,
        };
        assert_eq!(params.to_bytes(), [32, 0, 0, 0, 1, 1, 0, 1, 1, 0, 2, 0]);
    }

    #[test]
    fn sej_params_defaults_match_penumbra() {
        let params = SejParams::default();
        assert_eq!(params.length, 0);
        assert!(!params.encrypt);
        assert!(!params.anti_clone);
        assert!(!params.xor);
        assert!(!params.legacy);
        assert!(params.cbc);
        assert_eq!(params.key_id, SejKeyId::SwKey);
        assert_eq!(params.key_size, SejKeySize::Key256);
        assert_eq!(params.reserved, 0);
    }

    #[test]
    fn for_seccfg_algo_maps_hardware_variants() {
        // XFlash: los tres HW.
        let hw = SejParams::for_seccfg_algo(SeccfgAlgo::Hw, true, false);
        assert!(hw.is_some());
        let hw = hw.unwrap_or_default();
        assert!(hw.encrypt && hw.anti_clone && hw.legacy && hw.xor);
        let hwv3 = SejParams::for_seccfg_algo(SeccfgAlgo::HwV3, false, false);
        assert!(hwv3.is_some());
        let hwv3 = hwv3.unwrap_or_default();
        assert!(!hwv3.encrypt && hwv3.anti_clone && hwv3.legacy && !hwv3.xor);
        let hwv4 = SejParams::for_seccfg_algo(SeccfgAlgo::HwV4, false, false);
        assert!(hwv4.is_some());
        let hwv4 = hwv4.unwrap_or_default();
        assert!(!hwv4.encrypt && hwv4.anti_clone && !hwv4.legacy && !hwv4.xor);
        // XML: solo HwV4.
        assert!(SejParams::for_seccfg_algo(SeccfgAlgo::HwV4, false, true).is_some());
        assert!(SejParams::for_seccfg_algo(SeccfgAlgo::Hw, false, true).is_none());
        assert!(SejParams::for_seccfg_algo(SeccfgAlgo::HwV3, false, true).is_none());
        // Sha y SW van por el host, nunca por la extensión.
        assert!(SejParams::for_seccfg_algo(SeccfgAlgo::Sha, false, false).is_none());
        assert!(SejParams::for_seccfg_algo(SeccfgAlgo::Sw, false, false).is_none());
    }

    #[test]
    fn key_names_match_penumbra_display() {
        assert_eq!(SejKeyId::SwKey.to_string(), "SW_KEY");
        assert_eq!(SejKeyId::HwWrappedKey.to_string(), "HW_WRAPPED_KEY");
        assert_eq!(SejKeySize::Key128.to_string(), "KEY_128");
        assert_eq!(SejKeySize::Key256.to_string(), "KEY_256");
    }

    #[test]
    fn readback_matches_requires_full_equality() {
        let expected = [0xABu8; 0x200];
        // Igual: vale.
        assert!(readback_matches(&expected, &expected));
        // Prefijo truncado que coincide: NO vale (este era el
        // bug: la comparación vieja por prefijo lo aceptaba y
        // el escritor daba la escritura por buena).
        assert!(!readback_matches(&expected[..0x100], &expected));
        assert!(!readback_matches(&expected[..0x1FF], &expected));
        // Más largo: tampoco vale.
        let mut longer = expected.to_vec();
        longer.push(0);
        assert!(!readback_matches(&longer, &expected));
        // Misma longitud, un byte distinto: no vale.
        let mut different = expected;
        different[0x100] ^= 0xFF;
        assert!(!readback_matches(&different, &expected));
        // Vacío contra vacío: vale (no es un caso real, pero
        // la igualdad es total).
        assert!(readback_matches(&[], &[]));
        assert!(!readback_matches(&[], &expected));
    }
}
