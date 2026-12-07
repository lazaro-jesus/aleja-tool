// apk_manager.rs — Gestor de APK/XAPK para instalar por ADB.
//
// Núcleo puro (sin UI ni USB): el almacén persistente de
// listados, el parseo defensivo de XAPK y el plan/ejecución
// de la instalación por adb.exe. La GUI (panels_apk_manager)
// y la consola (menu.rs) llaman a estas mismas funciones.
//
// Un XAPK es un zip con manifest.json + un APK base + splits
// opcionales + OBB opcionales. Nunca se extrae el archivo
// entero: solo se leen las entradas nombradas (manifest,
// base, splits y OBB), y cualquier entrada con ruta absoluta
// o componentes ".." se rechaza antes de tocar el disco.

use std::fs::File;
use std::io::Read;

// `Write` solo lo usan los tests (ZipWriter::write_all en los
// XAPK de prueba); sin el cfg, el binario avisa de import no usado.
#[cfg(test)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::adb::cli;

// Nombre del fichero de persistencia, junto al .exe (misma
// resolución de base que FileLog::init: carpeta del exe y,
// si no se puede determinar, el directorio de trabajo).
pub const STORE_FILE_NAME: &str = "apk-manager.json";
// Versión del esquema del almacén. Un fichero de una versión
// mayor que esta se descarta (vacío + aviso) en vez de
// interpretarse con un esquema que no se conoce.
pub const STORE_VERSION: u32 = 1;
// Tope de lectura para manifest.json: un manifiesto real
// ocupa pocos KB; más allá de esto no es un manifiesto.
const MAX_MANIFEST_BYTES: u64 = 1_048_576;

/// Tipo de fichero instalable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApkKind {
    Apk,
    Xapk,
}

impl ApkKind {
    /// Infiere el tipo por la extensión (.apk / .xapk, sin
    /// distinguir mayúsculas). None para cualquier otra.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_lowercase();
        match extension.as_str() {
            "apk" => Some(Self::Apk),
            "xapk" => Some(Self::Xapk),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Apk => "APK",
            Self::Xapk => "XAPK",
        }
    }
}

/// Una entrada de un listado: la ruta tal como la dio el
/// usuario y el tipo inferido al agregarla.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApkEntry {
    pub path: String,
    pub kind: ApkKind,
}

impl ApkEntry {
    /// Nombre de fichero para mostrar (o la ruta completa
    /// si no se puede extraer el nombre). Se parte a mano
    /// por `/` y `\`: file_name() de std::path usa el
    /// separador del SO que compila, y en el host Linux una
    /// ruta Windows ("C:\apks\a.apk") no tiene `/` y
    /// devolvería la ruta entera. En Windows el resultado
    /// es el mismo que antes.
    pub fn display_name(&self) -> String {
        let name = self
            .path
            .rsplit(|c| c == '/' || c == '\\')
            .next()
            .unwrap_or("");
        if name.is_empty() {
            self.path.clone()
        } else {
            name.to_string()
        }
    }
}

/// Un listado nombrado de APK/XAPK.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApkList {
    pub name: String,
    pub entries: Vec<ApkEntry>,
}

/// El almacén completo, tal como se guarda en JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApkManagerStore {
    pub version: u32,
    pub lists: Vec<ApkList>,
}

/// El listado por defecto: siempre existe. "All" es un
/// listado real (no una vista agregada): lo que se agrega
/// sin elegir otro listado va aquí, y con el almacén recién
/// creado ya se puede agregar sin crear un listado antes.
pub const DEFAULT_LIST_NAME: &str = "All";

impl ApkManagerStore {
    pub fn new() -> Self {
        let mut store = Self {
            version: STORE_VERSION,
            lists: Vec::new(),
        };
        store.ensure_default_list();
        store
    }

    /// Garantiza el invariante: el listado "All" existe. Si
    /// falta (almacén viejo guardado antes de que existiera),
    /// se crea vacío al principio. La comparación no
    /// distingue mayúsculas: un "all" heredado de un JSON
    /// editado a mano ya es el listado por defecto.
    pub fn ensure_default_list(&mut self) {
        if !self
            .lists
            .iter()
            .any(|list| list.name.eq_ignore_ascii_case(DEFAULT_LIST_NAME))
        {
            self.lists.insert(
                0,
                ApkList {
                    name: DEFAULT_LIST_NAME.to_string(),
                    entries: Vec::new(),
                },
            );
        }
    }

    pub fn list_names(&self) -> Vec<String> {
        self.lists.iter().map(|list| list.name.clone()).collect()
    }

    pub fn get_list(&self, name: &str) -> Option<&ApkList> {
        self.lists.iter().find(|list| list.name == name)
    }

    fn get_list_mut(&mut self, name: &str) -> Option<&mut ApkList> {
        self.lists.iter_mut().find(|list| list.name == name)
    }

