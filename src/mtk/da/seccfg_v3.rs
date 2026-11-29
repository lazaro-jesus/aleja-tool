// mtk/da/seccfg_v3.rs — Lector/escritor de seccfg (SecCfg V3) para el DA legacy.
//
// La partición seccfg guarda el estado de bloqueo del equipo
// (locked/unlocked). Es LA escritura de mayor riesgo de toda la
// herramienta: un seccfg corrupto o con el interior mal cifrado
// puede dejar el equipo sin arrancar o bloqueado de forma
// permanente. Por eso este módulo es defensivo por diseño: nada
// se escribe sin haber leído y verificado primero el seccfg
// actual, y nada se escribe si el interior no verifica con un
// algoritmo que el host o el motor del equipo pueden comprobar.
//
// Formato SecCfg V3 (verificado contra mtkclient
// `Library/Hardware/seccfg.py`, clase `SecCfgV3`, no de
// memoria): 0x1860 bytes, todo little-endian:
//   offset  campo             valor
//   0x00    info_header       16 bytes = "AND_SECCFG_v\0\0\0\0"
//   0x10    magic             u32 = 0x4D4D4D4D ("MMMM")
//   0x14    seccfg_ver        u32 = 3
//   0x18    seccfg_size       u32 = 0x1860
//   0x1C    seccfg_enc_offset u32 = 0 (se conserva tal cual)
//   0x20    seccfg_enc_len    u32 = 0x01000000 (locked) /
//                             0x07F20000 (unlocked)
//   0x24    sw_sec_lock_try   u8 (se conserva)
//   0x25    sw_sec_lock_done  u8 (se conserva)
//   0x26    page_size         u16 (se conserva)
//   0x28    page_count        u32 (se conserva)
//   0x2C    data              0x1830 bytes (interior cifrado)
//   0x185C  endflag           u32 = 0x45454545 ("EEEE")
// En flash mtkclient `create` rellena con ceros a múltiplo de
// 0x200: se escriben 0x1A00 bytes.
//
// Interior descifrado (0x1830 bytes, se conserva todo salvo
// `seccfg_attr`):
//   offset  campo             valor
//   0x000   imginfo           20 x 0x68 bytes (se conserva)
//   0x820   siu_status        u32 (se conserva)
//   0x824   seccfg_status     u32 = 0x43434343 ("CCCC",
//                             completo) o 0x49494949 ("IIII",
//                             incompleto)
//   0x828   seccfg_attr       u32 = DEFAULT 0x33333333, UNLOCK
//                             0x44444444, LOCK 0x6000, VERIFIED
//                             0x6001, CUSTOM 0x6002, MP_DEFAULT
//                             0x6003
//   0x82C   seccfg_ext        0x1004 bytes (se conserva)
//
// Verificación del interior (mtkclient `SecCfgV3.verify`): los
// primeros 4 bytes del interior descifrado, o los de 0x850, son
// "IIII", "CCCC" o ceros. Si cuadran en 0, el layout es el
// soportado; si solo cuadran en 0x850, mtkclient lo rechaza
// ("Please report this buffer...") y aquí también
// (`UnsupportedInnerLayout`): no se sigue probando algoritmos.
// Si no cuadran en ninguno, ese algoritmo no es el correcto y
// se prueba el siguiente.
//
// Detección del algoritmo (mtkclient `SecCfgV3.parse`, mismo
// orden de MOTORES que en V4 pero distinto orden entre los dos
// HW: SW -> hw_V3 sin legacy -> hw -> hw_V3 con legacy). En
// nuestros nombres (`SeccfgAlgo`, los de Penumbra):
//   Sw -> HwV4 -> Hw -> HwV3
// ¡Ojo con las etiquetas de mtkclient V3, que están
// DESPLAZADAS respecto a las de V4!: en `SecCfgV3.parse` el
// hwtype "V2" es `hw_V3` sin legacy (nuestro HwV4), "V3" es
// `hw` (nuestro Hw) y "V4" es `hw_V3` con legacy (nuestro
// HwV3). Aquí no se usan esas etiquetas, solo los motores.
//
// El cifrado/descifrado del interior es el mismo que en V4:
// SW = AES-256-CBC en el host con la clave fija
// "25A1763A21BC854CD569DC23B4782B63" y el IV fijo (las mismas
// funciones de `seccfg.rs`, que ya manejan longitudes múltiplo
// de 16: 0x1830 = 387 bloques); HW = el motor SEJ/HACC del
// equipo por registros (driver en `mtk::da::sej`), en
// multi-bloque (`decrypt_multi`/`encrypt_multi`: un solo init,
// el CBC se encadena por hardware entre bloques). V3 NO tiene
// variante Sha (el interior siempre va cifrado).
//
// OTP: mtkclient `SecCfgV3.__init__` llama a `setotp()` (OTP
// del blob del preloader, o 32 ceros si no hay preloader), pero
// los flujos de seccfg V3 (`sej_sec_cfg_sw`, `sej_sec_cfg_hw`,
// `sej_sec_cfg_hw_V3`, `hw_aes128_cbc_encrypt`, `HACC_V3_Run`,
// `SEJ_V3_Init`) NUNCA leen los registros HACC_SW_OTP: en
// `hwcrypto_sej.py` `sej_set_otp` solo se llama desde rutas
// Samsung (`sej_samsung_special`, `SST_SEJ_Derive_AES_Key_KDF_Key`,
// `SST_SSF_Init`, `crypto_meta_hw`). Igual que en V4, aquí NO
// se escriben los registros OTP: el motor trabaja con la clave
// que ya tiene configurada. Si una prueba de hardware mostrara
// lo contrario, lo primero a probar es programar los OTP con
// ceros (el fallback de mtkclient sin preloader).
//
// hacc y Penumbra NO cubren V3 (verificado 2026-11-17 en los
// clones: hacc solo tiene `SecCfgV4` en `src/common/seccfg.rs`;
// Penumbra `set_seccfg_lock_state` toma `hacc::LockState` y
// sus algoritmos son Sha/SW/HWv3/HWv4 sobre el V4 de 60
// bytes). La única fuente de V3 es mtkclient.
//
// Reglas de seguridad de este módulo (§13.6 punto 10):
//   - parse rechaza cabecera mala, versión != 3, tamaño !=
//     0x1860, datos < 0x1860, interior que no verifica con
//     ningún algoritmo, status fuera de {CCCC, IIII} y attr
//     fuera de los seis valores conocidos.
//   - write_seccfg_v3 lee y verifica el seccfg actual antes de
//     nada; construye los bytes nuevos y los verifica SIN
//     tráfico USB (con el motor SEJ si el interior es HW; en
//     dry-run esa verificación corre en vivo porque el motor es
//     volátil); no-op si los bytes nuevos son idénticos a los
//     actuales; escribe por `DaSession::write_partition` (GPT)
//     o por `write_flash` (dirección explícita), con lo que se
//     aplican la guarda de dry-run del punto 9, los límites del
//     punto 7 y el readback; tras escribir, relee y re-verifica,
//     y si el readback difiere intenta restaurar los bytes
//     originales antes de devolver el error.
//   - Solo se exponen como objetivo bloquear (attr DEFAULT +
//     enc_len 0x01000000) y desbloquear (attr UNLOCK + enc_len
//     0x07F20000), como V4 expone solo Locked/Unlocked. Las
//     reglas de transición son las de mtkclient `create`:
//     bloquear solo desde UNLOCK (desde VERIFIED/CUSTOM/
//     MP_DEFAULT es error; desde LOCK/DEFAULT es no-op),
//     desbloquear desde DEFAULT, MP_DEFAULT, CUSTOM, VERIFIED
//     o LOCK (desde UNLOCK es no-op).
//
// Suposición documentada: la partición seccfg mide al menos
// 0x1A00 bytes (está alineada a página, normalmente >= 0x2000).
// Se lee min(partición, 0x1A00) y se escriben siempre 0x1A00
// bytes; si la partición fuera menor, `write_partition`
// rechaza por límites (seguro: mtkclient tendría el mismo
// problema escribiendo 0x1A00 ahí).
//
// Fuentes verificadas (leídas el 2026-11-17, clones locales):
//   - mtkclient `mtkclient/Library/Hardware/seccfg.py`
//     (GPL-3.0): `SecCfgV3` (layout, `verify`, `parse`,
//     `create`, `setotp`).
//   - mtkclient `mtkclient/Library/Hardware/hwcrypto_sej.py`
//     (GPL-3.0): `sej_sec_cfg_sw`, `sej_sec_cfg_hw`,
//     `sej_sec_cfg_hw_V3`, `hw_aes128_cbc_encrypt`,
//     `HACC_V3_Run`, `SEJ_V3_Init`, `sej_set_otp`.
//   - mtkclient `Library/DA/legacy/extension/legacy.py`,
//     `Library/DA/xflash/extension/xflash.py` y
//     `Library/DA/xmlflash/extension/v6.py` (detección por
//     cabecera: V3 si los 12 primeros bytes son
//     "AND_SECCFG_v", V4 si los 4 primeros son 0x4D4D4D4D).
//   - hacc `src/common/seccfg.rs` (MIT): solo `SecCfgV4`.
//   - Penumbra `core/src/da/xflash/protocol.rs` y
//     `core/src/da/xml/protocol.rs` (`set_seccfg_lock_state`):
//     V4-only.
//   - learning-resources.md §12.2 (seccfg) y §13.1 (la regla de
//     verificar antes de escribir).

use std::fmt;

use super::legacy::DaSession;
use crate::core::partition_names::SECCFG_PARTITION_NAME;
use super::seccfg::{
    aes256_cbc_decrypt_sw, aes256_cbc_encrypt_sw, HwCrypt, HwCryptOps, HwError, SeccfgAlgo,
    SeccfgError, SeccfgLockState, TransportHwCryptOps,
};
use super::sej::{Sej, SejError};
use super::sej_ext::{SejAesTransport, SejExtError};
use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::{resolve_partition, GptTable};

