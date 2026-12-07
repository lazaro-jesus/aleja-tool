// pac.rs — Config XML (.pac) de ResearchDownload / DLoader.
//
// Parte de spreadtrum/ (ver mod.rs): lectura del XML de configuración
// que acompaña a un firmware .pac (el que ResearchDownload extrae en su
// carpeta temporal ImageFiles junto a fdl1-sign.bin y fdl2-sign.bin).
// De ahí salen las direcciones de carga de FDL1/FDL2 de cada equipo:
// el llamador las pasa como parámetros a upload_fdl1/upload_fdl2, no
// van cableadas en el módulo.
//
// Esquema verificado contra DLoader (Alephgsm), CBinPack::LoadConfig
// y CBinPack::GetFileInfo:
//   /BMAConfig/ProductList/Product[@name="<producto>"]/SchemeName
//   /BMAConfig/SchemeList/Scheme[@name="<esquema>"]/File
// Cada <File> trae hijos: ID, Type, Block (hasta 5, con hijos Base
// en hex y Size en hex), Flag (entero) y CheckFlag (entero). Los ID
// que importan son "FDL" (FDL1) y "FDL2"; la comparación es sin
// distinción de mayúsculas, como el CompareNoCase de DLoader.
//
// También trae los marcadores de capacidades del FDL2 que DLoader
// lee con GetFdl2Flag (MainPage.cpp): cadenas dentro del binario
// (OMA-DM, soporte de preload, demand paging y autorun por USB).
// DLoader busca cada marcador con strlen()-1 (un carácter menos);
// aquí se busca el marcador completo, que es lo correcto.

/// Un bloque de carga de un fichero del .pac: dirección base y tamaño.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacBlock {
    pub base: u32,
    pub size: u32,
}

/// Un fichero del .pac: su ID (FDL, FDL2, NV, ...), su tipo, sus
/// bloques de carga y sus flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacFile {
    pub id: String,
    pub file_type: String,
    pub blocks: Vec<PacBlock>,
    pub flag: i64,
    pub check_flag: i64,
}

/// Un producto del .pac: nombre, esquema y ficheros de ese esquema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacProduct {
    pub name: String,
    pub scheme: String,
    pub files: Vec<PacFile>,
}

/// La config completa de un .pac: sus productos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacConfig {
    pub products: Vec<PacProduct>,
}

impl PacConfig {
    /// Direcciones de carga de FDL1 y FDL2 de un producto: la base del
    /// primer bloque del fichero con ID "FDL" y del fichero con ID
    /// "FDL2". Devuelve None si el producto no existe o si falta
    /// alguno de los dos ficheros (o no trae bloques).
    pub fn fdl_addresses(&self, product: &str) -> Option<(u32, u32)> {
        let product = self
            .products
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(product))?;
        let fdl1 = product
            .files
            .iter()
            .find(|f| f.id.eq_ignore_ascii_case("FDL"))?;
        let fdl2 = product
            .files
            .iter()
            .find(|f| f.id.eq_ignore_ascii_case("FDL2"))?;
        Some((fdl1.blocks.first()?.base, fdl2.blocks.first()?.base))
    }
}

/// Capacidades que DLoader detecta buscando marcadores dentro del
/// binario FDL2 (GetFdl2Flag, MainPage.cpp).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fdl2Flags {
    /// "#$DEVICE_MANAGER$#": el FDL2 trae OMA-DM.
    pub oma_dm: bool,
    /// "#*PRELOADSUPPORT*#": el FDL2 soporta preload.
    pub preload: bool,
    /// "#*DEMANDPAGING*#": el FDL2 usa demand paging (kernel img 2).
    pub demand_paging: bool,
    /// "#*USBCOMAUTORUN*#": el FDL2 trae autorun por USB (romdisk).
    pub usb_autorun: bool,
}

/// Busca los marcadores de capacidades dentro de un binario FDL2.
pub fn fdl2_flags(data: &[u8]) -> Fdl2Flags {
    fn contains(data: &[u8], marker: &[u8]) -> bool {
        !marker.is_empty()
            && data.len() >= marker.len()
            && data.windows(marker.len()).any(|w| w == marker)
    }
    Fdl2Flags {
        oma_dm: contains(data, b"#$DEVICE_MANAGER$#"),
        preload: contains(data, b"#*PRELOADSUPPORT*#"),
        demand_paging: contains(data, b"#*DEMANDPAGING*#"),
        usb_autorun: contains(data, b"#*USBCOMAUTORUN*#"),
    }
}