    /// Crea un listado. Nombre no vacío y único (sin
    /// distinguir mayúsculas).
    pub fn add_list(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("el nombre del listado no puede estar vacío".to_string());
        }
        if self
            .lists
            .iter()
            .any(|list| list.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("ya existe un listado llamado {name}"));
        }
        self.lists.push(ApkList {
            name: name.to_string(),
            entries: Vec::new(),
        });
        Ok(())
    }

    pub fn rename_list(&mut self, old_name: &str, new_name: &str) -> Result<(), String> {
        if old_name.eq_ignore_ascii_case(DEFAULT_LIST_NAME) {
            return Err("el listado All no se puede renombrar".to_string());
        }
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return Err("el nombre del listado no puede estar vacío".to_string());
        }
        if self
            .lists
            .iter()
            .any(|list| list.name.eq_ignore_ascii_case(new_name))
        {
            return Err(format!("ya existe un listado llamado {new_name}"));
        }
        let Some(list) = self.get_list_mut(old_name) else {
            return Err(format!("no existe el listado {old_name}"));
        };
        list.name = new_name.to_string();
        Ok(())
    }

    /// Borra un listado. Devuelve false si no existía o si
    /// es el listado por defecto "All", que no se puede
    /// borrar (sin distinguir mayúsculas).
    pub fn remove_list(&mut self, name: &str) -> bool {
        if name.eq_ignore_ascii_case(DEFAULT_LIST_NAME) {
            return false;
        }
        let before = self.lists.len();
        self.lists.retain(|list| list.name != name);
        self.lists.len() < before
    }

    /// Agrega una ruta a un listado. Solo .apk y .xapk, y sin
    /// duplicados por ruta canónica dentro del listado (la
    /// ruta se guarda tal como la dio el usuario; la
    /// canonicalización solo sirve para comparar).
    pub fn add_entry(&mut self, list_name: &str, path: &str) -> Result<(), String> {
        let path = path.trim();
        if path.is_empty() {
            return Err("la ruta no puede estar vacía".to_string());
        }
        let Some(kind) = ApkKind::from_path(Path::new(path)) else {
            return Err(format!("solo se pueden agregar .apk y .xapk: {path}"));
        };
        let key = dedup_key(path);
        let Some(list) = self.get_list_mut(list_name) else {
            return Err(format!("no existe el listado {list_name}"));
        };
        if list
            .entries
            .iter()
            .any(|entry| dedup_key(&entry.path) == key)
        {
            return Err(format!("{path} ya está en el listado {list_name}"));
        }
        list.entries.push(ApkEntry {
            path: path.to_string(),
            kind,
        });
        Ok(())
    }

    /// Quita la entrada en el índice dado.
    pub fn remove_entry(&mut self, list_name: &str, index: usize) -> Result<(), String> {
        let Some(list) = self.get_list_mut(list_name) else {
            return Err(format!("no existe el listado {list_name}"));
        };
        if index >= list.entries.len() {
            return Err(format!(
                "el listado {list_name} solo tiene {} entradas",
                list.entries.len()
            ));
        }
        list.entries.remove(index);
        Ok(())
    }

    /// Mueve una entrada una posición arriba (up=true) o
    /// abajo (up=false). Error si ya está en el extremo.
    pub fn move_entry(&mut self, list_name: &str, index: usize, up: bool) -> Result<(), String> {
        let Some(list) = self.get_list_mut(list_name) else {
            return Err(format!("no existe el listado {list_name}"));
        };
        if index >= list.entries.len() {
            return Err(format!(
                "el listado {list_name} solo tiene {} entradas",
                list.entries.len()
            ));
        }
        let target = if up {
            index.checked_sub(1)
        } else {
            index.checked_add(1)
        };
        let Some(target) = target.filter(|target| *target < list.entries.len()) else {
            return Err("la entrada ya está en el extremo del listado".to_string());
        };
        list.entries.swap(index, target);
        Ok(())
    }
    /// Agrega todos los .apk y .xapk de una carpeta
    /// (recorrido recursivo) al listado indicado, con las
    /// mismas reglas que add_entry (solo .apk/.xapk, sin
    /// duplicados por ruta canónica dentro del listado).
    /// Recursivo porque una carpeta de APKs suele tener
    /// subcarpetas por app o versión. Los demás ficheros se
    /// ignoran y se cuentan: un .obb suelto no se puede
    /// instalar solo (los OBB solo se suben como parte de un
    /// XAPK, desde dentro del zip), así que no entra en el
    /// listado. Error si la carpeta no existe o el listado
    /// no existe.
    pub fn add_folder(&mut self, list_name: &str, dir: &Path) -> Result<FolderAddSummary, String> {
        if !dir.is_dir() {
            return Err(format!("la carpeta {} no existe", dir.display()));
        }
        if self.get_list(list_name).is_none() {
            return Err(format!("no existe el listado {list_name}"));
        }
        let mut apk_files: Vec<PathBuf> = Vec::new();
        let mut ignored = 0;
        collect_folder_files(dir, &mut apk_files, &mut ignored);
        // Orden fijo: el recorrido del disco no lo garantiza.
        apk_files.sort();
        let mut summary = FolderAddSummary {
            added: 0,
            already_present: 0,
            ignored,
        };
        for path in &apk_files {
            let path = path.to_string_lossy().into_owned();
            match self.add_entry(list_name, &path) {
                Ok(()) => summary.added += 1,
                Err(error) if error.contains("ya está en el listado") => {
                    summary.already_present += 1;
                }
                Err(_) => summary.ignored += 1,
            }
        }
        Ok(summary)
    }
}

/// Resultado de agregar una carpeta: cuántos .apk/.xapk
/// entraron, cuántos ya estaban en el listado y cuántos
/// ficheros se ignoraron por no ser instalables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderAddSummary {
    pub added: usize,
    pub already_present: usize,
    pub ignored: usize,
}

/// Recoge recursivamente los .apk/.xapk de `dir` y cuenta
/// los demás ficheros (ignorados). Las carpetas que no se
/// pueden leer se saltan. Los enlaces a carpetas no se
/// siguen (evita bucles por enlaces cíclicos): un enlace
/// se trata como fichero y solo entra si es .apk/.xapk.
fn collect_folder_files(dir: &Path, apk_files: &mut Vec<PathBuf>, ignored: &mut usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            collect_folder_files(&path, apk_files, ignored);
        } else if kind.is_file() || kind.is_symlink() {
            match ApkKind::from_path(&path) {
                Some(_) => apk_files.push(path),
                None => *ignored += 1,
            }
        }
    }
}

