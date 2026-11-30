// procedures.rs — Procedimientos MTK.
//
// El módulo MTK se organiza por procedimientos, no por
// pantallas sueltas: cada procedimiento es una operación
// completa (Read Info, Read partitions, Partition manager,
// Wipe FRP, Wipe data, Wipe FRP and data) con su selección de
// DA / preloader / EMI. El catálogo de dispositivos
// (devices.rs) dice qué ficheros le tocan a cada equipo; al
// elegir un dispositivo, el procedimiento usa esos ficheros.
//
// Modos de borrado (2026-11-22, Lachi): tres modos
// explícitos — Wipe FRP (solo frp), Wipe data (solo los datos
// del modelo) y Wipe FRP and data (ambos). En el modo
// combinado, FRP va primero y los datos después, en una sola
// sesión/procedimiento: FRP es el bloqueo y el paso rápido y
// verificable; si algo falla después, el equipo queda al
// menos sin FRP y se puede hacer factory reset desde el
// recovery; los datos son la pérdida irreversible y van
// últimos.
//
// "Wipe data" (DECISIÓN 2026-11-22): por el momento borra
// SOLO userdata. El conjunto por modelo (cache, metadata,
// etc.) se agregará después, según lo que se observe en el
// recovery de cada modelo: el campo `wipe_data_partitions`
// del catálogo está preparado para eso (None = pendiente,
// valor por defecto solo userdata). La tabla de particiones
// leída del teléfono (GPT/PMT) solo CONFIRMA que las
// particiones del conjunto existen antes de borrarlas; nunca
// define el conjunto. Si una partición del conjunto no está
// en la tabla, se salta con aviso (las variantes de firmware
// cambian la tabla) y el resto se borra igual.
//
// Regla de backup (siempre): antes de borrar una partición
// se hace su copia de seguridad en disco (raw; userdata solo
// en sparse si se pide la opción, si no se borra sin copia).
// Si la copia de alguna partición falla, no se borra nada.

use std::io::Read;
use std::path::Path;

use crate::core::bulk_channel::ChannelError;
use crate::core::gpt::{resolve_partition, GptTable};
use crate::core::pmt::PmtTable;

use super::da::{
    backup_partition_to_file, backup_partition_to_sparse_file, erase_backup_plan,
    write_partition_backup_bytes, write_partition_backup_sparse_bytes,
    write_partition_backup_sparse_stream, write_partition_backup_stream,
    xf_user_area_params, EraseBackupPlan, FlashKind, XFlashSession,
    BACKUP_WHOLE_READ_LIMIT,
};
use super::da::backup::resolve_partition_range;
use super::da_chain::DaChainSession;
use super::da::assets::{default_da_path, default_da_x_path, default_da_xml_path};
use crate::core::partition_names::{
    is_userdata_name, FRP_PARTITION_NAME, USERDATA_PARTITION_NAME, USERDATA_PMT_ALIAS,
};
use super::devices::MtkDevice;

/// Los procedimientos MTK, en el orden en que se ofrecen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MtkProcedure {
    /// BROM handshake + chip info + información del equipo.
    ReadInfo,
    /// Sube la DA y lee flash info + GPT/PMT. Solo lectura.
    ReadPartitions,
    /// Listar, borrar y restaurar particiones (el panel de
    /// borrado MTK).
    PartitionManager,
    /// Wipe FRP: borra solo la partición frp.
    WipeFrp,
    /// Wipe data: borra el conjunto de datos del modelo
    /// (por ahora solo userdata).
    WipeData,
    /// Wipe FRP and data: frp primero y los datos después,
    /// en una sola sesión.
    WipeFrpAndUserdata,
}

impl MtkProcedure {
    /// Todos los procedimientos, en orden.
    pub const ALL: [MtkProcedure; 6] = [
        MtkProcedure::ReadInfo,
        MtkProcedure::ReadPartitions,
        MtkProcedure::PartitionManager,
        MtkProcedure::WipeFrp,
        MtkProcedure::WipeData,
        MtkProcedure::WipeFrpAndUserdata,
    ];

    /// Etiqueta que se muestra en la interfaz.
    pub fn label(&self) -> &'static str {
        match self {
            MtkProcedure::ReadInfo => "Read Info",
            MtkProcedure::ReadPartitions => "Read partitions",
            MtkProcedure::PartitionManager => "Partition manager",
            MtkProcedure::WipeFrp => "Wipe FRP",
            MtkProcedure::WipeData => "Wipe data",
            MtkProcedure::WipeFrpAndUserdata => "Wipe FRP and data",
        }
    }

    /// Descripción corta (para el panel de procedimientos).
    pub fn description(&self) -> &'static str {
        match self {
            MtkProcedure::ReadInfo => {
                "BROM handshake, chip info and device info. Read-only."
            }
            MtkProcedure::ReadPartitions => {
                "Upload the DA and read flash info, GPT and PMT. Read-only."
            }
            MtkProcedure::PartitionManager => {
                "List, erase and restore partitions (with backup first)."
            }
            MtkProcedure::WipeFrp => "Erase only the frp partition (with backup first).",
            MtkProcedure::WipeData => {
                "Erase the model's data set (userdata only for now, with backup rules)."
            }
            MtkProcedure::WipeFrpAndUserdata => {
                "Erase frp first, then the data set, in a single session."
            }
        }
    }

    /// True si el procedimiento escribe o borra en el equipo
    /// (pide confirmación y respeta el dry-run).
