// da_chain.rs — La cadena BROM -> DA1 -> setup -> DA2, UNA sola vez.
//
// Antes la cadena vivía tres veces, línea por línea: en la
// consola (menu.rs::mtk_da_chain, en español), en la GUI
// (gui::panels_mtk::run_da_chain, en inglés) y en el probe
// (main.rs::probe_da, en inglés con sangría de 4 espacios,
// sin preloader ni auth y con la sesión ya conectada por
// probe_mediatek). El algoritmo es el mismo en las tres
// (handshake, chip info, selección de DA por hw_code,
// SEND_AUTH, send_da/jump_da, EMI del preloader, damode
// Legacy/XFlash/XML, DA2, flash info, GPT/PMT); solo
// cambian el sumidero de salida y el idioma de los mensajes.
// Esta función compartida hace el trabajo y emite cada línea
// por el `emit` que le pasa el llamador, en el idioma que le
// pide (`ChainLang`): la consola pasa clog! en español, la
// GUI send_line en inglés y el probe clog! en inglés con
// sangría de 4 espacios. Las líneas que ya eran iguales en
// los tres lados (p. ej. "DA finished", "DA auto: ...", la
// info del chip) se emiten tal cual.
//
// Los nombres de las tablas ("MTK-GPT:" / "MTK-PMT:", la
// lista que lee el desplegable del panel de borrado) solo
// los emite la GUI (`table_sentinels = true`); la consola
// no los usaba y no se le añaden líneas nuevas. La línea de
// texto sigue saliendo igual; además, la GUI recibe los
// nombres estructurados por el callback `on_tables` de
// `run_da_chain_with_table_sink` (P1-4): el panel ya no
// parsea el texto.
//
// Lo que sigue siendo de cada lado (y NO está aquí): la
// parte delantera — la consola elige sesión/dispositivo del
// catálogo y pregunta las rutas con ask_or_cancel; la GUI
// valida las extensiones (da_x/da_xml) y saca las rutas de
// los campos del panel; el probe (main.rs::probe_da, modo
// --watch) ya hizo handshake + chip_info fuera y no lleva
// preloader ni auth. El resultado (`DaChain`) lleva el
// dispositivo del catálogo como `Option<MtkDevice>`: la
// consola lo pone tras la llamada (su antiguo
// `ConsoleDaChain` era esto + la sesión y las tablas); la
// GUI y el probe lo dejan en None.
//
// Las marcas del stepper de la GUI ("DA2 running",
// "DA finished", "DA: "/"DA auto: ", "hw code 0x") salen de
// la rama en inglés tal cual: no tocar esas cadenas sin
// mirar gui/stepper.rs::mtk_da_markers.

use crate::core::failure_report::{record_failure, FailureReport};
use crate::core::format::human_size;
use crate::core::gpt::{read_gpt_table_with_reader, GptReadEvent, GptTable};
use crate::core::pmt::{read_pmt_table_with_reader, PmtReadEvent, PmtTable};

use super::brom_serial::DA_BAUD_RATE;
use super::da::{
    chip_for_brom_hw_code, damode_for_brom_hw_code, extract_emi, select_da_for_hw_code,
    xf_user_area_params, DaBootMode, DaMode, DaSession, FlashKind, LegacyFlashType,
    XFlashSession, XmlSession,
};
use super::da::xflash::{sla_challenge_from_dev_fw_info, validate_sla_signature};
use super::{da_file_kind, read_auth_file, DaKind, MtkBromSession, MtkChannel, MtkDevice, TargetConfig};
use crate::core::bulk_channel::ChannelError;

/// Idioma de las líneas que emite la cadena: la GUI en
/// inglés, la consola en español. Cada mensaje tiene sus
/// dos textos en `ChainMsg::render`; la cadena no cambia
/// el idioma a mitad de camino.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChainLang {
    English,
    Spanish,
}

/// Un mensaje de la cadena, con sus datos. `render` da la
/// línea exacta en el idioma pedido (copiada tal cual de la
/// versión que tenía ese lado antes de la unificación,
/// indentación incluida: la consola indenta la salida de
/// tablas y de XML con 4 espacios, la GUI no).
#[derive(Debug)]
pub(crate) enum ChainMsg {
    HandshakeFailed(String),
    ChipInfoFailed(String),
    BromVersionFailed(String),
    PreloaderVersionFailed(String),
    DaSelectFailed(String),
    // La DA elegida: mismo texto en los dos idiomas (la consola
    // y la GUI lo emitían igual) y el stepper de la GUI lo lee
    // por prefijo ("DA: " / "DA auto: ").
    DaSelected { path: String },
    DaAutoSelected { path: String },
    NoDaEntry(u16),
    NoDa1Region,
    NoDa1Bytes,
    DaaOff,
    TargetConfigFailed(String),
    SendAuthFailed(String),
    AuthAccepted,
    ReadAuthFailed { path: String, error: String },
    SlaDisabled,
    SlaAccepted,
    SlaFailed(String),
    ReadSlaKeyFailed { path: String, error: String },
    SendDaFailed(String),
    JumpDaFailed(String),
    DaUploaded(u32),
    EmiBlob { version: u32, len: usize },
    EmiNoBlob,
    EmiReadFailed { path: String, error: String },
    DaStartFailed(String),
    // Cambio de velocidad serie del DA a 460800 (opt-in):
    // intento, cambiado con éxito (la DA contestó al sync a
    // esa velocidad) o fallido con fallback a 115200 (la
    // cadena sigue en cualquier caso).
    DaBaudTrying { baud: u32 },
    DaBaudChanged { baud: u32 },
    DaBaudFallback(String),
    NoDa2Bytes,
    DramConfigured {
        ret: u32,
        ram_type: u8,
        chip_select: u8,
        size: String,
        checksum: u16,
    },
    DramNotNeeded,
    SocOkFailed(String),
    Da2BootFailed(String),
    Da2Running,
    DaSetupFailed(String),
    ReadFlashInfoFailed(String),
    DaFinishFailed(String),
    // Fin de la cadena: mismo texto en los dos idiomas; el
    // stepper de la GUI marca el fin con estas líneas exactas.
    DaFinished,
    XFlashPacketLengthFailed(String),
    XFlashSetupFailed(String),
    XFlashDa2BootFailed(String),
    XFlashStorageInfoFailed(String),
    XFlashNandNoPmt,
    XFlashShutdownFailed(String),
    XmlReady,
    XmlRuntimeSet,
    XmlRuntimeFailed(String),
    XmlStartFailed(String),
    GptFound {
        partition_count: usize,
        sector_size: usize,
    },
    GptPartition(String),
    GptParseFailed {
        sector_size: usize,
        error: String,
    },
    GptReadFailed {
        sector_size: usize,
        error: String,
    },
    GptUnknownKind,
    PmtFound {
        partition_count: usize,
    },
    PmtPartition(String),
    PmtReadFailed(String),
}

