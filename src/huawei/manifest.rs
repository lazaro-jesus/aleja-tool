// huawei/manifest.rs — Manifiesto de un bootloader HiSilicon
// (carpeta huawei-bootloaders/<nombre>/manifest.xml).
//
// Formato (el mismo de PotatoNV/Bootloader.cs, leído, no
// copiado): raíz <bootloader name="..."> con entradas
// <image path="..." role="..." hash="..." address="...">.
// - path: fichero de la imagen, relativo a la carpeta del
//   manifiesto.
// - role: papel de la imagen (p. ej. "xloader", "fastboot").
// - hash: SHA-1 en minúsculas del fichero (opcional: si no
//   hay, la imagen se acepta sin verificar).
// - address: dirección de carga en RAM (hex con 0x o decimal).
//
// El parseo es a mano, sin crate XML, como rawprogram.rs
// (qualcomm/): el esquema es fijo y pequeño.

use std::fs;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

/// Una imagen de bootloader: fichero, papel, dirección de
/// carga y SHA-1 esperado (si el manifiesto lo trae).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootloaderImage {
    pub path: PathBuf,
    pub role: String,
    pub address: u32,
    pub sha1: Option<String>,
}

impl BootloaderImage {
    /// Tamaño del fichero en disco (None si no existe).
    pub fn size(&self) -> Option<u64> {
        fs::metadata(&self.path).ok().map(|meta| meta.len())
    }