// True si el procedimiento escribe o borra: se conserva para la confirmación y el dry-run.
#[allow(dead_code)]
    pub fn is_destructive(&self) -> bool {
        matches!(
            self,
            MtkProcedure::WipeFrp | MtkProcedure::WipeData | MtkProcedure::WipeFrpAndUserdata
        )
    }

    /// El modo de borrado del procedimiento, si es uno de
    /// borrado. None para los de solo lectura y el gestor.
    pub fn erase_mode(&self) -> Option<MtkEraseMode> {
        match self {
            MtkProcedure::WipeFrp => Some(MtkEraseMode::Frp),
            MtkProcedure::WipeData => Some(MtkEraseMode::Userdata),
            MtkProcedure::WipeFrpAndUserdata => Some(MtkEraseMode::FrpAndUserdata),
            _ => None,
        }
    }
}

/// Modo de borrado MTK: los tres modos explícitos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MtkEraseMode {
    /// Solo la partición frp.
    Frp,
    /// Solo el conjunto de datos del modelo (por ahora solo
    /// userdata).
    Userdata,
    /// FRP primero y los datos después, en una sola sesión.
    FrpAndUserdata,
}

impl MtkEraseMode {
    /// Etiqueta que se muestra en la interfaz.
    pub fn label(&self) -> &'static str {
        match self {
            MtkEraseMode::Frp => "Wipe FRP",
            MtkEraseMode::Userdata => "Wipe data",
            MtkEraseMode::FrpAndUserdata => "Wipe FRP and data",
        }
    }

    /// La lista de particiones a borrar, en orden, según el
    /// modo, el conjunto del modelo y las tablas leídas del
    /// equipo. Devuelve (a borrar, no encontradas en la
    /// tabla, conjunto confirmado por el catálogo):
    /// - Frp: solo "frp" (el job comprueba que existe, como
    ///   el borrado de una partición por nombre de siempre).
    /// - Userdata: el conjunto de datos resuelto contra la
    ///   tabla (las que no existen se saltan).
    /// - FrpAndUserdata: "frp" primero y luego el conjunto
    ///   de datos resuelto.
    pub fn erase_list(
        &self,
        catalog_set: Option<&[String]>,
        gpt: Option<&GptTable>,
        pmt: Option<&PmtTable>,
    ) -> (Vec<String>, Vec<String>, bool) {
        match self {
            MtkEraseMode::Frp => (vec![FRP_PARTITION_NAME.to_string()], Vec::new(), false),
            MtkEraseMode::Userdata => {
                let resolved = resolve_wipe_data(catalog_set, gpt, pmt);
                (
                    resolved.to_erase,
                    resolved.missing,
                    resolved.confirmed_by_catalog,
                )
            }
            MtkEraseMode::FrpAndUserdata => {
                let resolved = resolve_wipe_data(catalog_set, gpt, pmt);
                let mut to_erase = vec![FRP_PARTITION_NAME.to_string()];
                to_erase.extend(resolved.to_erase);
                (
                    to_erase,
                    resolved.missing,
                    resolved.confirmed_by_catalog,
                )
            }
        }
    }

    /// Lo que el modo PROPONE borrar, antes de leer la tabla
    /// del equipo (para la ventana de confirmación): (lista,
    /// conjunto confirmado por el catálogo). La tabla en vivo
    /// después confirma la existencia (ver erase_list); aquí
    /// solo se muestra el plan. El orden es el mismo que en
    /// el borrado real: frp primero y userdata la última.
    pub fn proposed_list(&self, catalog_set: Option<&[String]>) -> (Vec<String>, bool) {
        match self {
            MtkEraseMode::Frp => (vec![FRP_PARTITION_NAME.to_string()], false),
            MtkEraseMode::Userdata => {
                let (candidates, confirmed) = wipe_data_candidates(catalog_set);
                (order_data_candidates(&candidates), confirmed)
            }
            MtkEraseMode::FrpAndUserdata => {
                let (candidates, confirmed) = wipe_data_candidates(catalog_set);
                let mut list = vec![FRP_PARTITION_NAME.to_string()];
                list.extend(order_data_candidates(&candidates));
                (list, confirmed)
            }
        }
    }
}

/// El conjunto de "Wipe data" tal cual lo define el modelo
/// (catálogo) o el valor por defecto: (candidatos, conjunto
/// confirmado por el catálogo). Sin tabla que comprobar
/// todavía: la existencia se confirma en resolve_wipe_data.
fn wipe_data_candidates(catalog_set: Option<&[String]>) -> (Vec<&str>, bool) {
    match catalog_set {
        Some(set) => (set.iter().map(|name| name.as_str()).collect(), true),
        None => (DEFAULT_WIPE_DATA_PARTITIONS.to_vec(), false),
    }
}

/// Ordena los candidatos de "Wipe data" para el borrado:
/// las pequeñas primero y userdata la última (la pérdida
/// irreversible va al final), igual que resolve_wipe_data.
fn order_data_candidates(candidates: &[&str]) -> Vec<String> {
    let mut ordered: Vec<String> = Vec::new();
    let mut userdata: Option<String> = None;
    for candidate in candidates {
        if is_userdata_name(candidate) {
            if userdata.is_none() {
                userdata = Some((*candidate).to_string());
            }
        } else if !ordered
            .iter()
            .any(|name| name.eq_ignore_ascii_case(candidate))
        {
            ordered.push((*candidate).to_string());
        }
    }
    if let Some(spelling) = userdata {
        ordered.push(spelling);
    }
    ordered
}