impl ChainMsg {
    /// La línea exacta del mensaje en el idioma pedido.
    pub(crate) fn render(self, lang: ChainLang) -> String {
        use ChainMsg::*;
        match lang {
            ChainLang::English => match self {
                HandshakeFailed(error) => format!("BROM handshake failed: {error}"),
                ChipInfoFailed(error) => format!("chip info failed: {error}"),
                BromVersionFailed(error) => {
                    format!("BROM version read failed: {error} (using 0)")
                }
                PreloaderVersionFailed(error) => {
                    format!("preloader version read failed: {error} (using 0)")
                }
                DaSelectFailed(error) => format!("DA select failed: {error}"),
                DaSelected { path } => format!("DA: {path}"),
                DaAutoSelected { path } => {
                    format!("DA auto: {path} (la ruta pedida no cubría el chip)")
                }
                NoDaEntry(hw_code) => format!("no DA entry for hw_code 0x{hw_code:04x}"),
                NoDa1Region => "DA entry has no DA1 region".to_string(),
                NoDa1Bytes => "DA entry has no DA1 bytes".to_string(),
                DaaOff => "DAA off, auth file not sent.".to_string(),
                TargetConfigFailed(error) => format!(
                    "target config read failed: {error} (sending the auth file anyway)"
                ),
                SendAuthFailed(error) => format!("send_auth failed: {error}"),
                AuthAccepted => "auth accepted (SEND_AUTH OK)".to_string(),
                ReadAuthFailed { path, error } => {
                    format!("Could not read auth file {path}: {error}")
                }
                SlaDisabled => "DA SLA is disabled.".to_string(),
                SlaAccepted => "SLA signature accepted (SET_REMOTE_SEC_POLICY OK)".to_string(),
                SlaFailed(error) => format!("SLA challenge failed: {error}"),
                ReadSlaKeyFailed { path, error } => {
                    format!("Could not read SLA key file {path}: {error}")
                }
                SendDaFailed(error) => format!("send_da failed: {error}"),
                JumpDaFailed(error) => format!("jump_da failed: {error}"),
                DaUploaded(address) => format!("DA uploaded, jumping to 0x{address:08x}"),
                EmiBlob { version, len } => format!(
                    "EMI blob from preloader (version 0x{version:x}, {len} bytes)"
                ),
                EmiNoBlob => "No EMI blob in the preloader file; DRAM setup will fail if the DA asks for it.".to_string(),
                EmiReadFailed { path, error } => {
                    format!("Could not read preloader {path}: {error}")
                }
                DaStartFailed(error) => format!("DA start failed: {error}"),
                DaBaudTrying { baud } => {
                    format!("Trying to change the DA baud rate to {baud}")
                }
                DaBaudChanged { baud } => format!(
                    "DA baud rate changed to {baud} (DA answered the sync at {baud})"
                ),
                DaBaudFallback(error) => {
                    format!("DA baud change failed, continuing at 115200: {error}")
                }
                NoDa2Bytes => "DA entry has no DA2 bytes".to_string(),
                DramConfigured {
                    ret,
                    ram_type,
                    chip_select,
                    size,
                    checksum,
                } => format!(
                    "DRAM configured: ret {ret} type 0x{ram_type:02x} chip_select {chip_select} size {size} (checksum 0x{checksum:04x})"
                ),
                DramNotNeeded => "No DRAM config needed.".to_string(),
                SocOkFailed(error) => format!("DA setup not accepted (SOC_OK): {error}"),
                Da2BootFailed(error) => format!("DA2 boot failed: {error}"),
                Da2Running => "DA2 running".to_string(),
                DaSetupFailed(error) => format!("DA setup failed: {error}"),
                ReadFlashInfoFailed(error) => format!("read_flash_info failed: {error}"),
                DaFinishFailed(error) => format!("DA finish failed: {error}"),
                DaFinished => "DA finished".to_string(),
                XFlashPacketLengthFailed(error) => {
                    format!("XFlash packet length failed: {error}")
                }
                XFlashSetupFailed(error) => format!("XFlash DA1 setup failed: {error}"),
                XFlashDa2BootFailed(error) => format!("XFlash DA2 boot failed: {error}"),
                XFlashStorageInfoFailed(error) => {
                    format!("XFlash storage info failed: {error}")
                }
                XFlashNandNoPmt => {
                    "NAND: PMT read on XFlash is not implemented yet.".to_string()
                }
                XFlashShutdownFailed(error) => format!("XFlash shutdown failed: {error}"),
                XmlReady => "XML DA ready".to_string(),
                XmlRuntimeSet => "runtime parameter set".to_string(),
                XmlRuntimeFailed(error) => {
                    format!("set runtime parameter failed: {error}")
                }
                XmlStartFailed(error) => format!("XML DA start failed: {error}"),
                GptFound {
                    partition_count,
                    sector_size,
                } => format!("GPT ({partition_count} partitions, sector {sector_size}):"),
                GptPartition(display) => format!("  {display}"),
                GptParseFailed { sector_size, error } => {
                    format!("GPT parse failed (sector {sector_size}): {error}")
                }
                GptReadFailed { sector_size, error } => {
                    format!("GPT read failed (sector {sector_size}): {error}")
                }
                GptUnknownKind => {
                    "XFlash GPT: unknown flash kind, no user-area params".to_string()
                }
                PmtFound { partition_count } => format!("PMT ({partition_count} partitions):"),
                PmtPartition(display) => format!("  {display}"),
                PmtReadFailed(error) => format!("PMT read failed: {error}"),
            },
            ChainLang::Spanish => match self {
                HandshakeFailed(error) => format!("Handshake BROM falló: {error}"),
                ChipInfoFailed(error) => format!("chip info falló: {error}"),
                BromVersionFailed(error) => {
                    format!("BROM version falló: {error} (usando 0)")
                }
                PreloaderVersionFailed(error) => {
                    format!("preloader version falló: {error} (usando 0)")
                }
                DaSelectFailed(error) => format!("DA select falló: {error}"),
                // Igual que en inglés: la consola y la GUI lo
                // emitían con el mismo texto, y el stepper de la
                // GUI lo lee por prefijo.
                DaSelected { path } => format!("DA: {path}"),
                DaAutoSelected { path } => {
                    format!("DA auto: {path} (la ruta pedida no cubría el chip)")
                }
                NoDaEntry(hw_code) => {
                    format!("no hay entrada DA para hw_code 0x{hw_code:04x}")
                }
                NoDa1Region => "La entrada DA no tiene región DA1".to_string(),
                NoDa1Bytes => "La entrada DA no tiene bytes DA1".to_string(),
                DaaOff => "DAA off, no se envía el auth.".to_string(),
                TargetConfigFailed(error) => {
                    format!("target config falló: {error} (se envía el auth igual)")
                }
                SendAuthFailed(error) => format!("send_auth falló: {error}"),
                AuthAccepted => "auth aceptado (SEND_AUTH OK)".to_string(),
                ReadAuthFailed { path, error } => {
                    format!("No se pudo leer el auth {path}: {error}")
                }
                SlaDisabled => "SLA de la DA desactivado.".to_string(),
                SlaAccepted => "firma SLA aceptada (SET_REMOTE_SEC_POLICY OK)".to_string(),
                SlaFailed(error) => format!("challenge SLA falló: {error}"),
                ReadSlaKeyFailed { path, error } => {
                    format!("No se pudo leer la clave SLA {path}: {error}")
                }
                SendDaFailed(error) => format!("send_da falló: {error}"),
                JumpDaFailed(error) => format!("jump_da falló: {error}"),
                DaUploaded(address) => format!("DA subida, saltando a 0x{address:08x}"),
                EmiBlob { version, len } => format!(
                    "EMI blob del preloader (versión 0x{version:x}, {len} bytes)"
                ),
                EmiNoBlob => {
                    "Sin blob EMI en el preloader; el setup DRAM fallará si la DA lo pide."
                        .to_string()
                }
                EmiReadFailed { path, error } => {
                    format!("No se pudo leer el preloader {path}: {error}")
                }
                DaStartFailed(error) => format!("DA start falló: {error}"),
                DaBaudTrying { baud } => {
                    format!("Intentando cambiar la velocidad serie de la DA a {baud}")
                }
                DaBaudChanged { baud } => {
                    format!(
                        "Velocidad serie de la DA cambiada a {baud} (la DA contestó al sync a {baud})"
                    )
                }
                DaBaudFallback(error) => {
                    format!("El cambio de velocidad de la DA falló, se sigue a 115200: {error}")
                }
                NoDa2Bytes => "La entrada DA no tiene bytes DA2".to_string(),
                DramConfigured {
                    ret,
                    ram_type,
                    chip_select,
                    size,
                    checksum,
                } => format!(
                    "DRAM configurada: ret {ret} tipo 0x{ram_type:02x} chip_select {chip_select} tamaño {size} (checksum 0x{checksum:04x})"
                ),
                DramNotNeeded => "No hace falta configuración DRAM.".to_string(),
                SocOkFailed(error) => format!("DA setup no aceptado (SOC_OK): {error}"),
                Da2BootFailed(error) => format!("DA2 boot falló: {error}"),
                Da2Running => "DA2 corriendo".to_string(),
                DaSetupFailed(error) => format!("DA setup falló: {error}"),
                ReadFlashInfoFailed(error) => format!("read_flash_info falló: {error}"),
                DaFinishFailed(error) => format!("DA finish falló: {error}"),
                // Igual que en inglés: el stepper de la GUI marca
                // el fin de la cadena con estas líneas exactas.
                DaFinished => "DA finished".to_string(),
                XFlashPacketLengthFailed(error) => {
                    format!("XFlash packet length falló: {error}")
                }
                XFlashSetupFailed(error) => format!("XFlash DA1 setup falló: {error}"),
                XFlashDa2BootFailed(error) => format!("XFlash DA2 boot falló: {error}"),
                XFlashStorageInfoFailed(error) => {
                    format!("XFlash storage info falló: {error}")
                }
                XFlashNandNoPmt => {
                    "NAND: la lectura PMT en XFlash aún no está implementada.".to_string()
                }
                XFlashShutdownFailed(error) => format!("XFlash shutdown falló: {error}"),
                // Excepción documentada: la consola vieja emitía
                // estas dos líneas en inglés (con 4 espacios) y
                // la GUI sin sangría; se mantienen tal cual para
                // no cambiar la salida de ningún lado.
                XmlReady => "    XML DA ready".to_string(),
                XmlRuntimeSet => "    runtime parameter set".to_string(),
                XmlRuntimeFailed(error) => {
                    format!("    set runtime parameter falló: {error}")
                }
                XmlStartFailed(error) => format!("    XML DA start falló: {error}"),
                GptFound {
                    partition_count,
                    sector_size,
                } => format!("    GPT ({partition_count} particiones, sector {sector_size}):"),
                GptPartition(display) => format!("      {display}"),
                GptParseFailed { sector_size, error } => {
                    format!("    GPT parse falló (sector {sector_size}): {error}")
                }
                GptReadFailed { sector_size, error } => {
                    format!("    GPT read falló (sector {sector_size}): {error}")
                }
                GptUnknownKind => {
                    "XFlash GPT: tipo de flash desconocido, sin parámetros de área de usuario"
                        .to_string()
                }
                PmtFound { partition_count } => {
                    format!("    PMT ({partition_count} particiones):")
                }
                PmtPartition(display) => format!("      {display}"),
                PmtReadFailed(error) => format!("    PMT read falló: {error}"),
            },
        }
    }
}

/// Tabla de particiones de la que salen los nombres que lee
/// el desplegable del panel de borrado (P1-4): la cadena los
/// entrega estructurados por `on_tables`, además de la línea
/// de texto de siempre ("MTK-GPT:" / "MTK-PMT:").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MtkTableKind {
    Gpt,
    Pmt,
}

/// Sumidero de salida de la cadena: el `emit` del llamador
/// más el idioma. `say` emite un mensaje de la cadena;
/// `line` emite una línea que ya es igual en los dos lados
/// (display() del chip/flash, "DA finished", centinelas).
/// `on_tables` es el sumidero estructurado de los nombres de
/// particiones (P1-4): si está, `table_names` lo llama con la
/// tabla y sus nombres, además de emitir la línea de texto.
/// La consola no lo usa (pasa None): no recibe líneas nuevas
/// ni cambios de comportamiento.
struct ChainOut<'a> {
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
    on_tables: Option<&'a mut dyn FnMut(MtkTableKind, Vec<String>)>,
}

impl ChainOut<'_> {
    fn say(&mut self, msg: ChainMsg) {
        let line = msg.render(self.lang);
        (self.emit)(line);
    }

    fn line(&mut self, text: String) {
        (self.emit)(text);
    }

    /// Nombres de una tabla de particiones leída: emite la
    /// línea de texto de siempre ("MTK-GPT: ..." /
    /// "MTK-PMT: ...") y, si hay sumidero estructurado, le
    /// pasa la tabla con los nombres (el desplegable del
    /// panel de borrado ya no parsea el texto).
    fn table_names(&mut self, kind: MtkTableKind, names: Vec<String>) {
        let sentinel = match kind {
            MtkTableKind::Gpt => "MTK-GPT:",
            MtkTableKind::Pmt => "MTK-PMT:",
        };
        (self.emit)(format!("{sentinel} {}", names.join(", ")));
        if let Some(on_tables) = self.on_tables.as_mut() {
            on_tables(kind, names);
        }
    }
}

/// La sesión DA2 en marcha: legacy o XFlash, según el
/// protocolo que hable el chip (damode). El borrado (y el
/// resto de operaciones por partición) se elige por esta
/// variante, nunca por un flag manual: una sesión XFlash
/// borra por XFlashSession::format y una legacy por
/// DaSession::erase_partition_any (ver
/// procedures::erase_partition_any).
pub(crate) enum DaChainSession {
    Legacy(DaSession),
    XFlash(XFlashSession),
}

impl DaChainSession {
    /// Termina la sesión DA2 en marcha: legacy con finish(),
    /// XFlash con shutdown() (apaga la DA al terminar la
    /// sesión; en la cadena, los fallos apagan la DA con
    /// shutdown_xflash antes de soltarla).
    pub(crate) fn finish(&mut self) -> Result<(), ChannelError> {
        match self {
            DaChainSession::Legacy(session) => session.finish(),
            DaChainSession::XFlash(session) => {
                session.shutdown(false, false, DaBootMode::Normal)
            }
        }
    }

