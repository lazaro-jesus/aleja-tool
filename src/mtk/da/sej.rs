// mtk/da/sej.rs — Driver del motor SEJ/HACC de MediaTek para
// el DA legacy.
//
// El hash de un seccfg V4 puede estar cifrado por el motor de
// seguridad del propio equipo (SEJ/HACC), no por el host: en ese
// caso ni el SHA-256 directo (Sha) ni el AES-256-CBC con clave
// fija (SW) verifican, y el escritor de seccfg se negaba a
// escribir. Este módulo es la pieza que faltaba: maneja el HACC
// por registros a través de DaSession::read_reg32/write_reg32
// (comandos legacy 0x7A/0x7B, el mismo transporte que usa
// mtkclient para sus `read32`/`write32`), para descifrar el hash
// guardado y compararlo con el SHA-256 de la cabecera, y para
// cifrar el hash nuevo cuando se cambia el estado de bloqueo.
//
// Este módulo NO sabe nada de seccfg: no conoce su layout, no
// lee ni escribe flash, solo cifra/descifra bloques de 32 bytes
// con el motor. La lógica de seccfg (qué variante probar, en
// qué orden, cuándo escribir) vive en seccfg.rs.
//
// Flujos verificados (mtkclient `hwcrypto_sej.py`, leído
// directamente; Penumbra solo nombra las variantes, su
// `sej_aes` es una extensión de la DA XFlash/XML, no registros):
//   - V2 ("HW" en Penumbra, cifrado legacy con XOR): XOR de los
//     primeros 16 bytes con g_HACC_CFG_1 (al cifrar antes, al
//     descifrar después) + SEJ_V3_Init(legacy=true) + HACC_V3_Run
//     + terminate. Es `sej_sec_cfg_hw` de mtkclient.
//   - V3 (Penumbra "HWv4", cifrado nuevo con KDF): init con
//     legacy=false + run + terminate, sin XOR. Es
//     `hw_aes128_cbc_encrypt(legacy=False)` de mtkclient.
//   - V4 (Penumbra "HWv3", cifrado legacy con key feedback):
//     init con legacy=true + run + terminate, sin XOR. Es
//     `hw_aes128_cbc_encrypt(legacy=True)` de mtkclient.
//
// ¡OJO CON LOS NOMBRES! mtkclient y Penumbra invierten V3/V4:
// mtkclient "V3" = init legacy=false = Penumbra HWv4, y
// mtkclient "V4" = init legacy=true = Penumbra HWv3. El enlace
// verificable es el flag `legacy` (mismo nombre en las dos
// fuentes): aquí las variantes se llaman como en mtkclient
// (V2/V3/V4) y la correspondencia con Penumbra está en
// `SejVariant` y en `SeccfgAlgo` (seccfg.rs). Si en hardware
// resultara estar al revés, solo las etiquetas estarían mal:
// la verificación (el hash tiene que cuadrar) sigue siendo la
// que autoriza cada escritura, así que un error aquí solo puede
// producir rechazos, nunca escrituras falsas.
//
// Base SEJ por SoC: tabla de mtkclient `config/brom_config.py`
// (68 SoCs con base conocida, 21 sin ella). Sin base conocida
// el driver se niega (error `NoBase`), nunca adivina una
// dirección: un registro HACC en la dirección equivocada no
// haría nada útil y podría tocar otro periférico.
//
// Reglas de seguridad de este módulo:
//   - Si el motor no responde (ACON2 sin RDY tras 20 lecturas),
//     se devuelve error `NotReady`: mtkclient registra un aviso
//     y SIGUE con resultados posiblemente erróneos; aquí no: un
//     resultado dudoso no puede verificar un hash.
//   - Si cualquier paso falla a mitad de secuencia, se intenta
//     `terminate()` (limpiar claves) antes de devolver el error.
//   - Las escrituras de registros usan `write_reg32_live` (sin
//     guarda de dry-run): son operaciones volátiles del motor
//     (tras `terminate()` no queda ningún estado persistente),
//     no escrituras de flash. El dry-run sigue significando "no
//     se escribe flash": la verificación SEJ corre en vivo
//     incluso en dry-run, para que el plan se valide de verdad
//     antes de la escritura real. Véase `write_reg32_live` en
//     legacy.rs.
//   - Los datos son siempre bloques de 32 bytes (el hash del
//     seccfg): ni un byte más ni uno menos; la longitud se
//     comprueba con tipos (`[u8; 32]`), no en tiempo de
//     ejecución.

use std::fmt;

use super::legacy::DaSession;
use crate::core::bulk_channel::ChannelError;