/// Clave de comparación de rutas: la ruta canónica si el
/// fichero existe (resuelve ".", ".." y enlaces), y si no
/// existe, la ruta normalizada en minúsculas (en Windows las
/// rutas no distinguen mayúsculas).
fn dedup_key(path: &str) -> String {
    match std::fs::canonicalize(path) {
        Ok(canonical) => canonical.to_string_lossy().to_lowercase(),
        Err(_) => path.replace('/', "\\").trim().to_lowercase(),
    }
}

// ---------------------------------------------------------------------
// Persistencia
// ---------------------------------------------------------------------

/// Ruta del almacén: junto al .exe, con el directorio de
/// trabajo como fallback (igual que FileLog::init).
pub fn store_path() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok());
    match base {
        Some(dir) => dir.join(STORE_FILE_NAME),
        None => PathBuf::from(STORE_FILE_NAME),
    }
}

/// Carga el almacén. Si el fichero no existe, almacén
/// nuevo (solo el listado "All") sin aviso. Si el JSON está
/// corrupto, es de una versión más nueva o no se puede leer,
/// almacén nuevo + aviso; el fichero nunca se borra ni se
/// sobrescribe aquí. Un almacén viejo sin "All" lo crea en
/// memoria (se persiste en el siguiente guardado normal).
pub fn load() -> (ApkManagerStore, Option<String>) {
    load_from(&store_path())
}

pub fn load_from(path: &Path) -> (ApkManagerStore, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (ApkManagerStore::new(), None);
        }
        Err(error) => {
            return (
                ApkManagerStore::new(),
                Some(format!(
                    "no se pudo leer {}: {error}; se usa un almacén nuevo (solo el listado All)",
                    path.display()
                )),
            );
        }
    };
    match serde_json::from_str::<ApkManagerStore>(&text) {
        Ok(store) => {
            if store.version > STORE_VERSION {
                (
                    ApkManagerStore::new(),
                    Some(format!(
                        "{} es de una versión más nueva ({}); se usa un almacén nuevo (solo el listado All)",
                        path.display(),
                        store.version
                    )),
                )
            } else {
                let mut store = store;
                store.ensure_default_list();
                (store, None)
            }
        }
        Err(error) => (
            ApkManagerStore::new(),
            Some(format!(
                "{} está corrupto ({}); se usa un almacén nuevo (solo el listado All) y el fichero no se tocó",
                path.display(),
                error
            )),
        ),
    }
}

/// Guarda el almacén (JSON bonito).
pub fn save(store: &ApkManagerStore) -> Result<(), String> {
    save_to(&store_path(), store)
}

pub fn save_to(path: &Path, store: &ApkManagerStore) -> Result<(), String> {
    let text = serde_json::to_string_pretty(store)
        .map_err(|error| format!("no se pudo serializar el almacén: {error}"))?;
    // Escritura atómica: temporal en el mismo directorio +
    // rename, para no dejar el almacén truncado si el proceso
    // muere o el disco falla a mitad (un JSON truncado
    // perdería TODOS los listados al cargar). En Windows el
    // rename de std reemplaza el destino; si el rename falla
    // (destino bloqueado, p. ej. por un antivirus), se intenta
    // la escritura directa como antes.
    let tmp_path = path.with_extension(format!("json.tmp-{}", std::process::id()));
    match std::fs::write(&tmp_path, &text).and_then(|()| std::fs::rename(&tmp_path, path)) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            let _ = std::fs::remove_file(&tmp_path);
            std::fs::write(path, text).map_err(|error| {
                format!(
                    "no se pudo guardar {}: {error} (el rename también falló: {rename_error})",
                    path.display()
                )
            })
        }
    }
}

// ---------------------------------------------------------------------
// Parseo de XAPK
// ---------------------------------------------------------------------

/// Manifiesto de un XAPK (solo los campos que se usan; los
/// demás se ignoran al deserializar).
#[derive(Debug, Deserialize)]
struct XapkManifest {
    package_name: String,
    version_name: Option<String>,
    version_code: Option<serde_json::Value>,
    split_apks: Option<Vec<XapkSplit>>,
}

#[derive(Debug, Deserialize)]
struct XapkSplit {
    file: String,
}

/// Información extraída de un XAPK.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XapkInfo {
    pub package_name: String,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    /// Nombre de la entrada .apk base dentro del zip.
    pub base_apk: String,
    /// Nombres de las entradas .apk split dentro del zip.
    pub split_apks: Vec<String>,
    /// Nombres de las entradas .obb dentro del zip.
    pub obbs: Vec<String>,
}

fn version_code_as_u64(value: &serde_json::Value) -> Option<u64> {
    match value {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

/// ¿El nombre de una entrada del zip es seguro para leerlo?
/// Se rechazan rutas absolutas (Unix, Windows con unidad o
/// UNC) y cualquier componente "..": un XAPK malicioso no
/// debe poder salirse del directorio de destino.
fn is_safe_entry_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    !name.split(['/', '\\']).any(|component| component == "..")
}

/// Nombre de fichero (sin directorios) de una entrada del zip.
fn entry_basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// ¿Dos entradas del mismo tipo comparten nombre base
/// (p. ej. `a/config.apk` y `b/config.apk`)? Al extraer y al
/// buscar splits por basename colisionarían en silencio: se
/// rechaza el XAPK con un error claro. La comparación es sin
/// distinguir mayúsculas porque el temp dir de Windows no
/// las distingue.
fn check_no_duplicate_basenames(entries: &[String], kind: &str) -> Result<(), String> {
    let mut seen: Vec<String> = Vec::new();
    for name in entries {
        let base = entry_basename(name).to_lowercase();
        if seen.contains(&base) {
            return Err(format!(
                "el XAPK trae dos {kind} con el mismo nombre ({name}) en carpetas distintas"
            ));
        }
        seen.push(base);
    }
    Ok(())
}

/// Lee manifest.json de un XAPK abierto.
fn read_xapk_manifest(archive: &mut zip::ZipArchive<File>) -> Result<XapkManifest, String> {
    let manifest_file = archive
        .by_name("manifest.json")
        .map_err(|error| format!("el XAPK no trae manifest.json: {error}"))?;
    let mut bytes = Vec::new();
    manifest_file
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("no se pudo leer manifest.json: {error}"))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("manifest.json supera el tamaño máximo permitido".to_string());
    }
    let text = String::from_utf8(bytes)
        .map_err(|error| format!("manifest.json no es UTF-8 válido: {error}"))?;
    serde_json::from_str::<XapkManifest>(&text)
        .map_err(|error| format!("manifest.json inválido: {error}"))
}