    /// La sesión legacy, si la activa lo es: las operaciones
    /// que solo existen en legacy (seccfg, restauración de
    /// copias) la piden aquí y abortan con un mensaje claro
    /// si la sesión es XFlash.
    pub(crate) fn as_legacy_mut(&mut self) -> Option<&mut DaSession> {
        match self {
            DaChainSession::Legacy(session) => Some(session),
            DaChainSession::XFlash(_) => None,
        }
    }
}

/// El resultado de la cadena DA: la sesión DA2 en marcha con
/// su GPT/PMT, lista para operar. La sesión sigue viva (sin
/// finish): quien la recibe hace su operación y luego llama a
/// finish().
pub(crate) struct DaChain {
    pub(crate) session: DaChainSession,
    pub(crate) gpt: Option<GptTable>,
    pub(crate) pmt: Option<PmtTable>,
    /// Dispositivo del catálogo elegido para la cadena (None
    /// = sin dispositivo: DA por defecto y conjunto "Wipe
    /// data" por defecto). Solo lo pone la consola (sus
    /// modos de borrado leen de aquí el conjunto del
    /// modelo); la GUI no tiene catálogo y el probe tampoco,
    /// así que lo dejan en None.
    pub(crate) device: Option<MtkDevice>,
    /// hw_code del equipo (para el sidecar de los backups:
    /// la sesión legacy lo lleva dentro, la XFlash no).
    pub(crate) hw_code: Option<u16>,
}

/// Sesión mínima que necesita el paso SEND_AUTH: leer el
/// target_config (para saber si DAA está activo) y enviar el
/// auth. La implementa `MtkBromSession`; en tests la lleva un
/// falso que registra las llamadas sin hardware.
trait AuthSession {
    fn target_config(&mut self) -> Result<TargetConfig, ChannelError>;
    fn send_auth(&mut self, data: &[u8]) -> Result<(), ChannelError>;
}

impl AuthSession for MtkBromSession {
    fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.target_config()
    }

    fn send_auth(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.send_auth(data)
    }
}

/// Sesión mínima que necesita el paso SLA challenge: leer
/// si el SLA de la DA está activado y el reto de firmware,
/// y enviar la respuesta SLA. La implementa
/// `XFlashSession`; en tests la lleva un falso que
/// registra las llamadas sin hardware.
trait SlaSession {
    fn sla_status(&mut self) -> Result<bool, ChannelError>;
    fn dev_fw_info(&mut self) -> Result<Vec<u8>, ChannelError>;
    fn sla_challenge(&mut self, signature: &[u8]) -> Result<(), ChannelError>;
}

impl SlaSession for XFlashSession {
    fn sla_status(&mut self) -> Result<bool, ChannelError> {
        self.get_sla_status()
    }

    fn dev_fw_info(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.get_dev_fw_info()
    }

    fn sla_challenge(&mut self, signature: &[u8]) -> Result<(), ChannelError> {
        self.sla_challenge(signature)
    }
}

/// Lee el fichero con la respuesta SLA de 256 bytes (lo
/// lee entero en RAM: son 256 bytes; la longitud exacta se
/// valida después, en validate_sla_signature).
fn read_sla_key_file(path: &str) -> Result<Vec<u8>, ChannelError> {
    std::fs::read(path).map_err(|error| {
        ChannelError::Protocol(format!("cannot read SLA key file {path}: {error}"))
    })
}

/// Paso SLA challenge de la DA XFlash (mtkclient
/// xflash_lib.py handle_sla + set_remote_sec_policy, SOLO
/// la parte legítima challenge-response con la clave que
/// aporta el usuario): tras boot_to_da2, si se dio un
/// fichero con la respuesta SLA y la DA tiene el SLA
/// activado, se envía con SET_REMOTE_SEC_POLICY
/// (DeviceCtrl 0x02000B) y solo se sigue si la DA la
/// acepta (status 0). Sin fichero, el paso se salta en
/// silencio y el flujo sigue como antes, igual que
/// SEND_AUTH. Con SLA desactivado tampoco se lee el
/// fichero ni se envía nada.
///
/// La respuesta tiene que ser EXACTAMENTE 256 bytes: en
/// mtkclient es el cifrado RSA-OAEP/SHA-256 del reto de 16
/// bytes de GET_DEV_FW_INFO con la clave RSA OEM de 2048
/// bits (Library/Auth/sla.py generate_da_sla_signature).
/// ALEJA no firma: no tiene ni guarda ninguna clave
/// privada RSA; el fichero lo aporta el usuario ya firmado
/// (p. ej. por el servidor OEM para el reto de este
/// arranque). Sin una clave OEM válida esto NO pasa el
/// SLA/DAA de la DA. El dummy de 256 ceros que prueba
/// mtkclient como último recurso está PROHIBIDO aquí y se
/// rechaza antes de enviar nada.
///
/// Esto por sí solo NO arregla el 0x7017 del A125U1: eso
/// es DAA a nivel BROM y necesita un .auth válido vía
/// SEND_AUTH antes de subir la DA1.
///
/// Devuelve true si la cadena sigue, false si debe
/// abortarse: no se pudo leer el estado SLA ni el reto, el
/// fichero no se pudo leer o no trae 256 bytes válidos, o
/// la DA rechazó la firma. A diferencia de SEND_AUTH, aquí
/// NO hay fail-open: si el usuario pidió SLA explícito con
/// un fichero y no se puede comprobar, seguir sería dejar
/// la DA sin autenticar y que las operaciones de después
/// fallaran sin explicar por qué.
fn sla_challenge_step(
    out: &mut ChainOut,
    xf: &mut dyn SlaSession,
    sla_key_path: &str,
) -> bool {
    if sla_key_path.is_empty() {
        return true;
    }
    let enabled = match xf.sla_status() {
        Ok(enabled) => enabled,
        Err(error) => {
            out.say(ChainMsg::SlaFailed(error.to_string()));
            return false;
        }
    };
    if !enabled {
        out.say(ChainMsg::SlaDisabled);
        return true;
    }
    // El reto de este arranque: la firma del fichero tiene
    // que ser la de ESTE reto; sin él no hay nada que
    // verificar y se aborta.
    if let Err(error) = xf
        .dev_fw_info()
        .and_then(|info| sla_challenge_from_dev_fw_info(&info).map(|_| ()))
    {
        out.say(ChainMsg::SlaFailed(error.to_string()));
        return false;
    }
    match read_sla_key_file(sla_key_path) {
        Ok(signature) => {
            if let Err(error) = validate_sla_signature(&signature) {
                out.say(ChainMsg::SlaFailed(error.to_string()));
                return false;
            }
            match xf.sla_challenge(&signature) {
                Ok(()) => {
                    out.say(ChainMsg::SlaAccepted);
                    true
                }
                Err(error) => {
                    out.say(ChainMsg::SlaFailed(format!(
                        "{error} (the SLA file must be the OEM signature of this boot's 16-byte challenge; without a valid OEM key this cannot pass DA SLA)"
                    )));
                    false
                }
            }
        }
        Err(error) => {
            out.say(ChainMsg::ReadSlaKeyFailed {
                path: sla_key_path.to_string(),
                error: error.to_string(),
            });
            false
        }
    }
}

/// Paso SEND_AUTH de DAA (0xE2) antes de subir la DA1, en la
/// cadena BROM -> DA: si se dio un fichero .auth y el BROM
/// tiene DAA activo, se envía con SEND_AUTH; sin él, la DA se
/// rechaza con 0x7017. El fail-open es deliberado: si el
/// target_config no se puede leer, el fichero se envía igual
/// (es una petición explícita del usuario y el BROM es la
/// autoridad final sobre si el auth es válido). Si dice DAA
/// off, no se envía. Sin fichero, el paso se salta en silencio
/// y el flujo sigue como antes (sin aviso de Auth vacío, por
/// decisión del usuario).
/// Devuelve true si la cadena sigue, false si debe abortarse:
/// no se pudo leer el fichero, o el BROM rechazó el auth.
fn send_auth_step(
    out: &mut ChainOut,
    session: &mut dyn AuthSession,
    auth_path: &str,
) -> bool {
    if auth_path.is_empty() {
        return true;
    }
    let send = match session.target_config() {
        Ok(config) => {
            if config.daa {
                true
            } else {
                out.say(ChainMsg::DaaOff);
                false
            }
        }
        Err(error) => {
            out.say(ChainMsg::TargetConfigFailed(error.to_string()));
            true
        }
    };
    if !send {
        return true;
    }
    match read_auth_file(auth_path) {
        Ok(auth_data) => {
            if let Err(error) = session.send_auth(&auth_data) {
                out.say(ChainMsg::SendAuthFailed(error.to_string()));
                return false;
            }
            out.say(ChainMsg::AuthAccepted);
            true
        }
        Err(error) => {
            out.say(ChainMsg::ReadAuthFailed {
                path: auth_path.to_string(),
                error: error.to_string(),
            });
            false
        }
    }
}

/// Apaga la DA XFlash antes de soltar la sesión en un
/// fallo de la cadena (si no, el equipo queda en modo DA):
/// el mismo gesto en los seis fallos de la rama XFlash
/// (packet length, setup DA1, sin DA2, boot DA2, SLA y
/// storage info). Un fallo del propio apagado se emite
/// con XFlashShutdownFailed, como la rama legacy emite
/// DaFinishFailed cuando su finish() falla: antes se
/// tragaba en silencio con `let _ =` y la variante no
/// tenía ningún emisor.
fn shutdown_xflash(out: &mut ChainOut, xf: &mut XFlashSession) {
    if let Err(error) = xf.shutdown(false, false, DaBootMode::Normal) {
        out.say(ChainMsg::XFlashShutdownFailed(error.to_string()));
    }
}