/// Offset del registro HACC_ACON (control AES: dirección,
/// modo, tamaño de clave).
const HACC_ACON: u32 = 0x0004;
/// Offset del registro HACC_ACON2 (inicio, limpieza, listo).
const HACC_ACON2: u32 = 0x0008;
/// Offset del registro HACC_ACONK (control de clave: BK2C, R2K).
const HACC_ACONK: u32 = 0x000C;
/// Offsets de los registros HACC_ASRC0-3 (datos de entrada).
const HACC_ASRC: [u32; 4] = [0x0010, 0x0014, 0x0018, 0x001C];
/// Offsets de los registros HACC_AKEY0-7 (clave, 8 x u32).
const HACC_AKEY: [u32; 8] = [
    0x0020, 0x0024, 0x0028, 0x002C, 0x0030, 0x0034, 0x0038, 0x003C,
];
/// Offsets de los registros HACC_ACFG0-3 (IV / configuración).
const HACC_ACFG: [u32; 4] = [0x0040, 0x0044, 0x0048, 0x004C];
/// Offsets de los registros HACC_AOUT0-3 (datos de salida).
const HACC_AOUT: [u32; 4] = [0x0050, 0x0054, 0x0058, 0x005C];
/// Offset del registro HACC_SECINIT0_new (0xBC, variante nueva
/// del inicio seguro: mtkclient lo usa en SEJ_V3_Init).
const HACC_SECINIT0_NEW: u32 = 0x00BC;
// (Mapa completo de mtkclient `regval`, por si hace falta: CON
// 0x00, ACON 0x04, ACON2 0x08, ACONK 0x0C, ASRC0-3 0x10-0x1C,
// AKEY0-7 0x20-0x3C, ACFG0-3 0x40-0x4C, AOUT0-3 0x50-0x5C,
// SW_OTP0-7 0x60-0x7C, SECINIT0 0x80, SECINIT1 0x84, SECINIT2
// 0x88, MKJ 0xA0, SECINIT0_new 0xBC.)

/// Bit ACON: cifrar (1) / descifrar (0).
const HACC_AES_ENC: u32 = 0x00000001;
/// Bit ACON: modo CBC (1) / ECB (0).
const HACC_AES_CBC: u32 = 0x00000002;
/// Bits ACON: clave AES-128 (0x00; 192 = 0x10, 256 = 0x20).
const HACC_AES_128: u32 = 0x00000000;
/// Bit ACON: cambio de byte order desactivado.
const HACC_AES_CHG_BO_OFF: u32 = 0x00000000;
/// Valor ACON2: arrancar la operación.
const HACC_AES_START: u32 = 0x00000001;
/// Valor ACON2: limpiar ASRC/ACFG/AOUT.
const HACC_AES_CLR: u32 = 0x00000002;
/// Bit ACON2: operación terminada (listo para leer AOUT).
const HACC_AES_RDY: u32 = 0x00008000;
/// Bit ACON2: inicialización legacy (mtkclient lo pone con
/// `|= 0x40000000` en la rama legacy de SEJ_V3_Init).
const HACC_AES_INIT_LEGACY: u32 = 0x40000000;
/// Bit ACON2: listo en la rama legacy (ACON2 > 0x80000000,
/// es decir, bit 31 a 1).
const HACC_AES_LEGACY_DONE: u32 = 0x80000000;
/// Bit ACONK: BK2C (bind key to crypto: la clave se deriva
/// del HUID/HUK del equipo).
const HACC_AES_BK2C: u32 = 0x00000010;
/// Bit ACONK: R2K (el resultado realimenta la clave).
const HACC_AES_R2K: u32 = 0x00000100;

/// IV fijo de los flujos V2/V3/V4 (mtkclient `g_HACC_CFG_1`,
/// primeros 4 dwords; también es el XOR de V2).
const SEJ_CFG_1: [u32; 4] = [0x9ED40400, 0x00E884A1, 0xE3F083BD, 0x2F4E6D8A];

/// Patrón fijo que la rama no-legacy de SEJ_V3_Init cifra 3
/// veces para derivar el patrón del HUID/HUK (mtkclient
/// `g_CFG_RANDOM_PATTERN`, 12 dwords = 3 bloques).
const SEJ_RANDOM_PATTERN: [u32; 12] = [
    0x2D44BB70, 0xA744D227, 0xD0A9864B, 0x83FFC244, 0x7EC8266B, 0x43E80FB2, 0x01A6348A, 0x2067F9A0,
    0x54536405, 0xD546A6B1, 0x1CC3EC3A, 0xDE377A83,
];

/// hw_codes para los que mtkclient fuerza `legacy = false` en
/// SEJ_V3_Init aunque se pida legacy (0x6795, 0x335, 0x321,
/// 0x337, 0x279, 0x1375). En esos SoC la V4 usa la misma init
/// que la V3, así que V3 y V4 se vuelven indistinguibles en la
/// práctica (la primera que verifique en el orden de detección
/// es la que se anota).
const SEJ_LEGACY_FORCED_OFF: [u16; 6] = [0x6795, 0x0335, 0x0321, 0x0337, 0x0279, 0x1375];

/// Intentos de sondeo del bit de listo (mtkclient hace 20
/// lecturas seguidas sin pausa en HACC_V3_Run y en
/// SEJ_V3_Init).
const SEJ_POLL_ATTEMPTS: usize = 20;

