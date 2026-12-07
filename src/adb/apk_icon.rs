// apk_icon.rs — Icono de APK/XAPK para el panel APK manager.
//
// Un APK es un zip: el icono de la aplicación vive en
// AndroidManifest.xml (binario, AXML) como referencia a un
// recurso, que se resuelve en resources.arsc hasta la ruta
// del fichero (res/mipmap-*/ic_launcher.png o .webp) y se
// decodifica a RGBA con el crate image. Para un XAPK se
// saca el icono del APK base que trae dentro (parse_xapk).
// Un icono adaptativo (mipmap-anydpi-v26/ic_launcher.xml)
// se resuelve a su <foreground> (un PNG en mipmap-*);
// un vector (.xml) o un color no se pueden rasterizar
// aquí y devuelven None.
//
// Solo lectura de bytes del zip; nada se extrae a disco. El
// fallo de un icono NUNCA rompe el listado: cualquier
// fichero raro, corrupto o sin icono devuelve None y el
// panel pinta el marcador. Sin unwrap/expect/panic.
//
// El parseo AXML/arsc es código propio (no hay crate
// mantenido para leer iconos de APK: el crate `apk` 0.4.0
// es para CREAR y firmar APKs, no sirve aquí).

use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use zip::ZipArchive;

use crate::adb::apk_manager::{parse_xapk, ApkKind};

/// Imagen RGBA lista para convertir a egui::ColorImage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

// Topes defensivos: un icono no necesita ficheros grandes;
// más allá de esto el APK es raro y toca marcador.
const MAX_MANIFEST_BYTES: u64 = 1_048_576; // 1 MiB
const MAX_ARSC_BYTES: u64 = 67_108_864; // 64 MiB
const MAX_ICON_BYTES: u64 = 4_194_304; // 4 MiB
const MAX_NESTED_APK_BYTES: u64 = 134_217_728; // 128 MiB
/// Lado máximo del icono decodificado (se muestra a 32 px).
const MAX_ICON_DIMENSION: u32 = 96;
const MAX_STRINGS: usize = 1_000_000;
const MAX_CHUNKS: usize = 100_000;
const MAX_ENTRIES: usize = 1_000_000;

// Tipos de chunk del formato binario de Android.
const CHUNK_STRING_POOL: u16 = 0x0001;
const CHUNK_XML_START_ELEMENT: u16 = 0x0102;
const CHUNK_ARSC_TABLE: u16 = 0x0002;
const CHUNK_ARSC_PACKAGE: u16 = 0x0200;
const CHUNK_ARSC_TYPE: u16 = 0x0201;

// Tipos de valor de un atributo/recurso (ResourceTypes.h).
const TYPE_REFERENCE: u8 = 0x01;
const TYPE_STRING: u8 = 0x03;

/// Espacio de nombres de los atributos android: del manifiesto.
const ANDROID_NS: &str = "http://schemas.android.com/apk/res/android";

/// Extrae el icono de un .apk o un .xapk (del APK base).
/// None si no hay icono, es adaptativo/vectorial/ilegible
/// o el fichero no se puede leer: el panel pinta el marcador.
pub fn load_icon(path: &Path) -> Option<RgbaImage> {
    match ApkKind::from_path(path)? {
        ApkKind::Apk => load_apk_icon(path),
        ApkKind::Xapk => load_xapk_icon(path),
    }
}