/// Tamaño de la estructura SecCfg V3 (0x1860 bytes).
pub const SECCFG_V3_SIZE: usize = 0x1860;
/// Versión que debe llevar un SecCfg V3.
pub const SECCFG_V3_VERSION: u32 = 3;
/// Magia de inicio y de fin de la cabecera ("MMMM").
pub const SECCFG_V3_MAGIC: u32 = 0x4D4D4D4D;
/// Magia de fin de la estructura ("EEEE").
pub const SECCFG_V3_END_MAGIC: u32 = 0x45454545;
/// Prefijo de 12 bytes que identifica un V3 (lo que mira
/// mtkclient en las extensiones DA).
pub const SECCFG_V3_INFO_PREFIX: &[u8; 12] = b"AND_SECCFG_v";
/// Cabecera de información completa (16 bytes, con ceros).
pub const SECCFG_V3_INFO_HEADER: &[u8; 16] = b"AND_SECCFG_v\0\0\0\0";
/// Longitud del interior cifrado (0x1830 bytes = 387 bloques).
pub const SECCFG_V3_DATA_LEN: usize = 0x1830;
/// Bytes que se leen y escriben en flash: el seccfg va relleno
/// con ceros a múltiplo de 0x200 (mtkclient `create`).
pub const SECCFG_V3_PADDED_LEN: usize = 0x1A00;
/// Bytes que se leen de flash (igual que lo que se escribe).
pub const SECCFG_V3_READ_LEN: usize = 0x1A00;
/// Valor de seccfg_enc_len con el equipo bloqueado.
pub const SECCFG_V3_ENC_LEN_LOCKED: u32 = 0x01000000;
/// Valor de seccfg_enc_len con el equipo desbloqueado.
pub const SECCFG_V3_ENC_LEN_UNLOCKED: u32 = 0x07F20000;
/// Valor de seccfg_status "completo" ("CCCC").
pub const SECCFG_V3_STATUS_COMPLETE: u32 = 0x43434343;
/// Valor de seccfg_status "incompleto" ("IIII").
pub const SECCFG_V3_STATUS_INCOMPLETE: u32 = 0x49494949;
/// Valor de seccfg_attr "por defecto" (bloqueado).
pub const SECCFG_V3_ATTR_DEFAULT: u32 = 0x33333333;
/// Valor de seccfg_attr "desbloqueado".
pub const SECCFG_V3_ATTR_UNLOCK: u32 = 0x44444444;
/// Valor de seccfg_attr "bloqueado".
pub const SECCFG_V3_ATTR_LOCK: u32 = 0x6000;
/// Valor de seccfg_attr "verificado".
pub const SECCFG_V3_ATTR_VERIFIED: u32 = 0x6001;
/// Valor de seccfg_attr "personalizado".
pub const SECCFG_V3_ATTR_CUSTOM: u32 = 0x6002;
/// Valor de seccfg_attr "por defecto de producción".
pub const SECCFG_V3_ATTR_MP_DEFAULT: u32 = 0x6003;

/// Offset de magic dentro de la estructura.
const SECCFG_V3_MAGIC_OFFSET: usize = 0x10;
/// Offset de seccfg_ver dentro de la estructura.
const SECCFG_V3_VERSION_OFFSET: usize = 0x14;
/// Offset de seccfg_size dentro de la estructura.
const SECCFG_V3_SIZE_OFFSET: usize = 0x18;
/// Offset de seccfg_enc_len dentro de la estructura.
const SECCFG_V3_ENC_LEN_OFFSET: usize = 0x20;
/// Offset del interior cifrado dentro de la estructura.
const SECCFG_V3_DATA_OFFSET: usize = 0x2C;
/// Offset de endflag dentro de la estructura.
const SECCFG_V3_END_FLAG_OFFSET: usize = 0x185C;
/// Offset de siu_status dentro del interior descifrado.
const SECCFG_V3_INNER_SIU_STATUS_OFFSET: usize = 0x820;
/// Offset de seccfg_status dentro del interior descifrado.
const SECCFG_V3_INNER_STATUS_OFFSET: usize = 0x824;
/// Offset de seccfg_attr dentro del interior descifrado.
const SECCFG_V3_INNER_ATTR_OFFSET: usize = 0x828;
/// Offset alternativo que mira `verify()` (0x850 dentro del
/// interior descifrado).
const SECCFG_V3_VERIFY_ALT_OFFSET: usize = 0x850;

/// Formato de un seccfg leído, por su cabecera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecCfgFormat {
    /// Cabecera "AND_SECCFG_v" (0x1860 bytes).
    V3,
    /// Magia 0x4D4D4D4D al inicio (60 bytes).
    V4,
    /// Ni V3 ni V4.
    Unknown,
}

impl SecCfgFormat {
    /// Descripción en texto plano.
    pub fn display(&self) -> &'static str {
        match self {
            Self::V3 => "SecCfg V3",
            Self::V4 => "SecCfg V4",
            Self::Unknown => "unknown seccfg format",
        }
    }
}

/// Detecta el formato de un seccfg por su cabecera (lo que
/// hacen las extensiones DA de mtkclient): V3 si los 12
/// primeros bytes son "AND_SECCFG_v", V4 si el primer u32 LE
/// es 0x4D4D4D4D, Unknown en otro caso. No verifica nada más:
/// un V3 con el interior corrupto sigue detectándose como V3.
pub fn detect_seccfg_format(data: &[u8]) -> SecCfgFormat {
    if data.starts_with(SECCFG_V3_INFO_PREFIX) {
        return SecCfgFormat::V3;
    }
    if let Some(magic) = read_u32_le(data, 0) {
        if magic == SECCFG_V3_MAGIC {
            return SecCfgFormat::V4;
        }
    }
    SecCfgFormat::Unknown
}

/// Estado de bloqueo leído de un seccfg V3 (valores de
/// mtkclient `SeccfgAttr`; cualquier otro valor es `Unknown`
/// y se conserva tal cual, nunca se inventa su significado).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeccfgV3Attr {
    /// 0x33333333: estado por defecto de fábrica (bloqueado).
    Default,
    /// 0x44444444: desbloqueado.
    Unlock,
    /// 0x6000: bloqueado.
    Lock,
    /// 0x6001: verificado.
    Verified,
    /// 0x6002: personalizado.
    Custom,
    /// 0x6003: valor por defecto de producción.
    MpDefault,
    /// Valor no documentado en mtkclient.
    Unknown(u32),
}

impl SeccfgV3Attr {
    /// Construye el estado desde el u32 leído del interior.
    pub fn from_u32(value: u32) -> Self {
        match value {
            SECCFG_V3_ATTR_DEFAULT => Self::Default,
            SECCFG_V3_ATTR_UNLOCK => Self::Unlock,
            SECCFG_V3_ATTR_LOCK => Self::Lock,
            SECCFG_V3_ATTR_VERIFIED => Self::Verified,
            SECCFG_V3_ATTR_CUSTOM => Self::Custom,
            SECCFG_V3_ATTR_MP_DEFAULT => Self::MpDefault,
            other => Self::Unknown(other),
        }
    }

    /// Valor numérico del estado (para escribirlo en el seccfg).
    pub fn value(&self) -> u32 {
        match self {
            Self::Default => SECCFG_V3_ATTR_DEFAULT,
            Self::Unlock => SECCFG_V3_ATTR_UNLOCK,
            Self::Lock => SECCFG_V3_ATTR_LOCK,
            Self::Verified => SECCFG_V3_ATTR_VERIFIED,
            Self::Custom => SECCFG_V3_ATTR_CUSTOM,
            Self::MpDefault => SECCFG_V3_ATTR_MP_DEFAULT,
            Self::Unknown(value) => *value,
        }
    }

    /// Descripción en texto plano.
    pub fn display(&self) -> String {
        match self {
            Self::Default => "default (locked)".to_string(),
            Self::Unlock => "unlocked".to_string(),
            Self::Lock => "locked".to_string(),
            Self::Verified => "verified".to_string(),
            Self::Custom => "custom".to_string(),
            Self::MpDefault => "mp-default".to_string(),
            Self::Unknown(value) => format!("unknown (0x{value:08x})"),
        }
    }

    /// ¿Es un estado bloqueado? (DEFAULT y LOCK son los dos
    /// valores de bloqueo; es la regla de no-op de mtkclient
    /// `create` al bloquear.)
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Default | Self::Lock)
    }

    /// ¿Es un estado desbloqueado? (UNLOCK.)
    pub fn is_unlocked(&self) -> bool {
        matches!(self, Self::Unlock)
    }
}

/// Estado de completitud leído de un seccfg V3 (valores de
/// mtkclient `SeccfgStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeccfgV3Status {
    /// 0x43434343 ("CCCC"): completo.
    Complete,
    /// 0x49494949 ("IIII"): incompleto.
    Incomplete,
    /// Valor no documentado en mtkclient.
    Unknown(u32),
}

impl SeccfgV3Status {
    /// Construye el estado desde el u32 leído del interior.
    pub fn from_u32(value: u32) -> Self {
        match value {
            SECCFG_V3_STATUS_COMPLETE => Self::Complete,
            SECCFG_V3_STATUS_INCOMPLETE => Self::Incomplete,
            other => Self::Unknown(other),
        }
    }

    /// Valor numérico del estado.
    pub fn value(&self) -> u32 {
        match self {
            Self::Complete => SECCFG_V3_STATUS_COMPLETE,
            Self::Incomplete => SECCFG_V3_STATUS_INCOMPLETE,
            Self::Unknown(value) => *value,
        }
    }

    /// Descripción en texto plano.
    pub fn display(&self) -> String {
        match self {
            Self::Complete => "complete (CCCC)".to_string(),
            Self::Incomplete => "incomplete (IIII)".to_string(),
            Self::Unknown(value) => format!("unknown (0x{value:08x})"),
        }
    }
}

/// Un seccfg V3 leído del equipo y verificado. `raw` guarda los
/// bytes tal como se leyeron de flash (normalmente 0x1A00): al
/// escribir se parte de estos bytes para conservar la cabecera
/// y los campos que no se tocan, en vez de reconstruir la
/// estructura desde cero.
#[derive(Clone, Debug)]
pub struct SeccfgV3 {
    /// Estado de bloqueo actual.
    pub attr: SeccfgV3Attr,
    /// Estado de completitud actual.
    pub status: SeccfgV3Status,
    /// Campo siu_status actual (se conserva al escribir).
    pub siu_status: u32,
    /// Campo seccfg_enc_len actual (0x01000000 bloqueado,
    /// 0x07F20000 desbloqueado).
    pub enc_len: u32,
    /// Algoritmo con el que verificó el interior (Sw en el
    /// host; Hw/HwV3/HwV4 por el motor SEJ). Nunca Sha: V3 no
    /// tiene variante Sha.
    pub algo: SeccfgAlgo,
    /// Bytes completos leídos de flash (≥ 0x1860, normalmente
    /// 0x1A00).
    pub raw: Vec<u8>,
}

impl SeccfgV3 {
    /// ¿El estado actual ya coincide con el deseado? (La regla
    /// de no-op de mtkclient `create`: bloquear ya coincide si
    /// attr es LOCK o DEFAULT; desbloquear, si es UNLOCK.)
    pub fn matches(&self, desired: SeccfgLockState) -> bool {
        match desired {
            SeccfgLockState::Locked => self.attr.is_locked(),
            SeccfgLockState::Unlocked => self.attr.is_unlocked(),
        }
    }

    /// Resumen en texto plano (para el log y el plan).
    pub fn display(&self) -> String {
        format!(
            "seccfg V3: attr={}, status={}, siu_status=0x{:08x}, enc_len=0x{:08x}, algo={}, {} bytes",
            self.attr.display(),
            self.status.display(),
            self.siu_status,
            self.enc_len,
            self.algo.display(),
            self.raw.len()
        )
    }
}