/// Variante de cifrado HW del hash de seccfg. Los nombres son
/// los de mtkclient (`seccfg.py`: "V2", "V3", "V4"); la
/// correspondencia con Penumbra (`SecCfgAlgo`) es:
///   V2 = Penumbra HW   (legacy + XOR)
///   V3 = Penumbra HWv4 (init no-legacy, con KDF)
///   V4 = Penumbra HWv3 (init legacy, key feedback)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SejVariant {
    /// Cifrado HW legacy con XOR (mtkclient `sej_sec_cfg_hw`,
    /// Penumbra `HW`): XOR con g_HACC_CFG_1 + init legacy.
    V2,
    /// Cifrado HW nuevo (mtkclient `sej_sec_cfg_hw_V3` con
    /// legacy=false, Penumbra `HWv4`): init no-legacy, sin XOR.
    V3,
    /// Cifrado HW legacy (mtkclient `sej_sec_cfg_hw_V3` con
    /// legacy=true, Penumbra `HWv3`): init legacy, sin XOR.
    V4,
}

impl SejVariant {
    /// ¿Usa la init legacy de SEJ_V3_Init?
    fn uses_legacy_init(self) -> bool {
        match self {
            Self::V2 | Self::V4 => true,
            Self::V3 => false,
        }
    }

    /// ¿Aplica el XOR con g_HACC_CFG_1 antes/después?
    fn uses_xor(self) -> bool {
        matches!(self, Self::V2)
    }

    /// Descripción en texto plano (con el nombre de Penumbra
    /// entre paréntesis, porque el lector puede venir de ahí).
    pub fn display(self) -> &'static str {
        match self {
            Self::V2 => "V2 (Penumbra HW, legacy + XOR)",
            Self::V3 => "V3 (Penumbra HWv4, new HW with KDF)",
            Self::V4 => "V4 (Penumbra HWv3, legacy key feedback)",
        }
    }
}

/// Error del driver SEJ. Ningún error aquí escribe flash: el
/// driver solo toca registros volátiles del motor.
#[derive(Debug)]
pub enum SejError {
    /// La sesión no tiene hw_code: sin saber el SoC no se
    /// puede buscar la base SEJ. Hay que poner
    /// `session.hw_code` (del chip_info del BROM) antes de
    /// verificar un hash HW.
    NoHwCode,
    /// El hw_code no tiene base SEJ conocida en la tabla
    /// (mtkclient `brom_config.py`): el driver se niega,
    /// nunca adivina una dirección.
    NoBase(u16),
    /// La base SEJ + el último registro se saldría del u32.
    BadBase(u32),
    /// El motor no marcó listo tras 20 lecturas de ACON2.
    /// El mensaje dice en qué paso (init legacy, init de
    /// patrón, o run). No se sigue con resultados dudosos.
    NotReady(&'static str),
    /// Esta operación necesita una sesión con el equipo (un
    /// hash HW no se puede calcular en el host). Lo devuelve
    /// el camino puro de seccfg cuando el algoritmo es HW.
    SessionRequired,
    /// La longitud de los datos no es un múltiplo de 16 bytes
    /// (o es cero): el HACC procesa bloques de 16 bytes y no
    /// hay relleno. Lo devuelven `decrypt_multi` /
    /// `encrypt_multi` sin tocar el equipo.
    BadLength(usize),
    /// Error del canal / del DA (lectura, escritura, timeout...).
    Channel(ChannelError),
}

impl fmt::Display for SejError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHwCode => write!(
                f,
                "SEJ: session has no hw_code; set session.hw_code from BROM chip_info before verifying a HW hash"
            ),
            Self::NoBase(hw_code) => write!(
                f,
                "SEJ: no known SEJ base for hw_code 0x{hw_code:04x} (not in mtkclient brom_config.py table); refusing to guess a register address"
            ),
            Self::BadBase(base) => write!(
                f,
                "SEJ: base address 0x{base:08x} is too large for the HACC register block"
            ),
            Self::NotReady(step) => write!(
                f,
                "SEJ: HACC engine did not become ready in {step} (ACON2 not ready after {SEJ_POLL_ATTEMPTS} reads); refusing to use an unverified result"
            ),
            Self::SessionRequired => write!(
                f,
                "SEJ: a HW hash needs a live device session; the host cannot compute it (use the session-taking seccfg functions)"
            ),
            Self::BadLength(len) => write!(
                f,
                "SEJ: data length {len} is not a multiple of 16 bytes (HACC processes 16-byte blocks, no padding); refusing to run the engine on a partial block"
            ),
            Self::Channel(error) => write!(f, "SEJ channel error: {error:?}"),
        }
    }
}

impl std::error::Error for SejError {}

impl From<ChannelError> for SejError {
    fn from(error: ChannelError) -> Self {
        Self::Channel(error)
    }
}