/// Parsea un XAPK sin extraer nada: lee solo manifest.json
/// y el listado de entradas.
pub fn parse_xapk(path: &Path) -> Result<XapkInfo, String> {
    let file = File::open(path)
        .map_err(|error| format!("no se pudo abrir {}: {error}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("{} no es un zip válido: {error}", path.display()))?;
    let manifest = read_xapk_manifest(&mut archive)?;
    if manifest.package_name.trim().is_empty() {
        return Err("manifest.json no trae package_name".to_string());
    }

    let split_names: Vec<String> = manifest
        .split_apks
        .unwrap_or_default()
        .into_iter()
        .map(|split| split.file)
        .collect();
    let split_basenames: Vec<String> = split_names
        .iter()
        .map(|name| entry_basename(name).to_lowercase())
        .collect();

    let mut apk_entries: Vec<String> = Vec::new();
    let mut obb_entries: Vec<String> = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| format!("no se pudo listar el XAPK: {error}"))?;
        // En zip 9.x el nombre puede fallar (nombres no
        // UTF-8): un XAPK así no se puede instalar con
        // seguridad.
        let name = entry
            .name()
            .map_err(|error| format!("no se pudo leer el nombre de una entrada del XAPK: {error}"))?
            .into_owned();
        if !is_safe_entry_name(&name) {
            return Err(format!("entrada insegura en el XAPK: {name}"));
        }
        let lower = name.to_lowercase();
        if lower.ends_with(".apk") {
            apk_entries.push(name);
        } else if lower.ends_with(".obb") {
            obb_entries.push(name);
        }
    }

    check_no_duplicate_basenames(&apk_entries, "APK")?;
    check_no_duplicate_basenames(&obb_entries, "OBB")?;

    // El APK base es el .apk que NO está en split_apks. Si
    // hay un solo .apk, ese es la base; si hay varios
    // candidatos o ninguno, el XAPK es ambiguo.
    let candidates: Vec<String> = apk_entries
        .iter()
        .filter(|name| !split_basenames.contains(&entry_basename(name).to_lowercase()))
        .cloned()
        .collect();
    let base_apk = match candidates.len() {
        1 => candidates.into_iter().next().unwrap_or_default(),
        0 => {
            return Err(
                "el XAPK no trae un APK base (todos los .apk están en split_apks)".to_string(),
            );
        }
        _ => {
            return Err(format!(
                "el XAPK tiene varios APK base posibles: {}",
                candidates.join(", ")
            ));
        }
    };
    // Los splits son los .apk que SÍ están en split_apks
    // (en el orden del manifiesto). Un split declarado en el
    // manifiesto pero ausente en el archivo es error: instalar
    // sin él dejaría la app incompleta sin avisar.
    let mut split_apks: Vec<String> = Vec::new();
    for wanted in split_names {
        let wanted_base = entry_basename(&wanted).to_lowercase();
        let Some(found) = apk_entries
            .iter()
            .find(|name| entry_basename(name).to_lowercase() == wanted_base)
            .cloned()
        else {
            return Err(format!(
                "el XAPK declara el split {wanted} en manifest.json pero no está en el archivo"
            ));
        };
        split_apks.push(found);
    }

    Ok(XapkInfo {
        package_name: manifest.package_name,
        version_name: manifest.version_name,
        version_code: manifest.version_code.as_ref().and_then(version_code_as_u64),
        base_apk,
        split_apks,
        obbs: obb_entries,
    })
}

/// Extrae una sola entrada nombrada del zip al fichero de
/// destino (streaming, sin cargar el contenido en memoria).
/// El destino ya es una ruta segura dentro del temp dir.
fn extract_entry(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
    dest: &Path,
) -> Result<(), String> {
    let mut entry = archive
        .by_name(name)
        .map_err(|error| format!("no se pudo abrir la entrada {name} del XAPK: {error}"))?;
    let mut out = File::create(dest)
        .map_err(|error| format!("no se pudo crear {}: {error}", dest.display()))?;
    std::io::copy(&mut entry, &mut out)
        .map_err(|error| format!("no se pudo extraer {name}: {error}"))?;
    Ok(())
}

// ---------------------------------------------------------------------
// Instalación
// ---------------------------------------------------------------------

/// Guarda de un directorio temporal: se borra entero al
/// salir del ámbito, también en los caminos de error.
struct TempDirGuard {
    path: PathBuf,
}

/// Contador de proceso para los temp dirs: el reloj de
/// Windows puede tener granularidad gruesa y dos
/// instalaciones en hilos distintos podrían ver el mismo
/// nanosegundo; el contador garantiza nombres únicos.
static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let n = TEMP_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}-{stamp}-{n}", std::process::id()));
        std::fs::create_dir_all(&path)
            .map_err(|error| format!("no se pudo crear {}: {error}", path.display()))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Instala una entrada. `adb` debe venir resuelto