    /// Verifica el fichero: existe y, si el manifiesto trae
    /// hash, su SHA-1 coincide. Sin hash, solo se exige que
    /// exista (el manifiesto del usuario puede no traerlo).
    pub fn validate(&self) -> Result<(), String> {
        let data = fs::read(&self.path)
            .map_err(|error| format!("cannot read {}: {error}", self.path.display()))?;
        if let Some(expected) = &self.sha1 {
            let mut hasher = Sha1::new();
            hasher.update(&data);
            let actual = hex_lower(&hasher.finalize());
            if actual != *expected {
                return Err(format!(
                    "SHA-1 mismatch for {} (role {}): expected {expected}, got {actual}",
                    self.path.display(),
                    self.role
                ));
            }
        }
        Ok(())
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Un conjunto de imágenes de bootloader: un modelo/CPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootloaderSet {
    /// Nombre de la carpeta (p. ej. "hisi659a").
    pub name: String,
    /// Título del manifiesto (atributo name, o el nombre).
    pub title: String,
    pub images: Vec<BootloaderImage>,
}

impl BootloaderSet {
    /// Verifica todas las imágenes del conjunto.
    pub fn validate(&self) -> Result<(), String> {
        for image in &self.images {
            image.validate()?;
        }
        Ok(())
    }

    /// Tamaño total de las imágenes en bytes.
    pub fn total_size(&self) -> u64 {
        self.images.iter().filter_map(|image| image.size()).sum()
    }
}

/// Extrae el valor de un atributo `name="..."` de una
/// etiqueta XML (comillas dobles o simples). None si no está.
fn attribute(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(start) = tag.find(&needle) {
            let rest = &tag[start + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

/// Devuelve las etiquetas `<image ...>` (autocerradas o no)
/// del texto XML.
fn image_tags(xml: &str) -> Vec<&str> {
    let mut tags = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<image") {
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            break;
        };
        tags.push(&after[..=end]);
        rest = &after[end + 1..];
    }
    tags
}

/// Parsea una dirección: hex si empieza por 0x, decimal si
/// no. None si no es un número.
pub fn parse_address(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u32>().ok()
    }
}

/// Parsea un manifiesto desde su texto. `dir` es la carpeta
/// que contiene el manifest.xml (los path de las imágenes
/// son relativos a ella) y `name` el nombre de la carpeta.
pub fn parse_manifest(xml: &str, dir: &Path, name: &str) -> Result<BootloaderSet, String> {
    let root_start = xml
        .find("<bootloader")
        .ok_or_else(|| "manifest root <bootloader> not found".to_string())?;
    let root_tag_end = xml[root_start..]
        .find('>')
        .ok_or_else(|| "malformed <bootloader> tag".to_string())?;
    let root_tag = &xml[root_start..root_start + root_tag_end + 1];
    let title = attribute(root_tag, "name").unwrap_or_else(|| name.to_string());
    let mut images = Vec::new();
    for tag in image_tags(xml) {
        let path =
            attribute(tag, "path").ok_or_else(|| format!("image tag without path: {tag}"))?;
        let role =
            attribute(tag, "role").ok_or_else(|| format!("image tag without role: {tag}"))?;
        let hash = attribute(tag, "hash").filter(|hash| !hash.is_empty());
        let address_text =
            attribute(tag, "address").ok_or_else(|| format!("image tag without address: {tag}"))?;
        let address = parse_address(&address_text)
            .ok_or_else(|| format!("invalid address: {address_text}"))?;
        images.push(BootloaderImage {
            path: dir.join(path),
            role,
            address,
            sha1: hash,
        });
    }
    if images.is_empty() {
        return Err("manifest has no <image> entries".to_string());
    }
    Ok(BootloaderSet {
        name: name.to_string(),
        title,
        images,
    })
}

/// Lee y parsea `dir/manifest.xml`.
pub fn load_manifest(dir: &Path) -> Result<BootloaderSet, String> {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let xml_path = dir.join("manifest.xml");
    let xml = fs::read_to_string(&xml_path)
        .map_err(|error| format!("cannot read {}: {error}", xml_path.display()))?;
    parse_manifest(&xml, dir, &name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const SAMPLE: &str = r#"<?xml version="1.0"?>
<bootloader name="Kirin 659 (A)">
  <image path="xloader.img" role="xloader" hash="" address="0x00020000" />
  <image path="fastboot.img" role="fastboot" hash="da39a3ee5e6b4b0d3255bfef95601890afd80709" address="0x1AC00000" />
</bootloader>"#;

    #[test]
    fn parse_address_hex_and_decimal() {
        assert_eq!(parse_address("0x00020000"), Some(0x20000));
        assert_eq!(parse_address("0X1AC00000"), Some(0x1AC0_0000));
        assert_eq!(parse_address("131072"), Some(131072));
        assert_eq!(parse_address("  0x10  "), Some(0x10));
        assert_eq!(parse_address("zz"), None);
        assert_eq!(parse_address(""), None);
    }

    #[test]
    fn parse_manifest_sample() {
        let dir = Path::new("/tmp/hisi659a");
        let set = parse_manifest(SAMPLE, dir, "hisi659a").expect("sample parses");
        assert_eq!(set.name, "hisi659a");
        assert_eq!(set.title, "Kirin 659 (A)");
        assert_eq!(set.images.len(), 2);
        assert_eq!(set.images[0].role, "xloader");
        assert_eq!(set.images[0].address, 0x0002_0000);
        assert_eq!(set.images[0].sha1, None);
        assert_eq!(set.images[1].role, "fastboot");
        assert_eq!(set.images[1].address, 0x1AC0_0000);
        assert_eq!(
            set.images[1].sha1.as_deref(),
            Some("da39a3ee5e6b4b0d3255bfef95601890afd80709")
        );
        assert_eq!(set.images[1].path, Path::new("/tmp/hisi659a/fastboot.img"));
    }

    #[test]
    fn parse_manifest_rejects_no_images() {
        let error = parse_manifest(
            "<bootloader name=\"x\"></bootloader>",
            Path::new("/tmp"),
            "x",
        )
        .expect_err("no images must fail");
        assert!(error.contains("no <image>"));
    }

    #[test]
    fn parse_manifest_rejects_missing_attribute() {
        let error = parse_manifest(
            "<bootloader name=\"x\"><image path=\"a.img\" role=\"x\" /></bootloader>",
            Path::new("/tmp"),
            "x",
        )
        .expect_err("missing address must fail");
        assert!(error.contains("address"));
    }

    #[test]
    fn validate_image_checks_sha1() {
        let dir = std::env::temp_dir().join("aleja-huawei-manifest-test");
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("empty.bin");
        let mut handle = fs::File::create(&file).expect("create test file");
        handle.write_all(b"").expect("write test file");
        drop(handle);
        // SHA-1 del fichero vacío.
        let image = BootloaderImage {
            path: file.clone(),
            role: "test".to_string(),
            address: 0x20000,
            sha1: Some("da39a3ee5e6b4b0d3255bfef95601890afd80709".to_string()),
        };
        assert!(image.validate().is_ok());
        let bad = BootloaderImage {
            sha1: Some("0000000000000000000000000000000000000000".to_string()),
            ..image.clone()
        };
        assert!(bad.validate().is_err());
        let no_hash = BootloaderImage {
            sha1: None,
            ..image
        };
        assert!(no_hash.validate().is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