/// Base SEJ/HACC por hw_code, tal cual en mtkclient
/// `config/brom_config.py` (68 SoCs). None = ese SoC no tiene
/// base conocida en mtkclient (21 SoCs) y el driver se niega.
pub fn sej_base_for_hw_code(hw_code: u16) -> Option<u32> {
    Some(match hw_code {
        0x0279 | 0x0326 | 0x0551 | 0x0562 | 0x0598 | 0x0601 | 0x0633 | 0x0690 | 0x0699 | 0x0707
        | 0x0717 | 0x0725 | 0x0766 | 0x0788 | 0x0813 | 0x0816 | 0x0886 | 0x0907 | 0x0950 | 0x0959
        | 0x0989 | 0x0992 | 0x0996 | 0x1066 | 0x1129 | 0x1208 | 0x1209 | 0x2523 | 0x2601 | 0x2625
        | 0x6580 | 0x6582 | 0x6583 | 0x6592 | 0x6595 | 0x6752 | 0x6795 | 0x8127 | 0x8163 | 0x8167
        | 0x8168 | 0x8172 | 0x8176 | 0x8512 | 0x8590 | 0x8695 => 0x1000A000,
        0x0321 | 0x0335 | 0x0337 => 0x10008000,
        0x0688 => 0x10080000,
        0x1172 | 0x1229 | 0x1296 => 0x1C009000,
        0x1203 | 0x1236 | 0x1375 | 0x6899 => 0x1040E000,
        0x1357 | 0x1471 => 0x1800E000,
        0x6225 | 0x6226 | 0x6255 => 0x80140000,
        0x6261 => 0xA0110000,
        0x6280 => 0x80080000,
        0x6516 => 0x1002D000,
        0x6573 => 0x7002A000,
        0x6575 | 0x6577 => 0xC101A000,
        _ => return None,
    })
}

/// Driver del motor SEJ/HACC por registros. No guarda estado:
/// cada operación hace init + run + terminate, y si algo falla
/// a mitad se intenta terminate antes de devolver el error.
#[derive(Clone, Copy, Debug)]
pub struct Sej {
    /// Dirección base del bloque HACC (p. ej. 0x1000A000).
    base: u32,
    /// hw_code del equipo (para la excepción legacy de
    /// SEJ_V3_Init).
    hw_code: u16,
}

impl Sej {
    /// Construye el driver con una base explícita. La base se
    /// valida: el último registro (SECINIT0_new, 0xBC) tiene
    /// que caber en un u32.
    pub fn new(base: u32, hw_code: u16) -> Result<Self, SejError> {
        if base.checked_add(HACC_SECINIT0_NEW).is_none() {
            return Err(SejError::BadBase(base));
        }
        Ok(Self { base, hw_code })
    }

    /// Construye el driver para un hw_code, buscando la base
    /// en la tabla. Error `NoBase` si el SoC no tiene base
    /// conocida: nunca se adivina.
    pub fn for_hw_code(hw_code: u16) -> Result<Self, SejError> {
        match sej_base_for_hw_code(hw_code) {
            Some(base) => Self::new(base, hw_code),
            None => Err(SejError::NoBase(hw_code)),
        }
    }

    /// Construye el driver desde una sesión DA: necesita su
    /// `hw_code` (lo pone el que llama, del chip_info del
    /// BROM). Sin hw_code, error `NoHwCode`.
    pub fn for_session(session: &DaSession) -> Result<Self, SejError> {
        match session.hw_code {
            Some(hw_code) => Self::for_hw_code(hw_code),
            None => Err(SejError::NoHwCode),
        }
    }

    /// La base SEJ que usa este driver.
    pub fn base(&self) -> u32 {
        self.base
    }

    /// El hw_code para el que se construyó.
    pub fn hw_code(&self) -> u16 {
        self.hw_code
    }

    /// Dirección absoluta de un registro del bloque HACC.
    fn addr(&self, offset: u32) -> u32 {
        // La base ya se validó en new(): base + 0xBC cabe.
        self.base + offset
    }

    /// Lee un registro HACC (read_reg32 del DA).
    fn read_reg(&self, session: &mut DaSession, offset: u32) -> Result<u32, SejError> {
        Ok(session.read_reg32(self.addr(offset))?)
    }

    /// Escribe un registro HACC. Es `write_reg32_live`: las
    /// escrituras del motor son volátiles (tras terminate no
    /// queda estado persistente) y tienen que llegar aunque
    /// el dry-run esté activo, para que la verificación HW
    /// se pueda hacer de verdad antes de la escritura real.
    fn write_reg(&self, session: &mut DaSession, offset: u32, value: u32) -> Result<(), SejError> {
        Ok(session.write_reg32_live(self.addr(offset), value)?)
    }

    /// Pone a cero los 8 registros de clave (AKEY0-7).
    fn clear_keys(&self, session: &mut DaSession) -> Result<(), SejError> {
        for offset in HACC_AKEY {
            self.write_reg(session, offset, 0)?;
        }
        Ok(())
    }

    /// Espera a que ACON2 marque RDY (bit 0x8000), hasta 20
    /// lecturas. Si no llega, error `NotReady`: no se sigue
    /// con un resultado dudoso.
    fn poll_ready(&self, session: &mut DaSession, step: &'static str) -> Result<(), SejError> {
        for _ in 0..SEJ_POLL_ATTEMPTS {
            if self.read_reg(session, HACC_ACON2)? & HACC_AES_RDY != 0 {
                return Ok(());
            }
        }
        Err(SejError::NotReady(step))
    }

