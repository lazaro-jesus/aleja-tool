// mtk/da/seccfg.rs — Escritor de seccfg (SecCfg V4) para el DA legacy.
//
// La partición seccfg guarda el estado de bloqueo del equipo
// (locked/unlocked). Es LA escritura de mayor riesgo de toda la
// herramienta: un seccfg corrupto o con el hash mal cifrado puede
// dejar el equipo sin arrancar o bloqueado de forma permanente.
// Por eso este módulo es defensivo por diseño: nada se escribe sin
// haber leído y verificado primero el seccfg actual, y nada se
// escribe si el hash no verifica con un algoritmo que el host puede
// comprobar.
//
// Formato SecCfg V4 (verificado contra las fuentes de abajo, no de
// memoria): 60 bytes, todo little-endian:
//   offset  campo             valor
//   0       start_magic       u32 = 0x4D4D4D4D ("MMMM")
//   4       seccfg_ver        u32 = 4
//   8       seccfg_size       u32 = 60
//   12      lock_state        u32 (1 = Default/locked, 2 = MpDefault,
//                             3 = Unlock, 4 = Lock, 5 = Verified,
//                             6 = Custom)
//   16      dm_verity_state   u32 (0 = StatusOk, 1 = GeneralError)
//   20      sboot_runtime     u32 = 0
//   24      end_magic         u32 = 0x45454545 ("EEEE")
//   28      hash/cipher       32 bytes
// El hash es SHA-256 de los primeros 28 bytes (los 7 u32 de la
// cabecera). En flash el seccfg ocupa 0x200 bytes: 60 bytes + ceros
// de relleno (mtkclient `create` rellena a múltiplo de 0x200;
// Penumbra lee y escribe 0x200).
//
// Verificación del hash: se prueban primero los DOS algoritmos
// del lado del host y, si ninguno cuadra, los TRES del motor
// SEJ/HACC del equipo (patrón de Penumbra
// `set_seccfg_lock_state`, que prueba Sha, SW, HWv3 y HWv4 y se
// niega a escribir si ninguno cuadra; aquí además se prueba HW,
// el legacy con XOR de mtkclient):
//   1. Sha: el hash guardado ES el SHA-256 de la cabecera, sin
//      cifrar (Penumbra `SecCfgAlgo::Sha`).
//   2. SW: el hash guardado es el SHA-256 de la cabecera cifrado
//      con AES-256-CBC con una clave fija de software
//      (mtkclient `sej_sec_cfg_sw`: clave = los 32 bytes ASCII de
//      "25A1763A21BC854CD569DC23B4782B63", IV =
//      0x57325A5A125497661254976657325A5A, sin padding; es AES-256
//      porque la clave tiene 32 bytes ASCII, no 16 hex-decodificados
//      — verificado en `CryptUtils.Aes.aes_cbc`, que pasa la clave
//      tal cual a PyCryptodome).
//   3. Hw / HwV3 / HwV4: el hash guardado es el SHA-256 cifrado
//      por el motor SEJ/HACC del equipo (driver en
//      `mtk::da::sej`, por registros a través del DA
//      legacy): Hw = mtkclient V2 (legacy + XOR, Penumbra HW),
//      HwV3 = mtkclient V4 (init legacy, Penumbra HWv3),
//      HwV4 = mtkclient V3 (init no-legacy, Penumbra HWv4).
//      ¡Los nombres V3/V4 están invertidos entre mtkclient y
//      Penumbra! Véase `SejVariant` en sej.rs. Estas tres
//      variantes necesitan la sesión (el motor del equipo):
//      `parse_seccfg` (puro, sin sesión) solo prueba Sha y SW
//      y sigue rechazando un hash HW con `HashMismatch`;
//      `read_seccfg` / `write_seccfg` usan la sesión y sí las
//      prueban (`verify_hash_with_session`).
// Lo que NO se implementa aquí: el SecCfg V3 (cabecera
// "AND_SECCFG_v", 0x1860 bytes, otro layout) — vive en
// `seccfg_v3.rs` y reusa de aquí `SeccfgAlgo` y
// `SeccfgLockState` (y los CBC SW por `pub(crate)`), y las vías
// HW/HWXOR personalizadas de mtkclient (`custom_sej_hw`, con
// OTP y clave AES propias: solo para desbloqueos Samsung
// concretos, fuera de alcance). Un seccfg con hash HW cuya
// variante no verifica con NINGÚN algoritmo se RECHAZA con
// error, nunca se escribe a ciegas.
//
// Fuentes verificadas (leídas el 2026-11-17, clones locales):
//   - mtkclient `mtkclient/Library/Hardware/seccfg.py` (GPL-3.0):
//     `SecCfgV4.parse` (magics, SHA-256 de 7 u32 LE, detección de
//     hwtype probando SW, V3, V4 y V2 en ese orden) y `create`
//     (no-op si ya está en el estado, lock=1 / unlock=3,
//     dm_verity 1 al desbloquear con critical, 0 al bloquear con
//     critical, relleno a 0x200).
//   - mtkclient `mtkclient/Library/Hardware/hwcrypto_sej.py`
//     (GPL-3.0): `sej_sec_cfg_sw` (AES-CBC software, clave fija
//     25A1763A21BC854CD569DC23B4782B63 + IV fijo), `sej_sec_cfg_hw`
//     y `sej_sec_cfg_hw_V3` (registros HACC del equipo, no host).
//   - hacc `src/common/seccfg.rs` y `src/common/lock_state.rs`
//     (MIT): `SecCfgV4` repr(C) de 60 bytes, magics, `LockState`
//     (Default=1, MpDefault=2, Unlock=3, Lock=4, Verified=5,
//     Custom=6), `DmVerityState` (StatusOk=0, GeneralError=1).
//     hacc NO calcula el hash: solo guarda el campo `cipher`.
//   - Penumbra `core/src/da/xflash/protocol.rs` y
//     `core/src/da/xml/protocol.rs` (`set_seccfg_lock_state`) y
//     `core/src/da/types.rs` (`SecCfgAlgo`: Sha, SW, HW, HWv3,
//     HWv4): leer 0x200, no-op si ya está en el estado, verificar
//     el hash con cada algoritmo (Sha = comparación directa;
//     el resto = `sej_aes` por extensión DA), `SecCfgAlgoNotFound`
//     si ninguno cuadra, escribir por nombre de partición.
//   - learning-resources.md §12.2 (seccfg) y §13.1 (la regla de
//     verificar antes de escribir).
//
// Reglas de seguridad de este módulo (§13.6 punto 10):
//   - parse_seccfg rechaza magia mala, versión != 4, tamaño != 60,
//     datos < 60 bytes y hash que no verifica con Sha ni SW.
//   - write_seccfg lee y verifica el seccfg actual antes de nada;
//     construye los bytes nuevos y verifica el hash nuevo SIN
//     tráfico USB; no-op si los bytes nuevos son idénticos a los
//     actuales; escribe por `DaSession::write_partition` (GPT) o
//     por `write_flash` (dirección explícita), con lo que se
//     aplican la guarda de dry-run del punto 9, los límites del
//     punto 7 y el readback; tras escribir, relee y re-verifica, y
//     si el readback difiere intenta restaurar los bytes
//     originales antes de devolver el error.
//   - Nunca se escribe por dirección cruda sin resolver antes por
//     GPT, salvo que el llamador dé la dirección explícitamente.

use std::fmt;

use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::Aes256;
use sha2::{Digest, Sha256};

use super::legacy::DaSession;
use crate::core::partition_names::SECCFG_PARTITION_NAME;
use super::sej::{Sej, SejError, SejVariant};
use super::sej_ext::{SejAesTransport, SejExtError};
use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::{resolve_partition, GptTable};

/// Tamaño de la estructura SecCfg V4 (60 bytes).
pub const SECCFG_SIZE: usize = 60;
/// Versión que debe llevar un SecCfg V4.
pub const SECCFG_VERSION: u32 = 4;
/// Magia de inicio ("MMMM").
pub const SECCFG_START_MAGIC: u32 = 0x4D4D4D4D;
/// Magia de fin ("EEEE").
pub const SECCFG_END_MAGIC: u32 = 0x45454545;
/// Longitud de la cabecera sobre la que se calcula el hash:
/// los 7 primeros u32 LE (28 bytes).
pub const SECCFG_HEADER_LEN: usize = 28;
/// Longitud del hash/cipher (32 bytes).
pub const SECCFG_HASH_LEN: usize = 32;
/// Bytes que se leen y escriben en flash: el seccfg va relleno
/// con ceros a 0x200 (mtkclient `create`, Penumbra lee/escribe
/// 0x200).
pub const SECCFG_READ_LEN: usize = 0x200;

/// Offset del campo lock_state dentro de la estructura.
const SECCFG_LOCK_STATE_OFFSET: usize = 12;
/// Offset del campo dm_verity_state dentro de la estructura.
const SECCFG_DM_VERITY_OFFSET: usize = 16;
/// Offset del campo hash/cipher dentro de la estructura.
const SECCFG_HASH_OFFSET: usize = 28;

/// Valor de lock_state para "bloqueado" (hacc `LockState::Default`,
/// mtkclient `create(lockflag=True)`).
pub const SECCFG_LOCK_LOCKED: u32 = 1;
/// Valor de lock_state para "desbloqueado" (hacc
/// `LockState::Unlock`, mtkclient `create(lockflag=False)`).
pub const SECCFG_LOCK_UNLOCKED: u32 = 3;

/// Clave fija del algoritmo SW (mtkclient `sej_sec_cfg_sw`):
/// son los 32 bytes ASCII del texto hex, NO los 16 bytes
/// hex-decodificados; por eso es AES-256 y no AES-128.
/// `CryptUtils.Aes.aes_cbc` pasa la clave tal cual a
/// PyCryptodome, que con 32 bytes usa AES-256.
const SECCFG_SW_KEY: &[u8; 32] = b"25A1763A21BC854CD569DC23B4782B63";
/// IV fijo del algoritmo SW (mtkclient `sej_sec_cfg_sw`:
/// `bytes.fromhex("57325A5A125497661254976657325A5A")`).
const SECCFG_SW_IV: [u8; 16] = [
    0x57, 0x32, 0x5A, 0x5A, 0x12, 0x54, 0x97, 0x66, 0x12, 0x54, 0x97, 0x66, 0x57, 0x32, 0x5A, 0x5A,
];