/// Error del módulo seccfg V3. Ningún error aquí escribe nada:
/// todos los caminos de error devuelven antes de tocar la flash.
#[derive(Debug)]
pub enum SeccfgV3Error {
    /// Los datos leídos son más cortos que la estructura V3.
    TooShort(usize),
    /// La cabecera de información no es "AND_SECCFG_v".
    BadHeader,
    /// Las magias no son 0x4D4D4D4D / 0x45454545.
    BadMagic {
        /// magic leído (offset 0x10).
        start: u32,
        /// endflag leído (offset 0x185C).
        end: u32,
    },
    /// seccfg_ver no es 3.
    UnsupportedVersion(u32),
    /// seccfg_size no es 0x1860 (un tamaño distinto es un
    /// layout no verificado: el interior estaría en otro offset).
    BadSize(u32),
    /// El interior descifrado no verifica con ningún algoritmo
    /// (SW en el host; Hw/HwV3/HwV4 por el motor SEJ cuando hay
    /// sesión). Puede ser un seccfg corrupto, o un interior
    /// cifrado con una variante que este módulo no cubre (p. ej.
    /// las vías HW/HWXOR personalizadas de mtkclient). En ningún
    /// caso se escribe.
    InnerUnverified,
    /// El interior solo verifica en el offset alternativo 0x850
    /// (mtkclient `verify` devuelve 0x850): es una variante de
    /// layout no soportada; mtkclient pide reportarla y se niega
    /// a seguir. Aquí también se rechaza, sin probar más
    /// algoritmos.
    UnsupportedInnerLayout,
    /// seccfg_status no es CCCC ni IIII.
    BadStatus(u32),
    /// seccfg_attr no es uno de los seis valores conocidos.
    BadAttr(u32),
    /// La transición pedida no está permitida (mtkclient
    /// `create`: bloquear solo desde UNLOCK; desbloquear no
    /// acepta un attr desconocido).
    InvalidTransition {
        /// Estado actual.
        attr: SeccfgV3Attr,
        /// Estado pedido.
        desired: SeccfgLockState,
    },
    /// Error del driver SEJ (sin base conocida para el hw_code,
    /// motor que no responde, o falta la sesión para un interior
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
    /// Un backup de seccfg que se quiso restaurar no verifica
    /// (longitud, formato o interior): no se escribe nada.
    InvalidBackup(String),
    /// Error del canal / del DA (lectura, escritura, timeout...).
    Channel(ChannelError),
}

impl fmt::Display for SeccfgV3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(len) => write!(
                f,
                "seccfg V3 data too short: {len} bytes, need at least {SECCFG_V3_SIZE:#x}"
            ),
            Self::BadHeader => write!(
                f,
                "seccfg V3 bad info header: expected \"AND_SECCFG_v\" (16 bytes)"
            ),
            Self::BadMagic { start, end } => write!(
                f,
                "seccfg V3 bad magic: start 0x{start:08x} (expected 0x{SECCFG_V3_MAGIC:08x}), end 0x{end:08x} (expected 0x{SECCFG_V3_END_MAGIC:08x})"
            ),
            Self::UnsupportedVersion(version) => write!(
                f,
                "seccfg V3 unsupported version: {version} (expected {SECCFG_V3_VERSION})"
            ),
            Self::BadSize(size) => write!(
                f,
                "seccfg V3 unsupported size: {size:#x} (expected {SECCFG_V3_SIZE:#x}); a different size means an unverified layout"
            ),
            Self::InnerUnverified => write!(
                f,
                "seccfg V3 inner data does not verify with any algorithm (SW on the host; Hw, HwV3, HwV4 on the device SEJ engine when a session is available); the seccfg may be corrupt or use an unsupported encryption variant; refusing to write"
            ),
            Self::UnsupportedInnerLayout => write!(
                f,
                "seccfg V3 inner data only verifies at the alternate offset 0x850 (unsupported layout variant); refusing to write"
            ),
            Self::BadStatus(status) => write!(
                f,
                "seccfg V3 bad status: 0x{status:08x} (expected 0x{SECCFG_V3_STATUS_COMPLETE:08x} \"CCCC\" or 0x{SECCFG_V3_STATUS_INCOMPLETE:08x} \"IIII\")"
            ),
            Self::BadAttr(attr) => write!(
                f,
                "seccfg V3 bad attr: 0x{attr:08x} (expected one of 0x{SECCFG_V3_ATTR_DEFAULT:08x}, 0x{SECCFG_V3_ATTR_UNLOCK:08x}, 0x{SECCFG_V3_ATTR_LOCK:04x}, 0x{SECCFG_V3_ATTR_VERIFIED:04x}, 0x{SECCFG_V3_ATTR_CUSTOM:04x}, 0x{SECCFG_V3_ATTR_MP_DEFAULT:04x})"
            ),
            Self::InvalidTransition { attr, desired } => write!(
                f,
                "seccfg V3 invalid transition: cannot go to {} from attr {}",
                desired.display(),
                attr.display()
            ),
            Self::Sej(error) => write!(f, "seccfg V3 SEJ error: {error}"),
            Self::Extension(message) => write!(f, "seccfg V3 extension error: {message}"),
            Self::PartitionNotFound(name) => {
                write!(f, "seccfg partition \"{name}\" not found in GPT and no explicit address was given")
            }
            Self::NoAddress => write!(
                f,
                "no GPT table and no explicit address to locate the seccfg partition"
            ),
            Self::AddressOutOfRange(address) => write!(
                f,
                "seccfg V3 address 0x{address:x} does not fit in a 32-bit legacy address"
            ),
            Self::Crypto(message) => write!(f, "seccfg V3 crypto error: {message}"),
            Self::ReadbackMismatch(message) => {
                write!(f, "seccfg V3 readback mismatch after write: {message}")
            }
            Self::RestoreFailed(message) => write!(
                f,
                "seccfg V3 readback mismatch AND restore of the original bytes failed: {message}"
            ),
            Self::InvalidBackup(message) => {
                write!(f, "seccfg V3 backup invalid, refusing to restore: {message}")
            }
            Self::Channel(error) => write!(f, "seccfg V3 channel error: {error:?}"),
        }
    }
}

impl std::error::Error for SeccfgV3Error {}

impl From<ChannelError> for SeccfgV3Error {
    fn from(error: ChannelError) -> Self {
        Self::Channel(error)
    }
}

impl From<SejError> for SeccfgV3Error {
    fn from(error: SejError) -> Self {
        Self::Sej(error)
    }
}

impl From<SejExtError> for SeccfgV3Error {
    fn from(error: SejExtError) -> Self {
        Self::Extension(error.to_string())
    }
}

impl From<HwError> for SeccfgV3Error {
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

/// Lee un u32 LE en el offset dado (None si no hay 4 bytes).
fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Convierte un error de las CBC SW de `seccfg.rs` en el error
/// propio (solo sale `Crypto` de ahí, pero se cubre el resto
/// por si la firma cambia).
fn sw_crypto_error(error: SeccfgError) -> SeccfgV3Error {
    match error {
        SeccfgError::Crypto(message) => SeccfgV3Error::Crypto(message),
        other => SeccfgV3Error::Crypto(format!("{other}")),
    }
}

/// Dónde verificó el interior descifrado (mtkclient
/// `SecCfgV3.verify`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InnerVerify {
    /// Los marcadores cuadran al inicio (offset 0): layout
    /// soportado.
    AtStart,
    /// Solo cuadran en 0x850: variante de layout no soportada
    /// (mtkclient pide reportarla y se niega a seguir).
    At0x850,
    /// No cuadran en ninguno de los dos offsets.
    NoMatch,
}

/// Comprueba los marcadores del interior descifrado: los
/// primeros 4 bytes, o los de 0x850, son "IIII", "CCCC" o
/// ceros (mtkclient `SecCfgV3.verify`). El orden importa: el
/// inicio se mira primero.
fn verify_inner(inner: &[u8]) -> InnerVerify {
    for (offset, found) in [
        (0usize, InnerVerify::AtStart),
        (SECCFG_V3_VERIFY_ALT_OFFSET, InnerVerify::At0x850),
    ] {
        if let Some(marker) = inner.get(offset..offset + 4) {
            if marker == b"IIII" || marker == b"CCCC" || marker == b"\x00\x00\x00\x00" {
                return found;
            }
        }
    }
    InnerVerify::NoMatch
}

/// Campos leídos del interior descifrado.
struct InnerFields {
    /// siu_status (se conserva al escribir).
    siu_status: u32,
    /// seccfg_status (debe ser CCCC o IIII).
    status: SeccfgV3Status,
    /// seccfg_attr (debe ser uno de los seis conocidos).
    attr: SeccfgV3Attr,
}

/// Lee y valida los campos del interior descifrado (status y
/// attr; siu_status se conserva tal cual). No descifra nada:
/// recibe el interior ya descifrado.
fn parse_inner_fields(inner: &[u8]) -> Result<InnerFields, SeccfgV3Error> {
    if inner.len() < SECCFG_V3_DATA_LEN {
        return Err(SeccfgV3Error::TooShort(inner.len()));
    }
    let siu_status = read_u32_le(inner, SECCFG_V3_INNER_SIU_STATUS_OFFSET)
        .ok_or(SeccfgV3Error::TooShort(inner.len()))?;
    let status_raw = read_u32_le(inner, SECCFG_V3_INNER_STATUS_OFFSET)
        .ok_or(SeccfgV3Error::TooShort(inner.len()))?;
    let attr_raw = read_u32_le(inner, SECCFG_V3_INNER_ATTR_OFFSET)
        .ok_or(SeccfgV3Error::TooShort(inner.len()))?;
    let status = SeccfgV3Status::from_u32(status_raw);
    if matches!(status, SeccfgV3Status::Unknown(_)) {
        return Err(SeccfgV3Error::BadStatus(status_raw));
    }
    let attr = SeccfgV3Attr::from_u32(attr_raw);
    if matches!(attr, SeccfgV3Attr::Unknown(_)) {
        return Err(SeccfgV3Error::BadAttr(attr_raw));
    }
    Ok(InnerFields {
        siu_status,
        status,
        attr,
    })
}

/// Valida la cabecera de un seccfg V3 (longitud, info_header,
/// magias, versión y tamaño) y devuelve seccfg_enc_len. No
/// toca el interior: eso lo hace la detección del algoritmo.
fn parse_v3_header(data: &[u8]) -> Result<u32, SeccfgV3Error> {
    if data.len() < SECCFG_V3_SIZE {
        return Err(SeccfgV3Error::TooShort(data.len()));
    }
    if !data.starts_with(SECCFG_V3_INFO_HEADER) {
        return Err(SeccfgV3Error::BadHeader);
    }
    let magic =
        read_u32_le(data, SECCFG_V3_MAGIC_OFFSET).ok_or(SeccfgV3Error::TooShort(data.len()))?;
    let version =
        read_u32_le(data, SECCFG_V3_VERSION_OFFSET).ok_or(SeccfgV3Error::TooShort(data.len()))?;
    let size =
        read_u32_le(data, SECCFG_V3_SIZE_OFFSET).ok_or(SeccfgV3Error::TooShort(data.len()))?;
    let enc_len =
        read_u32_le(data, SECCFG_V3_ENC_LEN_OFFSET).ok_or(SeccfgV3Error::TooShort(data.len()))?;
    let endflag =
        read_u32_le(data, SECCFG_V3_END_FLAG_OFFSET).ok_or(SeccfgV3Error::TooShort(data.len()))?;
    if magic != SECCFG_V3_MAGIC || endflag != SECCFG_V3_END_MAGIC {
        return Err(SeccfgV3Error::BadMagic {
            start: magic,
            end: endflag,
        });
    }
    if version != SECCFG_V3_VERSION {
        return Err(SeccfgV3Error::UnsupportedVersion(version));
    }
    if size != SECCFG_V3_SIZE as u32 {
        return Err(SeccfgV3Error::BadSize(size));
    }
    Ok(enc_len)
}