/// Conjunto de "Wipe data" por defecto: solo userdata. Se usa
/// cuando el modelo no tiene conjunto curado en el catálogo.
/// Los conjuntos por modelo (cache, metadata, ...) se agregan
/// después, según lo que se observe en el recovery de cada
/// modelo; este valor por defecto no se amplía por suposición.
pub const DEFAULT_WIPE_DATA_PARTITIONS: &[&str] = &[USERDATA_PARTITION_NAME];

/// Lo que resolvió "Wipe data" contra la tabla del equipo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WipeDataResolution {
    /// Particiones a borrar, en orden de borrado (las
    /// pequeñas primero, userdata la última), con el nombre
    /// tal cual está en la tabla del equipo.
    pub to_erase: Vec<String>,
    /// Particiones del conjunto que no están en la tabla del
    /// equipo (se saltan con aviso).
    pub missing: Vec<String>,
    /// True si el conjunto vino del catálogo del modelo
    /// (confirmado por su recovery); false si es el valor por
    /// defecto (solo userdata, modelo sin conjunto curado).
    pub confirmed_by_catalog: bool,
}

/// Resuelve el conjunto de "Wipe data" contra las tablas
/// leídas del equipo. El conjunto es el del catálogo del
/// modelo si lo hay, o el valor por defecto (solo userdata)
/// si no. La tabla solo confirma existencia: una partición
/// del conjunto que no esté en la tabla va a `missing` y se
/// salta, nunca se inventa otra en su lugar. El orden de
/// borrado es las pequeñas primero y userdata la última (la
/// pérdida irreversible va al final).
pub fn resolve_wipe_data(
    catalog_set: Option<&[String]>,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
) -> WipeDataResolution {
    let (candidates, confirmed_by_catalog) = match catalog_set {
        Some(set) => (set.iter().map(|name| name.as_str()).collect::<Vec<&str>>(), true),
        None => (DEFAULT_WIPE_DATA_PARTITIONS.to_vec(), false),
    };
    let mut to_erase: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    // userdata se aparta y se añade al final, fuera del
    // bucle: si el catálogo la lista antes que las demás, el
    // retain+push dentro del bucle no la dejaba última (las
    // pequeñas que venían después se añadían detrás de ella).
    let mut userdata_spelling: Option<String> = None;
    for candidate in &candidates {
        match find_partition_spelling(gpt, pmt, candidate) {
            Some(spelling) => {
                // userdata va la última aunque el catálogo la
                // liste antes: es la pérdida irreversible.
                if is_userdata_name(&spelling) {
                    if userdata_spelling.is_none() {
                        userdata_spelling = Some(spelling);
                    }
                } else if !to_erase
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(candidate))
                {
                    to_erase.push(spelling);
                }
            }
            None => missing.push((*candidate).to_string()),
        }
    }
    if let Some(spelling) = userdata_spelling {
        to_erase.push(spelling);
    }
    WipeDataResolution {
        to_erase,
        missing,
        confirmed_by_catalog,
    }
}

/// Busca una partición por nombre en la GPT y luego en la
/// PMT (sin distinguir mayúsculas: la PMT usa CACHE...).
/// Devuelve el nombre tal cual está en la tabla (para borrar
/// con la ortografía exacta del equipo). Para userdata se
/// prueba además el alias de PMT "USRDATA": no es "userdata"
/// en mayúsculas, es una abreviatura (sin la 'e'), así que la
/// comparación sin mayúsculas sola no la encuentra.
fn find_partition_spelling(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
) -> Option<String> {
    if let Some(spelling) = find_spelling_in_tables(gpt, pmt, name) {
        return Some(spelling);
    }
    if name.eq_ignore_ascii_case(USERDATA_PARTITION_NAME) {
        return find_spelling_in_tables(gpt, pmt, USERDATA_PMT_ALIAS);
    }
    None
}

/// Una pasada de búsqueda por nombre exacto (sin distinguir
/// mayúsculas) en GPT y luego en PMT.
fn find_spelling_in_tables(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
) -> Option<String> {
    if let Some(table) = gpt {
        if let Some(partition) = table
            .partitions
            .iter()
            .find(|partition| partition.name.eq_ignore_ascii_case(name))
        {
            return Some(partition.name.clone());
        }
    }
    if let Some(table) = pmt {
        if let Some(partition) = table.find(name) {
            return Some(partition.name.clone());
        }
    }
    None
}

/// Ficheros que usa un procedimiento MTK: DA, preloader y
/// extensiones. Se resuelven desde el dispositivo del
/// catálogo cuando hay uno elegido; si no, los valores por
/// defecto de siempre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcedureFiles {
    /// Ruta del fichero DA.
    pub da_path: String,
    /// Ruta del preloader (vacía = sin preloader, sin EMI).
    pub preloader_path: String,
    /// Ruta de da_x.bin (extensión XFlash).
    pub da_x_path: String,
    /// Ruta de da_xml.bin (extensión XML).
    pub da_xml_path: String,
}

impl ProcedureFiles {
    /// Resuelve los ficheros para un dispositivo del catálogo
    /// (None = sin dispositivo elegido: valores por defecto).
    /// La DA del catálogo solo se usa si resolvió en disco;
    /// si no, el DA por defecto. El preloader del catálogo
    /// es una ruta o nombre tal cual (no viaja en el zip).
    pub fn resolve(device: Option<&MtkDevice>) -> Self {
        let da_path = device
            .and_then(|device| device.da_path())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(default_da_path);
        let preloader_path = device
            .and_then(|device| device.preloader.clone())
            .unwrap_or_default();
        Self {
            da_path,
            preloader_path,
            da_x_path: default_da_x_path(),
            da_xml_path: default_da_xml_path(),
        }
    }
}