/// Estado de bloqueo leído de un seccfg (valores de hacc
/// `LockState`: Default=1, MpDefault=2, Unlock=3, Lock=4,
/// Verified=5, Custom=6; cualquier otro valor es `Unknown` y
/// se conserva tal cual, nunca se inventa su significado).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeccfgLock {
    /// 1: estado por defecto de fábrica (bloqueado).
    Default,
    /// 2: valor por defecto de producción.
    MpDefault,
    /// 3: desbloqueado.
    Unlock,
    /// 4: bloqueado (valor por defecto del enum en hacc).
    Lock,
    /// 5: verificado.
    Verified,
    /// 6: personalizado.
    Custom,
    /// Valor no documentado en hacc ni en mtkclient.
    Unknown(u32),
}

impl SeccfgLock {
    /// Construye el estado desde el u32 leído del seccfg.
    pub fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Default,
            2 => Self::MpDefault,
            3 => Self::Unlock,
            4 => Self::Lock,
            5 => Self::Verified,
            6 => Self::Custom,
            other => Self::Unknown(other),
        }
    }

    /// Valor numérico del estado (para escribirlo en el seccfg).
    pub fn value(&self) -> u32 {
        match self {
            Self::Default => 1,
            Self::MpDefault => 2,
            Self::Unlock => 3,
            Self::Lock => 4,
            Self::Verified => 5,
            Self::Custom => 6,
            Self::Unknown(value) => *value,
        }
    }

    /// Descripción en texto plano.
    pub fn display(&self) -> String {
        match self {
            Self::Default => "default (locked)".to_string(),
            Self::MpDefault => "mp-default".to_string(),
            Self::Unlock => "unlocked".to_string(),
            Self::Lock => "locked".to_string(),
            Self::Verified => "verified".to_string(),
            Self::Custom => "custom".to_string(),
            Self::Unknown(value) => format!("unknown (0x{value:08x})"),
        }
    }

    /// ¿Es un estado bloqueado? (1 = Default y 4 = Lock son los
    /// dos valores de bloqueo que aparecen en las fuentes.)
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Default | Self::Lock)
    }

    /// ¿Es un estado desbloqueado? (3 = Unlock.)
    pub fn is_unlocked(&self) -> bool {
        matches!(self, Self::Unlock)
    }
}

/// Estado de bloqueo que se quiere escribir. Solo se exponen los
/// dos estados que mtkclient (`create`) y Penumbra
/// (`set_seccfg_lock_state`) saben escribir: bloquear (1) y
/// desbloquear (3). Los demás valores del enum leído
/// (`SeccfgLock`) no se ofrecen como objetivo: escribir un
/// Verified/Custom/MpDefault no está verificado en ninguna fuente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeccfgLockState {
    /// Bloquear: lock_state = 1 (hacc Default, mtkclient lock).
    Locked,
    /// Desbloquear: lock_state = 3 (hacc Unlock, mtkclient unlock).
    Unlocked,
}

impl SeccfgLockState {
    /// Valor numérico que se escribe en el campo lock_state.
    pub fn value(&self) -> u32 {
        match self {
            Self::Locked => SECCFG_LOCK_LOCKED,
            Self::Unlocked => SECCFG_LOCK_UNLOCKED,
        }
    }

    /// Descripción en texto plano (para el plan y el log).
    pub fn display(&self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::Unlocked => "unlocked",
        }
    }
}

/// Estado de dm-verity leído del seccfg (hacc `DmVerityState`:
/// StatusOk=0, GeneralError=1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeccfgVerity {
    /// 0: dm-verity correcto.
    Ok,
    /// 1: error general de dm-verity.
    GeneralError,
    /// Valor no documentado.
    Unknown(u32),
}

impl SeccfgVerity {
    /// Construye el estado desde el u32 leído del seccfg.
    pub fn from_u32(value: u32) -> Self {
        match value {
            0 => Self::Ok,
            1 => Self::GeneralError,
            other => Self::Unknown(other),
        }
    }

    /// Valor numérico del estado.
    pub fn value(&self) -> u32 {
        match self {
            Self::Ok => 0,
            Self::GeneralError => 1,
            Self::Unknown(value) => *value,
        }
    }

    /// Descripción en texto plano.
    pub fn display(&self) -> String {
        match self {
            Self::Ok => "ok".to_string(),
            Self::GeneralError => "general error".to_string(),
            Self::Unknown(value) => format!("unknown (0x{value:08x})"),
        }
    }
}

/// Algoritmo con el que se verificó (y con el que se volverá a
/// cifrar) el hash de un seccfg. Sha y SW se comprueban en el
/// host; Hw, HwV3 y HwV4 necesitan el motor SEJ/HACC del equipo
/// (driver en `mtk::da::sej`).
///
/// Nombres: los de Penumbra (`SecCfgAlgo`); entre paréntesis el
/// de mtkclient (`seccfg.py`), que invierte V3/V4:
///   Hw   = mtkclient V2 (legacy + XOR)
///   HwV3 = mtkclient V4 (init legacy, key feedback)
///   HwV4 = mtkclient V3 (init no-legacy, con KDF)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeccfgAlgo {
    /// El hash guardado es el SHA-256 de la cabecera, sin cifrar
    /// (Penumbra `SecCfgAlgo::Sha`).
    Sha,
    /// El hash guardado es el SHA-256 de la cabecera cifrado con
    /// AES-256-CBC y la clave fija de software (mtkclient
    /// `sej_sec_cfg_sw`; Penumbra `SecCfgAlgo::SW` hace la misma
    /// transformación por extensión DA, aquí se hace en el host).
    Sw,
    /// El hash guardado es el SHA-256 cifrado por el motor SEJ
    /// con la variante legacy + XOR (mtkclient `sej_sec_cfg_hw`,
    /// "V2"; Penumbra `SecCfgAlgo::HW`).
    Hw,
    /// El hash guardado es el SHA-256 cifrado por el motor SEJ
    /// con init legacy (mtkclient `sej_sec_cfg_hw_V3` con
    /// legacy=true, "V4"; Penumbra `SecCfgAlgo::HWv3`).
    HwV3,
    /// El hash guardado es el SHA-256 cifrado por el motor SEJ
    /// con init no-legacy (mtkclient `sej_sec_cfg_hw_V3` con
    /// legacy=false, "V3"; Penumbra `SecCfgAlgo::HWv4`).
    HwV4,
}

impl SeccfgAlgo {
    /// Descripción en texto plano.
    pub fn display(&self) -> &'static str {
        match self {
            Self::Sha => "Sha (plain SHA-256)",
            Self::Sw => "SW (AES-256-CBC, fixed software key)",
            Self::Hw => "Hw (SEJ legacy + XOR, mtkclient V2)",
            Self::HwV3 => "HwV3 (SEJ legacy init, mtkclient V4)",
            Self::HwV4 => "HwV4 (SEJ new init, mtkclient V3)",
        }
    }

    /// ¿Es una variante HW (necesita el motor SEJ del equipo)?
    pub fn is_hardware(self) -> bool {
        matches!(self, Self::Hw | Self::HwV3 | Self::HwV4)
    }

    /// La variante del driver SEJ que corresponde (solo para
    /// las HW; None para Sha/SW, que se hacen en el host).
    /// `pub(crate)` para el seccfg V3 (`seccfg_v3.rs`), que
    /// usa el mismo mapeo.
    pub(crate) fn sej_variant(self) -> Option<SejVariant> {
        match self {
            Self::Hw => Some(SejVariant::V2),
            Self::HwV3 => Some(SejVariant::V4),
            Self::HwV4 => Some(SejVariant::V3),
            Self::Sha | Self::Sw => None,
        }
    }
}

/// Un seccfg V4 leído del equipo y verificado. `raw` guarda los
/// bytes tal como se leyeron de flash (normalmente 0x200): al
/// escribir se parte de estos bytes para conservar
/// `sboot_runtime` y cualquier campo que no se toca, en vez de
/// reconstruir la estructura desde cero.
#[derive(Clone, Debug)]
pub struct Seccfg {
    /// Estado de bloqueo actual.
    pub lock: SeccfgLock,
    /// Estado de dm-verity actual.
    pub dm_verity: SeccfgVerity,
    /// Campo sboot_runtime actual (0 en los V4 vistos).
    pub sboot_runtime: u32,
    /// Algoritmo con el que verificó el hash guardado.
    pub algo: SeccfgAlgo,
    /// Bytes completos leídos de flash (≥ 60, normalmente 0x200).
    pub raw: Vec<u8>,
}

impl Seccfg {
    /// ¿Está ya el seccfg en el estado deseado? (Comparación por
    /// valor de lock_state: 1/4 = bloqueado, 3 = desbloqueado.)
    pub fn matches(&self, desired: SeccfgLockState) -> bool {
        match desired {
            SeccfgLockState::Locked => self.lock.is_locked(),
            SeccfgLockState::Unlocked => self.lock.is_unlocked(),
        }
    }

    /// Resumen en texto plano (para el log y el plan).
    pub fn display(&self) -> String {
        format!(
            "seccfg V4: lock={}, dm-verity={}, sboot_runtime=0x{:08x}, hash algo={}, {} bytes",
            self.lock.display(),
            self.dm_verity.display(),
            self.sboot_runtime,
            self.algo.display(),
            self.raw.len()
        )
    }
}