/// (None → error).
pub fn install_entry(
    adb: Option<&Path>,
    serial: &str,
    entry: &ApkEntry,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if serial.is_empty() {
        return Err("instalar sin serie: selecciona el equipo antes de instalar".to_string());
    }
    let path = Path::new(&entry.path);
    // El tipo se vuelve a inferir del fichero, no se confía
    // en el tipo guardado (la ruta pudo cambiar de extensión
    // desde que se agregó al listado).
    match ApkKind::from_path(path) {
        Some(ApkKind::Apk) => install_apk(adb, serial, path, log),
        Some(ApkKind::Xapk) => install_xapk(adb, serial, path, log),
        None => Err(format!(
            "solo se pueden instalar .apk y .xapk: {}",
            entry.path
        )),
    }
}

/// Resuelve la elección del menú de instalación de la
/// consola: 0 = toda la lista, n >= 1 = solo la entrada
/// n-1. None si la elección no corresponde a ninguna
/// entrada (fuera de rango). Es la misma resolución que el
/// botón "Instalar" por fila de la GUI, que instala una
/// sola entrada con `install_list` de un elemento.
pub fn resolve_install_choice(entries: &[ApkEntry], choice: usize) -> Option<Vec<ApkEntry>> {
    if choice == 0 {
        Some(entries.to_vec())
    } else {
        entries.get(choice - 1).map(|entry| vec![entry.clone()])
    }
}

/// Instala una lista completa, entrada por entrada, sin
/// parar en el primer fallo. Devuelve (instaladas, fallidas).
pub fn install_list(
    adb: Option<&Path>,
    serial: &str,
    entries: &[ApkEntry],
    log: &mut dyn FnMut(&str),
) -> (usize, usize) {
    let mut ok_count = 0;
    let mut failed_count = 0;
    for (index, entry) in entries.iter().enumerate() {
        log(&format!(
            "Instalando {}/{}: {} [{}]",
            index + 1,
            entries.len(),
            entry.display_name(),
            entry.kind.label()
        ));
        match install_entry(adb, serial, entry, log) {
            Ok(()) => ok_count += 1,
            Err(error) => {
                failed_count += 1;
                log(&format!("Error: {error}"));
            }
        }
    }
    (ok_count, failed_count)
}

fn install_apk(
    adb: Option<&Path>,
    serial: &str,
    apk: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if !apk.is_file() {
        return Err(format!("no existe el fichero {}", apk.display()));
    }
    let Some(adb) = adb else {
        return Err("no hay adb.exe (ni incluido ni instalado)".to_string());
    };
    cli::install(adb, serial, apk, true).map_err(|error| error.to_string())?;
    log(&format!("Instalado: {}", apk.display()));
    Ok(())
}

/// Ruta remota de un OBB: el nombre original de la entrada
/// del zip, no el del fichero temporal (`adb push` a un
/// directorio conserva el nombre local y el temporal lleva
/// prefijo `obb_NN_`; Android solo reconoce el OBB si se llama
/// exactamente `main.<versionCode>.<paquete>.obb`).
fn obb_remote_path(package_name: &str, entry_name: &str) -> String {
    format!(
        "/sdcard/Android/obb/{package_name}/{}",
        entry_basename(entry_name)
    )
}