/// Cadena BROM -> DA1 -> setup -> DA2 (hilo de trabajo en la
/// GUI, llamada directa en la consola): espejo de la antigua
/// main.rs::probe_da, con una diferencia: el setup va por
/// send_setup_with_dram, que cubre el caso sin DRAM
/// (devuelve None) y el flujo 0xBC3 con el blob EMI del
/// preloader que se le pase. Devuelve la sesión DA2 en marcha
/// con su GPT/PMT, o None si no hay sesión con la que seguir
/// (el motivo ya quedó en el log). No llama a finish(): quien
/// recibe la cadena hace su operación y luego la termina.
/// `auth_path` es el fichero .auth (vacío = sin auth): si se
/// da uno y el BROM tiene DAA activo, se envía con SEND_AUTH
/// antes de la DA; sin él, la DA se rechaza con 0x7017.
/// El fail-open es deliberado: si target_config() no se puede
/// leer, el fichero se envía igual (es una petición explícita
/// del usuario y el BROM es la autoridad final sobre si el auth
/// es válido). El paso vive en send_auth_step, que usa la misma
/// cadena para la consola, la GUI y los jobs legacy
/// (erase/seccfg/restore), que pasan su propio auth_path.
/// `sla_key_path` es el fichero con la respuesta SLA de 256
/// bytes (vacío = sin SLA): solo se usa en la rama XFlash,
/// tras boot_to_da2, si la DA tiene el SLA activado (ver
/// sla_challenge_step); en Legacy y XML no se usa.
pub(crate) fn run_da_chain<'a>(
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
    session: MtkBromSession,
    da_path: &str,
    preloader_path: &str,
    auth_path: &str,
    sla_key_path: &str,
    table_sentinels: bool,
) -> Option<DaChain> {
    run_da_chain_with_table_sink(
        emit,
        lang,
        session,
        da_path,
        preloader_path,
        auth_path,
        sla_key_path,
        table_sentinels,
        None,
    )
}

/// Como `run_da_chain`, con sumidero estructurado para los
/// nombres de las tablas de particiones (P1-4): la GUI pasa
/// aquí el callback que manda `JobEvent::MtkPartitions` al
/// canal del job. La consola usa `run_da_chain` (sin
/// callback) y no cambia nada para ella.
pub(crate) fn run_da_chain_with_table_sink<'a>(
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
    session: MtkBromSession,
    da_path: &str,
    preloader_path: &str,
    auth_path: &str,
    sla_key_path: &str,
    table_sentinels: bool,
    on_tables: Option<&'a mut dyn FnMut(MtkTableKind, Vec<String>)>,
) -> Option<DaChain> {
    run_da_chain_inner(
        emit,
        lang,
        ChainStart::Fresh,
        session,
        da_path,
        preloader_path,
        auth_path,
        sla_key_path,
        table_sentinels,
        on_tables,
    )
}

/// Como `run_da_chain_with_table_sink`, pero con la sesión
/// BROM ya conectada: el llamador hizo handshake + chip_info
/// y pasa el hw_code leído (el probe de main.rs: su
/// probe_mediatek ya hizo handshake, chip_info,
/// target_config y read_mtk_info antes de llamar). La cadena
/// no repite el handshake ni la lectura del chip: un segundo
/// handshake sobre el BROM ya conectado es tráfico de más y
/// la línea del chip saldría dos veces. Sin preloader no hay
/// EMI: `preloader_path` vacío deja el blob en None y el
/// setup va por `send_setup_with_dram` sin blob (ver el
/// comentario del EMI en el núcleo).
pub(crate) fn run_da_chain_preconnected<'a>(
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
    session: MtkBromSession,
    hw_code: u16,
    da_path: &str,
    preloader_path: &str,
    auth_path: &str,
    sla_key_path: &str,
    table_sentinels: bool,
    on_tables: Option<&'a mut dyn FnMut(MtkTableKind, Vec<String>)>,
) -> Option<DaChain> {
    run_da_chain_inner(
        emit,
        lang,
        ChainStart::Preconnected { hw_code },
        session,
        da_path,
        preloader_path,
        auth_path,
        sla_key_path,
        table_sentinels,
        on_tables,
    )
}

/// Cómo empieza la cadena: sesión BROM fresca (handshake +
/// chip_info dentro, lo que hacen la GUI y la consola) o
/// sesión ya conectada por el llamador (el probe: handshake
/// + chip_info ya hechos fuera, con el hw_code leído).
enum ChainStart {
    Fresh,
    Preconnected { hw_code: u16 },
}