/// Error del módulo seccfg. Ningún error aquí escribe nada: todos
/// los caminos de error devuelven antes de tocar la flash.
#[derive(Debug)]
pub enum SeccfgError {
    /// Los datos leídos son más cortos que la estructura V4.
    TooShort(usize),
    /// Las magias no son 0x4D4D4D4D / 0x45454545.
    BadMagic {
        /// start_magic leído.
        start: u32,
        /// end_magic leído.
        end: u32,
    },
    /// seccfg_ver no es 4.
    UnsupportedVersion(u32),
    /// seccfg_size no es 60 (un tamaño distinto es un layout no
    /// verificado: el hash estaría en otro offset).
    BadSize(u32),
    /// El hash guardado no verifica con ningún algoritmo (Sha,
    /// SW en el host; Hw/HwV3/HwV4 por el motor SEJ cuando hay
    /// sesión). Puede ser un seccfg corrupto, o un hash cifrado
    /// con una variante que este módulo no cubre (p. ej. las
    /// vías HW/HWXOR personalizadas de mtkclient). En ningún
    /// caso se escribe.
    HashMismatch,
    /// Error del driver SEJ (sin base conocida para el hw_code,
    /// motor que no responde, o falta la sesión para un hash
    /// HW). También se niega a escribir: el mensaje dice por
    /// qué no se pudo verificar.
    Sej(SejError),
    /// Error de la extensión SEJ (XFlash/XML): extensiones no
    /// arrancadas, algoritmo no alcanzable por esa extensión,
    /// longitud mala o fallo de transporte. También se niega a
    /// escribir: el mensaje dice por qué no se pudo verificar.
    Extension(String),
    /// La GPT no tiene partición "seccfg" y no se dio dirección
    /// explícita.
    PartitionNotFound(String),
    /// No hay tabla GPT ni dirección explícita para localizar el
    /// seccfg.
    NoAddress,
    /// La dirección no cabe en un u32 (límite del protocolo
    /// legacy de lectura/escritura).
    AddressOutOfRange(u64),
    /// Fallo de la criptografía del host (clave AES inválida o
    /// longitud no múltiplo de 16).
    Crypto(String),
    /// Tras escribir, el readback no coincide con los bytes que
    /// se querían escribir. Se intentó restaurar los bytes
    /// originales; el mensaje dice si la restauración funcionó.
    ReadbackMismatch(String),
    /// El readback falló Y la restauración de los bytes
    /// originales también falló: el seccfg del equipo quedó en
    /// estado desconocido; hay que revisarlo a mano antes de
    /// tocar nada más.
    RestoreFailed(String),
    /// La transición pedida no está permitida (como en V3,
    /// `SeccfgV3Error::InvalidTransition`): bloquear solo
    /// desde Unlock (desde Default/Lock es no-op por igualdad
    /// de bytes; desde Verified/Custom/MpDefault/Unknown es
    /// error); desbloquear no acepta un estado desconocido.
    /// Bloquear escribe Default=1, nunca Lock=4.
    InvalidTransition {
        /// Estado actual.
        lock: SeccfgLock,
        /// Estado pedido.
        desired: SeccfgLockState,
    },
    /// Un backup de seccfg que se quiso restaurar no verifica
    /// (longitud, formato o hash): no se escribe nada.
    InvalidBackup(String),
    /// Error del canal / del DA (lectura, escritura, timeout...).
    Channel(ChannelError),
}

impl fmt::Display for SeccfgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(len) => write!(
                f,
                "seccfg data too short: {len} bytes, need at least {SECCFG_SIZE}"
            ),
            Self::BadMagic { start, end } => write!(
                f,
                "seccfg bad magic: start 0x{start:08x} (expected 0x{SECCFG_START_MAGIC:08x}), end 0x{end:08x} (expected 0x{SECCFG_END_MAGIC:08x})"
            ),
            Self::UnsupportedVersion(version) => write!(
                f,
                "seccfg unsupported version: {version} (expected {SECCFG_VERSION})"
            ),
            Self::BadSize(size) => write!(
                f,
                "seccfg unsupported size: {size} (expected {SECCFG_SIZE}); a different size means an unverified layout"
            ),
            Self::HashMismatch => write!(
                f,
                "seccfg hash does not verify with any algorithm (Sha, SW on the host; Hw, HwV3, HwV4 on the device SEJ engine when a session is available); the seccfg may be corrupt or use an unsupported encryption variant; refusing to write"
            ),
            Self::Sej(error) => write!(f, "seccfg SEJ error: {error}"),
            Self::Extension(message) => write!(f, "seccfg extension error: {message}"),
            Self::PartitionNotFound(name) => {
                write!(f, "seccfg partition \"{name}\" not found in GPT and no explicit address was given")
            }
            Self::NoAddress => write!(
                f,
                "no GPT table and no explicit address to locate the seccfg partition"
            ),
            Self::AddressOutOfRange(address) => write!(
                f,
                "seccfg address 0x{address:x} does not fit in a 32-bit legacy address"
            ),
            Self::Crypto(message) => write!(f, "seccfg crypto error: {message}"),
            Self::ReadbackMismatch(message) => {
                write!(f, "seccfg readback mismatch after write: {message}")
            }
            Self::RestoreFailed(message) => write!(
                f,
                "seccfg readback mismatch AND restore of the original bytes failed: {message}"
            ),
            Self::InvalidTransition { lock, desired } => write!(
                f,
                "seccfg V4 invalid transition: cannot go to {} from lock {} (locking only works from unlocked; relock writes Default=1, never Lock=4)",
                desired.display(),
                lock.display()
            ),
            Self::InvalidBackup(message) => {
                write!(f, "seccfg backup invalid, refusing to restore: {message}")
            }
            Self::Channel(error) => write!(f, "seccfg channel error: {error:?}"),
        }
    }
}

impl std::error::Error for SeccfgError {}

impl From<ChannelError> for SeccfgError {
    fn from(error: ChannelError) -> Self {
        Self::Channel(error)
    }
}

impl From<SejError> for SeccfgError {
    fn from(error: SejError) -> Self {
        Self::Sej(error)
    }
}

impl From<SejExtError> for SeccfgError {
    fn from(error: SejExtError) -> Self {
        Self::Extension(error.to_string())
    }
}

impl From<HwError> for SeccfgError {
    fn from(error: HwError) -> Self {
        match error {
            HwError::Sej(error) => Self::Sej(error),
            HwError::Extension(error) => Self::Extension(error.to_string()),
            HwError::BadLength(len) => Self::Extension(format!(
                "hardware crypto expected 32 bytes, got {len}"
            )),
        }
    }
}

/// Error de un paso de cripto HW (motor SEJ por registros o
/// extensión `sej_aes`): lo que un `HwCrypt` / `HwCryptOps`
/// propaga cuando el hardware falla de verdad. Que un
/// algoritmo no sea alcanzable por esta vía NO es un error:
/// es `Ok(None)` (salto, solo en los bucles de detección y
/// verificación).
#[derive(Debug)]
pub enum HwError {
    /// Fallo del motor SEJ por registros.
    Sej(SejError),
    /// Fallo de la extensión `sej_aes` (XFlash/XML).
    Extension(SejExtError),
    /// El paso HW esperaba 32 bytes (hash V4) y recibió otra
    /// longitud. En la práctica no se alcanza: los núcleos
    /// siempre pasan un hash de 32 bytes.
    BadLength(usize),
}

impl fmt::Display for HwError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sej(error) => write!(f, "{error}"),
            Self::Extension(error) => write!(f, "{error}"),
            Self::BadLength(len) => {
                write!(f, "hardware crypto expected 32 bytes, got {len}")
            }
        }
    }
}

impl From<SejError> for HwError {
    fn from(error: SejError) -> Self {
        Self::Sej(error)
    }
}

impl From<SejExtError> for HwError {
    fn from(error: SejExtError) -> Self {
        Self::Extension(error)
    }
}

/// Paso de cripto HW para los núcleos seccfg (P0-7): descifrar
/// (o cifrar) `data` con el algoritmo dado, por el motor del
/// equipo. `Ok(Some(out))` = hecho; `Ok(None)` = esta vía no
/// puede con este algoritmo, probar el siguiente (solo tiene
/// sentido en los bucles de detección y verificación);
/// `Err` = fallo de verdad, propagar. Los núcleos de un solo
/// paso (descifrar/cifrar el interior, re-cifrar en build)
/// tratan `Ok(None)` como error: ahí un salto no tiene
/// sentido, porque el algoritmo ya está decidido. El lifetime
/// es el del closure que lo implementa (captura la sesión o el
/// transporte): los núcleos lo reciben como `&mut HwCrypt<'_>`,
/// nunca `'static`.
pub type HwCrypt<'a> =
    dyn FnMut(SeccfgAlgo, &[u8]) -> Result<Option<Vec<u8>>, HwError> + 'a;

/// Acceso HW al motor SEJ para los núcleos de construcción
/// (P0-7): descifrar y cifrar con el mismo mecanismo. Dos
/// closures `HwCrypt` no pueden compartir un `&mut` sesión o
/// transporte (el borrow checker lo rechaza: E0499), así que
/// el núcleo de build recibe un único objeto con los dos pasos
/// en vez de dos closures. `decrypt_hw` usa la semántica de
/// salto (`Ok(None)` = probar el siguiente algoritmo);
/// `encrypt_hw` propaga todo error: cifrar con un algoritmo
/// no alcanzable es error, no salto (así lo hacía el código
/// anterior, que propagaba con `?`).
pub trait HwCryptOps {
    /// Descifra `data` con `algo` por el motor del equipo.
    fn decrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError>;
    /// Cifra `data` con `algo` por el motor del equipo.
    fn encrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError>;
}

/// Acceso HW por registros (DA legacy) para los núcleos de
/// build y verificación: el motor SEJ de la sesión. El `Sej`
/// se resuelve por uso (`Sej::for_session`, tabla pura sin
/// USB), no al construir el objeto: así un build con
/// algoritmo Sha/SW nunca toca el motor, como antes.
/// Descifrar y cifrar son operaciones de 32 bytes
/// (`Sej::decrypt` / `Sej::encrypt` toman y devuelven
/// `[u8; 32]`); cualquier otra longitud es
/// `HwError::BadLength` (no se alcanza: los núcleos siempre
/// pasan el hash de 32 bytes).
pub struct SessionHwCryptOps<'a> {
    /// Sesión DA con el motor.
    pub session: &'a mut DaSession,
}

impl HwCryptOps for SessionHwCryptOps<'_> {
    fn decrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError> {
        let variant = algo
            .sej_variant()
            .ok_or(HwError::Sej(SejError::SessionRequired))?;
        let data: &[u8; 32] = data
            .try_into()
            .map_err(|_| HwError::BadLength(data.len()))?;
        let sej = Sej::for_session(self.session)?;
        let decrypted = sej.decrypt(&mut *self.session, variant, data)?;
        Ok(Some(decrypted.to_vec()))
    }

    fn encrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError> {
        let variant = algo
            .sej_variant()
            .ok_or(HwError::Sej(SejError::SessionRequired))?;
        let data: &[u8; 32] = data
            .try_into()
            .map_err(|_| HwError::BadLength(data.len()))?;
        let sej = Sej::for_session(self.session)?;
        let encrypted = sej.encrypt(&mut *self.session, variant, data)?;
        Ok(Some(encrypted.to_vec()))
    }
}