/// (dirección, tamaño) de una partición por nombre: por GPT
/// primero y por PMT si no está en la GPT. None si no está
/// en ninguna tabla. La usan la consola (antes
/// menu.rs::mtk_partition_range) y el panel de borrado
/// (antes gui::panels_mtk_erase::erase_range): el mismo
/// cuerpo en los dos lados.
pub fn partition_range(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    name: &str,
) -> Option<(u64, u64)> {
    if let Some(table) = gpt {
        if let Ok(found) = resolve_partition(name, table) {
            return Some(found);
        }
    }
    if let Some(table) = pmt {
        if let Some(partition) = table.find(name) {
            return Some((partition.offset_bytes, partition.size_bytes));
        }
    }
    None
}

/// Primeros bytes que se releen tras el borrado para
/// comprobar que la partición quedó a cero (spot-check: una
/// relectura completa de userdata, de varios GB, no es
/// viable).
pub const SPOT_CHECK_LEN: u64 = 4096;

/// Plan de borrado por XFlash de una partición: (dirección,
/// tamaño, storage, parttype) del área de usuario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XFlashErasePlan {
    /// Byte offset de la partición en el área de usuario.
    pub address: u64,
    /// Tamaño en bytes de la partición.
    pub size: u64,
    /// Storage XFlash (1 = eMMC, 0x30 = UFS, ...).
    pub storage: u32,
    /// Parttype del área de usuario (8 = eMMC, 3 = UFS).
    pub parttype: u32,
}

/// Resuelve el plan de borrado por XFlash de una partición
/// (función pura, sin sesión: se prueba sin hardware): la
/// dirección y el tamaño salen de la tabla del equipo (GPT
/// primero, PMT si no está en ella) y la pareja
/// (storage, parttype) del tipo de flash. Un tamaño 0 no es
/// un borrado y un tipo desconocido no tiene parámetros: en
/// ambos casos error antes de mandar nada al equipo.
pub fn resolve_xflash_erase(
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    kind: FlashKind,
) -> Result<XFlashErasePlan, ChannelError> {
    let Some((address, size)) = partition_range(gpt, pmt, name) else {
        return Err(ChannelError::Protocol(format!(
            "partition {name} not found in the GPT table or the PMT table"
        )));
    };
    if size == 0 {
        return Err(ChannelError::Protocol(format!(
            "partition {name} has size 0: nothing to erase"
        )));
    }
    let (storage, parttype) = xf_user_area_params(kind)?;
    Ok(XFlashErasePlan {
        address,
        size,
        storage,
        parttype,
    })
}

/// Borra una partición por nombre con la sesión activa. La
/// selección es por el tipo de sesión, no por un flag:
/// legacy borra por DaSession::erase_partition_any
/// (FORMAT_CMD 0xD4) y XFlash por XFlashSession::format del
/// área de usuario (FORMAT 0x010003) con el rango resuelto
/// de la tabla. El llamador ya hizo la copia de seguridad
/// (backup_partition_before_erase) y la confirmación; el
/// formato valida el rango contra el tamaño total conocido
/// antes de mandar nada al equipo.
pub fn erase_partition_any(
    session: &mut DaChainSession,
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
) -> Result<(), ChannelError> {
    match session {
        DaChainSession::Legacy(session) => session.erase_partition_any(name, gpt, pmt),
        DaChainSession::XFlash(session) => {
            let kind = session
                .storage_info
                .as_ref()
                .map(|info| info.kind)
                .unwrap_or(FlashKind::Unknown);
            let plan = resolve_xflash_erase(name, gpt, pmt, kind)?;
            session.format_user_area(plan.address, plan.size, plan.storage, plan.parttype)
        }
    }
}

/// Escribe datos en una partición por nombre con la sesión
/// activa. El despacho es el mismo que erase_partition_any:
/// legacy por DaSession::write_partition_any (GPT→PMT, con
/// chequeo de límites y readback en write_flash_in_checked;
/// el guard de cabecera de preloader solo aplica si el
/// nombre es `preloader`) y XFlash por
/// XFlashSession::write_partition (escribe exactamente
/// data.len(), sin relleno a 512, con dry-run). No hay tercer
/// tipo de sesión que cubrir: DaChainSession solo tiene
/// Legacy/XFlash; XmlSession (xml.rs) no es una variante de
/// la cadena — la rama DaMode::Xml de da_chain.rs solo hace
/// probe y no devuelve sesión, así que su write_partition no
/// se despacha aquí.
pub fn write_partition_any(
    session: &mut DaChainSession,
    name: &str,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    data: &[u8],
) -> Result<(), ChannelError> {
    match session {
        DaChainSession::Legacy(session) => session.write_partition_any(name, gpt, pmt, data),
        DaChainSession::XFlash(session) => session.write_partition(name, data),
    }
}

/// Resultado de la comprobación puntual tras un borrado: el
/// llamador anota el resultado en su idioma.
pub enum SpotCheck {
    /// Los primeros bytes se leen como cero.
    Ok,
    /// No son todo ceros tras el borrado.
    NotZero,
    /// La relectura falló.
    ReadFailed(String),
    /// La dirección no cabe en u32. Se conserva por
    /// compatibilidad con los matches de la consola y el panel:
    /// ya no se construye, la lectura legacy es u64 y no hay
    /// techo en 4 GiB.
    AddressTooBig,
}