/// El núcleo único de la cadena BROM -> DA1 -> setup -> DA2
/// (ver `run_da_chain_with_table_sink`): las entradas
/// públicas solo eligen el arranque y delegan aquí.
fn run_da_chain_inner<'a>(
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
    start: ChainStart,
    mut session: MtkBromSession,
    da_path: &str,
    preloader_path: &str,
    auth_path: &str,
    sla_key_path: &str,
    table_sentinels: bool,
    on_tables: Option<&'a mut dyn FnMut(MtkTableKind, Vec<String>)>,
) -> Option<DaChain> {
    let mut out = ChainOut {
        emit,
        lang,
        on_tables,
    };
    // Datos del equipo para el informe estructurado de
    // fallos (failure_report): se capturan antes del
    // handshake, el primer paso que puede fallar; la sesión
    // se consume en into_channel() antes de los pasos del
    // DA, así que después ya no se podría preguntar. Por
    // serie (COM) no hay VID/PID (None) y el SoC solo
    // existe tras chip_info: lo que no se sabe se omite en
    // cada punto, no se inventa.
    let (vid, pid) = match session.usb_ids() {
        Some((vid, pid)) => (Some(vid), Some(pid)),
        None => (None, None),
    };
    // SoC que se conoce en un punto de la cadena: nombre
    // del chip de la tabla, o el hw_code leído si el chip
    // no está en ella; None antes de chip_info.
    let soc_for = |hw_code: Option<u16>| {
        hw_code.map(|code| {
            chip_for_brom_hw_code(code)
                .map(|chip| chip.name.to_string())
                .unwrap_or_else(|| format!("hw_code 0x{code:04x}"))
        })
    };
    // Un fallo de la cadena: además de la línea de siempre
    // para la consola/GUI (ChainMsg), el bloque FALLO en el
    // log de sesión con el paso exacto.
    let report = |step: &'static str, hw_code: Option<u16>, error: &str| {
        record_failure(&FailureReport {
            step,
            vid,
            pid,
            soc: soc_for(hw_code),
            error: error.to_string(),
        });
    };
    // Arranque: sesión fresca (handshake + chip_info dentro)
    // o ya conectada por el llamador (probe: el hw_code viene
    // leído y la línea del chip ya salió fuera).
    let hw_code = match start {
        ChainStart::Fresh => {
            if let Err(error) = session.handshake() {
                out.say(ChainMsg::HandshakeFailed(error.to_string()));
                report("handshake", None, &error.to_string());
                return None;
            }
            match session.chip_info() {
                Ok(info) => {
                    out.line(info.display());
                    info.hw_code
                }
                Err(error) => {
                    out.say(ChainMsg::ChipInfoFailed(error.to_string()));
                    return None;
                }
            }
        }
        ChainStart::Preconnected { hw_code } => hw_code,
    };
    // Versiones para el setup de la DA1 (se leen en BROM, antes
    // de jump_da: después ya no hay BROM que preguntar).
    let brom_ver = match session.brom_version() {
        Ok(version) => version,
        Err(error) => {
            out.say(ChainMsg::BromVersionFailed(error.to_string()));
            0
        }
    };
    let bl_ver = match session.preloader_version() {
        Ok(version) => version,
        Err(error) => {
            out.say(ChainMsg::PreloaderVersionFailed(error.to_string()));
            0
        }
    };
    // Qué DA usar lo decide el chip: la ruta pedida es solo la
    // pista (si no cubre el chip, se busca solo entre los DA
    // del paquete y de la carpeta mtk-da/).
    let selection = match select_da_for_hw_code(hw_code, da_path) {
        Ok(selection) => selection,
        Err(error) => {
            out.say(ChainMsg::DaSelectFailed(error.to_string()));
            return None;
        }
    };
    if selection.auto_picked {
        out.say(ChainMsg::DaAutoSelected {
            path: selection.path.clone(),
        });
    } else {
        out.say(ChainMsg::DaSelected {
            path: selection.path.clone(),
        });
    }
    let da_file = selection.data;
    let da = selection.file;
    let Some(entry) = da.find_entry_for_brom_hw_code(hw_code) else {
        out.say(ChainMsg::NoDaEntry(hw_code));
        return None;
    };
    let Some(region) = entry.regions.get(entry.da1_index()) else {
        out.say(ChainMsg::NoDa1Region);
        return None;
    };
    let Some(da1) = da.da1_bytes(&da_file, entry) else {
        out.say(ChainMsg::NoDa1Bytes);
        return None;
    };
    let da2 = da.da2_bytes(&da_file, entry);
    let da2_region = entry.regions.get(entry.da2_index());
    // Auth de DAA (SEND_AUTH 0xE2), solo si se dio un fichero:
    // ver send_auth_step (mismo paso para la cadena principal
    // y para los jobs legacy de erase/seccfg/restore).
    if !send_auth_step(&mut out, &mut session, auth_path) {
        return None;
    }
    if let Err(error) = session.send_da(region.load_address, da1, region.sig_len) {
        out.say(ChainMsg::SendDaFailed(error.to_string()));
        report("send_da", Some(hw_code), &error.to_string());
        return None;
    }
    if let Err(error) = session.jump_da(region.load_address) {
        out.say(ChainMsg::JumpDaFailed(error.to_string()));
        report("jump_da", Some(hw_code), &error.to_string());
        return None;
    }
    out.say(ChainMsg::DaUploaded(region.load_address));
    // Blob EMI del preloader, solo si se dio uno: sin él, el
    // flujo 0xBC3 se para con el id DRAM. Lo usan la DA legacy
    // (send_setup_with_dram) y la XFlash (setup_da1).
    let emi = if preloader_path.is_empty() {
        None
    } else {
        match std::fs::read(preloader_path) {
            Ok(bytes) => match extract_emi(&bytes, false) {
                Some(blob) => {
                    out.say(ChainMsg::EmiBlob {
                        version: blob.version,
                        len: blob.data.len(),
                    });
                    Some(blob)
                }
                None => {
                    out.say(ChainMsg::EmiNoBlob);
                    None
                }
            },
            Err(error) => {
                // Intencional y como antes en los dos lados: si el
                // preloader no se puede leer, la cadena sigue sin
                // EMI (emi = None); el setup DRAM fallará después
                // solo si la DA lo pide (ver EmiNoBlob).
                out.say(ChainMsg::EmiReadFailed {
                    path: preloader_path.to_string(),
                    error: error.to_string(),
                });
                None
            }
        }
    };
    // Protocolo por chip (damode): la tabla dice si el chip
    // habla Legacy, XFlash o XML. Si el chip no está en la
    // tabla, se cae al marcador del fichero (V6 -> XML, resto
    // -> Legacy); un fichero sin marcador no se arranca.
    let damode = match damode_for_brom_hw_code(hw_code) {
        Some(damode) => {
            if let Some(chip) = chip_for_brom_hw_code(hw_code) {
                out.line(format!(
                    "Chip {}: protocolo {} (dacode 0x{:04x})",
                    chip.name,
                    damode.label(),
                    chip.dacode
                ));
            }
            damode
        }
        None => match da_file_kind(&da_file) {
            DaKind::V6 => DaMode::Xml,
            DaKind::Legacy => DaMode::Legacy,
            DaKind::Unknown => {
                out.line(format!(
                    "chip 0x{hw_code:04x} no está en la tabla de chips y el fichero DA no se reconoce"
                ));
                return None;
            }
        },
    };
    let channel = session.into_channel();
    // Si se pidió el cambio de velocidad del DA, se lee aquí:
    // el flag vive en el canal serie y DaSession::start() lo
    // consume al pasárselo, y DaSession no lo expone, así que
    // después ya no se puede preguntar. Solo lo usa la rama
    // Legacy (el D2 es un comando del DA legacy); en XFlash y
    // XML el flag queda sin aplicar, como antes.
    let da_high_baud_requested = matches!(
        &channel,
        MtkChannel::Serial(serial) if serial.da_high_baud_requested()
    );
    match damode {
        DaMode::Legacy => {
            let mut da_session = match DaSession::start(channel) {
                Ok(da_session) => da_session,
                Err(error) => {
                    out.say(ChainMsg::DaStartFailed(error.to_string()));
                    report("DaSession::start", Some(hw_code), &error.to_string());
                    return None;
                }
            };
            if let Some(info) = &da_session.info {
                out.line(format!("    {}", info.display()));
            }
            if let Some(da1_info) = &da_session.da1_info {
                out.line(format!("    {}", da1_info.display()));
            }
            // Cambio de velocidad serie del DA a 460800, opt-in
            // y con fallback (ver SerialChannel::change_baud):
            // solo se intenta si se pidió antes de la cadena
            // (por defecto no se pide y todo sigue a 115200);
            // el intento se registra antes de aplicarlo (la
            // línea Trying), el éxito dice que la DA contestó
            // al sync a 460800 y el fallo trae el motivo con
            // el estado del fallback a 115200. Si falla, el
            // puerto ya volvió a 115200 y la cadena sigue: el
            // setup lo dirá si la DA no contesta. Solo Legacy:
            // el D2 es un comando del DA legacy (SPEED_CMD en
            // dalegacy_param.py); las DA XFlash/XML no lo
            // hablan.
            if da_high_baud_requested {
                out.say(ChainMsg::DaBaudTrying { baud: DA_BAUD_RATE });
            }
            match da_session.apply_requested_da_baud() {
                Ok(Some(baud)) => out.say(ChainMsg::DaBaudChanged { baud }),
                Ok(None) => {}
                Err(error) => out.say(ChainMsg::DaBaudFallback(error.to_string())),
            }
            da_session.hw_code = Some(hw_code);
            // El tipo de flash sale de la fase DA1 (ya validada
            // en start()); si no llegó, Unknown usa los valores
            // por defecto del setup.
            let flash_type = da_session
                .da1_info
                .as_ref()
                .map_or(LegacyFlashType::Unknown, |info| info.flash_type);
            let mut da2_running = false;
            if let (Some(da2), Some(da2_region)) = (da2, da2_region) {
                match da_session.send_setup_with_dram(
                    hw_code,
                    brom_ver,
                    bl_ver,
                    flash_type,
                    emi.as_ref(),
                ) {
                    Ok(dram) => {
                        match dram {
                            Some(dram) => out.say(ChainMsg::DramConfigured {
                                ret: dram.ret,
                                ram_type: dram.ram_type,
                                chip_select: dram.chip_select,
                                size: human_size(dram.size),
                                checksum: dram.checksum,
                            }),
                            None => out.say(ChainMsg::DramNotNeeded),
                        }
                        match da_session.expect_soc_ok() {
                            Ok(()) => match da_session.boot_to_da2(da2, da2_region.load_address)
                            {
                                Ok(()) => {
                                    da2_running = true;
                                    out.say(ChainMsg::Da2Running);
                                }
                                Err(error) => {
                                    out.say(ChainMsg::Da2BootFailed(error.to_string()));
                                    report("boot_to_da2", Some(hw_code), &error.to_string());
                                }
                            },
                            Err(error) => {
                                out.say(ChainMsg::SocOkFailed(error.to_string()))
                            }
                        }
                    }
                    Err(error) => out.say(ChainMsg::DaSetupFailed(error.to_string())),
                }
            } else {
                out.say(ChainMsg::NoDa2Bytes);
            }
            let mut gpt = None;
            let mut pmt = None;
            if da2_running {
                match da_session.read_flash_info() {
                    Ok(flash_info) => {
                        out.line(format!("    {}", flash_info.display()));
                        if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                            if let Some(total) = flash_info.total_size_bytes {
                                gpt = read_gpt_table(
                                    &mut out,
                                    total,
                                    table_sentinels,
                                    &mut |bytes_needed| {
                                        da_session.read_flash(0, u64::from(bytes_needed))
                                    },
                                );
                            }
                        }
                        // PMT: en NAND no hay GPT; la tabla PMT
                        // es la que resuelve particiones por
                        // nombre.
                        if matches!(flash_info.kind, FlashKind::Nand) {
                            pmt = read_pmt_table(&mut out, &mut da_session, table_sentinels);
                        }
                    }
                    Err(error) => {
                        out.say(ChainMsg::ReadFlashInfoFailed(error.to_string()));
                    }
                }
            }
            // La sesión solo se devuelve si la DA2 corre y la
            // flash info quedó leída (sin ella no hay límites
            // de escritura y el seccfg no puede operar seguro):
            // si no, se termina aquí, como hace probe_da.
            if da2_running && da_session.flash_info.is_some() {
                return Some(DaChain {
                    session: DaChainSession::Legacy(da_session),
                    gpt,
                    pmt,
                    // La consola lo pone tras la llamada (su
                    // dispositivo del catálogo); la GUI y el
                    // probe no lo tienen.
                    device: None,
                    hw_code: Some(hw_code),
                });
            }
            match da_session.finish() {
                Ok(()) => out.say(ChainMsg::DaFinished),
                Err(error) => out.say(ChainMsg::DaFinishFailed(error.to_string())),
            }
            None
        }
        DaMode::XFlash => {
            // La DA1 XFlash ya escucha tras el jump: sync +
            // setup + DA2 + flash info + GPT. Devuelve la
            // sesión XFlash en marcha (sin apagarla: quien la
            // recibe hace su operación y luego la termina con
            // finish(), que apaga la DA): el borrado va por
            // XFlashSession::format, no por la legacy (ver
            // procedures::erase_partition_any). En NAND no hay
            // GPT y la lectura PMT aún no está implementada:
            // la cadena vuelve con las tablas vacías y el
            // borrado aborta sin borrar nada (la partición no
            // se puede resolver).
            let mut xf = XFlashSession::start(channel);
            xf.set_dacode(entry.hw_code as u32);
            match xf.get_packet_length() {
                Ok((write, read)) => out.line(format!(
                    "XFlash packet length: write {write}, read {read}"
                )),
                Err(error) => {
                    out.say(ChainMsg::XFlashPacketLengthFailed(error.to_string()));
                    shutdown_xflash(&mut out, &mut xf);
                    return None;
                }
            }
            match xf.setup_da1(emi.as_ref().map(|blob| blob.data.as_slice())) {
                Ok(()) => out.line("XFlash DA1 setup OK".to_string()),
                Err(error) => {
                    out.say(ChainMsg::XFlashSetupFailed(error.to_string()));
                    shutdown_xflash(&mut out, &mut xf);
                    return None;
                }
            }
            let (Some(da2), Some(da2_region)) = (da2, da2_region) else {
                out.say(ChainMsg::NoDa2Bytes);
                shutdown_xflash(&mut out, &mut xf);
                return None;
            };
            match xf.boot_to_da2(da2, da2_region.load_address) {
                Ok(()) => out.say(ChainMsg::Da2Running),
                Err(error) => {
                    out.say(ChainMsg::XFlashDa2BootFailed(error.to_string()));
                    report("boot_to_da2", Some(hw_code), &error.to_string());
                    shutdown_xflash(&mut out, &mut xf);
                    return None;
                }
            }
            // SLA challenge de la DA (mtkclient upload_da:
            // tras boot_to_da2 se pregunta el SLA y, si está
            // activado, se responde con la firma del usuario):
            // ver sla_challenge_step. Si la DA rechaza la
            // firma se apaga la DA antes de soltar la sesión,
            // como en los demás fallos de esta rama.
            if !sla_challenge_step(&mut out, &mut xf, sla_key_path) {
                shutdown_xflash(&mut out, &mut xf);
                return None;
            }
            // La sesión solo se devuelve si la flash info
            // quedó leída (sin ella no hay límites de
            // escritura ni parámetros del área de usuario y
            // el borrado no puede operar seguro): si no, se
            // apaga la DA aquí, como hace la rama legacy
            // cuando no hay flash info.
            match xf.get_storage_info() {
                Ok(flash_info) => {
                    out.line(format!("    {}", flash_info.display()));
                    let mut gpt = None;
                    if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                        if let Some(total) = flash_info.total_size_bytes {
                            // Sin parámetros del área de usuario
                            // no hay lectura: el tipo desconocido
                            // no se inventa (GptUnknownKind).
                            if let Ok((storage, parttype)) =
                                xf_user_area_params(flash_info.kind)
                            {
                                gpt = read_gpt_table(
                                    &mut out,
                                    total,
                                    table_sentinels,
                                    &mut |bytes_needed| {
                                        xf.read_data(
                                            storage,
                                            parttype,
                                            0,
                                            bytes_needed as u64,
                                        )
                                    },
                                );
                            } else {
                                out.say(ChainMsg::GptUnknownKind);
                            }
                        }
                    }
                    if matches!(flash_info.kind, FlashKind::Nand) {
                        out.say(ChainMsg::XFlashNandNoPmt);
                    }
                    return Some(DaChain {
                        session: DaChainSession::XFlash(xf),
                        gpt,
                        pmt: None,
                        // La consola lo pone tras la llamada
                        // (su dispositivo del catálogo); la GUI
                        // y el probe no lo tienen.
                        device: None,
                        hw_code: Some(hw_code),
                    });
                }
                Err(error) => {
                    out.say(ChainMsg::XFlashStorageInfoFailed(error.to_string()));
                }
            }
            shutdown_xflash(&mut out, &mut xf);
            None
        }
        DaMode::Xml => {
            let mut xml = XmlSession::start(channel);
            match xml.wait_start() {
                Ok(()) => {
                    out.say(ChainMsg::XmlReady);
                    match xml.set_runtime_parameter() {
                        Ok(()) => out.say(ChainMsg::XmlRuntimeSet),
                        Err(error) => {
                            out.say(ChainMsg::XmlRuntimeFailed(error.to_string()))
                        }
                    }
                }
                Err(error) => out.say(ChainMsg::XmlStartFailed(error.to_string())),
            }
            out.line(
                "XML DA: no flash info is read here (same as the console probe).".to_string(),
            );
            None
        }
    }
}