/// Acceso HW por la extensión SEJ (`sej_aes`, XFlash/XML)
/// para los núcleos de build y verificación. Descifrar salta
/// el algoritmo que la extensión no puede hacer
/// (`UnsupportedAlgo` → `Ok(None)`, como en la verificación);
/// cifrar propaga todo error. Sin chequeo de longitud: lo
/// hacen los llamadores que lo tenían (el núcleo de build V4
/// comprueba 32 bytes tras cifrar; los núcleos V3 comprueban
/// la longitud del interior tras descifrar/cifrar), para no
/// cambiar el error de la re-detección, que antes no
/// comprobaba longitudes.
pub struct TransportHwCryptOps<'a> {
    /// Transporte con la extensión `sej_aes`.
    pub transport: &'a mut dyn SejAesTransport,
}

impl HwCryptOps for TransportHwCryptOps<'_> {
    fn decrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError> {
        match self.transport.sej_decrypt(algo, data) {
            Ok(decrypted) => Ok(Some(decrypted)),
            Err(SejExtError::UnsupportedAlgo(_)) => Ok(None),
            Err(error) => Err(HwError::Extension(error)),
        }
    }

    fn encrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError> {
        match self.transport.sej_encrypt(algo, data) {
            Ok(encrypted) => Ok(Some(encrypted)),
            Err(error) => Err(HwError::Extension(error)),
        }
    }
}

/// Dónde está el seccfg en flash y cómo se llegó a esa dirección.
struct SeccfgLocation {
    /// Byte offset en el área de usuario.
    address: u64,
    /// true si se resolvió por GPT (escribir por nombre),
    /// false si se usa la dirección explícita del llamador.
    via_gpt: bool,
    /// Bytes a leer: el tamaño de la partición (tope 0x200) o
    /// 0x200 con dirección explícita.
    read_len: usize,
}

/// Localiza el seccfg: primero por GPT (nombre "seccfg"); si la
/// GPT no está o no tiene la partición, solo se usa la dirección
/// explícita que dé el llamador. Sin ninguna de las dos, error.
fn locate_seccfg(
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
) -> Result<SeccfgLocation, SeccfgError> {
    if let Some(table) = table {
        if let Ok((offset, size)) = resolve_partition(SECCFG_PARTITION_NAME, table) {
            let read_len = if size >= SECCFG_READ_LEN as u64 {
                SECCFG_READ_LEN
            } else {
                size as usize
            };
            return Ok(SeccfgLocation {
                address: offset,
                via_gpt: true,
                read_len,
            });
        }
    }
    match explicit_address {
        Some(address) => Ok(SeccfgLocation {
            address,
            via_gpt: false,
            read_len: SECCFG_READ_LEN,
        }),
        None => {
            if table.is_some() {
                Err(SeccfgError::PartitionNotFound(
                    SECCFG_PARTITION_NAME.to_string(),
                ))
            } else {
                Err(SeccfgError::NoAddress)
            }
        }
    }
}

/// SHA-256 de los primeros 28 bytes (la cabecera V4: 7 u32 LE).
/// Es el hash que se guarda (Sha) o que se cifra (SW).
pub fn seccfg_header_hash(data: &[u8]) -> Result<[u8; 32], SeccfgError> {
    if data.len() < SECCFG_HEADER_LEN {
        return Err(SeccfgError::TooShort(data.len()));
    }
    let digest = Sha256::digest(&data[..SECCFG_HEADER_LEN]);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Ok(out)
}

/// AES-256-CBC sin padding, con la clave y el IV fijos del
/// algoritmo SW (mtkclient `sej_sec_cfg_sw`). La longitud debe
/// ser múltiplo de 16 (el hash tiene 32 bytes: 2 bloques).
/// `pub(crate)` para el seccfg V3 (`seccfg_v3.rs`), cuyo
/// algoritmo SW es el mismo (clave e IV idénticos) pero sobre
/// 0x1830 bytes (387 bloques).
pub(crate) fn aes256_cbc_encrypt_sw(data: &mut [u8]) -> Result<(), SeccfgError> {
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(SeccfgError::Crypto(format!(
            "SW hash length {} is not a multiple of 16",
            data.len()
        )));
    }
    let cipher = Aes256::new_from_slice(SECCFG_SW_KEY)
        .map_err(|error| SeccfgError::Crypto(format!("invalid SW key: {error}")))?;
    let mut previous = SECCFG_SW_IV;
    for chunk in data.chunks_exact_mut(16) {
        for (byte, iv_byte) in chunk.iter_mut().zip(previous.iter()) {
            *byte ^= iv_byte;
        }
        // `clone_from_slice` está deprecado en generic-array:
        // TryFrom es el reemplazo (el chunk siempre tiene 16
        // bytes por chunks_exact_mut, el error no se alcanza).
        let mut block = Array::try_from(&*chunk)
            .map_err(|_| SeccfgError::Crypto("SW hash chunk is not 16 bytes".to_string()))?;
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(block.as_slice());
        // El cifrado de este bloque es el IV del siguiente.
        previous.copy_from_slice(chunk);
    }
    Ok(())
}

/// Inverso de `aes256_cbc_encrypt_sw`: descifra el hash guardado
/// para compararlo con el SHA-256 de la cabecera. `pub(crate)`
/// para el seccfg V3 (mismo motivo que el cifrado).
pub(crate) fn aes256_cbc_decrypt_sw(data: &mut [u8]) -> Result<(), SeccfgError> {
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(SeccfgError::Crypto(format!(
            "SW hash length {} is not a multiple of 16",
            data.len()
        )));
    }
    let cipher = Aes256::new_from_slice(SECCFG_SW_KEY)
        .map_err(|error| SeccfgError::Crypto(format!("invalid SW key: {error}")))?;
    let mut previous = SECCFG_SW_IV;
    for chunk in data.chunks_exact_mut(16) {
        // Guardar el cifrado antes de descifrar: es el IV del
        // bloque siguiente (CBC: P[i] = D(C[i]) XOR C[i-1]).
        let mut ciphertext = [0u8; 16];
        ciphertext.copy_from_slice(chunk);
        let mut block = Array::try_from(&*chunk)
            .map_err(|_| SeccfgError::Crypto("SW hash chunk is not 16 bytes".to_string()))?;
        cipher.decrypt_block(&mut block);
        // P[i] = D(C[i]) XOR C[i-1]: el bloque descifrado se
        // combina con el cifrado anterior (o el IV).
        for (i, byte) in chunk.iter_mut().enumerate() {
            *byte = block[i] ^ previous[i];
        }
        previous = ciphertext;
    }
    Ok(())
}

/// Verifica el hash guardado contra el SHA-256 de la cabecera
/// con los dos algoritmos del host, en el orden de Penumbra
/// (Sha primero, SW después). Devuelve el algoritmo que cuadró,
/// o None si ninguno cuadra (entonces NO se escribe).
fn verify_hash(header: &[u8], stored: &[u8; 32]) -> Option<SeccfgAlgo> {
    let Ok(calculated) = seccfg_header_hash(header) else {
        return None;
    };
    // 1. Sha: el hash guardado es el SHA-256 tal cual.
    if stored == &calculated {
        return Some(SeccfgAlgo::Sha);
    }
    // 2. SW: descifrar el hash guardado con AES-256-CBC y
    //    comparar con el SHA-256 calculado.
    let mut decrypted = *stored;
    if aes256_cbc_decrypt_sw(&mut decrypted).is_ok() && decrypted == calculated {
        return Some(SeccfgAlgo::Sw);
    }
    None
}

/// Lee un u32 LE en un offset; None si el buffer no llega.
fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

/// Núcleo HW de la verificación del hash (P0-7): prueba los
/// algoritmos HW en el orden de mtkclient (HwV4, HwV3, Hw) con
/// el paso HW que le den. `Ok(None)` del paso es salto
/// (probar el siguiente algoritmo); cualquier error se propaga:
/// un fallo del motor o del transporte NO es "no cuadra". Los
/// algoritmos del host (Sha, SW) y las precondiciones de cada
/// vía (sin `hw_code` no hay nada que probar por el motor)
/// viven en los envoltorios, no aquí: el orden host →
/// precondición → HW es distinto en cada vía y cambiarlo
/// cambiaría el error.
fn verify_hash_with_hw(
    header: &[u8],
    stored: &[u8; SECCFG_HASH_LEN],
    hw: &mut HwCrypt<'_>,
) -> Result<Option<SeccfgAlgo>, SeccfgError> {
    let calculated = seccfg_header_hash(header)?;
    for algo in [SeccfgAlgo::HwV4, SeccfgAlgo::HwV3, SeccfgAlgo::Hw] {
        match hw(algo, stored)? {
            Some(decrypted) if decrypted == calculated => return Ok(Some(algo)),
            Some(_) | None => continue,
        }
    }
    Ok(None)
}

/// Verifica el hash guardado contra el SHA-256 de la cabecera
/// con los algoritmos del host Y los del motor SEJ del equipo,
/// en el orden de mtkclient (Sha, SW, V3, V4, V2 — aquí
/// HwV4, HwV3, Hw por el cambio de nombres). Devuelve el
/// algoritmo que cuadró, o None si ninguno cuadra (entonces
/// el que llama devuelve `HashMismatch` y NO se escribe).
/// Un fallo de transporte o del motor NO es "no cuadra": se
/// propaga como error `Sej`, para no confundir un equipo que
/// no responde con un hash que no verifica. El bucle HW vive
/// en `verify_hash_with_hw`.
pub fn verify_hash_with_session(
    session: &mut DaSession,
    header: &[u8],
    stored: &[u8; 32],
) -> Result<Option<SeccfgAlgo>, SeccfgError> {
    // 1-2. Algoritmos del host (sin USB).
    if let Some(algo) = verify_hash(header, stored) {
        return Ok(Some(algo));
    }
    // 3-5. Algoritmos HW por el motor SEJ (orden de mtkclient:
    // V3, V4, V2). Sin hw_code en la sesión no se puede buscar
    // la base: no hay nada que probar por el motor.
    if session.hw_code.is_none() {
        return Ok(None);
    }
    let mut ops = SessionHwCryptOps { session };
    verify_hash_with_hw(header, stored, &mut |algo, data| {
        ops.decrypt_hw(algo, data)
    })
}