/// Parsea el XML de configuración de un .pac (BMAConfig) y devuelve
/// sus productos con sus ficheros. Error si el XML está mal formado,
/// si la raíz no es BMAConfig, si faltan ProductList/SchemeList o si
/// un producto apunta a un esquema que no existe. Un fichero sin ID
/// se salta (no se puede usar); un bloque con Base/Size ilegible es
/// error (el dato está corrupto).
pub fn parse_pac_config(xml: &str) -> Result<PacConfig, String> {
    let root = parse_xml(xml)?;
    if root.name != "BMAConfig" {
        return Err(format!(
            "pac config root is '{}', expected BMAConfig",
            root.name
        ));
    }
    let product_list = root
        .children
        .iter()
        .find(|n| n.name == "ProductList")
        .ok_or_else(|| "pac config has no ProductList".to_string())?;
    let scheme_list = root
        .children
        .iter()
        .find(|n| n.name == "SchemeList")
        .ok_or_else(|| "pac config has no SchemeList".to_string())?;

    let mut products = Vec::new();
    for product_node in product_list.children.iter().filter(|n| n.name == "Product") {
        let name = product_node
            .attr("name")
            .ok_or_else(|| "pac Product without a name".to_string())?
            .to_string();
        let scheme = product_node
            .children
            .iter()
            .find(|n| n.name == "SchemeName")
            .map(|n| n.text.trim().to_string())
            .ok_or_else(|| format!("pac Product '{name}' without SchemeName"))?;
        let scheme_node = scheme_list
            .children
            .iter()
            .filter(|n| n.name == "Scheme")
            .find(|n| n.attr("name").is_some_and(|a| a == scheme))
            .ok_or_else(|| format!("pac Product '{name}' references missing Scheme '{scheme}'"))?;
        let mut files = Vec::new();
        for file_node in scheme_node.children.iter().filter(|n| n.name == "File") {
            if let Some(file) = parse_pac_file(file_node)? {
                files.push(file);
            }
        }
        products.push(PacProduct {
            name,
            scheme,
            files,
        });
    }
    Ok(PacConfig { products })
}

/// Parsea un nodo <File>. Devuelve None si no trae ID (no se puede
/// usar y se salta, como haría DLoader al no encontrarlo por ID).
fn parse_pac_file(node: &XmlNode) -> Result<Option<PacFile>, String> {
    let id = node
        .children
        .iter()
        .find(|n| n.name == "ID")
        .map(|n| n.text.trim().to_string());
    let Some(id) = id else {
        return Ok(None);
    };
    let file_type = node
        .children
        .iter()
        .find(|n| n.name == "Type")
        .map(|n| n.text.trim().to_string())
        .unwrap_or_default();
    let mut blocks = Vec::new();
    for block in node.children.iter().filter(|n| n.name == "Block") {
        // DLoader admite hasta 5 bloques por fichero (_MAX_BLOCK_NUM);
        // los demás se ignoran.
        if blocks.len() >= 5 {
            continue;
        }
        // Base y Size ausentes son error, no 0: una base 0 subiría
        // el FDL1 a la dirección 0. Un valor ilegible ya era error;
        // el ausente no puede ser silencioso.
        let Some(base_node) = block.children.iter().find(|n| n.name == "Base") else {
            return Err(format!("pac File '{id}' Block is missing Base"));
        };
        let base = parse_hex(base_node.text.trim())?;
        let Some(size_node) = block.children.iter().find(|n| n.name == "Size") else {
            return Err(format!("pac File '{id}' Block is missing Size"));
        };
        let size = parse_hex(size_node.text.trim())?;
        blocks.push(PacBlock { base, size });
    }
    let flag = node
        .children
        .iter()
        .find(|n| n.name == "Flag")
        .map(|n| n.text.trim().parse::<i64>())
        .transpose()
        .map_err(|_| format!("pac File '{id}' has a non-numeric Flag"))?
        .unwrap_or(0);
    let check_flag = node
        .children
        .iter()
        .find(|n| n.name == "CheckFlag")
        .map(|n| n.text.trim().parse::<i64>())
        .transpose()
        .map_err(|_| format!("pac File '{id}' has a non-numeric CheckFlag"))?
        .unwrap_or(0);
    Ok(Some(PacFile {
        id,
        file_type,
        blocks,
        flag,
        check_flag,
    }))
}

