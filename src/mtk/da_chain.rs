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

use crate::core::format::human_size;
use crate::core::gpt::{read_gpt_table_with_reader, GptReadEvent, GptTable};
use crate::core::pmt::{read_pmt_table_with_reader, PmtReadEvent, PmtTable};

use super::da::{
    chip_for_brom_hw_code, damode_for_brom_hw_code, extract_emi, select_da_for_hw_code,
    xf_user_area_params, DaBootMode, DaMode, DaSession, FlashKind, LegacyFlashType,
    XFlashSession, XmlSession,
};
use super::{da_file_kind, read_auth_file, DaKind, MtkBromSession, MtkDevice, TargetConfig};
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
    SendDaFailed(String),
    JumpDaFailed(String),
    DaUploaded(u32),
    EmiBlob { version: u32, len: usize },
    EmiNoBlob,
    EmiReadFailed { path: String, error: String },
    DaStartFailed(String),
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
    XFlashDaFinished,
    XFlashPacketLengthFailed(String),
    XFlashSetupFailed(String),
    XFlashDa2BootFailed(String),
    XFlashStorageInfoFailed(String),
    XFlashNandNoPmt,
    XFlashShutdownFailed(String),
    XFlashFinishedNote,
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
                XFlashDaFinished => "XFlash DA finished".to_string(),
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
                XFlashFinishedNote => "XFlash: DA running and flash read OK. Partition ops on XFlash need the session unification (next step).".to_string(),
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
                XFlashDaFinished => "XFlash DA finished".to_string(),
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
                XFlashFinishedNote => "XFlash: DA corriendo y flash leída OK. Las operaciones por partición en XFlash necesitan la unificación de sesiones (siguiente paso).".to_string(),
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