/// Relee los primeros bytes de una partición y verifica que
/// están a cero. No escribe nada; el borrado lo hace el
/// llamador antes (en dry-run no se llama). La usan la
/// consola (antes menu.rs::console_spot_check) y el panel de
/// borrado (antes gui::panels_mtk_erase::erase_partition_with_spot_check).
/// La sesión decide cómo se lee: legacy por read_flash y
/// XFlash por read_data del área de usuario (ambas en u64).
/// Un solo veredicto para las dos: la lectura difiere (y la
/// XFlash necesita su storage info y sus parámetros), pero
/// el "todo a cero / no cero / fallo de lectura" es el mismo.
pub fn spot_check_partition(session: &mut DaChainSession, address: u64) -> SpotCheck {
    let read: Result<Vec<u8>, ChannelError> = match session {
        DaChainSession::Legacy(session) => session.read_flash(address, SPOT_CHECK_LEN),
        DaChainSession::XFlash(session) => {
            // Los parámetros del área de usuario salen de la
            // flash info leída en la cadena; sin ella no hay
            // spot-check (el borrado ya habría fallado antes
            // por lo mismo).
            let Some(info) = session.storage_info.as_ref() else {
                return SpotCheck::ReadFailed(
                    "XFlash spot-check: no storage info (call get_storage_info() first)"
                        .to_string(),
                );
            };
            let Ok((storage, parttype)) = xf_user_area_params(info.kind) else {
                return SpotCheck::ReadFailed(
                    "XFlash spot-check: unknown flash kind, no user-area params".to_string(),
                );
            };
            session.read_data(storage, parttype, address, SPOT_CHECK_LEN)
        }
    };
    match read {
        Ok(bytes) => {
            if bytes.iter().all(|byte| *byte == 0) {
                SpotCheck::Ok
            } else {
                SpotCheck::NotZero
            }
        }
        Err(error) => SpotCheck::ReadFailed(error.to_string()),
    }
}

/// Resultado de la fase 1 (copia de seguridad) antes de
/// borrar una partición: el llamador anota el plan en su
/// idioma; `Saved` trae el resumen de la copia para el log.
pub enum BackupBeforeErase {
    /// Plan Skip: userdata sin sparse (se borra sin copia).
    Skipped,
    /// Dry-run, plan Raw: copia raw completa.
    RawPlanned,
    /// Dry-run, plan Sparse: imagen sparse de userdata.
    SparsePlanned,
    /// Copia guardada en disco.
    Saved(String),
}

/// Por qué falló la fase 1: el llamador lo anota en su
/// idioma (con el nombre de la partición, si lo tiene).
pub enum BackupBeforeEraseError {
    /// No hay directorio de backup (solo sin dry-run).
    NoDir,
    /// La copia falló: el motivo del helper de backup.
    Failed(String),
}

/// Copia de seguridad de una partición antes de borrarla
/// (fase 1 del borrado en dos fases). Devuelve el resultado
/// para que el llamador lo anote; `dir` es None en dry-run
/// (no se copia nada). Si la copia falla, el llamador
/// cancela el borrado. La usan la consola (antes
/// menu.rs::console_backup_partition) y el panel de borrado
/// (antes gui::panels_mtk_erase::backup_partition_for_erase).
/// La sesión decide cómo se lee: legacy por
/// backup_partition_to_file / _sparse_file y XFlash por
/// backup_partition_xflash (misma regla de plan, mismo
/// formato .bin + sidecar). `hw_code` va al sidecar de la
/// copia XFlash (la sesión XFlash no lo lleva dentro, lo
/// pone la cadena en DaChain::hw_code); en legacy se ignora
/// (la sesión ya lo lleva).
pub fn backup_partition_before_erase(
    session: &mut DaChainSession,
    name: &str,
    sparse_userdata: bool,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    dir: Option<&Path>,
    dry_run: bool,
    hw_code: Option<u16>,
) -> Result<BackupBeforeErase, BackupBeforeEraseError> {
    let plan = erase_backup_plan(name, sparse_userdata);
    if matches!(plan, EraseBackupPlan::Skip) {
        return Ok(BackupBeforeErase::Skipped);
    }
    if dry_run {
        return Ok(match plan {
            EraseBackupPlan::Raw => BackupBeforeErase::RawPlanned,
            EraseBackupPlan::Sparse => BackupBeforeErase::SparsePlanned,
            EraseBackupPlan::Skip => BackupBeforeErase::Skipped,
        });
    }
    let Some(dir) = dir else {
        return Err(BackupBeforeEraseError::NoDir);
    };
    match session {
        DaChainSession::Legacy(session) => match plan {
            EraseBackupPlan::Raw => backup_partition_to_file(session, name, gpt, pmt, dir)
                .map(|info| BackupBeforeErase::Saved(info.display()))
                .map_err(|error| BackupBeforeEraseError::Failed(error.to_string())),
            EraseBackupPlan::Sparse => {
                backup_partition_to_sparse_file(session, name, gpt, pmt, dir)
                    .map(|info| BackupBeforeErase::Saved(info.display()))
                    .map_err(|error| BackupBeforeEraseError::Failed(error.to_string()))
            }
            EraseBackupPlan::Skip => Ok(BackupBeforeErase::Skipped),
        },
        DaChainSession::XFlash(session) => {
            backup_partition_xflash(session, name, plan, gpt, pmt, dir, hw_code)
        }
    }
}