/// Parsea un entero en hex, con o sin prefijo 0x (DLoader usa
/// sscanf "0x%x", que exige el prefijo; aquí se acepta también sin
/// él, porque algunos XML lo traen pelado).
fn parse_hex(text: &str) -> Result<u32, String> {
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u32::from_str_radix(text, 16).map_err(|_| format!("'{text}' is not a hex number"))
}

/// Un nodo XML mínimo (elemento con atributos, hijos y texto).
struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<XmlNode>,
    text: String,
}

impl XmlNode {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Parsea un documento XML mínimo: elementos, atributos, texto,
/// comentarios y prólogo. No valida DTD ni namespaces; basta para
/// el BMAConfig, que es XML regular y sin namespaces.
fn parse_xml(input: &str) -> Result<XmlNode, String> {
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    skip_misc(bytes, &mut pos);
    let node = parse_element(bytes, &mut pos)?;
    skip_misc(bytes, &mut pos);
    if pos != bytes.len() {
        return Err("trailing data after the XML root element".to_string());
    }
    Ok(node)
}

/// Salta prólogo <?...?>, comentarios <!--...--> y declaraciones
/// <!...>, además de espacios en blanco.
fn skip_misc(bytes: &[u8], pos: &mut usize) {
    loop {
        while *pos < bytes.len() && (bytes[*pos] as char).is_whitespace() {
            *pos += 1;
        }
        if bytes.len() - *pos >= 2 && &bytes[*pos..*pos + 2] == b"<?" {
            match find(bytes, *pos + 2, b"?>") {
                Some(end) => *pos = end + 2,
                None => return,
            }
        } else if bytes.len() - *pos >= 4 && &bytes[*pos..*pos + 4] == b"<!--" {
            match find(bytes, *pos + 4, b"-->") {
                Some(end) => *pos = end + 3,
                None => return,
            }
        } else if bytes.len() - *pos >= 2 && &bytes[*pos..*pos + 2] == b"<!" {
            match find(bytes, *pos + 2, b">") {
                Some(end) => *pos = end + 1,
                None => return,
            }
        } else {
            return;
        }
    }
}

/// Busca un patrón de bytes desde `from`; devuelve el índice inicial.
fn find(bytes: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    if pat.is_empty() || bytes.len() < pat.len() {
        return None;
    }
    bytes[from..]
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| p + from)
}

/// Parsea un elemento en `pos` (que debe apuntar a '<').
fn parse_element(bytes: &[u8], pos: &mut usize) -> Result<XmlNode, String> {
    if *pos >= bytes.len() || bytes[*pos] != b'<' {
        return Err("expected '<'".to_string());
    }
    *pos += 1;
    let name = read_name(bytes, pos)?;
    if name.is_empty() {
        return Err("empty tag name".to_string());
    }
    let mut attrs = Vec::new();
    let mut self_closing = false;
    loop {
        skip_ws(bytes, pos);
        if *pos >= bytes.len() {
            return Err(format!("unterminated tag <{name}>"));
        }
        match bytes[*pos] {
            b'/' => {
                *pos += 1;
                if *pos < bytes.len() && bytes[*pos] == b'>' {
                    *pos += 1;
                    self_closing = true;
                    break;
                }
                return Err(format!("unexpected '/' in tag <{name}>"));
            }
            b'>' => {
                *pos += 1;
                break;
            }
            _ => {
                let attr_name = read_name(bytes, pos)?;
                skip_ws(bytes, pos);
                if *pos >= bytes.len() || bytes[*pos] != b'=' {
                    return Err(format!("attribute '{attr_name}' without '=' in <{name}>"));
                }
                *pos += 1;
                skip_ws(bytes, pos);
                let value = read_quoted(bytes, pos)?;
                attrs.push((attr_name, value));
            }
        }
    }
    let mut node = XmlNode {
        name,
        attrs,
        children: Vec::new(),
        text: String::new(),
    };
    if self_closing {
        return Ok(node);
    }
    loop {
        if *pos >= bytes.len() {
            return Err(format!("unterminated element <{}>", node.name));
        }
        if bytes[*pos] == b'<' {
            if bytes.len() - *pos >= 4 && &bytes[*pos..*pos + 4] == b"<!--" {
                match find(bytes, *pos + 4, b"-->") {
                    Some(end) => *pos = end + 3,
                    None => return Err("unterminated comment".to_string()),
                }
                continue;
            }
            if bytes.len() - *pos >= 2 && &bytes[*pos..*pos + 2] == b"</" {
                *pos += 2;
                let end_name = read_name(bytes, pos)?;
                skip_ws(bytes, pos);
                if *pos >= bytes.len() || bytes[*pos] != b'>' {
                    return Err(format!("malformed closing tag </{end_name}>"));
                }
                *pos += 1;
                if end_name != node.name {
                    return Err(format!(
                        "closing tag </{end_name}> does not match <{}>",
                        node.name
                    ));
                }
                return Ok(node);
            }
            let child = parse_element(bytes, pos)?;
            node.children.push(child);
        } else {
            let start = *pos;
            while *pos < bytes.len() && bytes[*pos] != b'<' {
                *pos += 1;
            }
            let text = &input_text(bytes, start, *pos);
            node.text.push_str(&unescape(text));
        }
    }
}