/// Acceso HW por registros (DA legacy) para los núcleos de
/// build V3: el motor SEJ de la sesión (o ninguna sesión, en
/// el build solo-host). El `Sej` se resuelve por uso
/// (`Sej::for_session`, tabla pura sin USB), no al construir
/// el objeto: así un build con algoritmo SW nunca toca el
/// motor, como antes. Sin sesión, descifrar/cifrar HW es
/// `SessionRequired`. Sin chequeo de longitud: lo hacen los
/// llamadores que lo tenían (los envoltorios de transporte y
/// el núcleo de build), para no cambiar el error de la
/// re-detección, que antes no comprobaba longitudes.
struct SessionV3HwCryptOps<'a> {
    /// Sesión DA con el motor, o `None` en el build solo-host.
    session: Option<&'a mut DaSession>,
}

impl HwCryptOps for SessionV3HwCryptOps<'_> {
    fn decrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError> {
        let Some(session) = self.session.as_deref_mut() else {
            return Err(HwError::Sej(SejError::SessionRequired));
        };
        let variant = algo
            .sej_variant()
            .ok_or(HwError::Sej(SejError::SessionRequired))?;
        let sej = Sej::for_session(session)?;
        let decrypted = sej.decrypt_multi(session, variant, data)?;
        Ok(Some(decrypted))
    }

    fn encrypt_hw(&mut self, algo: SeccfgAlgo, data: &[u8]) -> Result<Option<Vec<u8>>, HwError> {
        let Some(session) = self.session.as_deref_mut() else {
            return Err(HwError::Sej(SejError::SessionRequired));
        };
        let variant = algo
            .sej_variant()
            .ok_or(HwError::Sej(SejError::SessionRequired))?;
        let sej = Sej::for_session(session)?;
        let encrypted = sej.encrypt_multi(session, variant, data)?;
        Ok(Some(encrypted))
    }
}

/// Backstop del transporte (P0-7): `sej_aes` debe devolver
/// tantos bytes como recibió. La vía sesión (motor por
/// registros) preserva la longitud por construcción
/// (`hacc_v3_run_multi` reserva `vec![0u8; data.len()]` y el
/// XOR es in-place), así que este chequeo solo puede saltar
/// por la extensión; vive en los llamadores que lo tenían (los
/// envoltorios de transporte y el núcleo de build) y NO en
/// `HwCryptOps`, para no cambiar el error de la re-detección
/// (que antes no comprobaba longitudes).
fn check_sej_len(returned: usize, input: usize, input_kind: &str) -> Result<(), SeccfgV3Error> {
    if returned == input {
        return Ok(());
    }
    Err(SeccfgV3Error::Extension(format!(
        "sej_aes returned {returned} bytes for {input} {input_kind} bytes"
    )))
}

/// Núcleo de descifrado del interior (P0-7): SW en el host;
/// HW por el paso HW que le den. Un `Ok(None)` del paso es
/// error aquí (`InnerUnverified`): el algoritmo ya está
/// decidido, no hay nada que probar. Sha no existe en V3.
fn decrypt_inner_with_hw(
    algo: SeccfgAlgo,
    encrypted: &[u8],
    hw: &mut HwCrypt<'_>,
) -> Result<Vec<u8>, SeccfgV3Error> {
    match algo {
        SeccfgAlgo::Sw => {
            let mut buf = encrypted.to_vec();
            aes256_cbc_decrypt_sw(&mut buf).map_err(sw_crypto_error)?;
            Ok(buf)
        }
        SeccfgAlgo::Hw | SeccfgAlgo::HwV3 | SeccfgAlgo::HwV4 => {
            let decrypted = hw(algo, encrypted)?.ok_or(SeccfgV3Error::InnerUnverified)?;
            Ok(decrypted)
        }
        SeccfgAlgo::Sha => Err(SeccfgV3Error::InnerUnverified),
    }
}

/// Núcleo de cifrado del interior (P0-7): inverso de
/// `decrypt_inner_with_hw`, con el mismo algoritmo con el que
/// verificó.
fn encrypt_inner_with_hw(
    algo: SeccfgAlgo,
    plain: &[u8],
    hw: &mut HwCrypt<'_>,
) -> Result<Vec<u8>, SeccfgV3Error> {
    match algo {
        SeccfgAlgo::Sw => {
            let mut buf = plain.to_vec();
            aes256_cbc_encrypt_sw(&mut buf).map_err(sw_crypto_error)?;
            Ok(buf)
        }
        SeccfgAlgo::Hw | SeccfgAlgo::HwV3 | SeccfgAlgo::HwV4 => {
            let encrypted = hw(algo, plain)?.ok_or(SeccfgV3Error::InnerUnverified)?;
            Ok(encrypted)
        }
        SeccfgAlgo::Sha => Err(SeccfgV3Error::InnerUnverified),
    }
}

/// Descifra el interior con el algoritmo dado. SW se hace en
/// el host (con o sin sesión); HW necesita la sesión (el motor
/// del equipo) y sin ella devuelve `SessionRequired`, como V4.
/// Sha no existe en V3: un seccfg que lo pidiera no pudo haber
/// verificado nunca (la detección solo devuelve Sw/Hw*).
fn decrypt_inner(
    session: Option<&mut DaSession>,
    algo: SeccfgAlgo,
    encrypted: &[u8],
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = SessionV3HwCryptOps { session };
    decrypt_inner_with_hw(algo, encrypted, &mut |algo, data| {
        ops.decrypt_hw(algo, data)
    })
}

/// Inverso de `decrypt_inner`: cifra el interior con el mismo
/// algoritmo con el que verificó.
fn encrypt_inner(
    session: Option<&mut DaSession>,
    algo: SeccfgAlgo,
    plain: &[u8],
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = SessionV3HwCryptOps { session };
    encrypt_inner_with_hw(algo, plain, &mut |algo, data| {
        ops.encrypt_hw(algo, data)
    })
}

/// Núcleo de detección del algoritmo del interior (P0-7):
/// SW (host), HwV4, Hw, HwV3 por el paso HW que le den
/// (orden de mtkclient `SecCfgV3.parse`). Un `Ok(None)` del
/// paso es salto (probar el siguiente algoritmo); cualquier
/// otro fallo se propaga como error Sej: nunca se trata como
/// "no es este algoritmo" (como en V4). Si el interior solo
/// verifica en 0x850 con CUALQUIER algoritmo, se rechaza con
/// `UnsupportedInnerLayout` sin probar más (mtkclient se
/// niega igual).
fn detect_inner_algorithm_with_hw(
    encrypted: &[u8],
    hw: &mut HwCrypt<'_>,
) -> Result<(Vec<u8>, SeccfgAlgo), SeccfgV3Error> {
    // SW primero, en el host (sin USB).
    let mut candidate = encrypted.to_vec();
    aes256_cbc_decrypt_sw(&mut candidate).map_err(sw_crypto_error)?;
    match verify_inner(&candidate) {
        InnerVerify::AtStart => return Ok((candidate, SeccfgAlgo::Sw)),
        InnerVerify::At0x850 => return Err(SeccfgV3Error::UnsupportedInnerLayout),
        InnerVerify::NoMatch => {}
    }
    // Variantes HW por el motor (orden de mtkclient).
    for algo in [SeccfgAlgo::HwV4, SeccfgAlgo::Hw, SeccfgAlgo::HwV3] {
        match hw(algo, encrypted)? {
            Some(decrypted) => match verify_inner(&decrypted) {
                InnerVerify::AtStart => return Ok((decrypted, algo)),
                InnerVerify::At0x850 => {
                    return Err(SeccfgV3Error::UnsupportedInnerLayout);
                }
                InnerVerify::NoMatch => continue,
            },
            None => continue,
        }
    }
    Err(SeccfgV3Error::InnerUnverified)
}

/// Detecta con qué algoritmo está cifrado el interior, en el
/// orden de mtkclient `SecCfgV3.parse`: SW (host), HwV4
/// (motor, init no-legacy), Hw (motor, legacy + XOR), HwV3
/// (motor, init legacy). Devuelve el interior descifrado y el
/// algoritmo. Si el interior solo verifica en 0x850 con
/// CUALQUIER algoritmo, se rechaza con
/// `UnsupportedInnerLayout` sin probar más (mtkclient se
/// niega igual). Los fallos de transporte o del motor se
/// propagan como errores Sej: nunca se tratan como "no es este
/// algoritmo" (como en V4). Sin sesión o sin `hw_code`, las
/// variantes HW se saltan y la detección termina en
/// `InnerUnverified`, como antes. El bucle HW vive en
/// `detect_inner_algorithm_with_hw`.
fn detect_inner_algorithm(
    session: Option<&mut DaSession>,
    encrypted: &[u8],
) -> Result<(Vec<u8>, SeccfgAlgo), SeccfgV3Error> {
    let mut session = session;
    let mut hw = |algo: SeccfgAlgo, data: &[u8]| -> Result<Option<Vec<u8>>, HwError> {
        let Some(session) = session.as_deref_mut() else {
            return Ok(None);
        };
        if session.hw_code.is_none() {
            return Ok(None);
        }
        let variant = algo
            .sej_variant()
            .ok_or(HwError::Sej(SejError::SessionRequired))?;
        let sej = Sej::for_session(session)?;
        let decrypted = sej.decrypt_multi(session, variant, data)?;
        Ok(Some(decrypted))
    };
    detect_inner_algorithm_with_hw(encrypted, &mut hw)
}

/// Como `decrypt_inner`, pero con la extensión SEJ (`sej_aes`)
/// en vez del motor por registros. SW se hace en el host; HW
/// va por la extensión. Sha no existe en V3.
fn decrypt_inner_with_transport(
    transport: &mut dyn SejAesTransport,
    algo: SeccfgAlgo,
    encrypted: &[u8],
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = TransportHwCryptOps { transport };
    let decrypted = decrypt_inner_with_hw(algo, encrypted, &mut |algo, data| {
        ops.decrypt_hw(algo, data)
    })?;
    check_sej_len(decrypted.len(), encrypted.len(), "encrypted")?;
    Ok(decrypted)
}

/// Inverso de `decrypt_inner_with_transport`: cifra el interior
/// con el mismo algoritmo con el que verificó.
fn encrypt_inner_with_transport(
    transport: &mut dyn SejAesTransport,
    algo: SeccfgAlgo,
    plain: &[u8],
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = TransportHwCryptOps { transport };
    let encrypted = encrypt_inner_with_hw(algo, plain, &mut |algo, data| {
        ops.encrypt_hw(algo, data)
    })?;
    check_sej_len(encrypted.len(), plain.len(), "plain")?;
    Ok(encrypted)
}