/// Copia de seguridad de una partición por XFlash (fase 1
/// del borrado): lee por el área de usuario (read_data) y
/// vuelca con los mismos escritores que el backup legacy
/// (mismo formato .bin + sidecar JSON, mismo SHA-256), así
/// que la restauración no distingue de qué sesión vino la
/// copia. Particiones pequeñas se leen enteras; las grandes
/// se vuelcan por tramos con un lector por streaming, sin
/// cargarlas en RAM. Sin storage info no hay copia: el
/// borrado se cancela antes de borrar nada.
/// La bifurcación pequeño/grande es espejo de
/// backup_partition_to_file / _sparse_file (backup.rs): no
/// se colapsa en "siempre por streaming" porque la vía
/// entera verifica la lectura corta (data.len() != size)
/// antes de escribir nada, guarda que el lector por
/// streaming no da; una unificación completa pasa por un
/// lector genérico compartido en backup.rs, fuera de este
/// ítem.
fn backup_partition_xflash(
    session: &mut XFlashSession,
    name: &str,
    plan: EraseBackupPlan,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    dir: &Path,
    hw_code: Option<u16>,
) -> Result<BackupBeforeErase, BackupBeforeEraseError> {
    let failed = |error: String| BackupBeforeEraseError::Failed(error);
    let (offset, size) =
        resolve_partition_range(name, gpt, pmt).map_err(|error| failed(error.to_string()))?;
    let Some(info) = session.storage_info.as_ref() else {
        return Err(failed(
            "XFlash backup: no storage info (call get_storage_info() first)".to_string(),
        ));
    };
    let (storage, parttype) =
        xf_user_area_params(info.kind).map_err(|error| failed(error.to_string()))?;
    // Particiones pequeñas: lectura entera (el límite es el
    // mismo que en legacy, 16 MiB).
    if size <= BACKUP_WHOLE_READ_LIMIT {
        let data = session
            .read_data(storage, parttype, offset, size)
            .map_err(|error| failed(error.to_string()))?;
        if data.len() as u64 != size {
            return Err(failed(format!(
                "short read backing up {name}: got {} of {size} bytes",
                data.len()
            )));
        }
        let written = match plan {
            EraseBackupPlan::Raw => {
                write_partition_backup_bytes(dir, name, offset, hw_code, &data)
            }
            EraseBackupPlan::Sparse => {
                write_partition_backup_sparse_bytes(dir, name, offset, hw_code, &data)
            }
            EraseBackupPlan::Skip => return Ok(BackupBeforeErase::Skipped),
        };
        return written
            .map(|info| BackupBeforeErase::Saved(info.display()))
            .map_err(|error| failed(error.to_string()));
    }
    // Particiones grandes: volcado por tramos, sin cargarla
    // en RAM (el lector lee por tramos de 16 MiB).
    let mut reader = XFlashPartitionReader::new(session, storage, parttype, offset, size);
    let written = match plan {
        EraseBackupPlan::Raw => {
            write_partition_backup_stream(dir, name, offset, hw_code, &mut reader, size)
        }
        EraseBackupPlan::Sparse => {
            write_partition_backup_sparse_stream(dir, name, offset, hw_code, &mut reader, size)
        }
        EraseBackupPlan::Skip => return Ok(BackupBeforeErase::Skipped),
    };
    written
        .map(|info| BackupBeforeErase::Saved(info.display()))
        .map_err(|error| failed(error.to_string()))
}

/// Lector por streaming de una partición por XFlash: lee por
/// tramos (16 MiB) con read_data y sirve los bytes como
/// `Read`, para los escritores de backup por streaming (sin
/// cargar la partición entera en RAM).
struct XFlashPartitionReader<'a> {
    session: &'a mut XFlashSession,
    storage: u32,
    parttype: u32,
    next_address: u64,
    remaining: u64,
    buffer: Vec<u8>,
    position: usize,
}

impl<'a> XFlashPartitionReader<'a> {
    fn new(
        session: &'a mut XFlashSession,
        storage: u32,
        parttype: u32,
        address: u64,
        size: u64,
    ) -> Self {
        Self {
            session,
            storage,
            parttype,
            next_address: address,
            remaining: size,
            buffer: Vec::new(),
            position: 0,
        }
    }
}