/// Lee los campos de un seccfg V4 y valida magias, versión y
/// tamaño (sin verificar el hash). Lo comparten `parse_seccfg`
/// (host) y `parse_seccfg_with_session` (host + SEJ).
fn parse_seccfg_fields(
    data: &[u8],
) -> Result<(SeccfgLock, SeccfgVerity, u32, [u8; 32]), SeccfgError> {
    if data.len() < SECCFG_SIZE {
        return Err(SeccfgError::TooShort(data.len()));
    }
    let start = read_u32_le(data, 0).ok_or(SeccfgError::TooShort(data.len()))?;
    let version = read_u32_le(data, 4).ok_or(SeccfgError::TooShort(data.len()))?;
    let size = read_u32_le(data, 8).ok_or(SeccfgError::TooShort(data.len()))?;
    let lock_raw =
        read_u32_le(data, SECCFG_LOCK_STATE_OFFSET).ok_or(SeccfgError::TooShort(data.len()))?;
    let verity_raw =
        read_u32_le(data, SECCFG_DM_VERITY_OFFSET).ok_or(SeccfgError::TooShort(data.len()))?;
    let sboot_runtime = read_u32_le(data, 20).ok_or(SeccfgError::TooShort(data.len()))?;
    let end = read_u32_le(data, 24).ok_or(SeccfgError::TooShort(data.len()))?;
    let mut stored = [0u8; SECCFG_HASH_LEN];
    stored.copy_from_slice(
        data.get(SECCFG_HASH_OFFSET..SECCFG_HASH_OFFSET + SECCFG_HASH_LEN)
            .ok_or(SeccfgError::TooShort(data.len()))?,
    );
    if start != SECCFG_START_MAGIC || end != SECCFG_END_MAGIC {
        return Err(SeccfgError::BadMagic { start, end });
    }
    if version != SECCFG_VERSION {
        return Err(SeccfgError::UnsupportedVersion(version));
    }
    if size != SECCFG_SIZE as u32 {
        return Err(SeccfgError::BadSize(size));
    }
    Ok((
        SeccfgLock::from_u32(lock_raw),
        SeccfgVerity::from_u32(verity_raw),
        sboot_runtime,
        stored,
    ))
}

/// Parsea y valida un seccfg V4, y verifica su hash con los dos
/// algoritmos del host. Rechaza (error, sin escribir nada) ante
/// magia mala, versión distinta de 4, tamaño distinto de 60,
/// datos truncados o hash que no verifica. Un hash HW (que
/// necesita el motor del equipo) se rechaza aquí con
/// `HashMismatch`: para verificarlo hace falta la sesión
/// (`parse_seccfg_with_session`).
pub fn parse_seccfg(data: &[u8]) -> Result<Seccfg, SeccfgError> {
    let (lock, dm_verity, sboot_runtime, stored) = parse_seccfg_fields(data)?;
    let algo = verify_hash(&data[..SECCFG_HEADER_LEN], &stored).ok_or(SeccfgError::HashMismatch)?;
    Ok(Seccfg {
        lock,
        dm_verity,
        sboot_runtime,
        algo,
        raw: data.to_vec(),
    })
}

/// Como `verify_hash_with_session`, pero con la extensión SEJ
/// (`sej_aes`) en vez del motor por registros: los algoritmos
/// del host primero (Sha, SW) y luego HwV4, HwV3 y Hw por la
/// extensión, en el orden de mtkclient. Un algoritmo que la
/// extensión no puede hacer (`UnsupportedAlgo`, p. ej. Hw/HwV3
/// por XML) se salta y se prueba el siguiente: no es un fallo,
/// es que esa variante no es alcanzable por aquí. Cualquier
/// otro fallo del transporte se propaga como `Extension`. El
/// bucle HW vive en `verify_hash_with_hw`.
pub fn verify_hash_with_transport(
    transport: &mut dyn SejAesTransport,
    header: &[u8],
    stored: &[u8; 32],
) -> Result<Option<SeccfgAlgo>, SeccfgError> {
    // 1-2. Algoritmos del host (sin USB).
    if let Some(algo) = verify_hash(header, stored) {
        return Ok(Some(algo));
    }
    // 3-5. Algoritmos HW por la extensión (orden de mtkclient:
    // V3, V4, V2).
    let mut ops = TransportHwCryptOps { transport };
    verify_hash_with_hw(header, stored, &mut |algo, data| {
        ops.decrypt_hw(algo, data)
    })
}