/// Lee un nombre de etiqueta o atributo (hasta espacio, '/', '>',
/// '=' o fin).
fn read_name(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let start = *pos;
    while *pos < bytes.len() {
        let c = bytes[*pos];
        if c == b' '
            || c == b'\t'
            || c == b'\n'
            || c == b'\r'
            || c == b'/'
            || c == b'>'
            || c == b'='
        {
            break;
        }
        *pos += 1;
    }
    if start == *pos {
        return Err("expected a name".to_string());
    }
    Ok(String::from_utf8_lossy(&bytes[start..*pos]).into_owned())
}

/// Lee un valor entre comillas simples o dobles.
fn read_quoted(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    if *pos >= bytes.len() || (bytes[*pos] != b'"' && bytes[*pos] != b'\'') {
        return Err("expected a quoted attribute value".to_string());
    }
    let quote = bytes[*pos];
    *pos += 1;
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != quote {
        *pos += 1;
    }
    if *pos >= bytes.len() {
        return Err("unterminated attribute value".to_string());
    }
    let raw = String::from_utf8_lossy(&bytes[start..*pos]).into_owned();
    *pos += 1;
    Ok(unescape(&raw))
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && (bytes[*pos] as char).is_whitespace() {
        *pos += 1;
    }
}

fn input_text(bytes: &[u8], start: usize, end: usize) -> String {
    String::from_utf8_lossy(&bytes[start..end]).into_owned()
}