/// Lee la GPT del equipo: primeros 34 sectores, con sector
/// de 512 bytes primero y 4096 si no hay GPT. Solo se llama
/// con el tamaño del flash ya conocido. El lector lo pone el
/// llamador, según la sesión: la legacy lee con
/// DaSession::read_flash y la XFlash con
/// XFlashSession::read_data del área de usuario (la pareja
/// storage/parttype la resuelve el llamador antes, con
/// xf_user_area_params). Un solo cuerpo para las dos: antes
/// había dos espejos (read_gpt_table y read_gpt_table_xflash)
/// con el mismo bucle de eventos y el mismo centinela.
/// Con `table_sentinels` emite además la línea "MTK-GPT: ..."
/// con los nombres, para el desplegable del panel de borrado.
fn read_gpt_table(
    out: &mut ChainOut,
    total_size_bytes: u64,
    table_sentinels: bool,
    read: &mut dyn FnMut(u32) -> Result<Vec<u8>, ChannelError>,
) -> Option<GptTable> {
    let table = read_gpt_table_with_reader(
        total_size_bytes,
        read,
        &mut |event| match event {
            GptReadEvent::Found {
                partition_count,
                sector_size,
            } => out.say(ChainMsg::GptFound {
                partition_count,
                sector_size,
            }),
            GptReadEvent::Partition(display) => {
                out.say(ChainMsg::GptPartition(display))
            }
            GptReadEvent::ParseFailed { sector_size, error } => {
                out.say(ChainMsg::GptParseFailed {
                    sector_size,
                    error: error.to_string(),
                })
            }
            GptReadEvent::ReadFailed { sector_size, error } => {
                out.say(ChainMsg::GptReadFailed {
                    sector_size,
                    error: error.to_string(),
                })
            }
        },
    );
    if table_sentinels {
        if let Some(table) = &table {
            // Nombres para el desplegable del panel de
            // borrado (línea de texto + evento estructurado).
            let names: Vec<String> = table
                .partitions
                .iter()
                .map(|partition| partition.name.clone())
                .collect();
            out.table_names(MtkTableKind::Gpt, names);
        }
    }
    table
}