/// Núcleo de parseo V4 (P0-7): campos + verificación del hash
/// con el paso que le den. Los envoltorios solo eligen la vía
/// de verificación (host, sesión o transporte).
fn parse_seccfg_with_hw(
    data: &[u8],
    verify: &mut (dyn FnMut(&[u8], &[u8; SECCFG_HASH_LEN]) -> Result<Option<SeccfgAlgo>, SeccfgError>
             + '_),
) -> Result<Seccfg, SeccfgError> {
    let (lock, dm_verity, sboot_runtime, stored) = parse_seccfg_fields(data)?;
    let algo = verify(&data[..SECCFG_HEADER_LEN], &stored)?.ok_or(SeccfgError::HashMismatch)?;
    Ok(Seccfg {
        lock,
        dm_verity,
        sboot_runtime,
        algo,
        raw: data.to_vec(),
    })
}

/// Como `parse_seccfg_with_session`, pero verifica el hash
/// también con la extensión SEJ (XFlash/XML) cuando Sha y SW
/// no cuadran. Es la vía que usan `read_seccfg_xflash` y
/// `read_seccfg_xml` en `sej_ext.rs`.
pub fn parse_seccfg_with_transport(
    data: &[u8],
    transport: &mut dyn SejAesTransport,
) -> Result<Seccfg, SeccfgError> {
    parse_seccfg_with_hw(data, &mut |header, stored| {
        verify_hash_with_transport(transport, header, stored)
    })
}

/// Como `parse_seccfg`, pero verifica el hash también con el
/// motor SEJ del equipo (variantes Hw/HwV3/HwV4) cuando Sha y
/// SW no cuadran. Es la vía que usan `read_seccfg` y
/// `write_seccfg`: un seccfg HW verificado por el motor ya se
/// puede escribir por el camino guardado.
pub fn parse_seccfg_with_session(
    session: &mut DaSession,
    data: &[u8],
) -> Result<Seccfg, SeccfgError> {
    parse_seccfg_with_hw(data, &mut |header, stored| {
        verify_hash_with_session(session, header, stored)
    })
}

/// Lee el seccfg actual del equipo a través de la DA y lo parsea
/// + verifica (con el host y, si hace falta, con el motor SEJ:
/// un hash HW verificado por el motor también se acepta). La
/// partición se resuelve por GPT (nombre "seccfg"); si la GPT
/// no está o no tiene la partición, solo se usa la dirección
/// explícita que dé el llamador. La sesión debe estar en la
/// partición de usuario (la de por defecto tras `boot_to_da2`):
/// `read_flash` lee de `storage`/`part` de la sesión.
pub fn read_seccfg(
    session: &mut DaSession,
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
) -> Result<Seccfg, SeccfgError> {
    let location = locate_seccfg(table, explicit_address)?;
    if location.read_len < SECCFG_SIZE {
        return Err(SeccfgError::TooShort(location.read_len));
    }
    let address = u32::try_from(location.address)
        .map_err(|_| SeccfgError::AddressOutOfRange(location.address))?;
    let length = u32::try_from(location.read_len)
        .map_err(|_| SeccfgError::AddressOutOfRange(location.address))?;
    let bytes = session.read_flash(address, length)?;
    parse_seccfg_with_session(session, &bytes)
}

/// Cambia los campos del seccfg a partir del actual, sin tocar
/// el hash: copia los bytes actuales (se conservan
/// `sboot_runtime` y el relleno), cambia `lock_state` al deseado
/// y, si `critical` es true, también `dm_verity_state` como
/// mtkclient `create` (desbloquear + critical → 1, bloquear +
/// critical → 0). Lo comparten las dos funciones de
/// construcción; el hash lo pone cada una con su algoritmo.
///
/// Transiciones permitidas (espejo de V3, `SeccfgV3Error::
/// InvalidTransition`): bloquear solo desde Unlock — desde
/// Default (1) o Lock (4) los bytes nuevos son idénticos a los
/// actuales y el escritor lo trata como no-op; desde Verified,
/// Custom, MpDefault o Unknown es error. Desbloquear desde
/// cualquier estado conocido; desde Unknown es error. Bloquear
/// escribe Default=1, nunca Lock=4 (decisión consciente: el
/// valor 4 es el valor por defecto del enum en hacc, no el
/// estado de fábrica; mtkclient `create(lockflag=True)`
/// escribe 1).
fn prepare_seccfg_bytes(
    current: &Seccfg,
    desired: SeccfgLockState,
    critical: bool,
) -> Result<Vec<u8>, SeccfgError> {
    match desired {
        SeccfgLockState::Locked => {
            if !matches!(
                current.lock,
                SeccfgLock::Unlock | SeccfgLock::Default | SeccfgLock::Lock
            ) {
                return Err(SeccfgError::InvalidTransition {
                    lock: current.lock,
                    desired,
                });
            }
        }
        SeccfgLockState::Unlocked => {
            if matches!(current.lock, SeccfgLock::Unknown(_)) {
                return Err(SeccfgError::InvalidTransition {
                    lock: current.lock,
                    desired,
                });
            }
        }
    }
    if current.raw.len() < SECCFG_SIZE {
        return Err(SeccfgError::TooShort(current.raw.len()));
    }
    let mut bytes = current.raw.clone();
    bytes[SECCFG_LOCK_STATE_OFFSET..SECCFG_LOCK_STATE_OFFSET + 4]
        .copy_from_slice(&desired.value().to_le_bytes());
    if critical {
        let verity: u32 = match desired {
            SeccfgLockState::Locked => 0,
            SeccfgLockState::Unlocked => 1,
        };
        bytes[SECCFG_DM_VERITY_OFFSET..SECCFG_DM_VERITY_OFFSET + 4]
            .copy_from_slice(&verity.to_le_bytes());
    }
    Ok(bytes)
}

/// Construye los bytes nuevos del seccfg a partir del actual, sin
/// tráfico USB: cambia los campos y recalcula el hash con el
/// mismo algoritmo que verificó el actual, y lo verifica ANTES
/// de devolver los bytes: si la verificación falla, los bytes
/// no salen de aquí. Solo cubre Sha y SW (host): un seccfg con
/// algoritmo HW devuelve error `SessionRequired`, porque el
/// hash HW solo lo puede crear el motor del equipo
/// (`build_seccfg_bytes_with_session`).
pub fn build_seccfg_bytes(
    current: &Seccfg,
    desired: SeccfgLockState,
    critical: bool,
) -> Result<Vec<u8>, SeccfgError> {
    let mut bytes = prepare_seccfg_bytes(current, desired, critical)?;
    // Nuevo hash sobre la cabecera ya modificada.
    let new_hash = seccfg_header_hash(&bytes)?;
    let mut stored = new_hash;
    match current.algo {
        SeccfgAlgo::Sha => {}
        SeccfgAlgo::Sw => aes256_cbc_encrypt_sw(&mut stored)?,
        SeccfgAlgo::Hw | SeccfgAlgo::HwV3 | SeccfgAlgo::HwV4 => {
            return Err(SejError::SessionRequired.into());
        }
    }
    bytes[SECCFG_HASH_OFFSET..SECCFG_HASH_OFFSET + SECCFG_HASH_LEN].copy_from_slice(&stored);
    // Verificar el hash nuevo con el mismo algoritmo antes de
    // devolver los bytes (sin USB): si no cuadra, no se escribe.
    let check =
        verify_hash(&bytes[..SECCFG_HEADER_LEN], &stored).ok_or(SeccfgError::HashMismatch)?;
    if check != current.algo {
        return Err(SeccfgError::HashMismatch);
    }
    Ok(bytes)
}

/// Como `build_seccfg_bytes`, pero con la sesión: un seccfg con
/// algoritmo HW cifra el hash nuevo con el motor SEJ del equipo
/// y lo verifica con el mismo motor antes de devolver los bytes.
/// En dry-run la verificación SEJ corre en vivo (el motor es
/// volátil, no escribe flash): es lo que permite validar el
/// plan antes de la escritura real.
/// Núcleo de construcción V4 (P0-7): prepara los bytes,
/// cifra el hash nuevo con el algoritmo actual (host si es
/// Sha/SW, motor si es HW) y lo verifica antes de
/// devolverlos. El cifrado HW va por `ops` (un solo objeto
/// con descifrar y cifrar: dos closures `HwCrypt` no pueden
/// compartir el `&mut` sesión o transporte); la verificación
/// reusa el mismo paso HW que la verificación normal: primero
/// los algoritmos del host y luego el bucle HW por `ops`. El
/// chequeo de 32 bytes tras cifrar es el de
/// `build_seccfg_bytes_with_transport` (la vía sesión devuelve
/// `[u8; 32]` por tipo, así que ahí es vacuo).
fn build_seccfg_bytes_with_hw(
    current: &Seccfg,
    desired: SeccfgLockState,
    critical: bool,
    ops: &mut (dyn HwCryptOps + '_),
) -> Result<Vec<u8>, SeccfgError> {
    let mut bytes = prepare_seccfg_bytes(current, desired, critical)?;
    let new_hash = seccfg_header_hash(&bytes)?;
    let mut stored = new_hash;
    match current.algo {
        SeccfgAlgo::Sha => {}
        SeccfgAlgo::Sw => aes256_cbc_encrypt_sw(&mut stored)?,
        SeccfgAlgo::Hw | SeccfgAlgo::HwV3 | SeccfgAlgo::HwV4 => {
            let encrypted = ops.encrypt_hw(current.algo, &new_hash)?.ok_or_else(|| {
                SeccfgError::Extension(format!(
                    "hardware encryption with {} returned no data",
                    current.algo.display()
                ))
            })?;
            if encrypted.len() != SECCFG_HASH_LEN {
                return Err(SeccfgError::Extension(format!(
                    "sej_aes returned {} bytes for a 32-byte hash",
                    encrypted.len()
                )));
            }
            stored.copy_from_slice(&encrypted);
        }
    }
    bytes[SECCFG_HASH_OFFSET..SECCFG_HASH_OFFSET + SECCFG_HASH_LEN].copy_from_slice(&stored);
    // Verificar el hash nuevo con el mismo algoritmo antes de
    // devolver los bytes (con el motor si es HW): si no cuadra,
    // no se escribe.
    let check = match verify_hash(&bytes[..SECCFG_HEADER_LEN], &stored) {
        Some(algo) => Some(algo),
        None => verify_hash_with_hw(
            &bytes[..SECCFG_HEADER_LEN],
            &stored,
            &mut |algo, data| ops.decrypt_hw(algo, data),
        )?,
    }
    .ok_or(SeccfgError::HashMismatch)?;
    if check != current.algo {
        return Err(SeccfgError::HashMismatch);
    }
    Ok(bytes)
}

pub fn build_seccfg_bytes_with_session(
    session: &mut DaSession,
    current: &Seccfg,
    desired: SeccfgLockState,
    critical: bool,
) -> Result<Vec<u8>, SeccfgError> {
    let mut ops = SessionHwCryptOps { session };
    build_seccfg_bytes_with_hw(current, desired, critical, &mut ops)
}

/// Como `build_seccfg_bytes_with_session`, pero con la
/// extensión SEJ (`sej_aes`) en vez del motor por registros:
/// un seccfg con algoritmo HW cifra el hash nuevo por la
/// extensión y lo verifica por la misma vía antes de devolver
/// los bytes. En dry-run la verificación por extensión corre
/// en vivo (el motor es volátil, no escribe flash): es lo que
/// permite validar el plan antes de la escritura real.
pub fn build_seccfg_bytes_with_transport(
    transport: &mut dyn SejAesTransport,
    current: &Seccfg,
    desired: SeccfgLockState,
    critical: bool,
) -> Result<Vec<u8>, SeccfgError> {
    let mut ops = TransportHwCryptOps { transport };
    build_seccfg_bytes_with_hw(current, desired, critical, &mut ops)
}

/// Escribe los bytes del seccfg por el camino que corresponda:
/// por nombre (GPT) o por dirección cruda (explícita). Ambas vías
/// pasan por `write_flash_in`, así que se aplican la guarda de
/// dry-run del punto 9, los límites del punto 7 y el readback.
fn write_seccfg_bytes(
    session: &mut DaSession,
    table: Option<&GptTable>,
    location: &SeccfgLocation,
    data: &[u8],
) -> Result<(), SeccfgError> {
    if location.via_gpt {
        if let Some(table) = table {
            return session
                .write_partition(SECCFG_PARTITION_NAME, table, data)
                .map_err(SeccfgError::from);
        }
    }
    let address = u32::try_from(location.address)
        .map_err(|_| SeccfgError::AddressOutOfRange(location.address))?;
    session
        .write_flash(address, data)
        .map_err(SeccfgError::from)
}

/// Resultado de `write_seccfg`.
#[derive(Clone, Debug)]
pub struct SeccfgWriteReport {
    /// true si los bytes nuevos eran idénticos a los actuales:
    /// no se escribió nada (guarda de no-op).
    pub already_in_state: bool,
    /// true si el dry-run estaba activado: se validó y se anotó
    /// en el plan, sin escribir nada.
    pub dry_run: bool,
    /// Algoritmo con el que se verificó y re-cifró el hash.
    pub algo: SeccfgAlgo,
    /// Estado de bloqueo que tenía el equipo.
    pub previous_lock: SeccfgLock,
    /// Estado de bloqueo pedido.
    pub desired: SeccfgLockState,
    /// Dirección en flash donde está el seccfg.
    pub address: u64,
}

impl SeccfgWriteReport {
    /// Resumen en texto plano (para el log y el plan).
    pub fn display(&self) -> String {
        if self.already_in_state {
            return format!(
                "seccfg already in desired state ({}, algo {}, at 0x{:x}): nothing written",
                self.desired.display(),
                self.algo.display(),
                self.address
            );
        }
        if self.dry_run {
            return format!(
                "seccfg write planned (dry-run, not written): {} -> {} (algo {}, at 0x{:x})",
                self.previous_lock.display(),
                self.desired.display(),
                self.algo.display(),
                self.address
            );
        }
        format!(
            "seccfg written and verified: {} -> {} (algo {}, at 0x{:x})",
            self.previous_lock.display(),
            self.desired.display(),
            self.algo.display(),
            self.address
        )
    }
}

/// Escribe el estado de bloqueo deseado en la partición seccfg
/// del equipo, con todas las defensas del §13.6:
///   1. Lee y verifica el seccfg actual (nunca se escribe sobre
///      un seccfg no verificado; con sesión se prueban también
///      las variantes HW por el motor SEJ).
///   2. Construye los bytes nuevos y verifica el hash nuevo sin
///      escribir flash (con el motor SEJ si el hash es HW; en
///      dry-run esa verificación corre en vivo porque el motor
///      es volátil).
///   3. No-op: si los bytes nuevos son idénticos a los actuales,
///      no se escribe nada.
///   4. Dry-run: si está activado, solo se valida y se anota en
///      el plan (lo anota `write_partition`/`write_flash`); no se
///      hace readback.
///   5. Escritura real por `write_partition` (GPT) o `write_flash`
///      (dirección explícita), con límites del punto 7 y readback.
///   6. Relectura y re-verificación: si el readback difiere de lo
///      escrito, se intentan restaurar los bytes originales antes
///      de devolver el error.
/// `critical` solo cambia `dm_verity_state` (mtkclient `create`):
/// desbloquear + critical → 1, bloquear + critical → 0; con
/// false (lo normal) no se toca.
pub fn write_seccfg(
    session: &mut DaSession,
    desired: SeccfgLockState,
    critical: bool,
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
) -> Result<SeccfgWriteReport, SeccfgError> {
    // 1. Leer y verificar el seccfg actual.
    let location = locate_seccfg(table, explicit_address)?;
    let current = read_seccfg(session, table, explicit_address)?;
    // 2. Construir y verificar los bytes nuevos (con el motor
    //    SEJ si el hash es HW; sin escribir flash).
    let new_bytes = build_seccfg_bytes_with_session(session, &current, desired, critical)?;
    // 3. Guarda de no-op: bytes idénticos, no se escribe nada.
    if new_bytes.as_slice() == current.raw.as_slice() {
        return Ok(SeccfgWriteReport {
            already_in_state: true,
            dry_run: false,
            algo: current.algo,
            previous_lock: current.lock,
            desired,
            address: location.address,
        });
    }
    // 4. Dry-run: la escritura anota el plan y vuelve sin
    //    escribir (y sin readback: los bytes viejos no
    //    coincidirían con los nuevos).
    if session.dry_run().is_enabled() {
        write_seccfg_bytes(session, table, &location, &new_bytes)?;
        return Ok(SeccfgWriteReport {
            already_in_state: false,
            dry_run: true,
            algo: current.algo,
            previous_lock: current.lock,
            desired,
            address: location.address,
        });
    }
    // 5. Escritura real.
    write_seccfg_bytes(session, table, &location, &new_bytes)?;
    // 6. Relectura + re-verificación (hash y bytes). Si la
    //    relectura misma falla (hash que no verifica, error de
    //    transporte), también se intenta restaurar: lo que hay en
    //    flash puede no ser lo que se quería escribir.
    let back = match read_seccfg(session, table, explicit_address) {
        Ok(back) => back,
        Err(error) => {
            let restore = write_seccfg_bytes(session, table, &location, &current.raw);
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
    // Igualdad completa: una relectura corta que sea prefijo
    // de los bytes nuevos NO es un readback válido.
    if back.raw.as_slice() != new_bytes.as_slice() {
        // Restaurar los bytes originales antes de dar el error:
        // dejar un seccfg a medias es peor que fallar.
        let restore = write_seccfg_bytes(session, table, &location, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgError::ReadbackMismatch(format!(
                "readback of {} bytes at 0x{:x} differs from written data; original bytes restored",
                back.raw.len(),
                location.address
            )),
            Err(error) => SeccfgError::RestoreFailed(format!(
                "readback of {} bytes at 0x{:x} differs from written data; restore also failed: {error}",
                back.raw.len(),
                location.address
            )),
        });
    }
    Ok(SeccfgWriteReport {
        already_in_state: false,
        dry_run: false,
        algo: current.algo,
        previous_lock: current.lock,
        desired,
        address: location.address,
    })
}

/// Resultado de `restore_seccfg`.
#[derive(Clone, Debug)]
pub struct SeccfgRestoreReport {
    /// true si los bytes del backup ya eran los del equipo:
    /// no se escribió nada.
    pub already_in_state: bool,
    /// true si el dry-run estaba activado: se validó y se
    /// anotó en el plan, sin escribir nada.
    pub dry_run: bool,
    /// Algoritmo con el que verificó el backup restaurado.
    pub algo: SeccfgAlgo,
    /// Estado de bloqueo que tenía el equipo antes de
    /// restaurar.
    pub previous_lock: SeccfgLock,
    /// Estado de bloqueo del backup restaurado.
    pub restored_lock: SeccfgLock,
    /// Dirección en flash donde está el seccfg.
    pub address: u64,
}

impl SeccfgRestoreReport {
    /// Resumen en texto plano (para el log y el plan).
    pub fn display(&self) -> String {
        if self.already_in_state {
            return format!(
                "seccfg backup already matches the device (lock {}, algo {}, at 0x{:x}): nothing written",
                self.restored_lock.display(),
                self.algo.display(),
                self.address
            );
        }
        if self.dry_run {
            return format!(
                "seccfg restore planned (dry-run, not written): {} -> {} (algo {}, at 0x{:x})",
                self.previous_lock.display(),
                self.restored_lock.display(),
                self.algo.display(),
                self.address
            );
        }
        format!(
            "seccfg restored from backup and verified: {} -> {} (algo {}, at 0x{:x})",
            self.previous_lock.display(),
            self.restored_lock.display(),
            self.algo.display(),
            self.address
        )
    }
}

/// Restaura un seccfg V4 desde unos bytes de backup
/// (guardados con save_seccfg_backup): los bytes del backup
/// son autoritativos, NO se recalcula el hash — se escriben
/// tal cual. Defensas, como write_seccfg:
///   1. El backup tiene que ser un V4 de 0x200 bytes y
///      verificar con la sesión (host + motor SEJ si el hash
///      es HW): un backup que no verifica no se escribe.
///   2. Se lee el seccfg actual (para restaurar si el
///      readback falla).
///   3. No-op: si los bytes del backup ya son los del equipo,
///      no se escribe nada.
///   4. Dry-run: solo se valida y se anota en el plan.
///   5. Escritura por write_partition (GPT) o write_flash
///      (dirección explícita), con límites y readback.
///   6. Relectura y re-verificación: si el readback difiere
///      de los bytes del backup, se intentan restaurar los
///      bytes originales antes de devolver el error.
pub fn restore_seccfg(
    session: &mut DaSession,
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
    backup_bytes: &[u8],
) -> Result<SeccfgRestoreReport, SeccfgError> {
    // 1. Longitud y verificación del backup (con la sesión:
    //    un hash HW también verifica por el motor SEJ).
    if backup_bytes.len() != SECCFG_READ_LEN {
        return Err(SeccfgError::InvalidBackup(format!(
            "seccfg V4 backup must be {SECCFG_READ_LEN:#x} bytes, got {:#x}",
            backup_bytes.len()
        )));
    }
    let backup = parse_seccfg_with_session(session, backup_bytes).map_err(|error| match error {
        SeccfgError::HashMismatch => SeccfgError::InvalidBackup(
            "seccfg backup hash does not verify (it may be corrupt or use an unsupported encryption variant); refusing to restore".to_string(),
        ),
        other => other,
    })?;
    // 2. Leer y verificar el seccfg actual.
    let location = locate_seccfg(table, explicit_address)?;
    let current = read_seccfg(session, table, explicit_address)?;
    // 3. Guarda de no-op: bytes idénticos, no se escribe nada.
    if backup_bytes == current.raw.as_slice() {
        return Ok(SeccfgRestoreReport {
            already_in_state: true,
            dry_run: false,
            algo: backup.algo,
            previous_lock: current.lock,
            restored_lock: backup.lock,
            address: location.address,
        });
    }
    // 4. Dry-run: la escritura anota el plan y vuelve sin
    //    escribir (y sin readback).
    if session.dry_run().is_enabled() {
        write_seccfg_bytes(session, table, &location, backup_bytes)?;
        return Ok(SeccfgRestoreReport {
            already_in_state: false,
            dry_run: true,
            algo: backup.algo,
            previous_lock: current.lock,
            restored_lock: backup.lock,
            address: location.address,
        });
    }
    // 5. Escritura real (bytes del backup, sin recalcular el
    //    hash: son autoritativos).
    write_seccfg_bytes(session, table, &location, backup_bytes)?;
    // 6. Relectura + re-verificación. Si la relectura misma
    //    falla, también se intenta restaurar: lo que hay en
    //    flash puede no ser lo que se quería escribir.
    let back = match read_seccfg(session, table, explicit_address) {
        Ok(back) => back,
        Err(error) => {
            let restore = write_seccfg_bytes(session, table, &location, &current.raw);
            return Err(match restore {
                Ok(()) => SeccfgError::ReadbackMismatch(format!(
                    "readback after restore could not be verified ({error}); original bytes restored",
                )),
                Err(restore_error) => SeccfgError::RestoreFailed(format!(
                    "readback after restore could not be verified ({error}); restore also failed: {restore_error}",
                )),
            });
        }
    };
    // Igualdad completa: una relectura corta que sea prefijo
    // de los bytes del backup NO es un readback válido.
    if back.raw.as_slice() != backup_bytes {
        let restore = write_seccfg_bytes(session, table, &location, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgError::ReadbackMismatch(format!(
                "readback of {} bytes at 0x{:x} differs from backup bytes; original bytes restored",
                back.raw.len(),
                location.address
            )),
            Err(error) => SeccfgError::RestoreFailed(format!(
                "readback of {} bytes at 0x{:x} differs from backup bytes; restore also failed: {error}",
                back.raw.len(),
                location.address
            )),
        });
    }
    Ok(SeccfgRestoreReport {
        already_in_state: false,
        dry_run: false,
        algo: backup.algo,
        previous_lock: current.lock,
        restored_lock: backup.lock,
        address: location.address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Construye un seccfg sintético válido con el algoritmo Sha
    /// (hash = SHA-256 de la cabecera, sin cifrar).
    fn synthetic_sha_seccfg(lock: u32) -> Vec<u8> {
        let mut data = vec![0u8; SECCFG_READ_LEN];
        data[0..4].copy_from_slice(&SECCFG_START_MAGIC.to_le_bytes());
        data[4..8].copy_from_slice(&SECCFG_VERSION.to_le_bytes());
        data[8..12].copy_from_slice(&(SECCFG_SIZE as u32).to_le_bytes());
        data[12..16].copy_from_slice(&lock.to_le_bytes());
        data[16..20].copy_from_slice(&0u32.to_le_bytes());
        data[20..24].copy_from_slice(&0u32.to_le_bytes());
        data[24..28].copy_from_slice(&SECCFG_END_MAGIC.to_le_bytes());
        let digest = Sha256::digest(&data[..SECCFG_HEADER_LEN]);
        data[28..60].copy_from_slice(digest.as_slice());
        data
    }

    /// Construye un seccfg sintético válido con el algoritmo SW
    /// (hash = SHA-256 cifrado con AES-256-CBC, clave fija).
    /// None si el cifrado falla (no debería: son 32 bytes).
    fn synthetic_sw_seccfg(lock: u32) -> Option<Vec<u8>> {
        let mut data = synthetic_sha_seccfg(lock);
        let mut stored = [0u8; 32];
        stored.copy_from_slice(&data[28..60]);
        aes256_cbc_encrypt_sw(&mut stored).ok()?;
        data[28..60].copy_from_slice(&stored);
        Some(data)
    }

    #[test]
    fn aes256_cbc_matches_fips197_vector() {
        // FIPS-197, apéndice C.3 (AES-256): clave
        // 000102...1f, texto 00112233...ff, cifrado
        // 8ea2b7ca516745bfeafc49904b496089. Con IV cero y un solo
        // bloque, CBC es igual a ECB.
        let key = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b,
            0x1c, 0x1d, 0x1e, 0x1f,
        ];
        let mut key_arr = Array::<u8, _>::default();
        key_arr.copy_from_slice(&key);
        let cipher = Aes256::new(&key_arr);
        let mut block = Array::<u8, _>::default();
        block.copy_from_slice(&[
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]);
        cipher.encrypt_block(&mut block);
        assert_eq!(
            block.as_slice(),
            [
                0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49,
                0x60, 0x89
            ]
        );
        cipher.decrypt_block(&mut block);
        assert_eq!(
            block.as_slice(),
            [
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff
            ]
        );
    }

    #[test]
    fn sw_cbc_encrypt_decrypt_roundtrip() {
        // El encadenado CBC propio con la clave fija SW: cifrar y
        // descifrar devuelve los bytes originales, y el cifrado
        // cambia los datos (si no cambiara, el IV o la clave no
        // se estarían aplicando). El vector FIPS de arriba cubre
        // que el bloque AES-256 en sí es correcto.
        let mut data = [0u8; 32];
        for (i, byte) in data.iter_mut().enumerate() {
            *byte = i as u8;
        }
        let original = data;
        assert!(aes256_cbc_encrypt_sw(&mut data).is_ok());
        assert_ne!(data, original);
        assert!(aes256_cbc_decrypt_sw(&mut data).is_ok());
        assert_eq!(data, original);
    }

    #[test]
    fn parse_accepts_sha_and_sw() {
        let sha = parse_seccfg(&synthetic_sha_seccfg(SECCFG_LOCK_LOCKED));
        assert!(sha.is_ok(), "synthetic Sha seccfg must parse");
        assert_eq!(sha.ok().map(|s| s.algo), Some(SeccfgAlgo::Sha));
        let sha = parse_seccfg(&synthetic_sha_seccfg(SECCFG_LOCK_LOCKED));
        assert_eq!(
            sha.ok().map(|s| s.lock),
            Some(SeccfgLock::Default),
            "lock value 1 parses as Default"
        );
        let sw_data = synthetic_sw_seccfg(SECCFG_LOCK_UNLOCKED);
        assert!(sw_data.is_some(), "synthetic SW seccfg must build");
        let sw = sw_data.as_ref().and_then(|data| parse_seccfg(data).ok());
        assert_eq!(sw.as_ref().map(|s| s.algo), Some(SeccfgAlgo::Sw));
        assert_eq!(sw.as_ref().map(|s| s.lock), Some(SeccfgLock::Unlock));
        assert_eq!(sw.map(|s| s.lock.is_unlocked()), Some(true));
    }

    #[test]
    fn parse_rejects_bad_magic_version_size_and_hash() {
        let mut bad_magic = synthetic_sha_seccfg(SECCFG_LOCK_LOCKED);
        bad_magic[0] = 0x00;
        assert!(matches!(
            parse_seccfg(&bad_magic),
            Err(SeccfgError::BadMagic { .. })
        ));
        let mut bad_version = synthetic_sha_seccfg(SECCFG_LOCK_LOCKED);
        bad_version[4] = 5;
        assert!(matches!(
            parse_seccfg(&bad_version),
            Err(SeccfgError::UnsupportedVersion(5))
        ));
        let mut bad_size = synthetic_sha_seccfg(SECCFG_LOCK_LOCKED);
        bad_size[8] = 61;
        assert!(matches!(
            parse_seccfg(&bad_size),
            Err(SeccfgError::BadSize(61))
        ));
        let mut bad_hash = synthetic_sha_seccfg(SECCFG_LOCK_LOCKED);
        bad_hash[40] ^= 0xFF;
        assert!(matches!(
            parse_seccfg(&bad_hash),
            Err(SeccfgError::HashMismatch)
        ));
        assert!(matches!(
            parse_seccfg(&[0u8; 59]),
            Err(SeccfgError::TooShort(59))
        ));
    }

    #[test]
    fn build_changes_lock_and_rehashes() {
        let current = parse_seccfg(&synthetic_sha_seccfg(SECCFG_LOCK_LOCKED)).ok();
        assert!(current.is_some(), "synthetic Sha seccfg must parse");
        // Mismo estado -> bytes idénticos (no-op).
        let same = current
            .as_ref()
            .and_then(|c| build_seccfg_bytes(c, SeccfgLockState::Locked, false).ok());
        assert_eq!(same, current.as_ref().map(|c| c.raw.clone()));
        // Desbloquear -> cambia lock_state y el hash verifica.
        let unlocked = current
            .as_ref()
            .and_then(|c| build_seccfg_bytes(c, SeccfgLockState::Unlocked, false).ok());
        assert!(unlocked.is_some(), "unlock must build");
        assert_ne!(unlocked, current.as_ref().map(|c| c.raw.clone()));
        let reparsed = unlocked.as_ref().and_then(|bytes| parse_seccfg(bytes).ok());
        assert_eq!(reparsed.as_ref().map(|s| s.lock), Some(SeccfgLock::Unlock));
        assert_eq!(reparsed.as_ref().map(|s| s.algo), Some(SeccfgAlgo::Sha));
        // Con critical, desbloquear pone dm_verity a 1.
        let critical = current
            .as_ref()
            .and_then(|c| build_seccfg_bytes(c, SeccfgLockState::Unlocked, true).ok());
        let reparsed = critical.as_ref().and_then(|bytes| parse_seccfg(bytes).ok());
        assert_eq!(
            reparsed.as_ref().map(|s| s.dm_verity),
            Some(SeccfgVerity::GeneralError)
        );
        // El camino SW también reconstruye y verifica.
        let current_sw =
            synthetic_sw_seccfg(SECCFG_LOCK_UNLOCKED).and_then(|data| parse_seccfg(&data).ok());
        assert!(current_sw.is_some(), "synthetic SW seccfg must parse");
        let locked_sw = current_sw
            .as_ref()
            .and_then(|c| build_seccfg_bytes(c, SeccfgLockState::Locked, false).ok());
        let reparsed = locked_sw
            .as_ref()
            .and_then(|bytes| parse_seccfg(bytes).ok());
        assert_eq!(reparsed.as_ref().map(|s| s.algo), Some(SeccfgAlgo::Sw));
        assert_eq!(reparsed.as_ref().map(|s| s.lock), Some(SeccfgLock::Default));
    }

    #[test]
    fn algo_display_names_hw_variants() {
        assert_eq!(SeccfgAlgo::Sha.display(), "Sha (plain SHA-256)");
        assert_eq!(
            SeccfgAlgo::Sw.display(),
            "SW (AES-256-CBC, fixed software key)"
        );
        assert_eq!(
            SeccfgAlgo::Hw.display(),
            "Hw (SEJ legacy + XOR, mtkclient V2)"
        );
        assert_eq!(
            SeccfgAlgo::HwV3.display(),
            "HwV3 (SEJ legacy init, mtkclient V4)"
        );
        assert_eq!(
            SeccfgAlgo::HwV4.display(),
            "HwV4 (SEJ new init, mtkclient V3)"
        );
        assert!(!SeccfgAlgo::Sha.is_hardware());
        assert!(!SeccfgAlgo::Sw.is_hardware());
        assert!(SeccfgAlgo::Hw.is_hardware());
        assert!(SeccfgAlgo::HwV3.is_hardware());
        assert!(SeccfgAlgo::HwV4.is_hardware());
        assert_eq!(SeccfgAlgo::Hw.sej_variant(), Some(SejVariant::V2));
        assert_eq!(SeccfgAlgo::HwV3.sej_variant(), Some(SejVariant::V4));
        assert_eq!(SeccfgAlgo::HwV4.sej_variant(), Some(SejVariant::V3));
        assert_eq!(SeccfgAlgo::Sha.sej_variant(), None);
        assert_eq!(SeccfgAlgo::Sw.sej_variant(), None);
    }

    #[test]
    fn build_rejects_hw_without_session() {
        // Un seccfg con algoritmo HW no se puede construir sin
        // la sesión: el hash HW solo lo crea el motor del
        // equipo. El camino puro devuelve SessionRequired, no
        // un hash inventado.
        let mut current = parse_seccfg(&synthetic_sha_seccfg(SECCFG_LOCK_LOCKED)).ok();
        assert!(current.is_some(), "synthetic Sha seccfg must parse");
        if let Some(seccfg) = current.as_mut() {
            seccfg.algo = SeccfgAlgo::HwV4;
        }
        let result = current
            .as_ref()
            .map(|c| build_seccfg_bytes(c, SeccfgLockState::Unlocked, false));
        assert!(matches!(
            result,
            Some(Err(SeccfgError::Sej(SejError::SessionRequired)))
        ));
    }

    #[test]
    fn lock_rejected_from_verified_custom_and_mp_default() {
        // Bloquear solo vale desde Unlock: desde Verified (5),
        // Custom (6) y MpDefault (2) es error de transición.
        for lock in [5u32, 6, 2] {
            let current = parse_seccfg(&synthetic_sha_seccfg(lock))
                .expect("synthetic Sha seccfg must parse");
            let result = build_seccfg_bytes(&current, SeccfgLockState::Locked, false);
            assert!(
                matches!(
                    result,
                    Err(SeccfgError::InvalidTransition { desired: SeccfgLockState::Locked, .. })
                ),
                "lock from {lock} must be an invalid transition: {result:?}"
            );
        }
    }

    #[test]
    fn unlock_rejected_from_unknown_lock() {
        // Desbloquear no acepta un estado desconocido.
        let current = parse_seccfg(&synthetic_sha_seccfg(0x99))
            .expect("synthetic Sha seccfg must parse");
        assert_eq!(current.lock, SeccfgLock::Unknown(0x99));
        let result = build_seccfg_bytes(&current, SeccfgLockState::Unlocked, false);
        assert!(
            matches!(
                result,
                Err(SeccfgError::InvalidTransition { desired: SeccfgLockState::Unlocked, .. })
            ),
            "unlock from Unknown must be an invalid transition: {result:?}"
        );
        // Bloquear desde Unknown también es error.
        let result = build_seccfg_bytes(&current, SeccfgLockState::Locked, false);
        assert!(
            matches!(result, Err(SeccfgError::InvalidTransition { .. })),
            "lock from Unknown must be an invalid transition: {result:?}"
        );
    }

    #[test]
    fn lock_from_lock_value_four_rewrites_to_default_one() {
        // Decisión consciente, fijada en test: bloquear desde
        // Lock (4) reescribe a Default (1), nunca deja el 4.
        // El valor 4 es el valor por defecto del enum en hacc,
        // no el estado de fábrica; mtkclient `create`
        // (lockflag=True) escribe 1.
        let current = parse_seccfg(&synthetic_sha_seccfg(4))
            .expect("synthetic Sha seccfg must parse");
        assert_eq!(current.lock, SeccfgLock::Lock);
        let bytes = build_seccfg_bytes(&current, SeccfgLockState::Locked, false)
            .expect("lock from Lock=4 must build");
        let reparsed = parse_seccfg(&bytes).expect("rebuilt seccfg must parse");
        assert_eq!(reparsed.lock, SeccfgLock::Default);
        assert_eq!(
            u32::from_le_bytes(bytes[12..16].try_into().expect("lock field")),
            1,
            "relock must write Default=1"
        );
    }
}