    /// Espera a que ACON2 marque listo en la rama legacy
    /// (ACON2 > 0x80000000, bit 31 a 1), hasta 20 lecturas.
    fn poll_legacy_ready(&self, session: &mut DaSession) -> Result<(), SejError> {
        for _ in 0..SEJ_POLL_ATTEMPTS {
            if self.read_reg(session, HACC_ACON2)? > HACC_AES_LEGACY_DONE {
                return Ok(());
            }
        }
        Err(SejError::NotReady("legacy SEJ init"))
    }

    /// ¿Se aplica de verdad el init legacy? mtkclient lo
    /// fuerza a false para 6 hw_codes, aunque se pida legacy.
    fn effective_legacy(hw_code: u16, legacy: bool) -> bool {
        legacy && !SEJ_LEGACY_FORCED_OFF.contains(&hw_code)
    }

    /// Valor de ACON para la operación: CBC + AES-128 + ENC
    /// (0x3) o DEC (0x2), sin cambio de byte order.
    fn acon_setting(encrypt: bool) -> u32 {
        HACC_AES_CHG_BO_OFF
            | HACC_AES_CBC
            | HACC_AES_128
            | if encrypt { HACC_AES_ENC } else { 0 }
    }

    /// Inicializa el HACC (mtkclient `SEJ_V3_Init`):
    /// limpia claves, pone ACON en DEC/CBC/128 para generar
    /// la clave META, liga HUID/HUK (ACONK = BK2C|R2K),
    /// limpia y pone el IV; luego la rama legacy o la de
    /// patrón, y al final ACON con la dirección pedida.
    fn sej_v3_init(
        &self,
        session: &mut DaSession,
        encrypt: bool,
        legacy: bool,
    ) -> Result<(), SejError> {
        let legacy = Self::effective_legacy(self.hw_code, legacy);
        let acon_setting = Self::acon_setting(encrypt);
        // Limpiar claves (AKEY0-7 = 0).
        self.clear_keys(session)?;
        // Generar la clave META: ACON = DEC/CBC/128.
        self.write_reg(
            session,
            HACC_ACON,
            HACC_AES_CHG_BO_OFF | HACC_AES_CBC | HACC_AES_128,
        )?;
        // Ligar HUID/HUK al HACC, con R2K (la salida
        // realimenta la clave por el algoritmo interno).
        self.write_reg(session, HACC_ACONK, HACC_AES_BK2C | HACC_AES_R2K)?;
        // Limpiar ASRC/ACFG/AOUT.
        self.write_reg(session, HACC_ACON2, HACC_AES_CLR)?;
        // IV (g_HACC_CFG_1, primeros 4 dwords).
        for (i, offset) in HACC_ACFG.iter().enumerate() {
            self.write_reg(session, *offset, SEJ_CFG_1[i])?;
        }
        if legacy {
            // Rama legacy: SECINIT0_new |= 2, ACON2 con el bit
            // de init, esperar a que ACON2 > 0x80000000,
            // SECINIT0_new &= ~2, ACONK = BK2C, ACON final.
            let secinit = self.read_reg(session, HACC_SECINIT0_NEW)?;
            self.write_reg(session, HACC_SECINIT0_NEW, secinit | 2)?;
            let acon2 = self.read_reg(session, HACC_ACON2)?;
            self.write_reg(session, HACC_ACON2, acon2 | HACC_AES_INIT_LEGACY)?;
            self.poll_legacy_ready(session)?;
            let secinit = self.read_reg(session, HACC_SECINIT0_NEW)?;
            self.write_reg(session, HACC_SECINIT0_NEW, secinit & 0xFFFFFFFE)?;
            self.write_reg(session, HACC_ACONK, HACC_AES_BK2C)?;
            self.write_reg(session, HACC_ACON, acon_setting)?;
        } else {
            // Rama no-legacy: SECINIT0_new = 1 y cifrar el
            // patrón fijo 3 veces (12 dwords, 3 bloques) para
            // derivar el patrón del HUID/HUK. La ACON de
            // estas rondas es la de DEC/CBC/128 puesta arriba.
            self.write_reg(session, HACC_SECINIT0_NEW, 1)?;
            for block in 0..3 {
                for (i, offset) in HACC_ASRC.iter().enumerate() {
                    self.write_reg(session, *offset, SEJ_RANDOM_PATTERN[block * 4 + i])?;
                }
                self.write_reg(session, HACC_ACON2, HACC_AES_START)?;
                self.poll_ready(session, "SEJ pattern init")?;
            }
            // Limpiar y volver a poner el IV y la ACON final.
            self.write_reg(session, HACC_ACON2, HACC_AES_CLR)?;
            for (i, offset) in HACC_ACFG.iter().enumerate() {
                self.write_reg(session, *offset, SEJ_CFG_1[i])?;
            }
            self.write_reg(session, HACC_ACON, acon_setting)?;
            self.write_reg(session, HACC_ACONK, 0)?;
        }
        Ok(())
    }