/// Lee la PMT del equipo por la DA: solo tiene sentido en
/// NAND, donde no hay GPT. Con `table_sentinels` emite además
/// la línea "MTK-PMT: ..." con los nombres, para el
/// desplegable del panel de borrado.
fn read_pmt_table(
    out: &mut ChainOut,
    da: &mut DaSession,
    table_sentinels: bool,
) -> Option<PmtTable> {
    let table = read_pmt_table_with_reader(
        || da.read_pmt(),
        &mut |event| match event {
            PmtReadEvent::Found { partition_count } => {
                out.say(ChainMsg::PmtFound { partition_count })
            }
            PmtReadEvent::Partition(display) => {
                out.say(ChainMsg::PmtPartition(display))
            }
            PmtReadEvent::ReadFailed { error } => {
                out.say(ChainMsg::PmtReadFailed(error.to_string()))
            }
        },
    );
    if table_sentinels {
        if let Some(table) = &table {
            // Nombres para el desplegable del panel de
            // borrado (línea de texto + evento estructurado).
            let names: Vec<String> = table
                .partitions
                .iter()
                .map(|partition| partition.name.clone())
                .collect();
            out.table_names(MtkTableKind::Pmt, names);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los mensajes de la cadena, en los dos idiomas, con
    /// las líneas exactas que emitían la consola y la GUI
    /// antes de la unificación (incluida la indentación de
    /// la consola en tablas y XML).
    /// Los nombres de las tablas salen por los dos sumideros
    /// a la vez (P1-4): la línea de texto de siempre y el
    /// callback estructurado con la tabla y los nombres. Sin
    /// callback, solo sale la línea (el caso de la consola).
    #[test]
    fn table_names_emits_text_line_and_structured_callback() {
        let mut lines: Vec<String> = Vec::new();
        let mut seen: Vec<(MtkTableKind, Vec<String>)> = Vec::new();
        {
            let mut out = ChainOut {
                emit: &mut |line| lines.push(line),
                lang: ChainLang::English,
                on_tables: Some(&mut |kind, names| seen.push((kind, names))),
            };
            out.table_names(
                MtkTableKind::Gpt,
                vec!["boot".to_string(), "system".to_string()],
            );
            out.table_names(MtkTableKind::Pmt, vec!["nvram".to_string()]);
        }
        assert_eq!(
            lines,
            vec!["MTK-GPT: boot, system", "MTK-PMT: nvram"]
        );
        assert_eq!(
            seen,
            vec![
                (
                    MtkTableKind::Gpt,
                    vec!["boot".to_string(), "system".to_string()]
                ),
                (MtkTableKind::Pmt, vec!["nvram".to_string()]),
            ]
        );
        // Sin callback: la línea sale igual y no hay nada más
        // que comprobar (no hay pánico por el None).
        let mut lines: Vec<String> = Vec::new();
        {
            let mut out = ChainOut {
                emit: &mut |line| lines.push(line),
                lang: ChainLang::English,
                on_tables: None,
            };
            out.table_names(MtkTableKind::Gpt, vec!["boot".to_string()]);
        }
        assert_eq!(lines, vec!["MTK-GPT: boot"]);
    }

    #[test]
    fn chain_messages_render_both_languages() {
        assert_eq!(
            ChainMsg::Da2Running.render(ChainLang::English),
            "DA2 running"
        );
        assert_eq!(
            ChainMsg::Da2Running.render(ChainLang::Spanish),
            "DA2 corriendo"
        );
        assert_eq!(
            ChainMsg::HandshakeFailed("boom".to_string()).render(ChainLang::English),
            "BROM handshake failed: boom"
        );
        assert_eq!(
            ChainMsg::HandshakeFailed("boom".to_string()).render(ChainLang::Spanish),
            "Handshake BROM falló: boom"
        );
        assert_eq!(
            ChainMsg::DramConfigured {
                ret: 0,
                ram_type: 0x02,
                chip_select: 0,
                size: "3 GiB".to_string(),
                checksum: 0x1234,
            }
            .render(ChainLang::English),
            "DRAM configured: ret 0 type 0x02 chip_select 0 size 3 GiB (checksum 0x1234)"
        );
        assert_eq!(
            ChainMsg::DramConfigured {
                ret: 0,
                ram_type: 0x02,
                chip_select: 0,
                size: "3 GiB".to_string(),
                checksum: 0x1234,
            }
            .render(ChainLang::Spanish),
            "DRAM configurada: ret 0 tipo 0x02 chip_select 0 tamaño 3 GiB (checksum 0x1234)"
        );
        assert_eq!(
            ChainMsg::XmlReady.render(ChainLang::English),
            "XML DA ready"
        );
        assert_eq!(
            ChainMsg::XmlReady.render(ChainLang::Spanish),
            "    XML DA ready"
        );
        // Las líneas del paso SEND_AUTH, en los dos idiomas.
        assert_eq!(
            ChainMsg::DaaOff.render(ChainLang::English),
            "DAA off, auth file not sent."
        );
        assert_eq!(
            ChainMsg::DaaOff.render(ChainLang::Spanish),
            "DAA off, no se envía el auth."
        );
        assert_eq!(
            ChainMsg::TargetConfigFailed("boom".to_string()).render(ChainLang::English),
            "target config read failed: boom (sending the auth file anyway)"
        );
        assert_eq!(
            ChainMsg::TargetConfigFailed("boom".to_string()).render(ChainLang::Spanish),
            "target config falló: boom (se envía el auth igual)"
        );
        assert_eq!(
            ChainMsg::SendAuthFailed("status 0x7009".to_string()).render(ChainLang::English),
            "send_auth failed: status 0x7009"
        );
        assert_eq!(
            ChainMsg::SendAuthFailed("status 0x7009".to_string()).render(ChainLang::Spanish),
            "send_auth falló: status 0x7009"
        );
        assert_eq!(
            ChainMsg::AuthAccepted.render(ChainLang::English),
            "auth accepted (SEND_AUTH OK)"
        );
        assert_eq!(
            ChainMsg::AuthAccepted.render(ChainLang::Spanish),
            "auth aceptado (SEND_AUTH OK)"
        );
        // Las líneas del cambio de velocidad del DA (opt-in):
        // intento a 460800, éxito con el sync contestado a
        // esa velocidad, o fallback a 115200 con el motivo.
        assert_eq!(
            ChainMsg::DaBaudTrying { baud: 460800 }.render(ChainLang::English),
            "Trying to change the DA baud rate to 460800"
        );
        assert_eq!(
            ChainMsg::DaBaudTrying { baud: 460800 }.render(ChainLang::Spanish),
            "Intentando cambiar la velocidad serie de la DA a 460800"
        );
        assert_eq!(
            ChainMsg::DaBaudChanged { baud: 460800 }.render(ChainLang::English),
            "DA baud rate changed to 460800 (DA answered the sync at 460800)"
        );
        assert_eq!(
            ChainMsg::DaBaudChanged { baud: 460800 }.render(ChainLang::Spanish),
            "Velocidad serie de la DA cambiada a 460800 (la DA contestó al sync a 460800)"
        );
        assert_eq!(
            ChainMsg::DaBaudFallback("no sync".to_string()).render(ChainLang::English),
            "DA baud change failed, continuing at 115200: no sync"
        );
        assert_eq!(
            ChainMsg::DaBaudFallback("no sync".to_string()).render(ChainLang::Spanish),
            "El cambio de velocidad de la DA falló, se sigue a 115200: no sync"
        );
        assert_eq!(
            ChainMsg::ReadAuthFailed {
                path: "a.auth".to_string(),
                error: "boom".to_string(),
            }
            .render(ChainLang::English),
            "Could not read auth file a.auth: boom"
        );
        assert_eq!(
            ChainMsg::ReadAuthFailed {
                path: "a.auth".to_string(),
                error: "boom".to_string(),
            }
            .render(ChainLang::Spanish),
            "No se pudo leer el auth a.auth: boom"
        );
    }

    /// Las marcas que lee el stepper de la GUI (`mtk_da_markers`
    /// en gui/stepper.rs) no cambian: en inglés son estas líneas
    /// exactas, y las de fin y selección son iguales en los dos
    /// idiomas (la consola y la GUI las emitían igual). La ruta
    /// XFlash no tiene línea propia de fin: la cadena devuelve
    /// la sesión viva y el llamador la termina con finish(),
    /// que emite "DA finished" como la legacy (la rama de
    /// "XFlash DA finished" del stepper se quitó en el ítem 7b).
    #[test]
    fn chain_stepper_markers_stay_english() {
        assert_eq!(
            ChainMsg::Da2Running.render(ChainLang::English),
            "DA2 running"
        );
        assert_eq!(
            ChainMsg::DaFinished.render(ChainLang::English),
            "DA finished"
        );
        assert_eq!(
            ChainMsg::DaSelected {
                path: "MTK_DA_V5.bin".to_string()
            }
            .render(ChainLang::English),
            "DA: MTK_DA_V5.bin"
        );
        assert_eq!(
            ChainMsg::DaAutoSelected {
                path: "MTK_DA_V5.bin".to_string()
            }
            .render(ChainLang::English),
            "DA auto: MTK_DA_V5.bin (la ruta pedida no cubría el chip)"
        );
        // Las de fin y selección no dependen del idioma.
        assert_eq!(
            ChainMsg::DaFinished.render(ChainLang::Spanish),
            "DA finished"
        );
        assert_eq!(
            ChainMsg::DaSelected {
                path: "MTK_DA_V5.bin".to_string()
            }
            .render(ChainLang::Spanish),
            "DA: MTK_DA_V5.bin"
        );
    }

    /// El probe (main.rs::probe_da) emite la cadena en
    /// inglés con sangría de 4 espacios: cada línea que
    /// emitía la tercera copia es el render inglés con el
    /// prefijo "    " (su envoltorio lo añade cuando la
    /// línea no lo trae ya: las de display traen 4 y las de
    /// partición 2, y quedan en 4 y 6 como antes). Si un
    /// mensaje cambia, este test lo caza.
    #[test]
    fn probe_lines_match_english_render_with_indent() {
        let probe = |msg: ChainMsg| format!("    {}", msg.render(ChainLang::English));
        assert_eq!(
            probe(ChainMsg::DaSelectFailed("boom".to_string())),
            "    DA select failed: boom"
        );
        assert_eq!(
            probe(ChainMsg::DaAutoSelected {
                path: "MTK_DA_V5.bin".to_string()
            }),
            "    DA auto: MTK_DA_V5.bin (la ruta pedida no cubría el chip)"
        );
        assert_eq!(probe(ChainMsg::NoDaEntry(0x0766)), "    no DA entry for hw_code 0x0766");
        assert_eq!(
            probe(ChainMsg::DaUploaded(0x0020_0000)),
            "    DA uploaded, jumping to 0x00200000"
        );
        assert_eq!(
            probe(ChainMsg::DaSetupFailed("boom".to_string())),
            "    DA setup failed: boom"
        );
        assert_eq!(probe(ChainMsg::Da2Running), "    DA2 running");
        assert_eq!(probe(ChainMsg::DaFinished), "    DA finished");
        assert_eq!(
            probe(ChainMsg::XFlashSetupFailed("boom".to_string())),
            "    XFlash DA1 setup failed: boom"
        );
        assert_eq!(
            probe(ChainMsg::XFlashNandNoPmt),
            "    NAND: PMT read on XFlash is not implemented yet."
        );
        assert_eq!(probe(ChainMsg::XmlReady), "    XML DA ready");
        assert_eq!(
            probe(ChainMsg::XmlStartFailed("boom".to_string())),
            "    XML DA start failed: boom"
        );
        assert_eq!(
            probe(ChainMsg::GptFound {
                partition_count: 3,
                sector_size: 512
            }),
            "    GPT (3 partitions, sector 512):"
        );
        // Las líneas de partición traen 2 espacios en el
        // render inglés; con el prefijo del probe quedan en
        // 6, como las emitía probe_gpt/probe_pmt.
        assert_eq!(
            format!("    {}", ChainMsg::GptPartition("boot".to_string()).render(ChainLang::English)),
            "      boot"
        );
        assert_eq!(
            probe(ChainMsg::PmtFound { partition_count: 2 }),
            "    PMT (2 partitions):"
        );
        assert_eq!(
            probe(ChainMsg::BromVersionFailed("boom".to_string())),
            "    BROM version read failed: boom (using 0)"
        );
    }

    /// Las líneas de lectura de tablas, en los dos idiomas.
    #[test]
    fn table_event_messages_render_both_languages() {
        assert_eq!(
            ChainMsg::GptFound {
                partition_count: 3,
                sector_size: 512
            }
            .render(ChainLang::English),
            "GPT (3 partitions, sector 512):"
        );
        assert_eq!(
            ChainMsg::GptFound {
                partition_count: 3,
                sector_size: 512
            }
            .render(ChainLang::Spanish),
            "    GPT (3 particiones, sector 512):"
        );
        assert_eq!(
            ChainMsg::GptPartition("frp".to_string()).render(ChainLang::English),
            "  frp"
        );
        assert_eq!(
            ChainMsg::GptPartition("frp".to_string()).render(ChainLang::Spanish),
            "      frp"
        );
        assert_eq!(
            ChainMsg::PmtFound {
                partition_count: 2
            }
            .render(ChainLang::English),
            "PMT (2 partitions):"
        );
        assert_eq!(
            ChainMsg::PmtFound {
                partition_count: 2
            }
            .render(ChainLang::Spanish),
            "    PMT (2 particiones):"
        );
    }

    /// El lector GPT unificado (7b): el mismo cuerpo sirve a
    /// la legacy (read_flash) y a la XFlash (read_data del
    /// área de usuario); solo cambia el lector que se pasa.
    /// Sin hardware: un lector que falla devuelve None y
    /// emite el fallo de lectura, sin centinela "MTK-GPT:".
    #[test]
    fn unified_gpt_reader_reports_read_failure_without_sentinel() {
        let mut lines: Vec<String> = Vec::new();
        let table = {
            let mut out = ChainOut {
                emit: &mut |line| lines.push(line),
                lang: ChainLang::English,
                on_tables: None,
            };
            read_gpt_table(
                &mut out,
                30_000_000_000,
                true,
                &mut |_| {
                    Err(ChannelError::Protocol("boom".to_string()))
                },
            )
        };
        assert!(table.is_none());
        assert_eq!(lines, vec!["GPT read failed (sector 512): boom"]);
        // El mismo lector, por la vía XFlash (read_data), da
        // el mismo resultado: el cuerpo es uno solo.
        let mut lines: Vec<String> = Vec::new();
        let table = {
            let mut out = ChainOut {
                emit: &mut |line| lines.push(line),
                lang: ChainLang::English,
                on_tables: None,
            };
            read_gpt_table(
                &mut out,
                30_000_000_000,
                true,
                &mut |bytes_needed| {
                    assert_eq!(bytes_needed, 34 * 512);
                    Err(ChannelError::Protocol("boom".to_string()))
                },
            )
        };
        assert!(table.is_none());
        assert_eq!(lines, vec!["GPT read failed (sector 512): boom"]);
    }

    /// Falso de AuthSession: el target_config y el send_auth se
    /// programan, y las llamadas quedan registradas. Sin
    /// hardware: el paso SEND_AUTH se prueba entero con él.
    struct FakeAuthSession {
        /// raw del target_config que devuelve (0xE5 = DAA
        /// activo; 0x01 = solo SBC, sin DAA).
        config_raw: u32,
        /// Si se pone, target_config() falla con este mensaje.
        config_error: Option<String>,
        /// Si se pone, send_auth() falla con este mensaje.
        send_error: Option<String>,
        target_config_calls: usize,
        sent: Vec<Vec<u8>>,
    }

    impl FakeAuthSession {
        fn daa_on() -> Self {
            Self {
                config_raw: 0xE5,
                config_error: None,
                send_error: None,
                target_config_calls: 0,
                sent: Vec::new(),
            }
        }
    }

    impl AuthSession for FakeAuthSession {
        fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
            self.target_config_calls += 1;
            match &self.config_error {
                Some(error) => Err(ChannelError::Protocol(error.clone())),
                None => Ok(TargetConfig::from_raw(self.config_raw)),
            }
        }

        fn send_auth(&mut self, data: &[u8]) -> Result<(), ChannelError> {
            self.sent.push(data.to_vec());
            match &self.send_error {
                Some(error) => Err(ChannelError::Protocol(error.clone())),
                None => Ok(()),
            }
        }
    }

    /// Corre send_auth_step con el falso y recoge las líneas
    /// emitidas (en inglés): devuelve (sigue, líneas).
    fn run_auth_step(
        session: &mut FakeAuthSession,
        auth_path: &str,
    ) -> (bool, Vec<String>) {
        let mut lines: Vec<String> = Vec::new();
        let continues = {
            let mut out = ChainOut {
                emit: &mut |line| lines.push(line),
                lang: ChainLang::English,
                on_tables: None,
            };
            send_auth_step(&mut out, session, auth_path)
        };
        (continues, lines)
    }

    /// Fichero .auth temporal con estos bytes (lo lee
    /// read_auth_file): se borra al final del test.
    fn write_temp_auth(bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir()
            .join(format!("aleja-test-auth-{}.bin", std::process::id()));
        std::fs::write(&path, bytes).expect("escribir auth temporal");
        path
    }

    #[test]
    fn send_auth_step_skips_empty_auth_silently() {
        let mut session = FakeAuthSession::daa_on();
        let (continues, lines) = run_auth_step(&mut session, "");
        assert!(continues);
        assert!(lines.is_empty());
        assert_eq!(session.target_config_calls, 0);
        assert!(session.sent.is_empty());
    }

    #[test]
    fn send_auth_step_sends_auth_when_daa_active() {
        let path = write_temp_auth(&[0x01, 0x02, 0x03, 0x04]);
        let mut session = FakeAuthSession::daa_on();
        let (continues, lines) = run_auth_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(continues);
        assert_eq!(lines, vec!["auth accepted (SEND_AUTH OK)"]);
        assert_eq!(session.target_config_calls, 1);
        assert_eq!(session.sent, vec![vec![0x01, 0x02, 0x03, 0x04]]);
    }

    #[test]
    fn send_auth_step_skips_auth_when_daa_off() {
        // Sin DAA no se lee el fichero ni se envía nada: la
        // ruta ni siquiera tiene que existir.
        let mut session = FakeAuthSession {
            config_raw: 0x01,
            ..FakeAuthSession::daa_on()
        };
        let (continues, lines) =
            run_auth_step(&mut session, "no-existe.auth");
        assert!(continues);
        assert_eq!(lines, vec!["DAA off, auth file not sent."]);
        assert_eq!(session.target_config_calls, 1);
        assert!(session.sent.is_empty());
    }

    #[test]
    fn send_auth_step_sends_auth_when_target_config_fails() {
        // Fail-open: sin target_config, el fichero se envía igual.
        let path = write_temp_auth(&[0x01, 0x02]);
        let mut session = FakeAuthSession {
            config_error: Some("boom".to_string()),
            ..FakeAuthSession::daa_on()
        };
        let (continues, lines) = run_auth_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(continues);
        assert_eq!(
            lines,
            vec![
                "target config read failed: boom (sending the auth file anyway)",
                "auth accepted (SEND_AUTH OK)",
            ]
        );
        assert_eq!(session.sent.len(), 1);
    }

    #[test]
    fn send_auth_step_aborts_when_brom_rejects_auth() {
        let path = write_temp_auth(&[0x01, 0x02]);
        let mut session = FakeAuthSession {
            send_error: Some("status 0x7009".to_string()),
            ..FakeAuthSession::daa_on()
        };
        let (continues, lines) = run_auth_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(!continues);
        assert_eq!(lines, vec!["send_auth failed: status 0x7009"]);
        assert_eq!(session.sent.len(), 1);
    }

    #[test]
    fn send_auth_step_aborts_when_auth_file_unreadable() {
        let mut session = FakeAuthSession::daa_on();
        let (continues, lines) =
            run_auth_step(&mut session, "no-existe.auth");
        assert!(!continues);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("Could not read auth file no-existe.auth: "));
        assert!(session.sent.is_empty());
    }

    /// Las líneas del paso SLA challenge, en los dos idiomas.
    #[test]
    fn sla_messages_render_both_languages() {
        assert_eq!(
            ChainMsg::SlaDisabled.render(ChainLang::English),
            "DA SLA is disabled."
        );
        assert_eq!(
            ChainMsg::SlaDisabled.render(ChainLang::Spanish),
            "SLA de la DA desactivado."
        );
        assert_eq!(
            ChainMsg::SlaAccepted.render(ChainLang::English),
            "SLA signature accepted (SET_REMOTE_SEC_POLICY OK)"
        );
        assert_eq!(
            ChainMsg::SlaAccepted.render(ChainLang::Spanish),
            "firma SLA aceptada (SET_REMOTE_SEC_POLICY OK)"
        );
        assert_eq!(
            ChainMsg::SlaFailed("boom".to_string()).render(ChainLang::English),
            "SLA challenge failed: boom"
        );
        assert_eq!(
            ChainMsg::SlaFailed("boom".to_string()).render(ChainLang::Spanish),
            "challenge SLA falló: boom"
        );
        assert_eq!(
            ChainMsg::ReadSlaKeyFailed {
                path: "a.sla".to_string(),
                error: "boom".to_string(),
            }
            .render(ChainLang::English),
            "Could not read SLA key file a.sla: boom"
        );
        assert_eq!(
            ChainMsg::ReadSlaKeyFailed {
                path: "a.sla".to_string(),
                error: "boom".to_string(),
            }
            .render(ChainLang::Spanish),
            "No se pudo leer la clave SLA a.sla: boom"
        );
    }

    /// Falso de SlaSession: el estado SLA, el reto de
    /// firmware y la respuesta al challenge se programan, y
    /// las llamadas quedan registradas. Sin hardware: el
    /// paso SLA challenge se prueba entero con él.
    struct FakeSlaSession {
        /// true = SLA activado en la DA.
        sla_enabled: bool,
        /// Si se pone, sla_status() falla con este mensaje.
        status_error: Option<String>,
        /// Bytes que devuelve dev_fw_info() (el reto va en
        /// [4..20], como en mtkclient handle_sla).
        fw_info: Vec<u8>,
        /// Si se pone, dev_fw_info() falla con este mensaje.
        fw_info_error: Option<String>,
        /// Si se pone, sla_challenge() falla con este mensaje.
        challenge_error: Option<String>,
        status_calls: usize,
        fw_info_calls: usize,
        sent: Vec<Vec<u8>>,
    }

    impl FakeSlaSession {
        fn enabled() -> Self {
            let mut fw_info = vec![0xAA, 0xBB, 0xCC, 0xDD];
            fw_info.extend_from_slice(&[0x10; 16]);
            fw_info.extend_from_slice(&[0xEE; 4]);
            Self {
                sla_enabled: true,
                status_error: None,
                fw_info,
                fw_info_error: None,
                challenge_error: None,
                status_calls: 0,
                fw_info_calls: 0,
                sent: Vec::new(),
            }
        }
    }

    impl SlaSession for FakeSlaSession {
        fn sla_status(&mut self) -> Result<bool, ChannelError> {
            self.status_calls += 1;
            match &self.status_error {
                Some(error) => Err(ChannelError::Protocol(error.clone())),
                None => Ok(self.sla_enabled),
            }
        }

        fn dev_fw_info(&mut self) -> Result<Vec<u8>, ChannelError> {
            self.fw_info_calls += 1;
            match &self.fw_info_error {
                Some(error) => Err(ChannelError::Protocol(error.clone())),
                None => Ok(self.fw_info.clone()),
            }
        }

        fn sla_challenge(&mut self, signature: &[u8]) -> Result<(), ChannelError> {
            // Como el método real: la forma se valida antes
            // de enviar (aquí solo se registra lo que llega).
            validate_sla_signature(signature)?;
            self.sent.push(signature.to_vec());
            match &self.challenge_error {
                Some(error) => Err(ChannelError::Protocol(error.clone())),
                None => Ok(()),
            }
        }
    }

    /// Corre sla_challenge_step con el falso y recoge las
    /// líneas emitidas (en inglés): devuelve (sigue, líneas).
    fn run_sla_step(
        session: &mut FakeSlaSession,
        sla_key_path: &str,
    ) -> (bool, Vec<String>) {
        let mut lines: Vec<String> = Vec::new();
        let continues = {
            let mut out = ChainOut {
                emit: &mut |line| lines.push(line),
                lang: ChainLang::English,
                on_tables: None,
            };
            sla_challenge_step(&mut out, session, sla_key_path)
        };
        (continues, lines)
    }

    /// Fichero temporal con la clave SLA (lo lee
    /// read_sla_key_file): el nombre lleva el nombre del
    /// test, para no chocar con otros tests en paralelo. Se
    /// borra al final del test.
    fn write_temp_sla_key(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "aleja-test-sla-{name}-{}.bin",
            std::process::id()
        ));
        std::fs::write(&path, bytes).expect("escribir clave SLA temporal");
        path
    }

    #[test]
    fn sla_challenge_step_skips_empty_key_silently() {
        let mut session = FakeSlaSession::enabled();
        let (continues, lines) = run_sla_step(&mut session, "");
        assert!(continues);
        assert!(lines.is_empty());
        assert_eq!(session.status_calls, 0);
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_sends_signature_when_sla_enabled() {
        let path = write_temp_sla_key("enabled", &[0x01; 256]);
        let mut session = FakeSlaSession::enabled();
        let (continues, lines) = run_sla_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(continues);
        assert_eq!(
            lines,
            vec!["SLA signature accepted (SET_REMOTE_SEC_POLICY OK)"]
        );
        assert_eq!(session.status_calls, 1);
        assert_eq!(session.fw_info_calls, 1);
        assert_eq!(session.sent, vec![vec![0x01; 256]]);
    }

    #[test]
    fn sla_challenge_step_skips_when_sla_disabled() {
        // Con SLA desactivado no se lee el fichero ni se
        // envía nada: la ruta ni siquiera tiene que existir.
        let mut session = FakeSlaSession {
            sla_enabled: false,
            ..FakeSlaSession::enabled()
        };
        let (continues, lines) = run_sla_step(&mut session, "no-existe.sla");
        assert!(continues);
        assert_eq!(lines, vec!["DA SLA is disabled."]);
        assert_eq!(session.status_calls, 1);
        assert_eq!(session.fw_info_calls, 0);
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_aborts_when_status_read_fails() {
        // Sin fail-open: si se pidió SLA y no se puede saber
        // si está activado, se aborta en vez de seguir con la
        // DA sin autenticar.
        let path = write_temp_sla_key("status-fails", &[0x01; 256]);
        let mut session = FakeSlaSession {
            status_error: Some("boom".to_string()),
            ..FakeSlaSession::enabled()
        };
        let (continues, lines) = run_sla_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(!continues);
        assert_eq!(lines, vec!["SLA challenge failed: boom"]);
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_aborts_when_fw_info_has_no_challenge() {
        let path = write_temp_sla_key("short-fw-info", &[0x01; 256]);
        let mut session = FakeSlaSession {
            fw_info: vec![0u8; 10],
            ..FakeSlaSession::enabled()
        };
        let (continues, lines) = run_sla_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(!continues);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with(
                "SLA challenge failed: GET_DEV_FW_INFO reply too short for the SLA challenge: "
            ),
            "error must name the short reply: {}",
            lines[0]
        );
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_aborts_when_key_file_unreadable() {
        let mut session = FakeSlaSession::enabled();
        let (continues, lines) = run_sla_step(&mut session, "no-existe.sla");
        assert!(!continues);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("Could not read SLA key file no-existe.sla: "),
            "error must name the file: {}",
            lines[0]
        );
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_aborts_when_key_has_wrong_length() {
        let path = write_temp_sla_key("wrong-length", &[0x01; 100]);
        let mut session = FakeSlaSession::enabled();
        let (continues, lines) = run_sla_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(!continues);
        assert_eq!(
            lines,
            vec!["SLA challenge failed: SLA signature must be exactly 256 bytes, got 100"]
        );
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_aborts_when_key_is_all_zero_dummy() {
        let path = write_temp_sla_key("all-zero", &[0u8; 256]);
        let mut session = FakeSlaSession::enabled();
        let (continues, lines) = run_sla_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(!continues);
        assert_eq!(
            lines,
            vec!["SLA challenge failed: SLA signature is all zeros: dummy auth is not allowed"]
        );
        assert!(session.sent.is_empty());
    }

    #[test]
    fn sla_challenge_step_aborts_when_da_rejects_signature() {
        let path = write_temp_sla_key("rejected", &[0x01; 256]);
        let mut session = FakeSlaSession {
            challenge_error: Some(
                "XFlash params rejected: 0xc0020004 (error (security, code 0x0004))"
                    .to_string(),
            ),
            ..FakeSlaSession::enabled()
        };
        let (continues, lines) = run_sla_step(&mut session, path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert!(!continues);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with(
                "SLA challenge failed: XFlash params rejected: 0xc0020004"
            ),
            "error must carry the DA status: {}",
            lines[0]
        );
        assert!(
            lines[0].contains("OEM signature"),
            "error must say the file has to be the OEM signature: {}",
            lines[0]
        );
        assert_eq!(session.sent.len(), 1);
    }
}