fn load_apk_icon(path: &Path) -> Option<RgbaImage> {
    let file = File::open(path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    icon_from_archive(&mut archive)
}

fn load_xapk_icon(path: &Path) -> Option<RgbaImage> {
    let info = parse_xapk(path).ok()?;
    let file = File::open(path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    // El APK base se materializa en memoria (con tope): el
    // zip anidado necesita Seek y la entrada del XAPK es un
    // flujo comprimido sin acceso aleatorio.
    let base_bytes = read_zip_entry(&mut archive, &info.base_apk, MAX_NESTED_APK_BYTES)?;
    let mut inner = ZipArchive::new(Cursor::new(base_bytes)).ok()?;
    icon_from_archive(&mut inner)
}

/// Extrae el icono de un APK ya abierto como zip.
fn icon_from_archive<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Option<RgbaImage> {
    let manifest = read_zip_entry(archive, "AndroidManifest.xml", MAX_MANIFEST_BYTES)?;
    let icon_ref = parse_manifest_icon(&manifest)?;
    let icon_bytes = match icon_ref {
        IconRef::Path(path) => {
            if !is_safe_entry_name(&path) {
                return None;
            }
            read_zip_entry(archive, &path, MAX_ICON_BYTES)?
        }
        IconRef::Resource(res_id) => {
            let arsc = read_zip_entry(archive, "resources.arsc", MAX_ARSC_BYTES)?;
            // Raster preferido; si solo hay .xml, es un icono
            // adaptativo y se resuelve a su foreground.
            let path = resolve_icon_path_or_xml(&arsc, res_id)?;
            let path = if is_xml_path(&path) {
                if !is_safe_entry_name(&path) {
                    return None;
                }
                let xml = read_zip_entry(archive, &path, MAX_ICON_BYTES)?;
                let foreground = parse_adaptive_drawable(&xml)?;
                match foreground {
                    IconRef::Path(literal) => literal,
                    IconRef::Resource(ref_id) => resolve_icon_path(&arsc, ref_id)?,
                }
            } else {
                path
            };
            if !is_safe_entry_name(&path) {
                return None;
            }
            read_zip_entry(archive, &path, MAX_ICON_BYTES)?
        }
    };
    decode_icon(&icon_bytes)
}

/// Lee una entrada del zip en memoria, con tope. None si
/// no existe, supera el tope o no se puede leer.
fn read_zip_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    cap: u64,
) -> Option<Vec<u8>> {
    let entry = archive.by_name(name).ok()?;
    if entry.size() > cap {
        return None;
    }
    let mut bytes = Vec::new();
    entry.take(cap + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > cap {
        return None;
    }
    Some(bytes)
}

/// ¿El nombre de una entrada del zip es seguro para leerlo?
/// Misma regla que apk_manager: sin rutas absolutas ni "..".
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

/// Decodifica PNG/WebP a RGBA, reduciendo a 96 px de lado
/// como máximo para acotar la textura.
fn decode_icon(bytes: &[u8]) -> Option<RgbaImage> {
    let image = image::load_from_memory(bytes).ok()?;
    let image = if image.width() > MAX_ICON_DIMENSION || image.height() > MAX_ICON_DIMENSION {
        image.thumbnail(MAX_ICON_DIMENSION, MAX_ICON_DIMENSION)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    Some(RgbaImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

// ---------------------------------------------------------------------
// Lector con comprobación de límites (nada de lecturas fuera
// del buffer: un manifiesto corrupto devuelve None, no pánico).
// ---------------------------------------------------------------------

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        let bytes = self.bytes.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes = self.bytes.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let bytes = self.bytes.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(bytes)
    }
}

/// Cabecera de chunk: (tipo, tamaño de cabecera, tamaño).
fn read_chunk_header(bytes: &[u8], pos: usize) -> Option<(u16, usize, usize)> {
    if pos + 8 > bytes.len() {
        return None;
    }
    let chunk_type = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
    let header_size = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
    let size = u32::from_le_bytes([
        bytes[pos + 4],
        bytes[pos + 5],
        bytes[pos + 6],
        bytes[pos + 7],
    ]) as usize;
    Some((chunk_type, header_size, size))
}

// ---------------------------------------------------------------------
// String pool (AXML y arsc comparten el formato).
// ---------------------------------------------------------------------

struct StringPool {
    strings: Vec<String>,
}

impl StringPool {
    fn get(&self, index: u32) -> Option<&str> {
        self.strings.get(index as usize).map(String::as_str)
    }
}

/// Longitud de una cadena del pool en UTF-8: uno o dos
/// bytes (el bit alto marca el segundo).
fn read_utf8_pool_length(reader: &mut Reader) -> Option<usize> {
    let first = reader.u8()? as usize;
    if first & 0x80 == 0 {
        Some(first)
    } else {
        let second = reader.u8()? as usize;
        Some(((first & 0x7f) << 8) | second)
    }
}

/// Longitud de una cadena del pool en UTF-16: uno o dos
/// u16 (el bit 0x8000 marca el segundo).
fn read_utf16_pool_length(reader: &mut Reader) -> Option<usize> {
    let first = reader.u16()? as usize;
    if first & 0x8000 == 0 {
        Some(first)
    } else {
        let second = reader.u16()? as usize;
        Some(((first & 0x7fff) << 16) | second)
    }
}

fn parse_string_pool(chunk: &[u8]) -> Option<StringPool> {
    let mut reader = Reader::new(chunk);
    if reader.u16()? != CHUNK_STRING_POOL {
        return None;
    }
    let _header_size = reader.u16()?;
    let size = reader.u32()? as usize;
    if size < 28 || size > chunk.len() {
        return None;
    }
    let chunk = &chunk[..size];
    let mut reader = Reader::new(chunk);
    let _chunk_type = reader.u16()?;
    let _header_size = reader.u16()?;
    let _size = reader.u32()?;
    let string_count = reader.u32()? as usize;
    let _style_count = reader.u32()?;
    let flags = reader.u32()?;
    let strings_start = reader.u32()? as usize;
    let _styles_start = reader.u32()?;
    if string_count > MAX_STRINGS || strings_start > chunk.len() {
        return None;
    }
    let utf8 = flags & 0x0000_0100 != 0;
    let mut offsets = Vec::with_capacity(string_count.min(1024));
    for _ in 0..string_count {
        offsets.push(reader.u32()? as usize);
    }
    let mut strings = Vec::with_capacity(string_count.min(1024));
    for offset in offsets {
        let start = strings_start.checked_add(offset)?;
        if start >= chunk.len() {
            return None;
        }
        let mut string_reader = Reader::new(&chunk[start..]);
        let text = if utf8 {
            let _utf16_len = read_utf8_pool_length(&mut string_reader)?;
            let byte_len = read_utf8_pool_length(&mut string_reader)?;
            let bytes = string_reader.take(byte_len)?;
            String::from_utf8_lossy(bytes).into_owned()
        } else {
            let len = read_utf16_pool_length(&mut string_reader)?;
            if len > MAX_STRINGS {
                return None;
            }
            let mut units = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                units.push(string_reader.u16()?);
            }
            String::from_utf16_lossy(&units)
        };
        strings.push(text);
    }
    Some(StringPool { strings })
}

// ---------------------------------------------------------------------
// AndroidManifest.xml binario (AXML).
// ---------------------------------------------------------------------

/// Cómo se refiere el manifiesto al icono.
enum IconRef {
    /// ID de recurso (0xPPTTEEEE) a resolver en resources.arsc.
    Resource(u32),
    /// Ruta literal dentro del APK (poco habitual).
    Path(String),
}

enum ElementIcon {
    Found(IconRef),
    ApplicationWithoutIcon,
    Other,
}

/// Busca el icono del <application> en el manifiesto
/// binario. Solo el de <application>: el de una actividad
/// concreta no es el icono de la app.
fn parse_manifest_icon(bytes: &[u8]) -> Option<IconRef> {
    if bytes.len() < 8 {
        return None;
    }
    let mut header = Reader::new(bytes);
    if header.u32()? != 0x0008_0003 {
        return None;
    }
    let _file_size = header.u32()?;
    let mut pool: Option<StringPool> = None;
    let mut pos = 8usize;
    for _ in 0..MAX_CHUNKS {
        if pos + 8 > bytes.len() {
            break;
        }
        let (chunk_type, _header_size, chunk_size) = read_chunk_header(bytes, pos)?;
        if chunk_size < 8 || pos + chunk_size > bytes.len() {
            return None;
        }
        let chunk = &bytes[pos..pos + chunk_size];
        match chunk_type {
            CHUNK_STRING_POOL => {
                pool = Some(parse_string_pool(chunk)?);
            }
            CHUNK_XML_START_ELEMENT => {
                let pool = pool.as_ref()?;
                match parse_start_element(chunk, pool)? {
                    ElementIcon::Found(icon) => return Some(icon),
                    ElementIcon::ApplicationWithoutIcon => return None,
                    ElementIcon::Other => {}
                }
            }
            _ => {}
        }
        pos += chunk_size;
    }
    None
}

/// Lee un elemento de inicio: si es <application>, busca
/// su atributo android:icon.
fn parse_start_element(chunk: &[u8], pool: &StringPool) -> Option<ElementIcon> {
    let mut reader = Reader::new(chunk);
    if reader.u16()? != CHUNK_XML_START_ELEMENT {
        return None;
    }
    let header_size = reader.u16()? as usize;
    let _size = reader.u32()?;
    if header_size < 16 || chunk.len() < 16 {
        return None;
    }
    let _line = reader.u32()?;
    let _comment = reader.u32()?;
    let _ns = reader.u32()?;
    let name_idx = reader.u32()?;
    let name = pool.get(name_idx)?;
    if name != "application" {
        return Some(ElementIcon::Other);
    }
    let attr_start = reader.u16()? as usize;
    let attr_size = reader.u16()? as usize;
    let attr_count = reader.u16()? as usize;
    let _id = reader.u16()?;
    let _class = reader.u16()?;
    let _style = reader.u16()?;
    if attr_size < 20 || attr_count > 10_000 {
        return Some(ElementIcon::ApplicationWithoutIcon);
    }
    // attribute_start es relativo al inicio de la extensión
    // de atributos (16 bytes desde el inicio del chunk).
    let attrs_base = 16usize.checked_add(attr_start)?;
    for i in 0..attr_count {
        let attr_pos = attrs_base.checked_add(i.checked_mul(attr_size)?)?;
        if attr_pos + 20 > chunk.len() {
            return Some(ElementIcon::ApplicationWithoutIcon);
        }
        let mut attr = Reader::new(&chunk[attr_pos..]);
        let ns_idx = attr.u32()?;
        let attr_name_idx = attr.u32()?;
        let _raw_value = attr.u32()?;
        let _value_size = attr.u16()?;
        let _res0 = attr.u8()?;
        let data_type = attr.u8()?;
        let data = attr.u32()?;
        let attr_name = pool.get(attr_name_idx)?;
        if attr_name != "icon" {
            continue;
        }
        if ns_idx != 0xFFFF_FFFF {
            match pool.get(ns_idx) {
                Some(ns) if ns == ANDROID_NS => {}
                _ => continue,
            }
        }
        return Some(match data_type {
            TYPE_REFERENCE => ElementIcon::Found(IconRef::Resource(data)),
            TYPE_STRING => match pool.get(data) {
                Some(path) => ElementIcon::Found(IconRef::Path(path.to_string())),
                None => ElementIcon::ApplicationWithoutIcon,
            },
            _ => ElementIcon::ApplicationWithoutIcon,
        });
    }
    Some(ElementIcon::ApplicationWithoutIcon)
}

// ---------------------------------------------------------------------
// resources.arsc.
// ---------------------------------------------------------------------

struct Package {
    id: u8,
}

fn parse_package(chunk: &[u8]) -> Option<Package> {
    // Un chunk de paquete válido tiene al menos 12 bytes
    // (tipo + tamaño de cabecera + tamaño + id). Sin esta
    // comprobación, un chunk truncado solo fallaría al leer
    // el id por el límite del Reader; rechazarlo aquí deja
    // explícito que el paquete está mal formado.
    if chunk.len() < 12 {
        return None;
    }
    let mut reader = Reader::new(chunk);
    if reader.u16()? != CHUNK_ARSC_PACKAGE {
        return None;
    }
    let _header_size = reader.u16()?;
    let _size = reader.u32()?;
    let id = reader.u32()? as u8;
    Some(Package { id })
}

/// Resuelve un ID de recurso (0xPPTTEEEE) a la ruta del
/// fichero dentro del APK, eligiendo el mejor candidato
/// (raster, mayor densidad, PNG antes que WebP). Un .xml
/// (icono adaptativo o vector) no sirve: devuelve None.
///
/// Nota: cada salto de indirección (TYPE_REFERENCE) vuelve a
/// recorrer el arsc completo desde el byte 0; con depth ≤ 2
/// son como mucho 3 recorridos, cada uno lineal en el tamaño
/// del arsc (acotado por MAX_ARSC_BYTES) y en el número de
/// chunks (acotado por MAX_CHUNKS). Las referencias
/// encadenadas son raras en arsc reales, así que no se
/// optimiza más.
fn resolve_icon_path(arsc: &[u8], res_id: u32) -> Option<String> {
    resolve_icon_path_depth(arsc, res_id, 0)
}

fn resolve_icon_path_depth(arsc: &[u8], res_id: u32, depth: u8) -> Option<String> {
    let mut candidates: Vec<(u16, bool, String)> = Vec::new();
    collect_candidates(arsc, res_id, depth, false, &mut candidates)?;
    // Mayor densidad primero; a igualdad, PNG antes que WebP.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    candidates.into_iter().next().map(|(_, _, path)| path)
}

/// Como resolve_icon_path, pero acepta un .xml (icono
/// adaptativo) cuando no hay variante raster: el llamador
/// lo resuelve a su foreground. El XML se anota con
/// densidad 0, así que un raster siempre gana si existe.
fn resolve_icon_path_or_xml(arsc: &[u8], res_id: u32) -> Option<String> {
    let mut candidates: Vec<(u16, bool, String)> = Vec::new();
    collect_candidates(arsc, res_id, 0, true, &mut candidates)?;
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    candidates.into_iter().next().map(|(_, _, path)| path)
}

/// Recoge los candidatos de un ID de recurso recorriendo
/// la tabla. El pool de cadenas de valores va primero;
/// después, cada paquete (0x0200) trae DENTRO sus pools de
/// tipos/claves, sus specs (0x0202) y sus chunks de tipo
/// (0x0201): el tamaño del chunk de paquete cubre a todos
/// sus hijos, así que un recorrido plano que salte por
/// tamaño de paquete nunca vería los chunks de tipo (ese
/// era el fallo: en un arsc real no se resolvía nada).
fn collect_candidates(
    arsc: &[u8],
    res_id: u32,
    depth: u8,
    include_xml: bool,
    candidates: &mut Vec<(u16, bool, String)>,
) -> Option<()> {
    if depth > 2 {
        return None;
    }
    let package_id = (res_id >> 24) as u8;
    let type_id = ((res_id >> 16) & 0xFF) as u8;
    let entry_index = (res_id & 0xFFFF) as usize;
    if arsc.len() < 12 {
        return None;
    }
    let mut header = Reader::new(arsc);
    if header.u16()? != CHUNK_ARSC_TABLE {
        return None;
    }
    let header_size = header.u16()? as usize;
    let _size = header.u32()?;
    if header_size < 12 || header_size > arsc.len() {
        return None;
    }
    // El primer chunk es el pool de cadenas de valores: ahí
    // viven las rutas de los ficheros.
    let first = read_chunk_header(arsc, header_size)?;
    if first.0 != CHUNK_STRING_POOL || first.2 < 8 || header_size + first.2 > arsc.len() {
        return None;
    }
    let value_strings = parse_string_pool(&arsc[header_size..header_size + first.2])?;
    let mut pos = header_size + first.2;
    let mut visited = 0usize;
    while pos + 8 <= arsc.len() && visited < MAX_CHUNKS {
        visited += 1;
        let (chunk_type, chunk_header_size, chunk_size) = read_chunk_header(arsc, pos)?;
        if chunk_size < 8 || pos + chunk_size > arsc.len() {
            return None;
        }
        if chunk_type == CHUNK_ARSC_PACKAGE {
            let chunk = &arsc[pos..pos + chunk_size];
            if let Some(package) = parse_package(chunk) {
                if package.id == package_id {
                    // Los hijos del paquete empiezan tras su
                    // cabecera (288 bytes en paquetes
                    // estándar) y terminan con el paquete.
                    let inner_start = pos.checked_add(chunk_header_size)?;
                    let inner_end = pos.checked_add(chunk_size)?;
                    collect_from_package(
                        arsc,
                        inner_start,
                        inner_end,
                        type_id,
                        entry_index,
                        &value_strings,
                        depth,
                        include_xml,
                        candidates,
                    );
                }
            }
        }
        pos += chunk_size;
    }
    Some(())
}

/// Recorre los hijos de un paquete buscando chunks de tipo
/// (0x0201) y recoge sus candidatos. Los pools de tipos y
/// de claves del paquete (0x0001) y los specs (0x0202) se
/// saltan por tamaño. Un chunk de tipo corrupto se descarta
/// sin tumbar el resto de variantes (cada densidad es su
/// propio chunk).
#[allow(clippy::too_many_arguments)]
fn collect_from_package(
    arsc: &[u8],
    mut pos: usize,
    end: usize,
    type_id: u8,
    entry_index: usize,
    value_strings: &StringPool,
    depth: u8,
    include_xml: bool,
    candidates: &mut Vec<(u16, bool, String)>,
) {
    let mut visited = 0usize;
    while pos + 8 <= end && pos + 8 <= arsc.len() && visited < MAX_CHUNKS {
        visited += 1;
        let Some((chunk_type, _header_size, chunk_size)) = read_chunk_header(arsc, pos) else {
            return;
        };
        if chunk_size < 8 || pos + chunk_size > end {
            return;
        }
        if chunk_type == CHUNK_ARSC_TYPE {
            let chunk = &arsc[pos..pos + chunk_size];
            let _ = collect_icon_candidates(
                chunk,
                type_id,
                entry_index,
                value_strings,
                arsc,
                depth,
                include_xml,
                candidates,
            );
        }
        pos += chunk_size;
    }
}

/// ¿La ruta es un XML (icono adaptativo o vector)?
fn is_xml_path(path: &str) -> bool {
    path.to_lowercase().ends_with(".xml")
}

/// Lee el drawable del foreground (o del background si no
/// hay foreground) de un icono adaptativo (AXML con
/// <adaptive-icon><background .../><foreground .../>).
/// El foreground suele ser una referencia a un PNG en
/// mipmap-*; un color o un vector no se puede rasterizar
/// aquí y devuelve None.
fn parse_adaptive_drawable(bytes: &[u8]) -> Option<IconRef> {
    if bytes.len() < 8 {
        return None;
    }
    let mut header = Reader::new(bytes);
    if header.u32()? != 0x0008_0003 {
        return None;
    }
    let _file_size = header.u32()?;
    let mut pool: Option<StringPool> = None;
    let mut background: Option<IconRef> = None;
    let mut pos = 8usize;
    for _ in 0..MAX_CHUNKS {
        if pos + 8 > bytes.len() {
            break;
        }
        let (chunk_type, _header_size, chunk_size) = read_chunk_header(bytes, pos)?;
        if chunk_size < 8 || pos + chunk_size > bytes.len() {
            return None;
        }
        let chunk = &bytes[pos..pos + chunk_size];
        match chunk_type {
            CHUNK_STRING_POOL => {
                pool = Some(parse_string_pool(chunk)?);
            }
            CHUNK_XML_START_ELEMENT => {
                let pool = pool.as_ref()?;
                match start_element_drawable(chunk, pool)? {
                    ElementDrawable::Foreground(icon) => return Some(icon),
                    ElementDrawable::Background(icon) => {
                        if background.is_none() {
                            background = Some(icon);
                        }
                    }
                    ElementDrawable::Other => {}
                }
            }
            _ => {}
        }
        pos += chunk_size;
    }
    background
}

enum ElementDrawable {
    Foreground(IconRef),
    Background(IconRef),
    Other,
}

/// Lee un elemento de inicio: si es <foreground> o
/// <background>, busca su atributo android:drawable.
/// Esqueleto paralelo a parse_start_element (que busca
/// <application> y android:icon).
fn start_element_drawable(chunk: &[u8], pool: &StringPool) -> Option<ElementDrawable> {
    let mut reader = Reader::new(chunk);
    if reader.u16()? != CHUNK_XML_START_ELEMENT {
        return None;
    }
    let header_size = reader.u16()? as usize;
    let _size = reader.u32()?;
    if header_size < 16 || chunk.len() < 16 {
        return None;
    }
    let _line = reader.u32()?;
    let _comment = reader.u32()?;
    let _ns = reader.u32()?;
    let name_idx = reader.u32()?;
    let name = pool.get(name_idx)?;
    let kind = match name {
        "foreground" => true,
        "background" => false,
        _ => return Some(ElementDrawable::Other),
    };
    let attr_start = reader.u16()? as usize;
    let attr_size = reader.u16()? as usize;
    let attr_count = reader.u16()? as usize;
    let _id = reader.u16()?;
    let _class = reader.u16()?;
    let _style = reader.u16()?;
    if attr_size < 20 || attr_count > 10_000 {
        return Some(ElementDrawable::Other);
    }
    // attribute_start es relativo al inicio de la extensión
    // de atributos (16 bytes desde el inicio del chunk).
    let attrs_base = 16usize.checked_add(attr_start)?;
    for i in 0..attr_count {
        let attr_pos = attrs_base.checked_add(i.checked_mul(attr_size)?)?;
        if attr_pos + 20 > chunk.len() {
            return Some(ElementDrawable::Other);
        }
        let mut attr = Reader::new(&chunk[attr_pos..]);
        let ns_idx = attr.u32()?;
        let attr_name_idx = attr.u32()?;
        let _raw_value = attr.u32()?;
        let _value_size = attr.u16()?;
        let _res0 = attr.u8()?;
        let data_type = attr.u8()?;
        let data = attr.u32()?;
        let attr_name = pool.get(attr_name_idx)?;
        if attr_name != "drawable" {
            continue;
        }
        if ns_idx != 0xFFFF_FFFF {
            match pool.get(ns_idx) {
                Some(ns) if ns == ANDROID_NS => {}
                _ => continue,
            }
        }
        let icon = match data_type {
            TYPE_REFERENCE => IconRef::Resource(data),
            TYPE_STRING => match pool.get(data) {
                Some(path) => IconRef::Path(path.to_string()),
                None => return Some(ElementDrawable::Other),
            },
            _ => return Some(ElementDrawable::Other),
        };
        return Some(if kind {
            ElementDrawable::Foreground(icon)
        } else {
            ElementDrawable::Background(icon)
        });
    }
    Some(ElementDrawable::Other)
}

/// Lee la entrada de un chunk de tipo (0x0201) y, si su
/// valor es una ruta raster (o .xml cuando include_xml),
/// la añade a los candidatos.
#[allow(clippy::too_many_arguments)]
fn collect_icon_candidates(
    chunk: &[u8],
    want_type_id: u8,
    entry_index: usize,
    value_strings: &StringPool,
    arsc: &[u8],
    depth: u8,
    include_xml: bool,
    candidates: &mut Vec<(u16, bool, String)>,
) -> Option<()> {
    let mut reader = Reader::new(chunk);
    if reader.u16()? != CHUNK_ARSC_TYPE {
        return None;
    }
    let header_size = reader.u16()? as usize;
    let _size = reader.u32()?;
    let type_id = reader.u8()?;
    if type_id != want_type_id {
        return None;
    }
    let _flags = reader.u8()?;
    let _reserved = reader.u16()?;
    let entry_count = reader.u32()? as usize;
    let entries_start = reader.u32()? as usize;
    if entry_index >= entry_count || entry_count > MAX_ENTRIES {
        return None;
    }
    // La configuración empieza en el byte 20 (tras la
    // cabecera de 8 y los 12 bytes de campos del tipo) y
    // ocupa header_size - 20 bytes. La densidad es un u16
    // en el byte 14 de la configuración (ResTable_config).
    // Leerla en header_size + 14 solo coincide cuando
    // header_size == 20 (los fixtures); en un arsc real
    // header_size es 84 y ahí ya van las entradas.
    if header_size < 20 || chunk.len() < 36 {
        return None;
    }
    let config_size = u32::from_le_bytes(chunk[20..24].try_into().ok()?) as usize;
    // La densidad vive en el byte 34 (offset 14 de la
    // configuración); si el chunk dice config_size >= 16 pero
    // su cabecera es más corta, esos bytes no son la
    // configuración sino la zona de offsets: chunk corrupto.
    if config_size >= 16 && header_size < 36 {
        return None;
    }
    let density: u16 = if config_size >= 16 {
        u16::from_le_bytes(chunk[34..36].try_into().ok()?)
    } else {
        0
    };
    // El array de offsets va JUSTO ANTES de entries_start:
    // entries_start apunta a la primera entrada, y cada
    // offset es relativo a entries_start. Leerlos en
    // entries_start (como hacía el código) devolvía basura
    // en un arsc real: ningún icono resolvía.
    let offsets_start = entries_start
        .checked_sub(entry_count.checked_mul(4)?)
        .filter(|start| *start >= header_size)?;
    let offset_pos = offsets_start.checked_add(entry_index.checked_mul(4)?)?;
    if offset_pos + 4 > chunk.len() {
        return None;
    }
    let entry_offset =
        u32::from_le_bytes(chunk[offset_pos..offset_pos + 4].try_into().ok()?) as usize;
    if entry_offset == 0xFFFF_FFFF {
        return None;
    }
    let entry_pos = entries_start.checked_add(entry_offset)?;
    if entry_pos + 8 > chunk.len() {
        return None;
    }
    let entry_size = u16::from_le_bytes([chunk[entry_pos], chunk[entry_pos + 1]]) as usize;
    let entry_flags = u16::from_le_bytes([chunk[entry_pos + 2], chunk[entry_pos + 3]]);
    if entry_flags & 0x0001 != 0 {
        return None; // Entrada compleja (mapa): no es un fichero.
    }
    let value_pos = entry_pos.checked_add(entry_size)?;
    if value_pos + 8 > chunk.len() {
        return None;
    }
    let _value_size = u16::from_le_bytes([chunk[value_pos], chunk[value_pos + 1]]);
    let data_type = chunk[value_pos + 3];
    let data = u32::from_le_bytes(chunk[value_pos + 4..value_pos + 8].try_into().ok()?);
    match data_type {
        TYPE_STRING => {
            if let Some(path) = value_strings.get(data) {
                push_candidate(path, density, include_xml, candidates);
            }
        }
        TYPE_REFERENCE => {
            if let Some(path) = resolve_icon_path_depth(arsc, data, depth + 1) {
                push_candidate(&path, density, include_xml, candidates);
            }
        }
        _ => {}
    }
    Some(())
}

/// Añade una ruta como candidata solo si es raster
/// (.png/.webp); un .xml no se puede rasterizar aquí.
/// Con include_xml, el .xml entra con densidad 0 (solo
/// vale si no hay raster): el llamador lo resuelve a su
/// foreground si es un icono adaptativo.
fn push_candidate(
    path: &str,
    density: u16,
    include_xml: bool,
    candidates: &mut Vec<(u16, bool, String)>,
) {
    let lower = path.to_lowercase();
    if lower.ends_with(".png") {
        candidates.push((density, true, path.to_string()));
    } else if lower.ends_with(".webp") {
        candidates.push((density, false, path.to_string()));
    } else if include_xml && lower.ends_with(".xml") {
        candidates.push((0, false, path.to_string()));
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    // Contador para directorios de test únicos (los tests
    // corren en paralelo en el mismo temp dir).
    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_dir() -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("aleja-apk-icon-test-{id}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn push_u16(buf: &mut Vec<u8>, value: u16) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, value: u32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Pool de cadenas UTF-8 mínimo (solo ASCII en los tests).
    fn build_string_pool(strings: &[&str]) -> Vec<u8> {
        let mut data = Vec::new();
        let mut offsets = Vec::new();
        for string in strings {
            offsets.push(data.len() as u32);
            let bytes = string.as_bytes();
            data.push(bytes.len() as u8); // longitud UTF-16
            data.push(bytes.len() as u8); // longitud UTF-8
            data.extend_from_slice(bytes);
            data.push(0);
        }
        let header_size = 28u32;
        let strings_start = header_size + (strings.len() as u32) * 4;
        let size = strings_start + data.len() as u32;
        let mut out = Vec::new();
        push_u16(&mut out, 0x0001);
        push_u16(&mut out, 28);
        push_u32(&mut out, size);
        push_u32(&mut out, strings.len() as u32);
        push_u32(&mut out, 0);
        push_u32(&mut out, 0x100); // UTF-8
        push_u32(&mut out, strings_start);
        push_u32(&mut out, 0);
        for offset in offsets {
            push_u32(&mut out, offset);
        }
        out.extend_from_slice(&data);
        out
    }

    enum TestIcon {
        Literal(String),
        Reference(u32),
    }

    /// Manifiesto binario mínimo con un solo <application>
    /// (con o sin android:icon).
    fn build_manifest(icon: Option<TestIcon>) -> Vec<u8> {
        let mut strings: Vec<String> = vec![
            "application".to_string(),
            ANDROID_NS.to_string(),
            "icon".to_string(),
        ];
        if let Some(TestIcon::Literal(path)) = &icon {
            strings.push(path.clone());
        }
        let pool = build_string_pool(&strings.iter().map(String::as_str).collect::<Vec<_>>());
        let mut out = Vec::new();
        push_u16(&mut out, 0x0003);
        push_u16(&mut out, 8);
        push_u32(&mut out, 0); // tamaño total: se parchea al final
        out.extend_from_slice(&pool);
        // <application ...>
        let attr_count: u16 = if icon.is_some() { 1 } else { 0 };
        let chunk_size = 16u32 + 20 + attr_count as u32 * 20;
        push_u16(&mut out, 0x0102);
        push_u16(&mut out, 16);
        push_u32(&mut out, chunk_size);
        push_u32(&mut out, 1);
        push_u32(&mut out, 0xFFFF_FFFF);
        push_u32(&mut out, 0xFFFF_FFFF);
        push_u32(&mut out, 0); // name = "application"
        push_u16(&mut out, 20);
        push_u16(&mut out, 20);
        push_u16(&mut out, attr_count);
        push_u16(&mut out, 0xFFFF);
        push_u16(&mut out, 0xFFFF);
        push_u16(&mut out, 0xFFFF);
        if let Some(icon) = icon {
            push_u32(&mut out, 1); // ns = android
            push_u32(&mut out, 2); // name = "icon"
            push_u32(&mut out, 0xFFFF_FFFF); // raw_value
            push_u16(&mut out, 8); // tamaño del valor
            out.push(0); // res0
            match icon {
                TestIcon::Literal(_) => {
                    out.push(TYPE_STRING);
                    push_u32(&mut out, 3); // índice de la ruta
                }
                TestIcon::Reference(res_id) => {
                    out.push(TYPE_REFERENCE);
                    push_u32(&mut out, res_id);
                }
            }
        }
        // </application>
        push_u16(&mut out, 0x0103);
        push_u16(&mut out, 16);
        push_u32(&mut out, 24);
        push_u32(&mut out, 1);
        push_u32(&mut out, 0xFFFF_FFFF);
        push_u32(&mut out, 0xFFFF_FFFF);
        push_u32(&mut out, 0);
        let total = out.len() as u32;
        out[4..8].copy_from_slice(&total.to_le_bytes());
        out
    }

    /// resources.arsc mínimo: el recurso 0x7f020000 apunta
    /// a una ruta por cada variante (densidad, ruta).
    fn build_arsc(variants: &[(u16, &str)]) -> Vec<u8> {
        let paths: Vec<&str> = variants.iter().map(|(_, path)| *path).collect();
        let value_pool = build_string_pool(&paths);
        let type_pool = build_string_pool(&["attr", "mipmap"]);
        let key_pool = build_string_pool(&["ic_launcher"]);
        // Chunk de tipo por variante.
        let mut type_chunks = Vec::new();
        for (index, (density, _)) in variants.iter().enumerate() {
            let mut chunk = Vec::new();
            push_u16(&mut chunk, 0x0201);
            // header_size de un chunk de tipo: 20 fijos +
            // 64 de configuración = 84, como escribe aapt
            // (ResTable_type: la cabecera INCLUYE la config;
            // con 20 el guarda de collect_icon_candidates
            // rechaza el chunk como corrupto).
            push_u16(&mut chunk, 84);
            push_u32(&mut chunk, 104);
            chunk.push(2); // id de tipo = 2 ("mipmap")
            chunk.push(0);
            push_u16(&mut chunk, 0);
            push_u32(&mut chunk, 1); // entry_count
                                     // entries_start apunta a la primera entrada
                                     // (88); el array de offsets va justo antes
                                     // (84..88), con offsets relativos a entries_start.
            push_u32(&mut chunk, 88); // entries_start
                                      // Configuración (64 bytes, densidad en el byte 14).
            push_u32(&mut chunk, 64);
            push_u16(&mut chunk, 0);
            push_u16(&mut chunk, 0);
            chunk.extend_from_slice(&[0, 0, 0, 0]); // idioma + país
            chunk.push(0); // orientación
            chunk.push(0); // pantalla táctil
            push_u16(&mut chunk, *density);
            chunk.resize(chunk.len() + 64 - 16, 0); // hasta 84 = 20 + 64
                                                    // Array de offsets (en entries_start - 4): la
                                                    // entrada va en entries_start + 0.
            push_u32(&mut chunk, 0);
            // Entrada + valor. La entrada mide 8 bytes
            // (tamaño 2 + flags 2 + key 4); el valor va justo
            // detrás (entry_pos + entry_size).
            push_u16(&mut chunk, 8); // tamaño de la entrada
            push_u16(&mut chunk, 0); // flags (no compleja)
            push_u32(&mut chunk, 0); // key = "ic_launcher"
            push_u16(&mut chunk, 8); // tamaño del valor
            chunk.push(0); // res0
            chunk.push(TYPE_STRING);
            push_u32(&mut chunk, index as u32); // índice en el pool
            debug_assert_eq!(chunk.len(), 104);
            type_chunks.push(chunk);
        }
        // Chunk de spec de tipo.
        let mut spec = Vec::new();
        push_u16(&mut spec, 0x0202);
        push_u16(&mut spec, 16);
        push_u32(&mut spec, 20);
        spec.push(2);
        spec.push(0);
        push_u16(&mut spec, 0);
        push_u32(&mut spec, 1);
        push_u32(&mut spec, 0);
        // Paquete: cabecera (288 = 8 + 4 + 256 + 20) + pool
        // de tipos + pool de claves + spec + chunks de tipo.
        let type_strings_offset = 288u32;
        let key_strings_offset = type_strings_offset + type_pool.len() as u32;
        let package_size = 288u32
            + type_pool.len() as u32
            + key_pool.len() as u32
            + spec.len() as u32
            + type_chunks.iter().map(Vec::len).sum::<usize>() as u32;
        let total = 12u32 + value_pool.len() as u32 + package_size;
        let mut out = Vec::new();
        push_u16(&mut out, 0x0002);
        push_u16(&mut out, 12);
        push_u32(&mut out, total);
        push_u32(&mut out, 1); // package_count
        out.extend_from_slice(&value_pool);
        push_u16(&mut out, 0x0200);
        push_u16(&mut out, 288);
        push_u32(&mut out, package_size);
        push_u32(&mut out, 0x7f); // id de paquete
        out.resize(out.len() + 256, 0); // nombre (128 u16)
        push_u32(&mut out, type_strings_offset);
        push_u32(&mut out, 0);
        push_u32(&mut out, key_strings_offset);
        push_u32(&mut out, 0);
        push_u32(&mut out, 0); // type_id_offset
        out.extend_from_slice(&type_pool);
        out.extend_from_slice(&key_pool);
        out.extend_from_slice(&spec);
        for chunk in type_chunks {
            out.extend_from_slice(&chunk);
        }
        debug_assert_eq!(out.len() as u32, total);
        out
    }

    /// PNG 2x2 de un color sólido, codificado con el crate
    /// image (así el test no depende de bytes mágicos).
    fn tiny_png(red: bool) -> Vec<u8> {
        use image::ImageEncoder;
        let pixel: [u8; 4] = if red {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        let mut pixels = Vec::new();
        for _ in 0..4 {
            pixels.extend_from_slice(&pixel);
        }
        let mut buf = Vec::new();
        {
            let encoder = image::codecs::png::PngEncoder::new(&mut buf);
            encoder
                .write_image(&pixels, 2, 2, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        buf
    }

    /// WebP 2x2 de un color sólido.
    fn tiny_webp(red: bool) -> Vec<u8> {
        use image::ImageEncoder;
        let pixel: [u8; 4] = if red {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        let mut pixels = Vec::new();
        for _ in 0..4 {
            pixels.extend_from_slice(&pixel);
        }
        let mut buf = Vec::new();
        {
            let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut buf);
            encoder
                .write_image(&pixels, 2, 2, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        buf
    }

    /// Construye los bytes de un APK zip mínimo.
    fn build_test_apk_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in files {
            writer.start_file(name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn write_test_apk(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, build_test_apk_bytes(files)).unwrap();
        path
    }

    /// XAPK mínimo: manifest.json + APK base.
    fn write_test_xapk_with_base(dir: &Path, base_apk: &[u8]) -> PathBuf {
        let path = dir.join("test.xapk");
        let file = File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("manifest.json", options).unwrap();
        writer
            .write_all(br#"{"package_name": "com.example.app", "version_name": "1.0"}"#)
            .unwrap();
        writer.start_file("base.apk", options).unwrap();
        writer.write_all(base_apk).unwrap();
        writer.finish().unwrap();
        path
    }

    fn icon_apk_with_literal(icon_path: &str, icon_bytes: &[u8]) -> Vec<u8> {
        let manifest = build_manifest(Some(TestIcon::Literal(icon_path.to_string())));
        build_test_apk_bytes(&[("AndroidManifest.xml", &manifest), (icon_path, icon_bytes)])
    }

    fn icon_apk_with_reference(arsc: &[u8], icon_path: &str, icon_bytes: &[u8]) -> Vec<u8> {
        let manifest = build_manifest(Some(TestIcon::Reference(0x7f02_0000)));
        build_test_apk_bytes(&[
            ("AndroidManifest.xml", &manifest),
            ("resources.arsc", arsc),
            (icon_path, icon_bytes),
        ])
    }

    /// XML de icono adaptativo mínimo: <adaptive-icon> con
    /// un <foreground android:drawable="..."> opcional
    /// (ruta literal). Sin foreground no hay icono.
    fn build_adaptive_xml(foreground: Option<&str>) -> Vec<u8> {
        let mut strings: Vec<String> = vec![
            "adaptive-icon".to_string(),
            ANDROID_NS.to_string(),
            "foreground".to_string(),
            "drawable".to_string(),
        ];
        if let Some(path) = foreground {
            strings.push(path.to_string());
        }
        let pool = build_string_pool(&strings.iter().map(String::as_str).collect::<Vec<_>>());
        let mut out = Vec::new();
        push_u16(&mut out, 0x0003);
        push_u16(&mut out, 8);
        push_u32(&mut out, 0); // tamaño total: se parchea al final
        out.extend_from_slice(&pool);
        // <adaptive-icon> sin atributos.
        push_u16(&mut out, 0x0102);
        push_u16(&mut out, 16);
        push_u32(&mut out, 36);
        push_u32(&mut out, 1);
        push_u32(&mut out, 0xFFFF_FFFF);
        push_u32(&mut out, 0xFFFF_FFFF);
        push_u32(&mut out, 0); // name = "adaptive-icon"
        push_u16(&mut out, 20);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0xFFFF);
        push_u16(&mut out, 0xFFFF);
        push_u16(&mut out, 0xFFFF);
        if foreground.is_some() {
            // <foreground android:drawable="ruta">.
            let chunk_size = 16u32 + 20 + 20;
            push_u16(&mut out, 0x0102);
            push_u16(&mut out, 16);
            push_u32(&mut out, chunk_size);
            push_u32(&mut out, 2);
            push_u32(&mut out, 0xFFFF_FFFF);
            push_u32(&mut out, 0xFFFF_FFFF);
            push_u32(&mut out, 2); // name = "foreground"
            push_u16(&mut out, 20);
            push_u16(&mut out, 20);
            push_u16(&mut out, 1);
            push_u16(&mut out, 0xFFFF);
            push_u16(&mut out, 0xFFFF);
            push_u16(&mut out, 0xFFFF);
            push_u32(&mut out, 1); // ns = android
            push_u32(&mut out, 3); // name = "drawable"
            push_u32(&mut out, 0xFFFF_FFFF); // raw_value
            push_u16(&mut out, 8); // tamaño del valor
            out.push(0); // res0
            out.push(TYPE_STRING);
            push_u32(&mut out, 4); // índice de la ruta
        }
        let total = out.len() as u32;
        out[4..8].copy_from_slice(&total.to_le_bytes());
        out
    }

    #[test]
    fn manifest_without_icon_returns_none() {
        let dir = test_dir();
        let manifest = build_manifest(None);
        let path = write_test_apk(&dir, "app.apk", &[("AndroidManifest.xml", &manifest)]);
        assert!(load_icon(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_manifest_returns_none() {
        let dir = test_dir();
        let path = write_test_apk(&dir, "app.apk", &[("res/dummy.txt", b"nada")]);
        assert!(load_icon(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn literal_icon_path_is_extracted() {
        let dir = test_dir();
        let png = tiny_png(true);
        let bytes = icon_apk_with_literal("res/mipmap-xhdpi/ic_launcher.png", &png);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        let icon = load_icon(&path).unwrap();
        assert_eq!(icon.width, 2);
        assert_eq!(icon.height, 2);
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reference_icon_resolves_through_arsc() {
        let dir = test_dir();
        let png = tiny_png(true);
        let arsc = build_arsc(&[(320, "res/mipmap-xhdpi-v4/ic_launcher.png")]);
        let bytes = icon_apk_with_reference(&arsc, "res/mipmap-xhdpi-v4/ic_launcher.png", &png);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        let icon = load_icon(&path).unwrap();
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn highest_density_png_wins() {
        let dir = test_dir();
        let red = tiny_png(true);
        let blue = tiny_png(false);
        let arsc = build_arsc(&[
            (160, "res/mipmap-mdpi-v4/ic_launcher.png"),
            (640, "res/mipmap-xxxhdpi-v4/ic_launcher.png"),
        ]);
        let manifest = build_manifest(Some(TestIcon::Reference(0x7f02_0000)));
        let bytes = build_test_apk_bytes(&[
            ("AndroidManifest.xml", &manifest),
            ("resources.arsc", &arsc),
            ("res/mipmap-mdpi-v4/ic_launcher.png", &blue),
            ("res/mipmap-xxxhdpi-v4/ic_launcher.png", &red),
        ]);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        let icon = load_icon(&path).unwrap();
        // El de 640 dpi (rojo), no el de 160 (azul).
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_density_png_beats_webp() {
        let dir = test_dir();
        let red = tiny_webp(true);
        let blue = tiny_png(false);
        let arsc = build_arsc(&[
            (320, "res/mipmap-xhdpi-v4/a.webp"),
            (320, "res/mipmap-xhdpi-v4/b.png"),
        ]);
        let manifest = build_manifest(Some(TestIcon::Reference(0x7f02_0000)));
        let bytes = build_test_apk_bytes(&[
            ("AndroidManifest.xml", &manifest),
            ("resources.arsc", &arsc),
            ("res/mipmap-xhdpi-v4/a.webp", &red),
            ("res/mipmap-xhdpi-v4/b.png", &blue),
        ]);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        let icon = load_icon(&path).unwrap();
        // A igualdad de densidad, PNG (azul) antes que WebP (rojo).
        assert_eq!(&icon.rgba[0..4], &[0, 0, 255, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icon_over_size_cap_returns_none() {
        let dir = test_dir();
        let big = vec![0u8; MAX_ICON_BYTES as usize + 1];
        let bytes = icon_apk_with_literal("res/mipmap-xhdpi/ic_launcher.png", &big);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        assert!(load_icon(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adaptive_icon_xml_falls_back() {
        let dir = test_dir();
        let arsc = build_arsc(&[(320, "res/mipmap-xhdpi-v4/ic_launcher.xml")]);
        let manifest = build_manifest(Some(TestIcon::Reference(0x7f02_0000)));
        let bytes = build_test_apk_bytes(&[
            ("AndroidManifest.xml", &manifest),
            ("resources.arsc", &arsc),
            (
                "res/mipmap-xhdpi-v4/ic_launcher.xml",
                b"<adaptive-icon></adaptive-icon>",
            ),
        ]);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        assert!(load_icon(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn webp_icon_is_extracted() {
        let dir = test_dir();
        let webp = tiny_webp(true);
        let bytes = icon_apk_with_literal("res/mipmap-xhdpi/ic_launcher.webp", &webp);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        let icon = load_icon(&path).unwrap();
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_manifest_returns_none() {
        let dir = test_dir();
        let mut manifest = build_manifest(Some(TestIcon::Literal(
            "res/mipmap-xhdpi/ic_launcher.png".to_string(),
        )));
        manifest.truncate(manifest.len() / 2);
        let path = write_test_apk(&dir, "app.apk", &[("AndroidManifest.xml", &manifest)]);
        assert!(load_icon(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_zip_and_missing_file_return_none() {
        let dir = test_dir();
        let path = dir.join("app.apk");
        std::fs::write(&path, b"esto no es un zip").unwrap();
        assert!(load_icon(&path).is_none());
        assert!(load_icon(&dir.join("no-existe.apk")).is_none());
        assert!(load_icon(&dir.join("app.txt")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xapk_icon_comes_from_base_apk() {
        let dir = test_dir();
        let png = tiny_png(true);
        let arsc = build_arsc(&[(320, "res/mipmap-xhdpi-v4/ic_launcher.png")]);
        let base = icon_apk_with_reference(&arsc, "res/mipmap-xhdpi-v4/ic_launcher.png", &png);
        let path = write_test_xapk_with_base(&dir, &base);
        let icon = load_icon(&path).unwrap();
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_icon_dispatch_by_extension() {
        let dir = test_dir();
        let png = tiny_png(true);
        let bytes = icon_apk_with_literal("res/mipmap-xhdpi/ic_launcher.png", &png);
        let apk = dir.join("APP.APK");
        std::fs::write(&apk, &bytes).unwrap();
        assert!(load_icon(&apk).is_some());
        let xapk = write_test_xapk_with_base(&dir, &bytes);
        assert!(load_icon(&xapk).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adaptive_icon_resolves_to_foreground_png() {
        let dir = test_dir();
        let png = tiny_png(true);
        // El icono del manifiesto apunta a un .xml
        // (anydpi-v26); su foreground es un PNG literal.
        let arsc = build_arsc(&[(0, "res/mipmap-anydpi-v26/ic_launcher.xml")]);
        let adaptive = build_adaptive_xml(Some("res/mipmap-xxxhdpi/ic_launcher_foreground.png"));
        let manifest = build_manifest(Some(TestIcon::Reference(0x7f02_0000)));
        let bytes = build_test_apk_bytes(&[
            ("AndroidManifest.xml", &manifest),
            ("resources.arsc", &arsc),
            ("res/mipmap-anydpi-v26/ic_launcher.xml", &adaptive),
            ("res/mipmap-xxxhdpi/ic_launcher_foreground.png", &png),
        ]);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        let icon = load_icon(&path).unwrap();
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adaptive_icon_without_foreground_returns_none() {
        let dir = test_dir();
        let arsc = build_arsc(&[(0, "res/mipmap-anydpi-v26/ic_launcher.xml")]);
        let adaptive = build_adaptive_xml(None);
        let manifest = build_manifest(Some(TestIcon::Reference(0x7f02_0000)));
        let bytes = build_test_apk_bytes(&[
            ("AndroidManifest.xml", &manifest),
            ("resources.arsc", &arsc),
            ("res/mipmap-anydpi-v26/ic_launcher.xml", &adaptive),
        ]);
        let path = dir.join("app.apk");
        std::fs::write(&path, bytes).unwrap();
        assert!(load_icon(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