/// El resultado de la cadena DA: la sesión DA2 en marcha con
/// su GPT/PMT, lista para operar. La sesión sigue viva (sin
/// finish): quien la recibe hace su operación y luego llama a
/// finish().
pub(crate) struct DaChain {
    pub(crate) session: DaSession,
    pub(crate) gpt: Option<GptTable>,
    pub(crate) pmt: Option<PmtTable>,
    /// Dispositivo del catálogo elegido para la cadena (None
    /// = sin dispositivo: DA por defecto y conjunto "Wipe
    /// data" por defecto). Solo lo pone la consola (sus
    /// modos de borrado leen de aquí el conjunto del
    /// modelo); la GUI no tiene catálogo y el probe tampoco,
    /// así que lo dejan en None.
    pub(crate) device: Option<MtkDevice>,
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
pub(crate) fn run_da_chain<'a>(
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
    session: MtkBromSession,
    da_path: &str,
    preloader_path: &str,
    auth_path: &str,
    table_sentinels: bool,
) -> Option<DaChain> {
    run_da_chain_with_table_sink(
        emit,
        lang,
        session,
        da_path,
        preloader_path,
        auth_path,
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
    table_sentinels: bool,
    on_tables: Option<&'a mut dyn FnMut(MtkTableKind, Vec<String>)>,
) -> Option<DaChain> {
    let mut out = ChainOut {
        emit,
        lang,
        on_tables,
    };
    // Arranque: sesión fresca (handshake + chip_info dentro)
    // o ya conectada por el llamador (probe: el hw_code viene
    // leído y la línea del chip ya salió fuera).
    let hw_code = match start {
        ChainStart::Fresh => {
            if let Err(error) = session.handshake() {
                out.say(ChainMsg::HandshakeFailed(error.to_string()));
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
        return None;
    }
    if let Err(error) = session.jump_da(region.load_address) {
        out.say(ChainMsg::JumpDaFailed(error.to_string()));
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
    match damode {
        DaMode::Legacy => {
            let mut da_session = match DaSession::start(channel) {
                Ok(da_session) => da_session,
                Err(error) => {
                    out.say(ChainMsg::DaStartFailed(error.to_string()));
                    return None;
                }
            };
            if let Some(info) = &da_session.info {
                out.line(format!("    {}", info.display()));
            }
            if let Some(da1_info) = &da_session.da1_info {
                out.line(format!("    {}", da1_info.display()));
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
                                    out.say(ChainMsg::Da2BootFailed(error.to_string()))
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
                                gpt = read_gpt_table(&mut out, &mut da_session, total, table_sentinels);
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
                    session: da_session,
                    gpt,
                    pmt,
                    // La consola lo pone tras la llamada (su
                    // dispositivo del catálogo); la GUI y el
                    // probe no lo tienen.
                    device: None,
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
            // setup + DA2 + flash info + GPT. No devuelve
            // DaChain (la sesión XFlash aún no se unifica con
            // la legacy para borrar/escribir particiones): el
            // llamador deja constancia de que la DA funciona y
            // de lo que se leyó.
            let mut xf = XFlashSession::start(channel);
            xf.set_dacode(entry.hw_code as u32);
            match xf.get_packet_length() {
                Ok((write, read)) => out.line(format!(
                    "XFlash packet length: write {write}, read {read}"
                )),
                Err(error) => {
                    out.say(ChainMsg::XFlashPacketLengthFailed(error.to_string()));
                    // Apagar la DA antes de soltar la sesión:
                    // si no, el equipo queda en modo DA.
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            match xf.setup_da1(emi.as_ref().map(|blob| blob.data.as_slice())) {
                Ok(()) => out.line("XFlash DA1 setup OK".to_string()),
                Err(error) => {
                    out.say(ChainMsg::XFlashSetupFailed(error.to_string()));
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            let (Some(da2), Some(da2_region)) = (da2, da2_region) else {
                out.say(ChainMsg::NoDa2Bytes);
                let _ = xf.shutdown(false, false, DaBootMode::Normal);
                return None;
            };
            match xf.boot_to_da2(da2, da2_region.load_address) {
                Ok(()) => out.say(ChainMsg::Da2Running),
                Err(error) => {
                    out.say(ChainMsg::XFlashDa2BootFailed(error.to_string()));
                    let _ = xf.shutdown(false, false, DaBootMode::Normal);
                    return None;
                }
            }
            match xf.get_storage_info() {
                Ok(flash_info) => {
                    out.line(format!("    {}", flash_info.display()));
                    if matches!(flash_info.kind, FlashKind::Emmc | FlashKind::Ufs) {
                        if let Some(total) = flash_info.total_size_bytes {
                            let _ = read_gpt_table_xflash(
                                &mut out,
                                &mut xf,
                                total,
                                flash_info.kind,
                                table_sentinels,
                            );
                        }
                    }
                    if matches!(flash_info.kind, FlashKind::Nand) {
                        out.say(ChainMsg::XFlashNandNoPmt);
                    }
                }
                Err(error) => {
                    out.say(ChainMsg::XFlashStorageInfoFailed(error.to_string()));
                }
            }
            match xf.shutdown(false, false, DaBootMode::Normal) {
                Ok(()) => out.say(ChainMsg::XFlashDaFinished),
                Err(error) => {
                    out.say(ChainMsg::XFlashShutdownFailed(error.to_string()));
                }
            }
            out.say(ChainMsg::XFlashFinishedNote);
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

/// Lee la GPT del equipo por la DA: primeros 34 sectores,
/// con sector de 512 bytes primero y 4096 si no hay GPT.
/// Solo se llama con el tamaño del flash ya conocido. Con
/// `table_sentinels` emite además la línea "MTK-GPT: ..."
/// con los nombres, para el desplegable del panel de borrado.
fn read_gpt_table(
    out: &mut ChainOut,
    da: &mut DaSession,
    total_size_bytes: u64,
    table_sentinels: bool,
) -> Option<GptTable> {
    let table = read_gpt_table_with_reader(
        total_size_bytes,
        &mut |bytes_needed| da.read_flash(0, bytes_needed),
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

/// Lee la GPT por la DA XFlash (espejo de read_gpt_table):
/// primeros 34 sectores por lectura cruda del área de
/// usuario, con sector de 512 primero y 4096 si no hay GPT.
/// Solo se llama con el tamaño del flash ya conocido.
fn read_gpt_table_xflash(
    out: &mut ChainOut,
    xf: &mut XFlashSession,
    total_size_bytes: u64,
    kind: FlashKind,
    table_sentinels: bool,
) -> Option<GptTable> {
    let Ok((storage, parttype)) = xf_user_area_params(kind) else {
        out.say(ChainMsg::GptUnknownKind);
        return None;
    };
    let table = read_gpt_table_with_reader(
        total_size_bytes,
        &mut |bytes_needed| xf.read_data(storage, parttype, 0, bytes_needed as u64),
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
    /// idiomas (la consola y la GUI las emitían igual).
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
            ChainMsg::XFlashDaFinished.render(ChainLang::English),
            "XFlash DA finished"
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
            ChainMsg::XFlashDaFinished.render(ChainLang::Spanish),
            "XFlash DA finished"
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
}