impl Read for XFlashPartitionReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.position >= self.buffer.len() {
            if self.remaining == 0 {
                return Ok(0);
            }
            let want = self.remaining.min(BACKUP_WHOLE_READ_LIMIT);
            let chunk = self
                .session
                .read_data(self.storage, self.parttype, self.next_address, want)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            if chunk.is_empty() {
                return Err(std::io::Error::other(format!(
                    "XFlash backup read: empty chunk at 0x{:x}",
                    self.next_address
                )));
            }
            self.next_address += chunk.len() as u64;
            self.remaining -= chunk.len() as u64;
            self.buffer = chunk;
            self.position = 0;
        }
        let available = self.buffer.len() - self.position;
        let take = available.min(buf.len());
        buf[..take].copy_from_slice(&self.buffer[self.position..self.position + take]);
        self.position += take;
        Ok(take)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::gpt::{GptPartition, GptTable};
    use crate::core::pmt::{PmtPartition, PmtTable, PmtVariant};

    fn gpt_partition(name: &str) -> GptPartition {
        GptPartition {
            name: name.to_string(),
            type_guid: [0u8; 16],
            unique_guid: [0u8; 16],
            first_lba: 0,
            last_lba: 0,
            size_bytes: 1024,
            offset_bytes: 0,
        }
    }

    fn gpt_table(names: &[&str]) -> GptTable {
        GptTable {
            sector_size: 512,
            partitions: names.iter().map(|name| gpt_partition(name)).collect(),
            disk_guid: [0u8; 16],
            first_usable_lba: 0,
            last_usable_lba: 0,
            header_lba: 0,
            alternate_lba: 0,
            backup: false,
        }
    }

    fn pmt_table(names: &[&str]) -> PmtTable {
        PmtTable {
            variant: PmtVariant::Entry60,
            partitions: names
                .iter()
                .map(|name| PmtPartition {
                    name: name.to_string(),
                    offset_bytes: 0,
                    size_bytes: 1024,
                    flags: 0,
                    extra: None,
                })
                .collect(),
        }
    }

    #[test]
    fn procedures_list_and_labels() {
        assert_eq!(MtkProcedure::ALL.len(), 6);
        assert_eq!(MtkProcedure::WipeFrp.label(), "Wipe FRP");
        assert_eq!(MtkProcedure::WipeData.label(), "Wipe data");
        assert_eq!(
            MtkProcedure::WipeFrpAndUserdata.label(),
            "Wipe FRP and data"
        );
        assert!(!MtkProcedure::ReadInfo.is_destructive());
        assert!(!MtkProcedure::ReadPartitions.is_destructive());
        assert!(!MtkProcedure::PartitionManager.is_destructive());
        assert!(MtkProcedure::WipeFrp.is_destructive());
        assert_eq!(
            MtkProcedure::WipeFrpAndUserdata.erase_mode(),
            Some(MtkEraseMode::FrpAndUserdata)
        );
        assert_eq!(MtkProcedure::ReadInfo.erase_mode(), None);
    }

    #[test]
    fn default_wipe_data_is_userdata_only() {
        // DECISIÓN (2026-11-22): por ahora solo userdata.
        assert_eq!(DEFAULT_WIPE_DATA_PARTITIONS, &["userdata"]);
        let gpt = gpt_table(&["frp", "userdata", "cache", "metadata", "system"]);
        let resolved = resolve_wipe_data(None, Some(&gpt), None);
        assert_eq!(resolved.to_erase, vec!["userdata".to_string()]);
        assert!(resolved.missing.is_empty());
        assert!(!resolved.confirmed_by_catalog);
    }

    #[test]
    fn resolve_wipe_data_uses_catalog_set_and_confirms_existence() {
        // Conjunto curado por modelo: solo se borra lo que
        // existe en la tabla; lo que falta se reporta y se
        // salta, nunca se inventa.
        let gpt = gpt_table(&["frp", "userdata", "cache", "system"]);
        let set = vec!["userdata".to_string(), "cache".to_string(), "metadata".to_string()];
        let resolved = resolve_wipe_data(Some(&set), Some(&gpt), None);
        assert_eq!(
            resolved.to_erase,
            vec!["cache".to_string(), "userdata".to_string()],
            "las pequeñas primero, userdata la última"
        );
        assert_eq!(resolved.missing, vec!["metadata".to_string()]);
        assert!(resolved.confirmed_by_catalog);
    }

    #[test]
    fn resolve_wipe_data_matches_pmt_uppercase_names() {
        // La PMT usa USRDATA/CACHE: CACHE coincide sin
        // distinguir mayúsculas, y USRDATA es el alias de
        // userdata en la PMT (abreviatura, no solo
        // mayúsculas). Se devuelve la ortografía de la tabla.
        let pmt = pmt_table(&["USRDATA", "CACHE", "BOOT"]);
        let set = vec!["userdata".to_string(), "cache".to_string()];
        let resolved = resolve_wipe_data(Some(&set), None, Some(&pmt));
        assert_eq!(
            resolved.to_erase,
            vec!["CACHE".to_string(), "USRDATA".to_string()]
        );
        assert!(resolved.missing.is_empty());
    }

    #[test]
    fn resolve_wipe_data_empty_when_nothing_exists() {
        let gpt = gpt_table(&["frp", "system"]);
        let resolved = resolve_wipe_data(None, Some(&gpt), None);
        assert!(resolved.to_erase.is_empty());
        assert_eq!(resolved.missing, vec!["userdata".to_string()]);
    }

    #[test]
    fn erase_mode_lists_frp_first_in_combined_mode() {
        let gpt = gpt_table(&["frp", "userdata", "cache"]);
        let set = vec!["userdata".to_string(), "cache".to_string()];
        let (to_erase, missing, confirmed) =
            MtkEraseMode::FrpAndUserdata.erase_list(Some(&set), Some(&gpt), None);
        assert_eq!(
            to_erase,
            vec![
                "frp".to_string(),
                "cache".to_string(),
                "userdata".to_string()
            ],
            "FRP primero, luego los datos (pequeñas primero, userdata la última)"
        );
        assert!(missing.is_empty());
        assert!(confirmed);
        let (frp_only, _, _) = MtkEraseMode::Frp.erase_list(None, Some(&gpt), None);
        assert_eq!(frp_only, vec!["frp".to_string()]);
    }

    #[test]
    fn procedure_files_resolve_without_device() {
        let files = ProcedureFiles::resolve(None);
        assert!(!files.da_path.is_empty());
        assert!(files.preloader_path.is_empty());
        assert!(!files.da_x_path.is_empty());
        assert!(!files.da_xml_path.is_empty());
    }

    /// Tabla GPT sintética con (nombre, offset, tamaño):
    /// la de arriba solo da nombres con offset 0 y tamaño
    /// fijo; el plan de borrado XFlash necesita el rango.
    fn gpt_table_with_ranges(parts: &[(&str, u64, u64)]) -> GptTable {
        GptTable {
            sector_size: 512,
            partitions: parts
                .iter()
                .map(|(name, offset, size)| GptPartition {
                    name: name.to_string(),
                    type_guid: [0u8; 16],
                    unique_guid: [0u8; 16],
                    first_lba: offset / 512,
                    last_lba: (offset + size) / 512 - 1,
                    size_bytes: *size,
                    offset_bytes: *offset,
                })
                .collect(),
            disk_guid: [0u8; 16],
            first_usable_lba: 0,
            last_usable_lba: 0,
            header_lba: 0,
            alternate_lba: 0,
            backup: false,
        }
    }

    #[test]
    fn resolve_xflash_erase_resolves_gpt_range_and_emmc_params() {
        // eMMC: storage 1, parttype 8 (mismos valores que
        // xf_user_area_params, ya probados en xflash.rs).
        let gpt = gpt_table_with_ranges(&[("frp", 0x100000, 0x100000)]);
        let plan = resolve_xflash_erase("frp", Some(&gpt), None, FlashKind::Emmc)
            .expect("frp debe resolverse en la GPT");
        assert_eq!(
            plan,
            XFlashErasePlan {
                address: 0x100000,
                size: 0x100000,
                storage: 1,
                parttype: 8,
            }
        );
    }

    #[test]
    fn resolve_xflash_erase_uses_ufs_params() {
        // UFS: storage 0x30, parttype 3.
        let gpt = gpt_table_with_ranges(&[("userdata", 0x1000000, 0x10000000)]);
        let plan =
            resolve_xflash_erase("userdata", Some(&gpt), None, FlashKind::Ufs)
                .expect("userdata debe resolverse en la GPT");
        assert_eq!(plan.storage, 0x30);
        assert_eq!(plan.parttype, 3);
        assert_eq!(plan.address, 0x1000000);
        assert_eq!(plan.size, 0x10000000);
    }

    #[test]
    fn resolve_xflash_erase_falls_back_to_pmt() {
        // Sin GPT: la PMT resuelve (con su ortografía,
        // USRDATA es el alias de userdata en la PMT).
        let pmt = pmt_table(&["USRDATA", "FRP"]);
        let plan = resolve_xflash_erase("frp", None, Some(&pmt), FlashKind::Emmc)
            .expect("frp debe resolverse en la PMT");
        assert_eq!(plan.address, 0);
        assert_eq!(plan.size, 1024);
    }

    #[test]
    fn resolve_xflash_erase_missing_partition_errors() {
        // Sin la partición en ninguna tabla no hay plan: el
        // borrado aborta antes de mandar nada al equipo.
        let gpt = gpt_table_with_ranges(&[("system", 0x200000, 0x100000)]);
        let error = resolve_xflash_erase("frp", Some(&gpt), None, FlashKind::Emmc)
            .expect_err("frp no está en la tabla");
        assert!(
            format!("{error:?}").contains("frp"),
            "el error debe nombrar la partición: {error:?}"
        );
    }

    #[test]
    fn resolve_xflash_erase_rejects_zero_size() {
        // Un tamaño 0 no es un borrado: error antes de
        // mandar nada al equipo (el format XFlash también
        // lo rechaza, pero aquí no se llega a llamarlo).
        let gpt = gpt_table_with_ranges(&[("frp", 0x100000, 0)]);
        let error = resolve_xflash_erase("frp", Some(&gpt), None, FlashKind::Emmc)
            .expect_err("tamaño 0 debe rechazarse");
        assert!(
            format!("{error:?}").contains("size 0"),
            "el error debe decir tamaño 0: {error:?}"
        );
    }

    #[test]
    fn resolve_xflash_erase_rejects_unknown_kind() {
        // Sin tipo de flash conocido no hay parámetros del
        // área de usuario: no se inventa ninguno.
        let gpt = gpt_table_with_ranges(&[("frp", 0x100000, 0x100000)]);
        let error = resolve_xflash_erase("frp", Some(&gpt), None, FlashKind::Unknown)
            .expect_err("tipo desconocido debe rechazarse");
        assert!(
            format!("{error:?}").contains("unknown flash kind"),
            "el error debe decir tipo desconocido: {error:?}"
        );
    }

    #[test]
    fn proposed_list_shows_the_plan_before_reading_the_table() {
        // La ventana de confirmación muestra lo que se
        // propone borrar, antes de leer la tabla del equipo.
        let (frp_only, confirmed) = MtkEraseMode::Frp.proposed_list(None);
        assert_eq!(frp_only, vec!["frp".to_string()]);
        assert!(!confirmed);
        // Valor por defecto: solo userdata, sin confirmar.
        let (data_default, confirmed) = MtkEraseMode::Userdata.proposed_list(None);
        assert_eq!(data_default, vec!["userdata".to_string()]);
        assert!(!confirmed);
        // Conjunto del modelo: confirmado, userdata la última
        // aunque el catálogo la liste primera.
        let set = vec!["userdata".to_string(), "cache".to_string()];
        let (data_set, confirmed) = MtkEraseMode::Userdata.proposed_list(Some(&set));
        assert_eq!(
            data_set,
            vec!["cache".to_string(), "userdata".to_string()]
        );
        assert!(confirmed);
        let (combined, confirmed) =
            MtkEraseMode::FrpAndUserdata.proposed_list(Some(&set));
        assert_eq!(
            combined,
            vec![
                "frp".to_string(),
                "cache".to_string(),
                "userdata".to_string()
            ],
            "FRP primero, luego los datos (userdata la última)"
        );
        assert!(confirmed);
    }
}