    /// Ejecuta el HACC sobre un buffer de longitud múltiplo de
    /// 16 (mtkclient `HACC_V3_Run`): por cada bloque de 16
    /// bytes, ASRC0-3 con los dwords LE, ACON2 = START,
    /// esperar RDY, y leer AOUT0-3 como dwords LE. Los bloques
    /// se procesan en orden bajo un solo init y el encadenado
    /// CBC lo hace el hardware entre bloques (no se reescribe
    /// ACFG). Lo usa el seccfg V3, cuyo interior cifrado tiene
    /// 0x1830 bytes (387 bloques). Si el motor no marca listo,
    /// error `NotReady` (mtkclient avisa y sigue con datos
    /// posiblemente erróneos; aquí no).
    fn hacc_v3_run_multi(
        &self,
        session: &mut DaSession,
        data: &[u8],
    ) -> Result<Vec<u8>, SejError> {
        let mut out = vec![0u8; data.len()];
        for (block, chunk) in data.chunks_exact(16).enumerate() {
            for (i, offset) in HACC_ASRC.iter().enumerate() {
                let word = u32::from_le_bytes([
                    chunk[i * 4],
                    chunk[i * 4 + 1],
                    chunk[i * 4 + 2],
                    chunk[i * 4 + 3],
                ]);
                self.write_reg(session, *offset, word)?;
            }
            self.write_reg(session, HACC_ACON2, HACC_AES_START)?;
            self.poll_ready(session, "HACC run")?;
            for (i, offset) in HACC_AOUT.iter().enumerate() {
                let word = self.read_reg(session, *offset)?;
                out[block * 16 + i * 4..block * 16 + i * 4 + 4]
                    .copy_from_slice(&word.to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Ejecuta el HACC sobre un bloque de 32 bytes (mtkclient
    /// `HACC_V3_Run`): por cada bloque de 16 bytes, ASRC0-3
    /// con los dwords LE, ACON2 = START, esperar RDY, y leer
    /// AOUT0-3 como dwords LE. Si el motor no marca listo,
    /// error `NotReady` (mtkclient avisa y sigue con datos
    /// posiblemente erróneos; aquí no).
    fn hacc_v3_run(
        &self,
        session: &mut DaSession,
        data: &[u8; 32],
    ) -> Result<[u8; 32], SejError> {
        let out = self.hacc_v3_run_multi(session, data)?;
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&out);
        Ok(arr)
    }

    /// Limpia el motor (mtkclient `sej_terminate`): ACON2 =
    /// CLR y claves a cero. Se llama siempre al final, y se
    /// intenta también cuando otro paso falla.
    fn terminate(&self, session: &mut DaSession) -> Result<(), SejError> {
        self.write_reg(session, HACC_ACON2, HACC_AES_CLR)?;
        self.clear_keys(session)?;
        Ok(())
    }

    /// XOR de los primeros 16 bytes con g_HACC_CFG_1 (mtkclient
    /// `xor_data`): solo el primer bloque, como dwords LE. Es
    /// su propio inverso (XOR dos veces = identidad). Con menos
    /// de 16 bytes no hace nada: el que llama valida la
    /// longitud antes (`check_multi_len`, o los 32 bytes del
    /// camino de hash).
    fn xor_data(data: &mut [u8]) {
        if data.len() < 16 {
            return;
        }
        for (i, word) in SEJ_CFG_1.iter().enumerate() {
            let offset = i * 4;
            let current = u32::from_le_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]);
            data[offset..offset + 4].copy_from_slice(&(current ^ word).to_le_bytes());
        }
    }

    /// Secuencia completa de una variante: init + run +
    /// terminate, con el XOR de V2 en su sitio (antes al
    /// cifrar, después al descifrar). Si algo falla, se
    /// intenta terminate antes de devolver el error.
    fn run(
        &self,
        session: &mut DaSession,
        variant: SejVariant,
        encrypt: bool,
        data: &[u8; 32],
    ) -> Result<[u8; 32], SejError> {
        let mut buf = *data;
        // V2: al cifrar el XOR va ANTES del motor.
        if variant.uses_xor() && encrypt {
            Self::xor_data(&mut buf);
        }
        let result = (|| {
            self.sej_v3_init(session, encrypt, variant.uses_legacy_init())?;
            self.hacc_v3_run(session, &buf)
        })();
        // Terminate siempre, también con error (se ignoran sus
        // errores: el error que manda es el de la operación).
        let _ = self.terminate(session);
        let mut out = result?;
        // V2: al descifrar el XOR va DESPUÉS del motor.
        if variant.uses_xor() && !encrypt {
            Self::xor_data(&mut out);
        }
        Ok(out)
    }

    /// Valida la longitud de un buffer multi-bloque: no vacía
    /// y múltiplo de 16 (el HACC procesa bloques de 16 bytes
    /// y no hay relleno). No toca el equipo: es lo que permite
    /// rechazar una longitud mala antes de hablar con el motor.
    fn check_multi_len(len: usize) -> Result<(), SejError> {
        if len == 0 || len % 16 != 0 {
            return Err(SejError::BadLength(len));
        }
        Ok(())
    }

    /// Secuencia completa multi-bloque: init + run + terminate,
    /// con el XOR de V2 en su sitio (solo los primeros 16
    /// bytes, como mtkclient `xor_data`: antes al cifrar,
    /// después al descifrar). Si algo falla, se intenta
    /// terminate antes de devolver el error.
    fn run_multi(
        &self,
        session: &mut DaSession,
        variant: SejVariant,
        encrypt: bool,
        data: &[u8],
    ) -> Result<Vec<u8>, SejError> {
        let mut buf = data.to_vec();
        // V2: al cifrar el XOR va ANTES del motor.
        if variant.uses_xor() && encrypt {
            Self::xor_data(&mut buf);
        }
        let result = (|| {
            self.sej_v3_init(session, encrypt, variant.uses_legacy_init())?;
            self.hacc_v3_run_multi(session, &buf)
        })();
        // Terminate siempre, también con error (se ignoran sus
        // errores: el error que manda es el de la operación).
        let _ = self.terminate(session);
        let mut out = result?;
        // V2: al descifrar el XOR va DESPUÉS del motor.
        if variant.uses_xor() && !encrypt {
            Self::xor_data(&mut out);
        }
        Ok(out)
    }

    /// Descifra un buffer de longitud múltiplo de 16 con el
    /// motor, en una sola secuencia init+run+terminate (el
    /// CBC se encadena por hardware entre bloques). Lo usa el
    /// interior cifrado del seccfg V3 (0x1830 bytes). Error
    /// `BadLength` si la longitud no es múltiplo de 16 o es
    /// cero, sin tocar el equipo.
    pub fn decrypt_multi(
        &self,
        session: &mut DaSession,
        variant: SejVariant,
        data: &[u8],
    ) -> Result<Vec<u8>, SejError> {
        Self::check_multi_len(data.len())?;
        self.run_multi(session, variant, false, data)
    }

    /// Como `decrypt_multi`, para cifrar un buffer de longitud
    /// múltiplo de 16 con el motor.
    pub fn encrypt_multi(
        &self,
        session: &mut DaSession,
        variant: SejVariant,
        data: &[u8],
    ) -> Result<Vec<u8>, SejError> {
        Self::check_multi_len(data.len())?;
        self.run_multi(session, variant, true, data)
    }

    /// Descifra un hash guardado de 32 bytes con el motor
    /// (para verificarlo contra el SHA-256 de la cabecera).
    pub fn decrypt(
        &self,
        session: &mut DaSession,
        variant: SejVariant,
        data: &[u8; 32],
    ) -> Result<[u8; 32], SejError> {
        self.run(session, variant, false, data)
    }

    /// Cifra un hash de 32 bytes con el motor (para guardar
    /// el hash nuevo de un seccfg modificado).
    pub fn encrypt(
        &self,
        session: &mut DaSession,
        variant: SejVariant,
        data: &[u8; 32],
    ) -> Result<[u8; 32], SejError> {
        self.run(session, variant, true, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sej_base_table_spot_checks() {
        // La base más común (la del MT8127 y casi todos los
        // teléfonos) y las bases distintas que aparecen en
        // brom_config.py, más dos SoCs sin base conocida.
        assert_eq!(sej_base_for_hw_code(0x8127), Some(0x1000A000));
        assert_eq!(sej_base_for_hw_code(0x6795), Some(0x1000A000));
        assert_eq!(sej_base_for_hw_code(0x699), Some(0x1000A000));
        assert_eq!(sej_base_for_hw_code(0x6225), Some(0x80140000));
        assert_eq!(sej_base_for_hw_code(0x6261), Some(0xA0110000));
        assert_eq!(sej_base_for_hw_code(0x0321), Some(0x10008000));
        assert_eq!(sej_base_for_hw_code(0x0688), Some(0x10080000));
        assert_eq!(sej_base_for_hw_code(0x1172), Some(0x1C009000));
        assert_eq!(sej_base_for_hw_code(0x1203), Some(0x1040E000));
        assert_eq!(sej_base_for_hw_code(0x1357), Some(0x1800E000));
        assert_eq!(sej_base_for_hw_code(0x6516), Some(0x1002D000));
        assert_eq!(sej_base_for_hw_code(0x6573), Some(0x7002A000));
        assert_eq!(sej_base_for_hw_code(0x6575), Some(0xC101A000));
        assert_eq!(sej_base_for_hw_code(0x0571), None);
        assert_eq!(sej_base_for_hw_code(0x9999), None);
    }

    #[test]
    fn sej_base_table_has_68_entries() {
        // La tabla de brom_config.py tiene 68 SoCs con base.
        // Si este número cambia, es que se perdió o se añadió
        // una entrada al transcribirla: revisar contra
        // mtkclient antes de tocar el test.
        let mut count = 0;
        for hw_code in 0..=0xFFFFu32 {
            if sej_base_for_hw_code(hw_code as u16).is_some() {
                count += 1;
            }
        }
        assert_eq!(count, 68);
    }

    #[test]
    fn register_addresses() {
        let sej = Sej {
            base: 0x1000A000,
            hw_code: 0x8127,
        };
        assert!(Sej::new(0x1000A000, 0x8127).is_ok());
        assert_eq!(sej.addr(HACC_ACON), 0x1000A004);
        assert_eq!(sej.addr(HACC_ACON2), 0x1000A008);
        assert_eq!(sej.addr(HACC_ACONK), 0x1000A00C);
        assert_eq!(sej.addr(HACC_ASRC[0]), 0x1000A010);
        assert_eq!(sej.addr(HACC_ASRC[3]), 0x1000A01C);
        assert_eq!(sej.addr(HACC_AKEY[0]), 0x1000A020);
        assert_eq!(sej.addr(HACC_AKEY[7]), 0x1000A03C);
        assert_eq!(sej.addr(HACC_ACFG[0]), 0x1000A040);
        assert_eq!(sej.addr(HACC_ACFG[3]), 0x1000A04C);
        assert_eq!(sej.addr(HACC_AOUT[0]), 0x1000A050);
        assert_eq!(sej.addr(HACC_AOUT[3]), 0x1000A05C);
        assert_eq!(sej.addr(HACC_SECINIT0_NEW), 0x1000A0BC);
    }

    #[test]
    fn xor_data_first_block_only_and_self_inverse() {
        // XOR de ceros: los primeros 16 bytes quedan como
        // g_HACC_CFG_1 en LE, el resto intacto.
        let mut data = [0u8; 32];
        Sej::xor_data(&mut data);
        assert_eq!(
            &data[..16],
            [0x00, 0x04, 0xD4, 0x9E, 0xA1, 0x84, 0xE8, 0x00, 0xBD, 0x83, 0xF0, 0xE3, 0x8A, 0x6D,
                0x4E, 0x2F]
        );
        assert_eq!(&data[16..], [0u8; 16]);
        // XOR dos veces = identidad.
        Sej::xor_data(&mut data);
        assert_eq!(data, [0u8; 32]);
    }

    #[test]
    fn effective_legacy_forces_off_for_6_hw_codes() {
        for hw_code in SEJ_LEGACY_FORCED_OFF {
            assert!(!Sej::effective_legacy(hw_code, true));
            assert!(!Sej::effective_legacy(hw_code, false));
        }
        assert!(Sej::effective_legacy(0x8127, true));
        assert!(!Sej::effective_legacy(0x8127, false));
        assert!(Sej::effective_legacy(0x699, true));
    }

    #[test]
    fn acon_settings() {
        assert_eq!(Sej::acon_setting(true), 0x3);
        assert_eq!(Sej::acon_setting(false), 0x2);
    }

    #[test]
    fn variant_flags() {
        assert!(SejVariant::V2.uses_legacy_init());
        assert!(SejVariant::V2.uses_xor());
        assert!(!SejVariant::V3.uses_legacy_init());
        assert!(!SejVariant::V3.uses_xor());
        assert!(SejVariant::V4.uses_legacy_init());
        assert!(!SejVariant::V4.uses_xor());
    }

    #[test]
    fn sej_for_unknown_hw_code_errors() {
        assert!(matches!(
            Sej::for_hw_code(0x9999),
            Err(SejError::NoBase(0x9999))
        ));
        assert!(matches!(
            Sej::for_hw_code(0x0571),
            Err(SejError::NoBase(0x0571))
        ));
        assert!(Sej::for_hw_code(0x8127).is_ok());
    }

    #[test]
    fn check_multi_len_accepts_multiples_of_16() {
        assert!(Sej::check_multi_len(16).is_ok());
        assert!(Sej::check_multi_len(32).is_ok());
        // El interior cifrado del seccfg V3: 0x1830 bytes.
        assert!(Sej::check_multi_len(0x1830).is_ok());
        assert!(matches!(
            Sej::check_multi_len(0),
            Err(SejError::BadLength(0))
        ));
        assert!(matches!(
            Sej::check_multi_len(17),
            Err(SejError::BadLength(17))
        ));
        assert!(matches!(
            Sej::check_multi_len(0x185F),
            Err(SejError::BadLength(0x185F))
        ));
    }

    #[test]
    fn sej_new_rejects_overflowing_base() {
        // 0xFFFFFFF0 + 0xBC se sale del u32; 0xFFFFFF00 en cambio
        // cabe (0xFFFFFF00 + 0xBC = 0xFFFFFFBC), así que no vale
        // como caso de desbordamiento.
        assert!(matches!(
            Sej::new(0xFFFFFFF0, 0x8127),
            Err(SejError::BadBase(0xFFFFFFF0))
        ));
        assert!(Sej::new(0x1000A000, 0x8127).is_ok());
    }
}