/// Des-escapa las cinco entidades XML básicas en una sola pasada.
/// La versión anterior con replace() en cadena decodificaba dos
/// veces: "&amp;lt;" pasaba a "&lt;" con el primer replace y a "<"
/// con el segundo, cuando debe quedar "&lt;".
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let (replacement, len) = if rest.starts_with("&amp;") {
            ("&", 5)
        } else if rest.starts_with("&lt;") {
            ("<", 4)
        } else if rest.starts_with("&gt;") {
            (">", 4)
        } else if rest.starts_with("&quot;") {
            ("\"", 6)
        } else if rest.starts_with("&apos;") {
            ("'", 6)
        } else {
            // '&' sin entidad conocida: se conserva tal cual.
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        out.push_str(replacement);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// XML de ejemplo con los valores verificados del Tiger T310
    /// (spd_dump README: FDL1 0x5500, FDL2 0x9efffe00) y un segundo
    /// producto con valores arbitrarios (el parseo no depende de
    /// que los valores sean reales).
    fn sample_xml() -> &'static str {
        r#"<?xml version="1.0" encoding="utf-8"?>
<BMAConfig>
  <ProductList>
    <Product name="TigerT310">
      <SchemeName>Default</SchemeName>
    </Product>
    <Product name="Other">
      <SchemeName>Alt</SchemeName>
    </Product>
  </ProductList>
  <SchemeList>
    <Scheme name="Default">
      <File>
        <ID>FDL</ID>
        <Type>0</Type>
        <Block><Base>0x5500</Base><Size>0x20000</Size></Block>
        <Flag>1</Flag>
        <CheckFlag>1</CheckFlag>
      </File>
      <File>
        <ID>FDL2</ID>
        <Type>0</Type>
        <Block><Base>0x9efffe00</Base><Size>0x100000</Size></Block>
        <Flag>1</Flag>
        <CheckFlag>1</CheckFlag>
      </File>
      <File>
        <ID>NV</ID>
        <Type>0</Type>
        <Block><Base>0x90000001</Base><Size>0x1000</Size></Block>
        <Flag>0</Flag>
        <CheckFlag>0</CheckFlag>
      </File>
    </Scheme>
    <Scheme name="Alt">
      <File>
        <ID>fdl</ID>
        <Type>0</Type>
        <Block><Base>0x1234</Base><Size>0x100</Size></Block>
        <Block><Base>0x5678</Base><Size>0x200</Size></Block>
        <Flag>1</Flag>
        <CheckFlag>0</CheckFlag>
      </File>
      <File>
        <ID>FDL2</ID>
        <Type>0</Type>
        <Block><Base>0x56789abc</Base><Size>0x100</Size></Block>
        <Flag>1</Flag>
        <CheckFlag>1</CheckFlag>
      </File>
    </Scheme>
  </SchemeList>
</BMAConfig>"#
    }

    #[test]
    fn parses_products_schemes_and_files() {
        let config = parse_pac_config(sample_xml()).expect("sample XML must parse");
        assert_eq!(config.products.len(), 2);
        assert_eq!(config.products[0].name, "TigerT310");
        assert_eq!(config.products[0].scheme, "Default");
        assert_eq!(config.products[0].files.len(), 3);
        assert_eq!(config.products[0].files[0].id, "FDL");
        assert_eq!(config.products[0].files[0].blocks.len(), 1);
        assert_eq!(config.products[0].files[0].blocks[0].base, 0x5500);
        assert_eq!(config.products[0].files[0].blocks[0].size, 0x20000);
        assert_eq!(config.products[0].files[0].flag, 1);
        assert_eq!(config.products[0].files[0].check_flag, 1);
    }

    #[test]
    fn fdl_addresses_uses_first_block_of_fdl_and_fdl2() {
        let config = parse_pac_config(sample_xml()).expect("sample XML must parse");
        assert_eq!(
            config.fdl_addresses("TigerT310"),
            Some((0x5500, 0x9efffe00))
        );
        // El segundo producto tiene el ID en minúscula ("fdl") y dos
        // bloques: la búsqueda es sin distinción de mayúsculas y toma
        // el primer bloque.
        assert_eq!(config.fdl_addresses("Other"), Some((0x1234, 0x56789abc)));
    }

    #[test]
    fn fdl_addresses_sc9863a_from_stock_pac() {
        // Fragmento real del maltalsc.xml del .pac stock del Lenovo
        // K13 (XT2097-15, SC9863A, build QOJS30.500-16-2, 2026-12-06):
        // FDL Base 0x00005000, FDL2 Base 0x9EFFFE00 — el mismo par
        // de la guía XDA del ZTE Blade A7s.
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<BMAConfig>
  <ProductList>
    <Product name="maltalsc">
      <SchemeName>Default</SchemeName>
    </Product>
  </ProductList>
  <SchemeList>
    <Scheme name="Default">
      <File>
        <ID>FDL</ID>
        <IDAlias>FDL1</IDAlias>
        <Type>FDL</Type>
        <Block><Base>0x00005000</Base><Size>0x0</Size></Block>
        <Flag>1</Flag>
        <CheckFlag>1</CheckFlag>
        <Description>First nand flash download image file</Description>
      </File>
      <File>
        <ID>FDL2</ID>
        <IDAlias>FDL2</IDAlias>
        <Type>NAND_FDL</Type>
        <Block><Base>0x9EFFFE00</Base><Size>0x0</Size></Block>
        <Flag>1</Flag>
        <CheckFlag>1</CheckFlag>
        <Description>Second nand flash download image file</Description>
      </File>
    </Scheme>
  </SchemeList>
</BMAConfig>"#;
        let config = parse_pac_config(xml).expect("maltalsc XML must parse");
        assert_eq!(config.fdl_addresses("maltalsc"), Some((0x5000, 0x9efffe00)));
    }

    #[test]
    fn fdl_addresses_returns_none_when_product_or_file_missing() {
        let config = parse_pac_config(sample_xml()).expect("sample XML must parse");
        assert_eq!(config.fdl_addresses("NoSuchProduct"), None);
        let no_fdl2 = r#"<BMAConfig><ProductList><Product name="P">
            <SchemeName>S</SchemeName></Product></ProductList>
          <SchemeList><Scheme name="S"><File><ID>FDL</ID>
            <Block><Base>0x1000</Base><Size>0x10</Size></Block>
            </File></Scheme></SchemeList></BMAConfig>"#;
        let config = parse_pac_config(no_fdl2).expect("XML must parse");
        assert_eq!(config.fdl_addresses("P"), None);
    }

    #[test]
    fn rejects_wrong_root_and_missing_scheme() {
        let wrong_root = "<Other><ProductList/></Other>";
        assert!(parse_pac_config(wrong_root).is_err());
        let missing_scheme = r#"<BMAConfig><ProductList><Product name="P">
            <SchemeName>Nope</SchemeName></Product></ProductList>
          <SchemeList><Scheme name="S"/></SchemeList></BMAConfig>"#;
        assert!(parse_pac_config(missing_scheme).is_err());
        let malformed = "<BMAConfig><ProductList><Product></BMAConfig>";
        assert!(parse_pac_config(malformed).is_err());
    }

    #[test]
    fn rejects_non_hex_base() {
        let bad = r#"<BMAConfig><ProductList><Product name="P">
            <SchemeName>S</SchemeName></Product></ProductList>
          <SchemeList><Scheme name="S"><File><ID>FDL</ID>
            <Block><Base>zz</Base><Size>0x10</Size></Block>
            </File></Scheme></SchemeList></BMAConfig>"#;
        assert!(parse_pac_config(bad).is_err());
    }

    #[test]
    fn rejects_block_without_base_or_size() {
        // Antes, un Block sin Base o sin Size daba base/tamaño 0 en
        // silencio (subir el FDL1 a la dirección 0).
        let no_base = r#"<BMAConfig><ProductList><Product name="P">
            <SchemeName>S</SchemeName></Product></ProductList>
          <SchemeList><Scheme name="S"><File><ID>FDL</ID>
            <Block><Size>0x10</Size></Block>
            </File></Scheme></SchemeList></BMAConfig>"#;
        assert!(parse_pac_config(no_base).is_err());
        let no_size = r#"<BMAConfig><ProductList><Product name="P">
            <SchemeName>S</SchemeName></Product></ProductList>
          <SchemeList><Scheme name="S"><File><ID>FDL</ID>
            <Block><Base>0x1000</Base></Block>
            </File></Scheme></SchemeList></BMAConfig>"#;
        assert!(parse_pac_config(no_size).is_err());
    }

    #[test]
    fn fdl_addresses_matches_product_case_insensitively() {
        let config = parse_pac_config(sample_xml()).expect("sample XML must parse");
        assert_eq!(
            config.fdl_addresses("tigert310"),
            config.fdl_addresses("TigerT310")
        );
    }

    #[test]
    fn unescape_decodes_each_entity_once() {
        // "&amp;lt;" es el carácter '&' seguido de "lt;": debe quedar
        // "&lt;", no "<" (la versión con replace() en cadena lo
        // decodificaba dos veces).
        assert_eq!(unescape("&amp;lt;"), "&lt;");
        assert_eq!(unescape("a &lt; b &amp; c &gt; d"), "a < b & c > d");
        assert_eq!(unescape("&quot;x&quot; &apos;y&apos;"), "\"x\" 'y'");
        assert_eq!(unescape("sin entidades & suelto"), "sin entidades & suelto");
    }

    #[test]
    fn fdl2_flags_finds_all_four_markers() {
        let mut data = Vec::new();
        data.extend_from_slice(b"#$DEVICE_MANAGER$#");
        data.extend_from_slice(b"\x00\x00");
        data.extend_from_slice(b"#*PRELOADSUPPORT*#");
        data.extend_from_slice(b"\x00\x00");
        data.extend_from_slice(b"#*DEMANDPAGING*#");
        data.extend_from_slice(b"#*USBC"); // marcador incompleto: no cuenta
        let flags = fdl2_flags(&data);
        assert!(flags.oma_dm);
        assert!(flags.preload);
        assert!(flags.demand_paging);
        assert!(!flags.usb_autorun);
        let full = [b"#*USBCOMAUTORUN*#".as_slice(), b"tail".as_slice()].concat();
        assert!(fdl2_flags(&full).usb_autorun);
        assert_eq!(fdl2_flags(b""), Fdl2Flags::default());
    }
}