/// Como `detect_inner_algorithm`, pero con la extensión SEJ:
/// SW en el host primero, luego HwV4, Hw y HwV3 por la
/// extensión (orden de mtkclient `SecCfgV3.parse`). Un
/// algoritmo que la extensión no puede hacer
/// (`UnsupportedAlgo`, p. ej. Hw/HwV3 por XML) se salta y se
/// prueba el siguiente; cualquier otro fallo del transporte se
/// propaga como `Extension`. Si el interior solo verifica en
/// 0x850 con CUALQUIER algoritmo, se rechaza con
/// `UnsupportedInnerLayout` sin probar más (como en legacy).
/// El bucle HW vive en `detect_inner_algorithm_with_hw`.
fn detect_inner_algorithm_with_transport(
    transport: &mut dyn SejAesTransport,
    encrypted: &[u8],
) -> Result<(Vec<u8>, SeccfgAlgo), SeccfgV3Error> {
    let mut ops = TransportHwCryptOps { transport };
    detect_inner_algorithm_with_hw(encrypted, &mut |algo, data| {
        ops.decrypt_hw(algo, data)
    })
}

/// Núcleo de parseo V3 (P0-7): cabecera + detección del
/// interior con el paso que le den + campos. Los envoltorios
/// solo eligen la vía de detección (host, sesión o transporte).
fn parse_seccfg_v3_with_hw(
    data: &[u8],
    detect: &mut (dyn FnMut(&[u8]) -> Result<(Vec<u8>, SeccfgAlgo), SeccfgV3Error> + '_),
) -> Result<SeccfgV3, SeccfgV3Error> {
    let enc_len = parse_v3_header(data)?;
    let encrypted = data
        .get(SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN)
        .ok_or(SeccfgV3Error::TooShort(data.len()))?;
    let (inner, algo) = detect(encrypted)?;
    let fields = parse_inner_fields(&inner)?;
    Ok(SeccfgV3 {
        attr: fields.attr,
        status: fields.status,
        siu_status: fields.siu_status,
        enc_len,
        algo,
        raw: data.to_vec(),
    })
}

/// Como `parse_seccfg_v3_with_session`, pero verifica el
/// interior con la extensión SEJ (XFlash/XML) cuando SW no
/// cuadra. Es la vía que usan `read_seccfg_v3_xflash` y
/// `read_seccfg_v3_xml` en `sej_ext.rs`.
pub fn parse_seccfg_v3_with_transport(
    data: &[u8],
    transport: &mut dyn SejAesTransport,
) -> Result<SeccfgV3, SeccfgV3Error> {
    parse_seccfg_v3_with_hw(data, &mut |encrypted| {
        detect_inner_algorithm_with_transport(transport, encrypted)
    })
}

/// Parsea y valida un seccfg V3, y verifica su interior con el
/// algoritmo SW del host. Rechaza (error, sin escribir nada)
/// ante cabecera mala, versión distinta de 3, tamaño distinto
/// de 0x1860, datos truncados, interior que no verifica con SW,
/// status fuera de {CCCC, IIII} o attr desconocido. Un interior
/// HW (que necesita el motor del equipo) se rechaza aquí con
/// `InnerUnverified`: para verificarlo hace falta la sesión
/// (`parse_seccfg_v3_with_session`).
pub fn parse_seccfg_v3(data: &[u8]) -> Result<SeccfgV3, SeccfgV3Error> {
    let enc_len = parse_v3_header(data)?;
    let encrypted = data
        .get(SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN)
        .ok_or(SeccfgV3Error::TooShort(data.len()))?;
    let (inner, algo) = detect_inner_algorithm(None, encrypted)?;
    let fields = parse_inner_fields(&inner)?;
    Ok(SeccfgV3 {
        attr: fields.attr,
        status: fields.status,
        siu_status: fields.siu_status,
        enc_len,
        algo,
        raw: data.to_vec(),
    })
}

/// Como `parse_seccfg_v3`, pero verifica el interior también
/// con el motor SEJ del equipo (variantes Hw/HwV3/HwV4) cuando
/// SW no cuadra. Es la vía que usan `read_seccfg_v3` y
/// `write_seccfg_v3`: un seccfg HW verificado por el motor ya
/// se puede escribir por el camino guardado.
pub fn parse_seccfg_v3_with_session(
    session: &mut DaSession,
    data: &[u8],
) -> Result<SeccfgV3, SeccfgV3Error> {
    parse_seccfg_v3_with_hw(data, &mut |encrypted| {
        detect_inner_algorithm(Some(&mut *session), encrypted)
    })
}

/// Dónde está el seccfg en flash y cómo se llegó a esa dirección.
struct SeccfgV3Location {
    /// Byte offset en el área de usuario.
    address: u64,
    /// true si se resolvió por GPT (escribir por nombre),
    /// false si se usa la dirección explícita del llamador.
    via_gpt: bool,
    /// Bytes a leer: el tamaño de la partición (tope 0x1A00) o
    /// 0x1A00 con dirección explícita.
    read_len: usize,
}

/// Resuelve dónde está el seccfg: primero por GPT (nombre
/// "seccfg") y, si la GPT no está o no tiene la partición, por
/// la dirección explícita del llamador. Sin ninguna de las dos,
/// error (nunca se adivina una dirección).
fn locate_seccfg_v3(
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
) -> Result<SeccfgV3Location, SeccfgV3Error> {
    if let Some(table) = table {
        if let Ok((offset, size)) = resolve_partition(SECCFG_PARTITION_NAME, table) {
            let read_len = if size >= SECCFG_V3_READ_LEN as u64 {
                SECCFG_V3_READ_LEN
            } else {
                size as usize
            };
            return Ok(SeccfgV3Location {
                address: offset,
                via_gpt: true,
                read_len,
            });
        }
    }
    match explicit_address {
        Some(address) => Ok(SeccfgV3Location {
            address,
            via_gpt: false,
            read_len: SECCFG_V3_READ_LEN,
        }),
        None => {
            if table.is_some() {
                Err(SeccfgV3Error::PartitionNotFound(
                    SECCFG_PARTITION_NAME.to_string(),
                ))
            } else {
                Err(SeccfgV3Error::NoAddress)
            }
        }
    }
}

/// Lee el seccfg V3 actual del equipo a través de la DA y lo
/// parsea + verifica (con el host y, si hace falta, con el
/// motor SEJ: un interior HW verificado por el motor también se
/// acepta). La partición se resuelve por GPT (nombre "seccfg");
/// si la GPT no está o no tiene la partición, solo se usa la
/// dirección explícita que dé el llamador. La sesión debe estar
/// en la partición de usuario (la de por defecto tras
/// `boot_to_da2`): `read_flash` lee de `storage`/`part` de la
/// sesión.
pub fn read_seccfg_v3(
    session: &mut DaSession,
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
) -> Result<SeccfgV3, SeccfgV3Error> {
    let location = locate_seccfg_v3(table, explicit_address)?;
    if location.read_len < SECCFG_V3_SIZE {
        return Err(SeccfgV3Error::TooShort(location.read_len));
    }
    let address = u32::try_from(location.address)
        .map_err(|_| SeccfgV3Error::AddressOutOfRange(location.address))?;
    let length = u32::try_from(location.read_len)
        .map_err(|_| SeccfgV3Error::AddressOutOfRange(location.address))?;
    let bytes = session.read_flash(address, length)?;
    parse_seccfg_v3_with_session(session, &bytes)
}

/// Construye los bytes nuevos del seccfg V3 a partir del
/// actual: aplica las reglas de no-op y de transición de
/// mtkclient `create`, cambia solo `seccfg_attr` (en el
/// interior) y `seccfg_enc_len` (en la cabecera), re-cifra el
/// interior con el MISMO algoritmo que verificó el actual,
/// rellena con ceros a 0x1A00 y verifica los bytes
/// reconstruidos ANTES de devolverlos (descifrar + verify +
/// campos): si no cuadran, no se escriben. `session` es None
/// en el camino puro (solo SW) y Some en el camino con sesión
/// (también HW, con el motor SEJ del equipo; en dry-run esa
/// verificación corre en vivo porque el motor es volátil).
/// Núcleo de construcción V3 (P0-7): aplica las reglas de
/// no-op y de transición de mtkclient `create`, cambia solo
/// `seccfg_attr` (en el interior) y `seccfg_enc_len` (en la
/// cabecera), re-cifra el interior con el mismo algoritmo que
/// verificó el actual, y lo verifica ANTES de devolver los
/// bytes. El descifrado/cifrado HW va por `ops` (un solo
/// objeto con los dos pasos: dos closures `HwCrypt` no pueden
/// compartir el `&mut` sesión o transporte); la verificación
/// reusa el mismo paso HW a través del núcleo de parseo. Los
/// chequeos de longitud tras descifrar/cifrar son los de los
/// envoltorios de transporte (la vía sesión preserva la
/// longitud por construcción, así que ahí son vacuos).
fn build_seccfg_v3_bytes_with_hw(
    current: &SeccfgV3,
    desired: SeccfgLockState,
    ops: &mut (dyn HwCryptOps + '_),
) -> Result<Vec<u8>, SeccfgV3Error> {
    // No-op (mtkclient `create`): si ya está en el estado
    // deseado, se devuelven los bytes actuales tal cual (el
    // escritor no escribe nada cuando los bytes son idénticos).
    if current.matches(desired) {
        return Ok(current.raw.clone());
    }
    // Transiciones permitidas (mtkclient `create`): bloquear
    // solo desde UNLOCK; desbloquear desde cualquier attr
    // conocido que no sea UNLOCK.
    match desired {
        SeccfgLockState::Locked => {
            if current.attr != SeccfgV3Attr::Unlock {
                return Err(SeccfgV3Error::InvalidTransition {
                    attr: current.attr,
                    desired,
                });
            }
        }
        SeccfgLockState::Unlocked => {
            if matches!(current.attr, SeccfgV3Attr::Unknown(_)) {
                return Err(SeccfgV3Error::InvalidTransition {
                    attr: current.attr,
                    desired,
                });
            }
        }
    }
    if current.raw.len() < SECCFG_V3_SIZE {
        return Err(SeccfgV3Error::TooShort(current.raw.len()));
    }
    let (desired_attr, new_enc_len) = match desired {
        SeccfgLockState::Locked => (SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED),
        SeccfgLockState::Unlocked => (SECCFG_V3_ATTR_UNLOCK, SECCFG_V3_ENC_LEN_UNLOCKED),
    };
    // Partir de los primeros 0x1860 bytes actuales: se conservan
    // info_header, magias, sw_sec_lock_try/done, page_size/count
    // y todo el interior salvo el attr.
    let mut bytes = current.raw[..SECCFG_V3_SIZE].to_vec();
    let encrypted =
        bytes[SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN].to_vec();
    let mut inner = decrypt_inner_with_hw(current.algo, &encrypted, &mut |algo, data| {
        ops.decrypt_hw(algo, data)
    })?;
    check_sej_len(inner.len(), encrypted.len(), "encrypted")?;
    inner[SECCFG_V3_INNER_ATTR_OFFSET..SECCFG_V3_INNER_ATTR_OFFSET + 4]
        .copy_from_slice(&desired_attr.to_le_bytes());
    let reencrypted = encrypt_inner_with_hw(current.algo, &inner, &mut |algo, data| {
        ops.encrypt_hw(algo, data)
    })?;
    check_sej_len(reencrypted.len(), inner.len(), "plain")?;
    bytes[SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN]
        .copy_from_slice(&reencrypted);
    bytes[SECCFG_V3_ENC_LEN_OFFSET..SECCFG_V3_ENC_LEN_OFFSET + 4]
        .copy_from_slice(&new_enc_len.to_le_bytes());
    // Relleno con ceros a múltiplo de 0x200 (mtkclient `create`).
    bytes.resize(SECCFG_V3_PADDED_LEN, 0);
    // Verificar los bytes reconstruidos antes de devolverlos
    // (con el motor si es HW): si no cuadran, no se escriben.
    // La etiqueta del algoritmo puede cambiar en la
    // re-detección (en los SoCs con legacy forzado, V3 y V4 son
    // el mismo init y decide el orden de detección); lo que
    // manda es que los bytes lleven el estado deseado.
    let check = parse_seccfg_v3_with_hw(&bytes, &mut |encrypted| {
        detect_inner_algorithm_with_hw(encrypted, &mut |algo, data| {
            ops.decrypt_hw(algo, data)
        })
    })?;
    if check.attr.value() != desired_attr || check.enc_len != new_enc_len {
        return Err(SeccfgV3Error::InnerUnverified);
    }
    Ok(bytes)
}

/// Construye los bytes nuevos del seccfg V3 a partir del
/// actual, sin tráfico USB: cambia solo attr + enc_len y
/// re-cifra el interior con el mismo algoritmo que verificó el
/// actual, y lo verifica ANTES de devolver los bytes. Solo
/// cubre SW (host): un seccfg con algoritmo HW devuelve error
/// `SessionRequired`, porque el interior HW solo lo puede
/// re-cifrar el motor del equipo
/// (`build_seccfg_v3_bytes_with_session`).
pub fn build_seccfg_v3_bytes(
    current: &SeccfgV3,
    desired: SeccfgLockState,
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = SessionV3HwCryptOps { session: None };
    build_seccfg_v3_bytes_with_hw(current, desired, &mut ops)
}

/// Como `build_seccfg_v3_bytes`, pero con la sesión: un seccfg
/// con algoritmo HW re-cifra el interior con el motor SEJ del
/// equipo y lo verifica con el mismo motor antes de devolver
/// los bytes. En dry-run la verificación SEJ corre en vivo (el
/// motor es volátil, no escribe flash): es lo que permite
/// validar el plan antes de la escritura real.
pub fn build_seccfg_v3_bytes_with_session(
    session: &mut DaSession,
    current: &SeccfgV3,
    desired: SeccfgLockState,
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = SessionV3HwCryptOps {
        session: Some(session),
    };
    build_seccfg_v3_bytes_with_hw(current, desired, &mut ops)
}

/// Como `build_seccfg_v3_bytes_with_session`, pero con la
/// extensión SEJ (`sej_aes`) en vez del motor por registros:
/// un seccfg con algoritmo HW re-cifra el interior por la
/// extensión y lo verifica por la misma vía antes de devolver
/// los bytes. En dry-run la verificación por extensión corre
/// en vivo (el motor es volátil, no escribe flash): es lo que
/// permite validar el plan antes de la escritura real.
/// Las reglas de no-op y de transición son las mismas del
/// núcleo `build_seccfg_v3_bytes_with_hw`.
pub fn build_seccfg_v3_bytes_with_transport(
    transport: &mut dyn SejAesTransport,
    current: &SeccfgV3,
    desired: SeccfgLockState,
) -> Result<Vec<u8>, SeccfgV3Error> {
    let mut ops = TransportHwCryptOps { transport };
    build_seccfg_v3_bytes_with_hw(current, desired, &mut ops)
}

/// Escribe los bytes del seccfg V3 por el camino que
/// corresponda: por nombre (GPT) o por dirección cruda
/// (explícita). Ambas vías pasan por `write_partition` /
/// `write_flash`, así que se aplican la guarda de dry-run del
/// punto 9, los límites del punto 7 y el readback.
fn write_seccfg_v3_bytes(
    session: &mut DaSession,
    table: Option<&GptTable>,
    location: &SeccfgV3Location,
    data: &[u8],
) -> Result<(), SeccfgV3Error> {
    if location.via_gpt {
        if let Some(table) = table {
            return session
                .write_partition(SECCFG_PARTITION_NAME, table, data)
                .map_err(SeccfgV3Error::from);
        }
    }
    let address = u32::try_from(location.address)
        .map_err(|_| SeccfgV3Error::AddressOutOfRange(location.address))?;
    session
        .write_flash(address, data)
        .map_err(SeccfgV3Error::from)
}

/// Resultado de `write_seccfg_v3`.
#[derive(Clone, Debug)]
pub struct SeccfgV3WriteReport {
    /// true si los bytes nuevos eran idénticos a los actuales:
    /// no se escribió nada (guarda de no-op).
    pub already_in_state: bool,
    /// true si el dry-run estaba activado: se validó y se anotó
    /// en el plan, sin escribir nada.
    pub dry_run: bool,
    /// Algoritmo con el que se verificó y re-cifró el interior.
    pub algo: SeccfgAlgo,
    /// Estado de bloqueo que tenía el equipo.
    pub previous_attr: SeccfgV3Attr,
    /// Estado de bloqueo pedido.
    pub desired: SeccfgLockState,
    /// Dirección en flash donde está el seccfg.
    pub address: u64,
}

impl SeccfgV3WriteReport {
    /// Resumen en texto plano (para el log y el plan).
    pub fn display(&self) -> String {
        if self.already_in_state {
            return format!(
                "seccfg V3 already in desired state ({}, algo {}, at 0x{:x}): nothing written",
                self.desired.display(),
                self.algo.display(),
                self.address
            );
        }
        if self.dry_run {
            return format!(
                "seccfg V3 write planned (dry-run, not written): {} -> {} (algo {}, at 0x{:x})",
                self.previous_attr.display(),
                self.desired.display(),
                self.algo.display(),
                self.address
            );
        }
        format!(
            "seccfg V3 written and verified: {} -> {} (algo {}, at 0x{:x})",
            self.previous_attr.display(),
            self.desired.display(),
            self.algo.display(),
            self.address
        )
    }
}

/// Escribe el estado de bloqueo deseado en la partición seccfg
/// del equipo (formato V3), con todas las defensas del §13.6:
///   1. Lee y verifica el seccfg actual (nunca se escribe sobre
///      un seccfg no verificado; con sesión se prueban también
///      las variantes HW por el motor SEJ).
///   2. Construye los bytes nuevos y los verifica sin escribir
///      flash (con el motor SEJ si el interior es HW; en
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
pub fn write_seccfg_v3(
    session: &mut DaSession,
    desired: SeccfgLockState,
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
) -> Result<SeccfgV3WriteReport, SeccfgV3Error> {
    // 1. Leer y verificar el seccfg actual.
    let location = locate_seccfg_v3(table, explicit_address)?;
    let current = read_seccfg_v3(session, table, explicit_address)?;
    // 2. Construir y verificar los bytes nuevos (con el motor
    //    SEJ si el interior es HW; sin escribir flash).
    let new_bytes = build_seccfg_v3_bytes_with_session(session, &current, desired)?;
    // 3. Guarda de no-op: bytes idénticos, no se escribe nada.
    if new_bytes.as_slice() == current.raw.as_slice() {
        return Ok(SeccfgV3WriteReport {
            already_in_state: true,
            dry_run: false,
            algo: current.algo,
            previous_attr: current.attr,
            desired,
            address: location.address,
        });
    }
    // 4. Dry-run: la escritura anota el plan y vuelve sin
    //    escribir (y sin readback: los bytes viejos no
    //    coincidirían con los nuevos).
    if session.dry_run().is_enabled() {
        write_seccfg_v3_bytes(session, table, &location, &new_bytes)?;
        return Ok(SeccfgV3WriteReport {
            already_in_state: false,
            dry_run: true,
            algo: current.algo,
            previous_attr: current.attr,
            desired,
            address: location.address,
        });
    }
    // 5. Escritura real.
    write_seccfg_v3_bytes(session, table, &location, &new_bytes)?;
    // 6. Relectura + re-verificación (interior y bytes). Si la
    //    relectura misma falla (interior que no verifica, error
    //    de transporte), también se intenta restaurar: lo que hay
    //    en flash puede no ser lo que se quería escribir.
    let back = match read_seccfg_v3(session, table, explicit_address) {
        Ok(back) => back,
        Err(error) => {
            let restore = write_seccfg_v3_bytes(session, table, &location, &current.raw);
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
    // Igualdad completa: una relectura corta que sea prefijo
    // de los bytes nuevos NO es un readback válido.
    if back.raw.as_slice() != new_bytes.as_slice() {
        // Restaurar los bytes originales antes de dar el error:
        // dejar un seccfg a medias es peor que fallar.
        let restore = write_seccfg_v3_bytes(session, table, &location, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                "readback of {} bytes at 0x{:x} differs from written data; original bytes restored",
                back.raw.len(),
                location.address
            )),
            Err(error) => SeccfgV3Error::RestoreFailed(format!(
                "readback of {} bytes at 0x{:x} differs from written data; restore also failed: {error}",
                back.raw.len(),
                location.address
            )),
        });
    }
    Ok(SeccfgV3WriteReport {
        already_in_state: false,
        dry_run: false,
        algo: current.algo,
        previous_attr: current.attr,
        desired,
        address: location.address,
    })
}

/// Resultado de `restore_seccfg_v3`.
#[derive(Clone, Debug)]
pub struct SeccfgV3RestoreReport {
    /// true si los bytes del backup ya eran los del equipo:
    /// no se escribió nada.
    pub already_in_state: bool,
    /// true si el dry-run estaba activado: se validó y se
    /// anotó en el plan, sin escribir nada.
    pub dry_run: bool,
    /// Algoritmo con el que verificó el interior restaurado.
    pub algo: SeccfgAlgo,
    /// Estado de bloqueo que tenía el equipo antes de
    /// restaurar.
    pub previous_attr: SeccfgV3Attr,
    /// Estado de bloqueo del backup restaurado.
    pub restored_attr: SeccfgV3Attr,
    /// Dirección en flash donde está el seccfg.
    pub address: u64,
}

impl SeccfgV3RestoreReport {
    /// Resumen en texto plano (para el log y el plan).
    pub fn display(&self) -> String {
        if self.already_in_state {
            return format!(
                "seccfg V3 backup already matches the device (attr {}, algo {}, at 0x{:x}): nothing written",
                self.restored_attr.display(),
                self.algo.display(),
                self.address
            );
        }
        if self.dry_run {
            return format!(
                "seccfg V3 restore planned (dry-run, not written): {} -> {} (algo {}, at 0x{:x})",
                self.previous_attr.display(),
                self.restored_attr.display(),
                self.algo.display(),
                self.address
            );
        }
        format!(
            "seccfg V3 restored from backup and verified: {} -> {} (algo {}, at 0x{:x})",
            self.previous_attr.display(),
            self.restored_attr.display(),
            self.algo.display(),
            self.address
        )
    }
}

/// Restaura un seccfg V3 desde unos bytes de backup
/// (guardados con save_seccfg_backup): los bytes del backup
/// son autoritativos, NO se re-cifra el interior — se
/// escriben tal cual. Mismas defensas que restore_seccfg
/// (V4): el backup tiene que ser un V3 de 0x1A00 bytes y
/// verificar con la sesión (host + motor SEJ si el interior
/// es HW); no-op si ya coincide; dry-run solo valida y anota;
/// tras escribir, readback + restauración de los bytes
/// originales si difiere.
pub fn restore_seccfg_v3(
    session: &mut DaSession,
    table: Option<&GptTable>,
    explicit_address: Option<u64>,
    backup_bytes: &[u8],
) -> Result<SeccfgV3RestoreReport, SeccfgV3Error> {
    // 1. Longitud y verificación del backup (con la sesión:
    //    un interior HW también verifica por el motor SEJ).
    if backup_bytes.len() != SECCFG_V3_READ_LEN {
        return Err(SeccfgV3Error::InvalidBackup(format!(
            "seccfg V3 backup must be {SECCFG_V3_READ_LEN:#x} bytes, got {:#x}",
            backup_bytes.len()
        )));
    }
    let backup = parse_seccfg_v3_with_session(session, backup_bytes).map_err(|error| {
        match error {
            SeccfgV3Error::InnerUnverified => SeccfgV3Error::InvalidBackup(
                "seccfg V3 backup inner data does not verify (it may be corrupt or use an unsupported encryption variant); refusing to restore".to_string(),
            ),
            other => other,
        }
    })?;
    // 2. Leer y verificar el seccfg actual.
    let location = locate_seccfg_v3(table, explicit_address)?;
    let current = read_seccfg_v3(session, table, explicit_address)?;
    // 3. Guarda de no-op: bytes idénticos, no se escribe nada.
    if backup_bytes == current.raw.as_slice() {
        return Ok(SeccfgV3RestoreReport {
            already_in_state: true,
            dry_run: false,
            algo: backup.algo,
            previous_attr: current.attr,
            restored_attr: backup.attr,
            address: location.address,
        });
    }
    // 4. Dry-run: la escritura anota el plan y vuelve sin
    //    escribir (y sin readback).
    if session.dry_run().is_enabled() {
        write_seccfg_v3_bytes(session, table, &location, backup_bytes)?;
        return Ok(SeccfgV3RestoreReport {
            already_in_state: false,
            dry_run: true,
            algo: backup.algo,
            previous_attr: current.attr,
            restored_attr: backup.attr,
            address: location.address,
        });
    }
    // 5. Escritura real (bytes del backup, sin re-cifrar: son
    //    autoritativos).
    write_seccfg_v3_bytes(session, table, &location, backup_bytes)?;
    // 6. Relectura + re-verificación (interior y bytes). Si la
    //    relectura misma falla, también se intenta restaurar.
    let back = match read_seccfg_v3(session, table, explicit_address) {
        Ok(back) => back,
        Err(error) => {
            let restore = write_seccfg_v3_bytes(session, table, &location, &current.raw);
            return Err(match restore {
                Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                    "readback after restore could not be verified ({error}); original bytes restored",
                )),
                Err(restore_error) => SeccfgV3Error::RestoreFailed(format!(
                    "readback after restore could not be verified ({error}); restore also failed: {restore_error}",
                )),
            });
        }
    };
    // Igualdad completa: una relectura corta que sea prefijo
    // de los bytes del backup NO es un readback válido.
    if back.raw.as_slice() != backup_bytes {
        let restore = write_seccfg_v3_bytes(session, table, &location, &current.raw);
        return Err(match restore {
            Ok(()) => SeccfgV3Error::ReadbackMismatch(format!(
                "readback of {} bytes at 0x{:x} differs from backup bytes; original bytes restored",
                back.raw.len(),
                location.address
            )),
            Err(error) => SeccfgV3Error::RestoreFailed(format!(
                "readback of {} bytes at 0x{:x} differs from backup bytes; restore also failed: {error}",
                back.raw.len(),
                location.address
            )),
        });
    }
    Ok(SeccfgV3RestoreReport {
        already_in_state: false,
        dry_run: false,
        algo: backup.algo,
        previous_attr: current.attr,
        restored_attr: backup.attr,
        address: location.address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Construye un seccfg V3 sintético válido con el algoritmo
    /// SW (interior cifrado con AES-256-CBC, clave fija). El
    /// interior en claro lleva "IIII" en los primeros 4 bytes,
    /// status CCCC, el attr pedido y "XXXX" en 0x850 (para que
    /// un interior corrupto dé `InnerUnverified` y no el
    /// layout alternativo de 0x850); el resto, ceros.
    fn synthetic_sw_seccfg_v3_inner(
        first4: &[u8; 4],
        at850: &[u8; 4],
        status: u32,
        attr: u32,
    ) -> Option<Vec<u8>> {
        let mut inner = vec![0u8; SECCFG_V3_DATA_LEN];
        inner[0..4].copy_from_slice(first4);
        inner[SECCFG_V3_INNER_STATUS_OFFSET..SECCFG_V3_INNER_STATUS_OFFSET + 4]
            .copy_from_slice(&status.to_le_bytes());
        inner[SECCFG_V3_INNER_ATTR_OFFSET..SECCFG_V3_INNER_ATTR_OFFSET + 4]
            .copy_from_slice(&attr.to_le_bytes());
        inner[SECCFG_V3_VERIFY_ALT_OFFSET..SECCFG_V3_VERIFY_ALT_OFFSET + 4].copy_from_slice(at850);
        aes256_cbc_encrypt_sw(&mut inner).ok()?;
        Some(inner)
    }

    /// Seccfg V3 sintético válido con el algoritmo SW, attr y
    /// enc_len dados (0x1A00 bytes: estructura + relleno).
    fn synthetic_sw_seccfg_v3(attr: u32, enc_len: u32) -> Option<Vec<u8>> {
        let inner =
            synthetic_sw_seccfg_v3_inner(b"IIII", b"XXXX", SECCFG_V3_STATUS_COMPLETE, attr)?;
        let mut data = vec![0u8; SECCFG_V3_PADDED_LEN];
        data[..16].copy_from_slice(SECCFG_V3_INFO_HEADER);
        data[SECCFG_V3_MAGIC_OFFSET..SECCFG_V3_MAGIC_OFFSET + 4]
            .copy_from_slice(&SECCFG_V3_MAGIC.to_le_bytes());
        data[SECCFG_V3_VERSION_OFFSET..SECCFG_V3_VERSION_OFFSET + 4]
            .copy_from_slice(&SECCFG_V3_VERSION.to_le_bytes());
        data[SECCFG_V3_SIZE_OFFSET..SECCFG_V3_SIZE_OFFSET + 4]
            .copy_from_slice(&(SECCFG_V3_SIZE as u32).to_le_bytes());
        data[SECCFG_V3_ENC_LEN_OFFSET..SECCFG_V3_ENC_LEN_OFFSET + 4]
            .copy_from_slice(&enc_len.to_le_bytes());
        data[SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN]
            .copy_from_slice(&inner);
        data[SECCFG_V3_END_FLAG_OFFSET..SECCFG_V3_END_FLAG_OFFSET + 4]
            .copy_from_slice(&SECCFG_V3_END_MAGIC.to_le_bytes());
        Some(data)
    }

    /// Seccfg V3 sintético válido con el algoritmo SW; el test
    /// falla si no se puede construir (el `assert!` va antes,
    /// así que el `unwrap_or_default` nunca ve un `None`).
    fn synthetic_sw_seccfg_v3_or_fail(attr: u32, enc_len: u32) -> Vec<u8> {
        let data = synthetic_sw_seccfg_v3(attr, enc_len);
        assert!(data.is_some(), "synthetic SW V3 seccfg must build");
        data.unwrap_or_default()
    }

    #[test]
    fn parse_accepts_sw_locked_and_unlocked() {
        let locked = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        assert!(locked.is_some(), "synthetic SW V3 seccfg must build");
        let parsed = locked.as_ref().and_then(|data| parse_seccfg_v3(data).ok());
        assert!(parsed.is_some(), "synthetic SW V3 seccfg must parse");
        assert_eq!(parsed.as_ref().map(|s| s.algo), Some(SeccfgAlgo::Sw));
        assert_eq!(parsed.as_ref().map(|s| s.attr), Some(SeccfgV3Attr::Default));
        assert_eq!(
            parsed.as_ref().map(|s| s.status),
            Some(SeccfgV3Status::Complete)
        );
        assert_eq!(
            parsed.as_ref().map(|s| s.enc_len),
            Some(SECCFG_V3_ENC_LEN_LOCKED)
        );
        assert_eq!(parsed.as_ref().map(|s| s.attr.is_locked()), Some(true));
        assert_eq!(
            parsed.as_ref().map(|s| s.matches(SeccfgLockState::Locked)),
            Some(true)
        );
        assert_eq!(
            parsed
                .as_ref()
                .map(|s| s.matches(SeccfgLockState::Unlocked)),
            Some(false)
        );
        let unlocked = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_UNLOCK, SECCFG_V3_ENC_LEN_UNLOCKED);
        assert!(unlocked.is_some(), "synthetic SW V3 seccfg must build");
        let parsed = unlocked
            .as_ref()
            .and_then(|data| parse_seccfg_v3(data).ok());
        assert_eq!(parsed.as_ref().map(|s| s.attr), Some(SeccfgV3Attr::Unlock));
        assert_eq!(
            parsed.as_ref().map(|s| s.enc_len),
            Some(SECCFG_V3_ENC_LEN_UNLOCKED)
        );
        assert_eq!(
            parsed
                .as_ref()
                .map(|s| s.matches(SeccfgLockState::Unlocked)),
            Some(true)
        );
    }

    #[test]
    fn parse_rejects_bad_header_version_size() {
        let mut bad_header =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        bad_header[0] = b'X';
        assert!(matches!(
            parse_seccfg_v3(&bad_header),
            Err(SeccfgV3Error::BadHeader)
        ));
        let mut bad_version =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        bad_version[SECCFG_V3_VERSION_OFFSET] = 4;
        assert!(matches!(
            parse_seccfg_v3(&bad_version),
            Err(SeccfgV3Error::UnsupportedVersion(4))
        ));
        let mut bad_size =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        bad_size[SECCFG_V3_SIZE_OFFSET] = 0x61;
        bad_size[SECCFG_V3_SIZE_OFFSET + 1] = 0x18;
        assert!(matches!(
            parse_seccfg_v3(&bad_size),
            Err(SeccfgV3Error::BadSize(0x1861))
        ));
        let mut bad_magic =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        bad_magic[SECCFG_V3_END_FLAG_OFFSET] ^= 0xFF;
        assert!(matches!(
            parse_seccfg_v3(&bad_magic),
            Err(SeccfgV3Error::BadMagic { .. })
        ));
        assert!(matches!(
            parse_seccfg_v3(&[0u8; 0x185F]),
            Err(SeccfgV3Error::TooShort(0x185F))
        ));
    }

    #[test]
    fn parse_rejects_unverifiable_inner_and_bad_fields() {
        // Un byte cambiado en el primer bloque cifrado: el
        // interior descifrado no verifica con SW (y no hay
        // sesión para probar HW).
        let mut corrupted =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        corrupted[SECCFG_V3_DATA_OFFSET] ^= 0xFF;
        assert!(matches!(
            parse_seccfg_v3(&corrupted),
            Err(SeccfgV3Error::InnerUnverified)
        ));
        // Status fuera de {CCCC, IIII}.
        let inner =
            synthetic_sw_seccfg_v3_inner(b"IIII", b"XXXX", 0x12345678, SECCFG_V3_ATTR_DEFAULT);
        assert!(inner.is_some(), "synthetic inner must build");
        let mut data =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        if let Some(inner) = inner {
            data[SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN]
                .copy_from_slice(&inner);
        }
        assert!(matches!(
            parse_seccfg_v3(&data),
            Err(SeccfgV3Error::BadStatus(0x12345678))
        ));
        // Attr desconocido.
        let inner =
            synthetic_sw_seccfg_v3_inner(b"IIII", b"XXXX", SECCFG_V3_STATUS_COMPLETE, 0x9999);
        assert!(inner.is_some(), "synthetic inner must build");
        let mut data =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        if let Some(inner) = inner {
            data[SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN]
                .copy_from_slice(&inner);
        }
        assert!(matches!(
            parse_seccfg_v3(&data),
            Err(SeccfgV3Error::BadAttr(0x9999))
        ));
    }

    #[test]
    fn parse_rejects_alt_offset_layout() {
        // Interior con "XXXX" al inicio y "CCCC" en 0x850: el
        // layout alternativo no soportado (mtkclient pide
        // reportarlo y se niega).
        let inner = synthetic_sw_seccfg_v3_inner(
            b"XXXX",
            b"CCCC",
            SECCFG_V3_STATUS_COMPLETE,
            SECCFG_V3_ATTR_DEFAULT,
        );
        assert!(inner.is_some(), "synthetic inner must build");
        let mut data =
            synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        if let Some(inner) = inner {
            data[SECCFG_V3_DATA_OFFSET..SECCFG_V3_DATA_OFFSET + SECCFG_V3_DATA_LEN]
                .copy_from_slice(&inner);
        }
        assert!(matches!(
            parse_seccfg_v3(&data),
            Err(SeccfgV3Error::UnsupportedInnerLayout)
        ));
    }

    #[test]
    fn verify_inner_markers_directly() {
        let mut inner = vec![0u8; SECCFG_V3_DATA_LEN];
        inner[0..4].copy_from_slice(b"IIII");
        assert_eq!(verify_inner(&inner), InnerVerify::AtStart);
        inner[0..4].copy_from_slice(b"CCCC");
        assert_eq!(verify_inner(&inner), InnerVerify::AtStart);
        inner[0..4].copy_from_slice(&[0u8; 4]);
        assert_eq!(verify_inner(&inner), InnerVerify::AtStart);
        inner[0..4].copy_from_slice(b"XXXX");
        inner[SECCFG_V3_VERIFY_ALT_OFFSET..SECCFG_V3_VERIFY_ALT_OFFSET + 4]
            .copy_from_slice(b"CCCC");
        assert_eq!(verify_inner(&inner), InnerVerify::At0x850);
        inner[SECCFG_V3_VERIFY_ALT_OFFSET..SECCFG_V3_VERIFY_ALT_OFFSET + 4]
            .copy_from_slice(b"XXXX");
        assert_eq!(verify_inner(&inner), InnerVerify::NoMatch);
    }

    #[test]
    fn build_lock_unlock_roundtrips() {
        let current = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED)
            .and_then(|data| parse_seccfg_v3(&data).ok());
        assert!(current.is_some(), "synthetic SW V3 seccfg must parse");
        // Desbloquear: cambia attr y enc_len, el resto se
        // conserva (status, siu_status, cabecera salvo enc_len).
        let unlocked = current
            .as_ref()
            .and_then(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Unlocked).ok());
        assert!(unlocked.is_some(), "unlock must build");
        assert_eq!(
            unlocked.as_ref().map(|b| b.len()),
            Some(SECCFG_V3_PADDED_LEN)
        );
        assert_ne!(unlocked, current.as_ref().map(|c| c.raw.clone()));
        // Relleno con ceros tras la estructura.
        assert_eq!(
            unlocked.as_ref().map(|b| &b[SECCFG_V3_SIZE..]),
            Some(&vec![0u8; SECCFG_V3_PADDED_LEN - SECCFG_V3_SIZE][..])
        );
        let reparsed = unlocked
            .as_ref()
            .and_then(|bytes| parse_seccfg_v3(bytes).ok());
        assert_eq!(
            reparsed.as_ref().map(|s| s.attr),
            Some(SeccfgV3Attr::Unlock)
        );
        assert_eq!(
            reparsed.as_ref().map(|s| s.enc_len),
            Some(SECCFG_V3_ENC_LEN_UNLOCKED)
        );
        assert_eq!(reparsed.as_ref().map(|s| s.algo), Some(SeccfgAlgo::Sw));
        assert_eq!(
            reparsed.as_ref().map(|s| s.status),
            Some(SeccfgV3Status::Complete)
        );
        assert_eq!(reparsed.as_ref().map(|s| s.siu_status), Some(0));
        // Volver a bloquear: attr DEFAULT y enc_len de bloqueado.
        let relocked = reparsed
            .as_ref()
            .and_then(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Locked).ok());
        let reparsed = relocked
            .as_ref()
            .and_then(|bytes| parse_seccfg_v3(bytes).ok());
        assert_eq!(
            reparsed.as_ref().map(|s| s.attr),
            Some(SeccfgV3Attr::Default)
        );
        assert_eq!(
            reparsed.as_ref().map(|s| s.enc_len),
            Some(SECCFG_V3_ENC_LEN_LOCKED)
        );
    }

    #[test]
    fn build_same_state_is_noop() {
        let current = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_UNLOCK, SECCFG_V3_ENC_LEN_UNLOCKED)
            .and_then(|data| parse_seccfg_v3(&data).ok());
        assert!(current.is_some(), "synthetic SW V3 seccfg must parse");
        // Desbloquear un equipo ya desbloqueado: bytes idénticos.
        let same = current
            .as_ref()
            .and_then(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Unlocked).ok());
        assert_eq!(same, current.as_ref().map(|c| c.raw.clone()));
        let current = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED)
            .and_then(|data| parse_seccfg_v3(&data).ok());
        assert!(current.is_some(), "synthetic SW V3 seccfg must parse");
        // Bloquear un equipo ya bloqueado (attr DEFAULT): igual.
        let same = current
            .as_ref()
            .and_then(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Locked).ok());
        assert_eq!(same, current.as_ref().map(|c| c.raw.clone()));
        // Attr LOCK también cuenta como ya bloqueado.
        let current = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_LOCK, SECCFG_V3_ENC_LEN_LOCKED)
            .and_then(|data| parse_seccfg_v3(&data).ok());
        assert!(current.is_some(), "synthetic SW V3 seccfg must parse");
        let same = current
            .as_ref()
            .and_then(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Locked).ok());
        assert_eq!(same, current.as_ref().map(|c| c.raw.clone()));
    }

    #[test]
    fn build_lock_from_verified_or_custom_is_invalid_transition() {
        for attr in [
            SECCFG_V3_ATTR_VERIFIED,
            SECCFG_V3_ATTR_CUSTOM,
            SECCFG_V3_ATTR_MP_DEFAULT,
        ] {
            let current = synthetic_sw_seccfg_v3(attr, SECCFG_V3_ENC_LEN_LOCKED)
                .and_then(|data| parse_seccfg_v3(&data).ok());
            assert!(current.is_some(), "synthetic SW V3 seccfg must parse");
            // Bloquear desde VERIFIED/CUSTOM/MP_DEFAULT: error.
            let result = current
                .as_ref()
                .map(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Locked));
            assert!(
                matches!(result, Some(Err(SeccfgV3Error::InvalidTransition { .. }))),
                "lock from attr 0x{attr:08x} must be an invalid transition"
            );
            // Desbloquear desde ahí sí está permitido.
            let unlocked = current
                .as_ref()
                .and_then(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Unlocked).ok());
            let reparsed = unlocked
                .as_ref()
                .and_then(|bytes| parse_seccfg_v3(bytes).ok());
            assert_eq!(
                reparsed.as_ref().map(|s| s.attr),
                Some(SeccfgV3Attr::Unlock),
                "unlock from attr 0x{attr:08x} must work"
            );
        }
    }

    #[test]
    fn build_rejects_hw_without_session() {
        // Un seccfg con algoritmo HW no se puede construir sin
        // la sesión: el interior HW solo lo re-cifra el motor
        // del equipo. El camino puro devuelve SessionRequired,
        // no un interior inventado.
        let mut current = synthetic_sw_seccfg_v3(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED)
            .and_then(|data| parse_seccfg_v3(&data).ok());
        assert!(current.is_some(), "synthetic SW V3 seccfg must parse");
        if let Some(seccfg) = current.as_mut() {
            seccfg.algo = SeccfgAlgo::HwV4;
        }
        let result = current
            .as_ref()
            .map(|c| build_seccfg_v3_bytes(c, SeccfgLockState::Unlocked));
        assert!(matches!(
            result,
            Some(Err(SeccfgV3Error::Sej(SejError::SessionRequired)))
        ));
    }

    #[test]
    fn detect_seccfg_format_works() {
        let v3 = synthetic_sw_seccfg_v3_or_fail(SECCFG_V3_ATTR_DEFAULT, SECCFG_V3_ENC_LEN_LOCKED);
        assert_eq!(detect_seccfg_format(&v3), SecCfgFormat::V3);
        assert_eq!(detect_seccfg_format(b"AND_SECCFG_v"), SecCfgFormat::V3);
        let mut v4 = [0u8; 0x200];
        v4[0..4].copy_from_slice(&SECCFG_V3_MAGIC.to_le_bytes());
        assert_eq!(detect_seccfg_format(&v4), SecCfgFormat::V4);
        assert_eq!(detect_seccfg_format(&[]), SecCfgFormat::Unknown);
        assert_eq!(detect_seccfg_format(b"garbage"), SecCfgFormat::Unknown);
        assert_eq!(detect_seccfg_format(&[0u8; 60]), SecCfgFormat::Unknown);
    }
}