fn install_xapk(
    adb: Option<&Path>,
    serial: &str,
    xapk: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    if !xapk.is_file() {
        return Err(format!("no existe el fichero {}", xapk.display()));
    }
    // El parseo valida el XAPK antes de tocar el equipo.
    let info = parse_xapk(xapk)?;
    let version = info
        .version_name
        .clone()
        .unwrap_or_else(|| "(sin versión)".to_string());
    log(&format!(
        "XAPK {} {}: base {} + {} splits + {} OBB",
        info.package_name,
        version,
        info.base_apk,
        info.split_apks.len(),
        info.obbs.len()
    ));
    let Some(adb) = adb else {
        return Err("no hay adb.exe (ni incluido ni instalado)".to_string());
    };

    let temp = TempDirGuard::create("aleja-tool-xapk")?;
    let file = File::open(xapk)
        .map_err(|error| format!("no se pudo abrir {}: {error}", xapk.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("{} no es un zip válido: {error}", xapk.display()))?;

    // Extraer solo base + splits + OBB al temp dir. Los
    // nombres llevan índice para que dos entradas con el
    // mismo basename no se sobrescriban (el parseo ya
    // rechaza duplicados, esto es el cinturón de seguridad).
    let mut apk_paths: Vec<PathBuf> = Vec::new();
    for (index, name) in std::iter::once(&info.base_apk)
        .chain(info.split_apks.iter())
        .enumerate()
    {
        let dest = temp
            .path()
            .join(format!("{index:02}_{}", entry_basename(name)));
        extract_entry(&mut archive, name, &dest)?;
        apk_paths.push(dest);
    }
    let mut obb_paths: Vec<PathBuf> = Vec::new();
    for (index, name) in info.obbs.iter().enumerate() {
        let dest = temp
            .path()
            .join(format!("obb_{index:02}_{}", entry_basename(name)));
        extract_entry(&mut archive, name, &dest)?;
        obb_paths.push(dest);
    }

    let apk_refs: Vec<&Path> = apk_paths.iter().map(PathBuf::as_path).collect();
    cli::install_multiple(adb, serial, &apk_refs).map_err(|error| error.to_string())?;
    log("APK base y splits instalados.");

    // Los OBB van a /sdcard/Android/obb/<paquete>/ tras el
    // install (si el install falla, no se suben). El push
    // lleva la ruta remota completa con el nombre original
    // del zip: `adb push` a un directorio conserva el nombre
    // local y el temporal lleva prefijo obb_NN_, que Android
    // no reconocería como OBB del juego.
    for (obb_path, name) in obb_paths.iter().zip(info.obbs.iter()) {
        let remote_file = obb_remote_path(&info.package_name, name);
        cli::push(adb, serial, obb_path, &remote_file).map_err(|error| error.to_string())?;
        log(&format!(
            "OBB subido: {} -> {remote_file}",
            entry_basename(name)
        ));
    }
    log(&format!("Instalado: {}", xapk.display()));
    Ok(())
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    // Contador para directorios de test únicos (los tests
    // corren en paralelo en el mismo temp dir).
    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_dir() -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("aleja-apk-test-{id}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn sample_store() -> ApkManagerStore {
        let mut store = ApkManagerStore::new();
        store.add_list("Juegos").unwrap();
        store.add_entry("Juegos", "C:\\apks\\juego.apk").unwrap();
        store
    }

    #[test]
    fn add_list_rejects_empty_and_duplicate_names() {
        let mut store = ApkManagerStore::new();
        assert!(store.add_list("").is_err());
        assert!(store.add_list("   ").is_err());
        assert!(store.add_list("Juegos").is_ok());
        assert!(store.add_list("juegos").is_err());
        assert!(store.add_list("JUEGOS").is_err());
        // "All" ya existe desde new(): otro "All" (en
        // cualquier mayúscula) es un duplicado.
        assert!(store.add_list("All").is_err());
        assert!(store.add_list("all").is_err());
        assert_eq!(
            store.list_names(),
            vec!["All".to_string(), "Juegos".to_string()]
        );
    }

    #[test]
    fn new_store_has_default_all_list() {
        let store = ApkManagerStore::new();
        assert_eq!(store.list_names(), vec!["All".to_string()]);
        let all = store.get_list(DEFAULT_LIST_NAME).unwrap();
        assert!(all.entries.is_empty());
    }

    #[test]
    fn default_list_cannot_be_removed_or_renamed() {
        let mut store = ApkManagerStore::new();
        store.add_list("Juegos").unwrap();
        assert!(!store.remove_list("All"));
        assert!(!store.remove_list("all"));
        assert!(store.rename_list("All", "Otro").is_err());
        assert!(store.rename_list("all", "Otro").is_err());
        // Los demás listados se siguen pudiendo borrar y
        // renombrar con normalidad.
        assert!(store.remove_list("Juegos"));
        assert_eq!(store.list_names(), vec!["All".to_string()]);
    }

    #[test]
    fn load_adds_default_list_to_old_store_without_touching_the_file() {
        let dir = test_dir();
        let path = dir.join("apk-manager.json");
        let text = r#"{"version": 1, "lists": [{"name": "Juegos", "entries": []}]}"#;
        std::fs::write(&path, text).unwrap();
        let (loaded, warning) = load_from(&path);
        assert!(warning.is_none());
        assert_eq!(
            loaded.list_names(),
            vec!["All".to_string(), "Juegos".to_string()]
        );
        assert!(loaded.get_list("All").unwrap().entries.is_empty());
        // Cargar no escribe el fichero: el "All" se persiste
        // en el siguiente guardado normal.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_folder_adds_apks_recursively_with_counts() {
        let dir = test_dir();
        let sub = dir.join("sub");
        let nested = sub.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.join("app1.apk"), b"fake").unwrap();
        std::fs::write(sub.join("app2.xapk"), b"fake").unwrap();
        std::fs::write(nested.join("app3.apk"), b"fake").unwrap();
        // Mismo nombre en otra carpeta: otra ruta, otro
        // fichero (no es duplicado).
        std::fs::write(sub.join("app1.apk"), b"fake").unwrap();
        std::fs::write(dir.join("readme.txt"), b"fake").unwrap();
        // Un .obb suelto no se puede instalar solo: se ignora.
        std::fs::write(dir.join("main.1.com.example.obb"), b"fake").unwrap();
        let mut store = ApkManagerStore::new();
        // app1.apk ya estaba: cuenta como "ya estaba".
        store
            .add_entry("All", &dir.join("app1.apk").to_string_lossy())
            .unwrap();
        let summary = store.add_folder("All", &dir).unwrap();
        assert_eq!(
            summary,
            FolderAddSummary {
                added: 3,
                already_present: 1,
                ignored: 2,
            }
        );
        assert_eq!(store.get_list("All").unwrap().entries.len(), 4);
        // Segunda pasada: todo ya estaba, nada nuevo.
        let again = store.add_folder("All", &dir).unwrap();
        assert_eq!(
            again,
            FolderAddSummary {
                added: 0,
                already_present: 4,
                ignored: 2,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_folder_rejects_missing_dir_and_list() {
        let dir = test_dir();
        let mut store = ApkManagerStore::new();
        assert!(store.add_folder("All", &dir.join("no-existe")).is_err());
        assert!(store.add_folder("NoExiste", &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_and_remove_list() {
        let mut store = sample_store();
        assert!(store.rename_list("Juegos", "").is_err());
        assert!(store.rename_list("NoExiste", "Otro").is_err());
        assert!(store.rename_list("Juegos", "Apps").is_ok());
        // "All" es el listado por defecto y siempre existe
        // (new() lo crea); el renombre no lo toca.
        assert_eq!(
            store.list_names(),
            vec!["All".to_string(), "Apps".to_string()]
        );
        assert!(store.remove_list("Apps"));
        assert!(!store.remove_list("Apps"));
        assert_eq!(store.list_names(), vec!["All".to_string()]);
    }

    #[test]
    fn add_entry_rejects_bad_extension_and_duplicates() {
        let mut store = ApkManagerStore::new();
        store.add_list("Apps").unwrap();
        assert!(store.add_entry("Apps", "C:\\apks\\app.txt").is_err());
        assert!(store.add_entry("NoExiste", "C:\\apks\\app.apk").is_err());
        assert!(store.add_entry("Apps", "C:\\apks\\app.apk").is_ok());
        assert!(store.add_entry("Apps", "C:\\apks\\app.apk").is_err());
        assert!(store.add_entry("Apps", "C:\\apks\\APP.APK").is_err());
        assert!(store.add_entry("Apps", "C:\\apks\\otro.xapk").is_ok());
        assert_eq!(store.get_list("Apps").unwrap().entries.len(), 2);
    }

    #[test]
    fn add_entry_dedups_by_canonical_path() {
        let dir = test_dir();
        let file = dir.join("app.apk");
        std::fs::write(&file, b"fake apk").unwrap();
        // Misma ruta escrita de dos formas: directa y con
        // un componente ".." en medio (canonicalize las une).
        let spelled = format!(
            "{}/../{}/app.apk",
            dir.display(),
            dir.file_name().unwrap().to_string_lossy()
        );
        let mut store = ApkManagerStore::new();
        store.add_list("Apps").unwrap();
        assert!(store.add_entry("Apps", &file.to_string_lossy()).is_ok());
        assert!(store.add_entry("Apps", &spelled).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_and_remove_entry() {
        let mut store = sample_store();
        store.add_entry("Juegos", "C:\\apks\\a.apk").unwrap();
        store.add_entry("Juegos", "C:\\apks\\b.xapk").unwrap();
        // Orden: juego, a, b.
        assert!(store.move_entry("Juegos", 0, true).is_err());
        assert!(store.move_entry("Juegos", 2, false).is_err());
        assert!(store.move_entry("Juegos", 0, false).is_ok());
        let names: Vec<String> = store
            .get_list("Juegos")
            .unwrap()
            .entries
            .iter()
            .map(ApkEntry::display_name)
            .collect();
        assert_eq!(names, vec!["a.apk", "juego.apk", "b.xapk"]);
        assert!(store.remove_entry("Juegos", 1).is_ok());
        assert!(store.remove_entry("Juegos", 5).is_err());
        assert_eq!(store.get_list("Juegos").unwrap().entries.len(), 2);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = test_dir();
        let path = dir.join("apk-manager.json");
        let store = sample_store();
        save_to(&path, &store).unwrap();
        let (loaded, warning) = load_from(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_overwrite_roundtrip() {
        // Guardar dos veces sobre el mismo fichero (el
        // rename del save atómico reemplaza el destino).
        let dir = test_dir();
        let path = dir.join("apk-manager.json");
        let store = sample_store();
        save_to(&path, &store).unwrap();
        save_to(&path, &store).unwrap();
        let (loaded, warning) = load_from(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_dir_guards_have_unique_paths() {
        let first = TempDirGuard::create("aleja-tool-xapk-test").unwrap();
        let second = TempDirGuard::create("aleja-tool-xapk-test").unwrap();
        assert_ne!(first.path(), second.path());
    }

    #[test]
    fn load_missing_file_is_empty_without_warning() {
        let dir = test_dir();
        let (loaded, warning) = load_from(&dir.join("no-existe.json"));
        assert!(warning.is_none());
        assert_eq!(loaded, ApkManagerStore::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_corrupt_file_warns_and_keeps_the_file() {
        let dir = test_dir();
        let path = dir.join("apk-manager.json");
        std::fs::write(&path, "{ esto no es json").unwrap();
        let (loaded, warning) = load_from(&path);
        assert!(warning.is_some());
        assert_eq!(loaded, ApkManagerStore::new());
        // El fichero corrupto sigue ahí, intacto.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ esto no es json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_newer_version_warns_and_returns_only_all() {
        let dir = test_dir();
        let path = dir.join("apk-manager.json");
        std::fs::write(&path, "{\"version\": 99, \"lists\": []}").unwrap();
        let (loaded, warning) = load_from(&path);
        assert!(warning.is_some());
        assert_eq!(loaded.list_names(), vec!["All".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_entry_names() {
        assert!(is_safe_entry_name("base.apk"));
        assert!(is_safe_entry_name("splits/config.apk"));
        assert!(!is_safe_entry_name("/absoluta.apk"));
        assert!(!is_safe_entry_name("\\absoluta.apk"));
        assert!(!is_safe_entry_name("C:\\windows\\mal.apk"));
        assert!(!is_safe_entry_name("../fuera.apk"));
        assert!(!is_safe_entry_name("dir/../../fuera.apk"));
        assert!(!is_safe_entry_name(""));
    }

    /// Escribe un XAPK de prueba con ZipWriter.
    fn write_test_xapk(dir: &Path, manifest: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join("test.xapk");
        let file = File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("manifest.json", options).unwrap();
        writer.write_all(manifest.as_bytes()).unwrap();
        for (name, data) in files {
            writer.start_file(name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
        path
    }

    const SAMPLE_MANIFEST: &str = r#"{
        "package_name": "com.example.app",
        "version_name": "1.2.3",
        "version_code": 42,
        "split_apks": [{"file": "split_config.arm64_v8a.apk", "id": "config.arm64_v8a"}]
    }"#;

    #[test]
    fn parse_xapk_finds_base_splits_and_obbs() {
        let dir = test_dir();
        let path = write_test_xapk(
            &dir,
            SAMPLE_MANIFEST,
            &[
                ("base.apk", b"fake base"),
                ("split_config.arm64_v8a.apk", b"fake split"),
                ("main.42.com.example.app.obb", b"fake obb"),
            ],
        );
        let info = parse_xapk(&path).unwrap();
        assert_eq!(info.package_name, "com.example.app");
        assert_eq!(info.version_name.as_deref(), Some("1.2.3"));
        assert_eq!(info.version_code, Some(42));
        assert_eq!(info.base_apk, "base.apk");
        assert_eq!(info.split_apks, vec!["split_config.arm64_v8a.apk"]);
        assert_eq!(info.obbs, vec!["main.42.com.example.app.obb"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_xapk_single_apk_is_the_base() {
        let dir = test_dir();
        let manifest = r#"{"package_name": "com.example.solo", "split_apks": []}"#;
        let path = write_test_xapk(&dir, manifest, &[("solo.apk", b"fake")]);
        let info = parse_xapk(&path).unwrap();
        assert_eq!(info.base_apk, "solo.apk");
        assert!(info.split_apks.is_empty());
        assert!(info.obbs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_xapk_rejects_ambiguous_base() {
        let dir = test_dir();
        let manifest = r#"{"package_name": "com.example.amb", "split_apks": []}"#;
        let path = write_test_xapk(&dir, manifest, &[("uno.apk", b"1"), ("dos.apk", b"2")]);
        assert!(parse_xapk(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_xapk_rejects_unsafe_entry() {
        let dir = test_dir();
        let path = write_test_xapk(
            &dir,
            SAMPLE_MANIFEST,
            &[("base.apk", b"fake"), ("../fuera.apk", b"mal")],
        );
        let error = parse_xapk(&path).unwrap_err();
        assert!(error.contains("insegura"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_xapk_rejects_duplicate_basename() {
        // Dos .apk con el mismo basename en carpetas
        // distintas colisionarían al extraer y al buscar
        // splits por basename.
        let dir = test_dir();
        let path = write_test_xapk(
            &dir,
            SAMPLE_MANIFEST,
            &[
                ("base.apk", b"fake"),
                ("a/config.apk", b"1"),
                ("b/config.apk", b"2"),
            ],
        );
        let error = parse_xapk(&path).unwrap_err();
        assert!(error.contains("mismo nombre"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_xapk_rejects_missing_manifest() {
        let dir = test_dir();
        let path = dir.join("sin-manifiesto.xapk");
        let file = File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("base.apk", options).unwrap();
        writer.write_all(b"fake").unwrap();
        writer.finish().unwrap();
        assert!(parse_xapk(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_xapk_rejects_missing_declared_split() {
        // El manifiesto declara un split que el zip no trae:
        // instalar sin él dejaría la app incompleta sin avisar.
        let dir = test_dir();
        let path = write_test_xapk(&dir, SAMPLE_MANIFEST, &[("base.apk", b"fake")]);
        let error = parse_xapk(&path).unwrap_err();
        assert!(error.contains("split_config.arm64_v8a.apk"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn obb_remote_path_keeps_original_name() {
        assert_eq!(
            obb_remote_path("com.example.app", "main.42.com.example.app.obb"),
            "/sdcard/Android/obb/com.example.app/main.42.com.example.app.obb"
        );
        // Con subcarpeta en el zip, solo el basename viaja.
        assert_eq!(
            obb_remote_path("com.example.app", "obb/main.42.com.example.app.obb"),
            "/sdcard/Android/obb/com.example.app/main.42.com.example.app.obb"
        );
    }

    #[test]
    fn install_entry_rejects_empty_serial() {
        let entry = ApkEntry {
            path: "C:\\apks\\app.apk".to_string(),
            kind: ApkKind::Apk,
        };
        let mut lines: Vec<String> = Vec::new();
        let result = install_entry(None, "", &entry, &mut |line| {
            lines.push(line.to_string());
        });
        assert!(result.is_err());
    }

    fn sample_entries() -> Vec<ApkEntry> {
        vec![
            ApkEntry {
                path: "C:\\apks\\a.apk".to_string(),
                kind: ApkKind::Apk,
            },
            ApkEntry {
                path: "C:\\apks\\b.xapk".to_string(),
                kind: ApkKind::Xapk,
            },
            ApkEntry {
                path: "C:\\apks\\c.apk".to_string(),
                kind: ApkKind::Apk,
            },
        ]
    }

    #[test]
    fn resolve_install_choice_all_and_single() {
        let entries = sample_entries();
        // 0 = toda la lista (lo que usa "Instalar todas").
        assert_eq!(resolve_install_choice(&entries, 0), Some(entries.clone()));
        // n >= 1 = solo la entrada n-1: el modo individual
        // de la consola y el botón "Instalar" por fila de
        // la GUI resuelven la entrada correcta.
        assert_eq!(
            resolve_install_choice(&entries, 1),
            Some(vec![entries[0].clone()])
        );
        assert_eq!(
            resolve_install_choice(&entries, 2),
            Some(vec![entries[1].clone()])
        );
        assert_eq!(
            resolve_install_choice(&entries, 3),
            Some(vec![entries[2].clone()])
        );
        // Fuera de rango: ninguna entrada.
        assert_eq!(resolve_install_choice(&entries, 4), None);
        assert_eq!(resolve_install_choice(&entries, 99), None);
        // Lista vacía: 0 resuelve a una lista vacía, 1 no
        // resuelve a nada.
        let empty: Vec<ApkEntry> = Vec::new();
        assert_eq!(resolve_install_choice(&empty, 0), Some(vec![]));
        assert_eq!(resolve_install_choice(&empty, 1), None);
    }

    #[test]
    fn install_list_single_entry_installs_only_that_one() {
        // El camino que recorren el botón "Instalar" por
        // fila de la GUI y el modo individual de la consola:
        // install_list con un solo elemento. Sin adb.exe la
        // instalación falla, pero se intenta una sola vez.
        let dir = test_dir();
        let apk = dir.join("solo.apk");
        std::fs::write(&apk, b"fake apk").unwrap();
        let entry = ApkEntry {
            path: apk.to_string_lossy().into_owned(),
            kind: ApkKind::Apk,
        };
        let mut lines: Vec<String> = Vec::new();
        let (ok, failed) = install_list(None, "emulator-5554", &[entry], &mut |line| {
            lines.push(line.to_string());
        });
        assert_eq!((ok, failed), (0, 1));
        assert!(lines.iter().any(|line| line.contains("solo.apk")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
