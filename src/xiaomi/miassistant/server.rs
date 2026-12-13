#![allow(dead_code)]
// Fases 0-1: superficie pública sin cablear todavía a la
// GUI/consola (fase 4); los tests de cada módulo la ejercitan.
// xiaomi/miassistant/server.rs — Validación contra el
// servidor de Xiaomi (update.miui.com).
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// El teléfono no instala nada que Xiaomi no haya aprobado
// para ese equipo. La aprobación se pide antes de transferir:
//   1. POST https://update.miui.com/updates/miotaV3.php
//      (HTTPS; el protocolo de aplicación coincide con miasst), cabeceras
//      User-Agent: MiTunes_UserAgent_v3.0 y Content-Type:
//      application/x-www-form-urlencoded, cuerpo
//      q=<base64(AES-128-CBC(JSON))>&t=&s=1.
//      Clave AES `miuiotavalided11` (16 bytes), IV
//      `0102030405060708`. JSON: {"d", "v", "c", "b", "sn",
//      "l": "en-US", "f": "1", "options": {"zone": int},
//      "pkg": md5}.
//   2. La respuesta es base64 de AES-128-CBC con la misma
//      clave/IV → JSON con la clave `PkgRom`.
//   3. `PkgRom.Validate` es un token cifrado con RSA-2048
//      (clave pública embebida abajo, dato del protocolo).
//      Descifrado RSA crudo: m = c^e mod n, quitar el
//      padding PKCS#1 v1.5 tipo 1 (00 01 FF…FF 00 <JSON>);
//      el JSON trae el SHA1 del paquete aprobado (y `Erase`).
//   4. Con `pkg: ""` el servidor devuelve TODAS las ROMs que
//      se pueden flashear en ese equipo (opción 3 de miasst:
//      "ROMs That Can Be Flashed"), con enlaces
//      https://bigota.d.miui.com/<version>/<filename>.
//
// El flash depende 100% del servidor: si Xiaomi cambia el
// endpoint, la clave AES o el formato, el flash deja de
// funcionar aunque el USB y el teléfono estén perfectos.
// Por la validación solo van device, versión, serie y MD5
// (lo que envía miasst): sin telemetría. ALEJA no descarga
// ROMs: los enlaces se muestran para bajarlas a mano.

use std::collections::HashMap;
use std::time::Duration;

use aes::Aes128;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use cbc::cipher::{block_padding::Pkcs7, BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use cbc::{Decryptor, Encryptor};
use crypto_bigint::{BoxedUint, Odd};
use rsa::pkcs8::DecodePublicKey;
use rsa::{traits::PublicKeyParts, PublicKey};
use serde_json::{json, Value};

use super::types::{DeviceInfo, MiAssistantError, RomCandidate};

/// Endpoint de validación protegido por TLS.
pub const VALIDATION_URL: &str = "https://update.miui.com/updates/miotaV3.php";
/// User-Agent que espera el servidor.
pub const VALIDATION_USER_AGENT: &str = "MiTunes_UserAgent_v3.0";
/// Clave AES-128 de la validación (dato del protocolo).
pub const AES_KEY: &[u8; 16] = b"miuiotavalided11";
/// IV de la validación (dato del protocolo).
pub const AES_IV: &[u8; 16] = b"0102030405060708";
/// Timeouts del POST: 10 s de conexión, 30 s de respuesta.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Clave pública RSA-2048 de Xiaomi para el token Validate
/// (dato del protocolo, embebida en MiAssistantTool).
pub const XIAOMI_PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAs3X/eMU56OEc5buvfnXe
D+9X4xKsImY7Q3Y+FY/xcdRIIvypKPjqxgqV548+Vf/H2VHeUXsMgiaeAqbmNAwP
BU0He0p0YlUEOZ9Bkn6dKniuEe9G7PeL3tx6qjnf+Y5actf7IwJBTGJefa7wt+OZ
4pNCBfgPHkTW+3VGlioP8rHbnLyZ98BdNxrvcLqJHCTblwomhVR64syqP1/eVOqE
BKeHT+IkTXFZAzEVGha0FyKgBwcET/851zW93FiiC1HYpubLSiK1crbtDVK2ho4z
NWzHCPfAfKQQn1VqXthiwxTZ25i4FYbuySwZ7xfXhqJwcLKuxN9uRCHBG8KV9V5T
7wIDAQAB
-----END PUBLIC KEY-----";

/// Una entrada validada del servidor: lo que
/// `extract_validate` saca de cada objeto con `Validate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomValidation {
    /// MD5 del ZIP aprobado (puede faltar en el JSON).
    pub md5: Option<String>,
    /// Token Validate (RSA cifrado, en base64).
    pub validate: String,
    /// `Erase`: "0" no borra, "1" borra, otro = no se sabe.
    pub erase: Option<String>,
}

/// Cifra con AES-128-CBC + PKCS#7 (clave/IV de la validación).
pub fn aes_encrypt(plaintext: &[u8]) -> Vec<u8> {
    let encryptor = Encryptor::<Aes128>::new(AES_KEY.into(), AES_IV.into());
    encryptor.encrypt_padded_vec::<Pkcs7>(plaintext)
}

/// Descifra con AES-128-CBC + PKCS#7. Padding inválido es error.
pub fn aes_decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, MiAssistantError> {
    let decryptor = Decryptor::<Aes128>::new(AES_KEY.into(), AES_IV.into());
    decryptor
        .decrypt_padded_vec::<Pkcs7>(ciphertext)
        .map_err(|error| MiAssistantError::Crypto(format!("AES decrypt failed: {error}")))
}

/// JSON de la petición de validación para un equipo y un MD5
/// (con `pkg: ""` el servidor lista todas las ROMs aprobadas).
pub fn validation_payload(info: &DeviceInfo, md5: &str) -> Result<Value, MiAssistantError> {
    let zone: i64 = info.romzone.trim().parse().map_err(|error| {
        MiAssistantError::Protocol(format!("invalid ROM zone {:?}: {error}", info.romzone))
    })?;
    Ok(json!({
        "d": info.device,
        "v": info.version,
        "c": info.codebase,
        "b": info.branch,
        "sn": info.sn,
        "l": "en-US",
        "f": "1",
        "options": { "zone": zone },
        "pkg": md5,
    }))
}

/// Cuerpo `q=` de la petición: base64 del JSON cifrado.
pub fn encrypt_request(info: &DeviceInfo, md5: &str) -> Result<String, MiAssistantError> {
    let payload = serde_json::to_vec(&validation_payload(info, md5)?)?;
    Ok(BASE64.encode(aes_encrypt(&payload)))
}

/// Descifra la respuesta del servidor (base64 de AES-128-CBC)
/// y la parsea como JSON.
pub fn decrypt_response(text: &str) -> Result<Value, MiAssistantError> {
    let ciphertext = BASE64.decode(text.trim())?;
    let plaintext = aes_decrypt(&ciphertext)?;
    let text = String::from_utf8_lossy(&plaintext);
    Ok(serde_json::from_str(text.trim_end_matches('\0'))?)
}

/// Pide la validación al servidor: POST con el cuerpo
/// `q=<base64>&t=&s=1` y devuelve el JSON descifrado.
pub fn validate_request(info: &DeviceInfo, md5: &str) -> Result<Value, MiAssistantError> {
    let q = encrypt_request(info, md5)?;
    // El base64 va percent-codificado en el cuerpo
    // (miasst lo pasa por urllib.parse.quote): solo +/=/
    // necesitan escape en el alfabeto base64 estándar.
    let q_escaped: String = q
        .chars()
        .map(|c| match c {
            '+' => "%2B".to_string(),
            '/' => "%2F".to_string(),
            '=' => "%3D".to_string(),
            other => other.to_string(),
        })
        .collect();
    let body = format!("q={q_escaped}&t=&s=1");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .https_only(true)
        .build()
        .into();
    let mut response = agent
        .post(VALIDATION_URL)
        .header("User-Agent", VALIDATION_USER_AGENT)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body)
        .map_err(|error| MiAssistantError::Http(error.to_string()))?;
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|error| MiAssistantError::Http(error.to_string()))?;
    decrypt_response(&text)
}

/// La clave `PkgRom` de la respuesta del servidor, si la hay.
pub fn pkg_rom(response: &Value) -> Option<&Value> {
    response.get("PkgRom")
}

/// Descifra un token Validate con la clave pública de
/// Xiaomi (ver `decrypt_validate_with_key`).
pub fn decrypt_validate(token: &str) -> Result<Value, MiAssistantError> {
    let key = PublicKey::from_public_key_pem(XIAOMI_PUBLIC_KEY_PEM)
        .map_err(|error| MiAssistantError::Crypto(format!("invalid Xiaomi public key: {error}")))?;
    decrypt_validate_with_key(token, &key)
}

/// Descifra un token Validate: RSA crudo m = c^e mod n con
/// la clave pública dada, quitar el padding PKCS#1 v1.5
/// tipo 1 (00 01 FF…FF 00 <JSON>, relleno de al menos 8
/// bytes todos 0xFF) y parsear el JSON. Los objetos
/// concatenados sin coma los fusiona `parse_validate_json`.
///
/// Ojo: el servidor CIFRA (firma) con la clave PRIVADA, así
/// que la verificación usa el exponente PÚBLICO e. Un token
/// cifrado con la clave pública NO se puede verificar así:
/// para construir tokens de prueba hay que firmar con d.
pub fn decrypt_validate_with_key(token: &str, key: &PublicKey) -> Result<Value, MiAssistantError> {
    let ciphertext = BASE64.decode(token.trim())?;
    let n_bytes = key.n().clone().get().to_be_bytes();
    let e_bytes = key.e().to_be_bytes();
    let key_size = n_bytes.len();
    if ciphertext.len() > key_size {
        return Err(MiAssistantError::Crypto(format!(
            "Validate token is {} bytes, longer than the {}-byte RSA key",
            ciphertext.len(),
            key_size
        )));
    }
    let c = BoxedUint::from_be_slice(&ciphertext, key_size as u32 * 8)
        .map_err(|error| MiAssistantError::Crypto(format!("invalid Validate token: {error}")))?;
    let n = BoxedUint::from_be_slice(&n_bytes, key_size as u32 * 8)
        .map_err(|error| MiAssistantError::Crypto(format!("invalid RSA modulus: {error}")))?;
    let e = BoxedUint::from_be_slice(&e_bytes, e_bytes.len() as u32 * 8)
        .map_err(|error| MiAssistantError::Crypto(format!("invalid RSA exponent: {error}")))?;
    let odd_n = Odd::new(n)
        .into_option()
        .ok_or_else(|| MiAssistantError::Crypto("RSA modulus is even".to_string()))?;
    let m = c.pow_mod(&e, &odd_n);
    let mut padded = m.to_be_bytes().into_vec();
    // `to_be_bytes` puede venir más corto que la clave si el
    // entero tiene ceros a la izquierda: rellenar por la izquierda.
    if padded.len() < key_size {
        let mut full = vec![0u8; key_size - padded.len()];
        full.append(&mut padded);
        padded = full;
    }
    if padded.len() < 2 || padded[0] != 0x00 || padded[1] != 0x01 {
        return Err(MiAssistantError::Crypto(
            "invalid padding (not PKCS#1 Type 1)".to_string(),
        ));
    }
    let Some(separator) = padded[2..].iter().position(|byte| *byte == 0x00) else {
        return Err(MiAssistantError::Crypto(
            "padding separator (0x00) not found".to_string(),
        ));
    };
    // PKCS#1 v1.5 tipo 1 exige que TODO el relleno sea 0xFF
    // y que tenga al menos 8 bytes: un solo byte distinto (o
    // un relleno corto) es un token inválido, no un JSON.
    let padding = &padded[2..2 + separator];
    if padding.len() < 8 || padding.iter().any(|byte| *byte != 0xFF) {
        return Err(MiAssistantError::Crypto(
            "invalid PKCS#1 Type 1 padding (padding must be at least 8 bytes of 0xFF)".to_string(),
        ));
    }
    let payload = &padded[2 + separator + 1..];
    let text = String::from_utf8_lossy(payload);
    parse_validate_json(&text)
}

/// Parsea el JSON del token Validate: un solo objeto, o
/// varios objetos concatenados sin coma (como los devuelve
/// a veces el servidor) que se fusionan en uno. El
/// `.replace("}{", ",")` de miasst corrompía valores de
/// cadena que contienen "}{": aquí el corte respeta
/// strings, escapes y objetos anidados.
fn parse_validate_json(text: &str) -> Result<Value, MiAssistantError> {
    // El caso bueno (un solo valor) se parsea tal cual.
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let parts = split_top_level_json(text)?;
    if parts.len() < 2 {
        // Un solo fragmento que no parseó, o texto vacío:
        // devolver el error del parseo original.
        return Err(serde_json::from_str::<Value>(text).unwrap_err().into());
    }
    let mut merged = serde_json::Map::new();
    for part in parts {
        let Value::Object(map) = serde_json::from_str(part)? else {
            return Err(MiAssistantError::Protocol(
                "Validate token is not a JSON object".to_string(),
            ));
        };
        merged.extend(map);
    }
    Ok(Value::Object(merged))
}

/// Corta un texto en sus valores JSON de nivel superior
/// consecutivos (`{"a":1}{"b":2}` → `["{\"a\":1}",
/// "{\"b\":2}"]`), respetando strings (comillas, escapes
/// `\"` y `\\`), llaves dentro de strings y objetos/arrays
/// anidados. El texto vacío da cero partes; texto fuera de
/// un valor, o llaves sin cerrar, es error.
fn split_top_level_json(text: &str) -> Result<Vec<&str>, MiAssistantError> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut start: Option<usize> = None;
    for (index, &byte) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                if depth == 0 && start.is_none() {
                    start = Some(index);
                }
                depth += 1;
            }
            b'}' | b']' => {
                if depth == 0 {
                    return Err(MiAssistantError::Protocol(
                        "unbalanced closing bracket in Validate JSON".to_string(),
                    ));
                }
                depth -= 1;
                if depth == 0 {
                    if let Some(from) = start.take() {
                        parts.push(&text[from..=index]);
                    }
                }
            }
            _ => {
                if depth == 0 && start.is_none() && !byte.is_ascii_whitespace() {
                    return Err(MiAssistantError::Protocol(
                        "unexpected text outside a JSON value in Validate token".to_string(),
                    ));
                }
            }
        }
    }
    if in_string || depth != 0 || start.is_some() {
        return Err(MiAssistantError::Protocol(
            "truncated JSON in Validate token".to_string(),
        ));
    }
    Ok(parts)
}

/// Recorre el JSON buscando objetos con clave `Validate` y
/// devuelve un mapa clave-padre → validación (el recorrido
/// es el de miasst: la clave padre es la del objeto que
/// contiene el `Validate`). Con MD5 repetido solo entra el
/// primero; sin MD5 no se deduplica (ver `walk_validate`).
pub fn extract_validate(data: &Value) -> HashMap<String, RomValidation> {
    let mut result = HashMap::new();
    let mut seen: Vec<String> = Vec::new();
    walk_validate(data, None, &mut result, &mut seen);
    result
}

fn walk_validate(
    value: &Value,
    parent: Option<&str>,
    result: &mut HashMap<String, RomValidation>,
    seen: &mut Vec<String>,
) {
    match value {
        Value::Object(map) => {
            if let (Some(parent), Some(validate)) = (parent, map.get("Validate")) {
                if let Some(validate) = validate.as_str() {
                    let md5 = map.get("md5").and_then(Value::as_str).map(str::to_string);
                    // Deduplicar SOLO cuando hay MD5: dos ROMs
                    // sin MD5 no son la misma ROM (con "" como
                    // clave la segunda se perdía).
                    let duplicate = match &md5 {
                        Some(md5) => seen.contains(md5),
                        None => false,
                    };
                    if !duplicate {
                        if let Some(md5) = &md5 {
                            seen.push(md5.clone());
                        }
                        result.insert(
                            parent.to_string(),
                            RomValidation {
                                md5,
                                validate: validate.to_string(),
                                erase: map.get("Erase").and_then(Value::as_str).map(str::to_string),
                            },
                        );
                    }
                }
            }
            for (key, child) in map {
                walk_validate(child, Some(key), result, seen);
            }
        }
        Value::Array(items) => {
            for item in items {
                walk_validate(item, parent, result, seen);
            }
        }
        _ => {}
    }
}

/// "ROMs That Can Be Flashed": pide al servidor todas las
/// ROMs aprobadas para el equipo (`pkg: ""`) y revalida cada
/// una para sacar su versión y su nombre de fichero, con el
/// enlace bigota. Solo lectura + servidor: nada se escribe
/// en el teléfono. Un fallo en la revalidación de una ROM
/// afecta solo a esa ROM (se salta y queda constancia en el
/// log de sesión); el `Erase` del listado no está
/// verificado, así que `erase_verified` es `false` (el que
/// vale para el flash es el del token RSA descifrado).
pub fn check_roms(info: &DeviceInfo) -> Result<Vec<RomCandidate>, MiAssistantError> {
    check_roms_with(info, validate_request)
}

/// `check_roms` con la petición inyectable (en producción
/// es `validate_request`; en tests, un doble que simula al
/// servidor sin red).
fn check_roms_with<F>(info: &DeviceInfo, validate: F) -> Result<Vec<RomCandidate>, MiAssistantError>
where
    F: Fn(&DeviceInfo, &str) -> Result<Value, MiAssistantError>,
{
    let response = validate(info, "")?;
    let found = extract_validate(&response);
    let mut candidates = Vec::new();
    let mut skipped = 0usize;
    for validation in found.values() {
        let Some(md5) = &validation.md5 else {
            // Sin MD5 no se puede revalidar esa ROM.
            skipped += 1;
            continue;
        };
        let pkg = match validate(info, md5) {
            Ok(pkg) => pkg,
            Err(error) => {
                // Un fallo secundario afecta solo a esa ROM:
                // se salta y el resto del listado sigue.
                skipped += 1;
                crate::core::file_log::write_global_line(&format!(
                    "check_roms: skipping ROM {md5}: {error}"
                ));
                continue;
            }
        };
        let Some(pkg) = pkg_rom(&pkg) else {
            skipped += 1;
            continue;
        };
        if pkg.get("Validate").is_none() {
            skipped += 1;
            continue;
        }
        // El MD5 que devuelve el servidor tiene que ser el
        // consultado: si difiere, esa ROM no es la pedida.
        if let Some(returned) = pkg.get("md5").and_then(Value::as_str) {
            if returned != md5 {
                skipped += 1;
                crate::core::file_log::write_global_line(&format!(
                    "check_roms: skipping ROM {md5}: server returned md5 {returned}"
                ));
                continue;
            }
        }
        let version = pkg.get("version").and_then(Value::as_str).unwrap_or("");
        let filename = pkg.get("filename").and_then(Value::as_str).unwrap_or("");
        if version.is_empty() || filename.is_empty() {
            skipped += 1;
            continue;
        }
        candidates.push(RomCandidate {
            md5: pkg
                .get("md5")
                .and_then(Value::as_str)
                .unwrap_or(md5)
                .to_string(),
            version: version.to_string(),
            filename: filename.to_string(),
            download_url: RomCandidate::download_url(version, filename),
            // El Erase que trae la respuesta del servidor NO
            // está autenticado: el que vale para el flash es
            // el del token RSA descifrado (ver sideload.rs).
            // El listado no lo presenta como verificado.
            erase_verified: false,
        });
    }
    if skipped > 0 {
        crate::core::file_log::write_global_line(&format!(
            "check_roms: listed {} ROM(s), skipped {skipped}",
            candidates.len()
        ));
    }
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xiaomi::miassistant::types::DeviceInfo;

    fn test_info() -> DeviceInfo {
        DeviceInfo {
            sn: "ABC123".to_string(),
            device: "tanzanite".to_string(),
            branch: "F".to_string(),
            version: "OS2.0.210.0.VOGMIXM".to_string(),
            codebase: "15".to_string(),
            romzone: "1".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn aes_128_cbc_matches_fips_197_vector() {
        // Vector AES-128-CBC del NIST (FIPS-197, apéndice C.2):
        // clave 2b7e151628aed2a6abf7158809cf4f3c, IV
        // 000102030405060708090a0b0c0d0e0f, texto
        // 6bc1bee22e409f96e93d7e117393172a → cifrado
        // 7649abac8119b246cee98e9b12e9197d.
        // El texto es un bloque exacto: PKCS#7 añade un
        // bloque entero de padding, así que el cifrado tiene
        // 2 bloques y solo se compara el primero.
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let iv: [u8; 16] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let plaintext: [u8; 16] = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let expected: [u8; 16] = [
            0x76, 0x49, 0xab, 0xac, 0x81, 0x19, 0xb2, 0x46, 0xce, 0xe9, 0x8e, 0x9b, 0x12, 0xe9,
            0x19, 0x7d,
        ];
        let encryptor = Encryptor::<Aes128>::new(&key.into(), &iv.into());
        let ciphertext = encryptor.encrypt_padded_vec::<Pkcs7>(&plaintext);
        // Primer bloque = vector NIST; el segundo es el
        // bloque de padding PKCS#7 (16 bytes 0x10 cifrados).
        assert_eq!(ciphertext.len(), 32);
        assert_eq!(&ciphertext[..16], &expected);
        let decryptor = Decryptor::<Aes128>::new(&key.into(), &iv.into());
        let decrypted = decryptor.decrypt_padded_vec::<Pkcs7>(&ciphertext).unwrap();
        assert_eq!(&decrypted[..], &plaintext[..]);
    }

    #[test]
    fn aes_roundtrip_with_validation_key() {
        let payload = serde_json::to_vec(
            &validation_payload(&test_info(), "93ea2232ed0000000000000000000000").unwrap(),
        )
        .unwrap();
        let ciphertext = aes_encrypt(&payload);
        assert_ne!(ciphertext, payload);
        assert_eq!(ciphertext.len() % 16, 0);
        let decrypted = aes_decrypt(&ciphertext).unwrap();
        assert_eq!(decrypted, payload);
        // El JSON sobrevive al roundtrip entero.
        let value: Value = serde_json::from_slice(&decrypted).unwrap();
        assert_eq!(value["d"], "tanzanite");
        assert_eq!(value["options"]["zone"], 1);
    }

    #[test]
    fn aes_decrypt_rejects_bad_padding() {
        let mut ciphertext = aes_encrypt(b"hello");
        let last = ciphertext.len() - 1;
        ciphertext[last] ^= 0xFF;
        assert!(aes_decrypt(&ciphertext).is_err());
    }

    #[test]
    fn validation_payload_matches_miasst_shape() {
        let payload = validation_payload(&test_info(), "deadbeef").unwrap();
        assert_eq!(payload["d"], "tanzanite");
        assert_eq!(payload["v"], "OS2.0.210.0.VOGMIXM");
        assert_eq!(payload["c"], "15");
        assert_eq!(payload["b"], "F");
        assert_eq!(payload["sn"], "ABC123");
        assert_eq!(payload["l"], "en-US");
        assert_eq!(payload["f"], "1");
        assert_eq!(payload["options"]["zone"], 1);
        assert_eq!(payload["pkg"], "deadbeef");
    }

    #[test]
    fn validation_payload_rejects_missing_or_malformed_rom_zone() {
        for romzone in ["", "not-a-number", "1.5"] {
            let info = DeviceInfo {
                romzone: romzone.to_string(),
                ..test_info()
            };
            assert!(matches!(
                validation_payload(&info, "deadbeef"),
                Err(MiAssistantError::Protocol(_))
            ));
        }
    }

    #[test]
    fn decrypt_response_roundtrips_like_the_server() {
        // Simula la respuesta del servidor: JSON cifrado con
        // AES-128-CBC y en base64, como la devuelve miotaV3.
        let response = json!({
            "PkgRom": {
                "md5": "93ea2232ed0000000000000000000000",
                "version": "OS2.0.210.0.VOGMIXM",
                "filename": "miui_TANZANITEGlobal_OS2.0.210.0.VOGMIXM_abc.zip",
                "Validate": "dG9rZW4=",
                "Erase": "0"
            }
        });
        let plaintext = serde_json::to_vec(&response).unwrap();
        let encoded = BASE64.encode(aes_encrypt(&plaintext));
        let parsed = decrypt_response(&encoded).unwrap();
        assert_eq!(parsed, response);
        let pkg = pkg_rom(&parsed).unwrap();
        assert_eq!(pkg["version"], "OS2.0.210.0.VOGMIXM");
    }

    /// Par de claves RSA-2048 de prueba (semilla fija, para
    /// que el test sea determinista). El servidor FIRMA el
    /// token Validate con su clave privada y ALEJA lo
    /// verifica con la pública: el test necesita la privada
    /// para construir el token, por eso se genera un par.
    fn test_keypair() -> (rsa::PrivateKey, PublicKey) {
        use rand::SeedableRng;
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x6d69_6173_7374);
        let private = rsa::PrivateKey::new(&mut rng, 2048).unwrap();
        let public = private.to_public_key();
        (private, public)
    }

    /// Firma un JSON como lo hace el servidor: padding
    /// PKCS#1 v1.5 tipo 1 a mano (00 01 FF…FF 00 <JSON>) y
    /// m^d mod n con la clave privada.
    fn sign_validate_token(private: &rsa::PrivateKey, json: &str) -> String {
        let key_size = private.n().clone().get().to_be_bytes().len();
        let payload = json.as_bytes();
        assert!(payload.len() + 11 <= key_size);
        let mut block = vec![0u8; key_size];
        block[0] = 0x00;
        block[1] = 0x01;
        let pad_len = key_size - payload.len() - 3;
        for byte in block[2..2 + pad_len].iter_mut() {
            *byte = 0xFF;
        }
        block[2 + pad_len] = 0x00;
        block[3 + pad_len..].copy_from_slice(payload);
        sign_block(private, &block)
    }

    /// Firma un bloque RSA ya construido (m^d mod n) y lo
    /// devuelve en base64. Los tests de padding inválido
    /// construyen el bloque a mano con `block_with_padding`.
    fn sign_block(private: &rsa::PrivateKey, block: &[u8]) -> String {
        use rsa::traits::PrivateKeyParts;
        let n_bytes = private.n().clone().get().to_be_bytes();
        let d_bytes = private.d().to_be_bytes();
        let key_size = n_bytes.len();
        assert_eq!(block.len(), key_size);
        let m = BoxedUint::from_be_slice(block, key_size as u32 * 8).unwrap();
        let n = BoxedUint::from_be_slice(&n_bytes, key_size as u32 * 8).unwrap();
        let d = BoxedUint::from_be_slice(&d_bytes, d_bytes.len() as u32 * 8).unwrap();
        let odd_n = Odd::new(n).into_option().unwrap();
        let c = m.pow_mod(&d, &odd_n);
        BASE64.encode(c.to_be_bytes())
    }

    /// Bloque PKCS#1 v1.5 tipo 1 con relleno a medida: `pad`
    /// se repite entre el 00 01 y el 00 separador. Sirve
    /// para probar rellenos inválidos (byte distinto de
    /// 0xFF, menos de 8 bytes) y el mínimo exacto de 8.
    fn block_with_padding(payload: &[u8], pad: &[u8]) -> Vec<u8> {
        let key_size = 256;
        assert_eq!(payload.len() + 3 + pad.len(), key_size);
        let mut block = vec![0u8; key_size];
        block[0] = 0x00;
        block[1] = 0x01;
        block[2..2 + pad.len()].copy_from_slice(pad);
        block[2 + pad.len()] = 0x00;
        block[3 + pad.len()..].copy_from_slice(payload);
        block
    }

    #[test]
    fn rsa_decrypt_validate_recovers_known_json() {
        let (private, public) = test_keypair();
        let json = r#"{"SHA1":"0123456789abcdef0123456789abcdef01234567","Erase":"0"}"#;
        let token = sign_validate_token(&private, json);
        let value = decrypt_validate_with_key(&token, &public).unwrap();
        assert_eq!(value["SHA1"], "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(value["Erase"], "0");
    }

    #[test]
    fn rsa_decrypt_validate_handles_concatenated_json() {
        // El `.replace("}{", ",")` de miasst: dos objetos
        // concatenados sin coma se unen en uno.
        let (private, public) = test_keypair();
        let json = r#"{"SHA1":"aaa"}{"Erase":"1"}"#;
        let token = sign_validate_token(&private, json);
        let value = decrypt_validate_with_key(&token, &public).unwrap();
        assert_eq!(value["SHA1"], "aaa");
        assert_eq!(value["Erase"], "1");
    }

    #[test]
    fn rsa_decrypt_validate_rejects_bad_padding() {
        // Token firmado con padding tipo 2 (00 02 ...) en
        // vez de 00 01: la verificación debe rechazarlo.
        let (private, public) = test_keypair();
        use rsa::traits::PrivateKeyParts;
        let n_bytes = private.n().clone().get().to_be_bytes();
        let d_bytes = private.d().to_be_bytes();
        let key_size = n_bytes.len();
        let mut block = vec![0xAB; key_size];
        block[0] = 0x00;
        block[1] = 0x02;
        let m = BoxedUint::from_be_slice(&block, key_size as u32 * 8).unwrap();
        let n = BoxedUint::from_be_slice(&n_bytes, key_size as u32 * 8).unwrap();
        let d = BoxedUint::from_be_slice(&d_bytes, d_bytes.len() as u32 * 8).unwrap();
        let odd_n = Odd::new(n).into_option().unwrap();
        let c = m.pow_mod(&d, &odd_n);
        let token = BASE64.encode(c.to_be_bytes());
        assert!(decrypt_validate_with_key(&token, &public).is_err());
    }

    #[test]
    fn rsa_decrypt_validate_with_xiaomi_key_rejects_garbage() {
        // Con la clave real de Xiaomi: base64 inválido y un
        // token aleatorio del tamaño de la clave son error
        // (no hay clave privada para firmar un token válido
        // en el test; eso lo hace el servidor).
        assert!(decrypt_validate("!!!not-base64!!!").is_err());
        let token = BASE64.encode(vec![0xAB; 256]);
        assert!(decrypt_validate(&token).is_err());
        // Más largo que la clave: también error.
        let token = BASE64.encode(vec![0xAB; 257]);
        assert!(decrypt_validate(&token).is_err());
    }

    #[test]
    fn extract_validate_finds_nested_validate() {
        let data = json!({
            "PkgRom": {
                "md5": "aaa",
                "Validate": "tok1",
                "Erase": "0"
            },
            "Other": {
                "nested": {
                    "md5": "bbb",
                    "Validate": "tok2",
                    "Erase": "1"
                }
            },
            "List": [
                { "md5": "ccc", "Validate": "tok3" }
            ]
        });
        let found = extract_validate(&data);
        // PkgRom y Other.nested: la clave padre es la del
        // objeto que contiene el Validate.
        assert_eq!(found["PkgRom"].md5.as_deref(), Some("aaa"));
        assert_eq!(found["PkgRom"].validate, "tok1");
        assert_eq!(found["PkgRom"].erase.as_deref(), Some("0"));
        assert_eq!(found["nested"].md5.as_deref(), Some("bbb"));
        assert_eq!(found["nested"].erase.as_deref(), Some("1"));
        // La entrada de la lista hereda el padre "List".
        assert_eq!(found["List"].md5.as_deref(), Some("ccc"));
        assert_eq!(found["List"].validate, "tok3");
    }

    #[test]
    fn extract_validate_dedups_by_md5() {
        let data = json!({
            "A": { "md5": "same", "Validate": "tok1" },
            "B": { "md5": "same", "Validate": "tok2" }
        });
        let found = extract_validate(&data);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn extract_validate_keeps_roms_without_md5() {
        // Sin MD5 no se deduplica: dos ROMs sin MD5 son dos
        // ROMs distintas (antes colisionaban con "" y la
        // segunda se perdía).
        let data = json!({
            "A": { "Validate": "tok1" },
            "B": { "Validate": "tok2" }
        });
        let found = extract_validate(&data);
        assert_eq!(found.len(), 2);
        assert_eq!(found["A"].validate, "tok1");
        assert_eq!(found["B"].validate, "tok2");
    }

    #[test]
    fn rsa_decrypt_validate_rejects_non_ff_padding_byte() {
        // Un solo byte de relleno distinto de 0xFF invalida
        // el token, aunque el resto del padding sea correcto.
        let (private, public) = test_keypair();
        let payload = br#"{"SHA1":"aaa"}"#;
        let mut pad = vec![0xFFu8; 256 - payload.len() - 3];
        pad[100] = 0xAB;
        let token = sign_block(&private, &block_with_padding(payload, &pad));
        assert!(decrypt_validate_with_key(&token, &public).is_err());
    }

    #[test]
    fn rsa_decrypt_validate_rejects_short_padding() {
        // Relleno de 7 bytes (< 8): PKCS#1 v1.5 lo rechaza.
        let (private, public) = test_keypair();
        let payload = format!("{{\"x\":\"{}\"}}", "a".repeat(238));
        let pad = vec![0xFFu8; 7];
        let token = sign_block(&private, &block_with_padding(payload.as_bytes(), &pad));
        assert!(decrypt_validate_with_key(&token, &public).is_err());
    }

    #[test]
    fn rsa_decrypt_validate_accepts_eight_byte_padding() {
        // El mínimo es 8 bytes exactos: con 8 el token vale.
        let (private, public) = test_keypair();
        let payload = format!("{{\"x\":\"{}\"}}", "a".repeat(237));
        assert_eq!(payload.len(), 245);
        let pad = vec![0xFFu8; 8];
        let token = sign_block(&private, &block_with_padding(payload.as_bytes(), &pad));
        let value = decrypt_validate_with_key(&token, &public).unwrap();
        assert_eq!(value["x"], "a".repeat(237));
    }

    #[test]
    fn rsa_decrypt_validate_keeps_braces_inside_string_values() {
        // Un "}{" dentro de un valor de cadena no es una
        // concatenación de objetos: el valor llega intacto.
        let (private, public) = test_keypair();
        let json = r#"{"SHA1":"a}{b","Erase":"0"}"#;
        let token = sign_validate_token(&private, json);
        let value = decrypt_validate_with_key(&token, &public).unwrap();
        assert_eq!(value["SHA1"], "a}{b");
        assert_eq!(value["Erase"], "0");
    }

    #[test]
    fn parse_validate_json_keeps_braces_inside_string_values() {
        let value = parse_validate_json(r#"{"SHA1":"a}{b","Erase":"0"}"#).unwrap();
        assert_eq!(value["SHA1"], "a}{b");
        assert_eq!(value["Erase"], "0");
    }

    #[test]
    fn parse_validate_json_merges_concatenated_objects_with_nesting() {
        let value = parse_validate_json(r#"{"a":{"b":1}}{"c":2}"#).unwrap();
        assert_eq!(value["a"]["b"], 1);
        assert_eq!(value["c"], 2);
    }

    #[test]
    fn parse_validate_json_keeps_escaped_quotes() {
        // El "}{" está dentro de una cadena con comilla
        // escapada: no separa objetos, el valor llega
        // intacto y el segundo objeto se fusiona.
        let value = parse_validate_json(r#"{"SHA1":"a\"}{b"}{"Erase":"1"}"#).unwrap();
        assert_eq!(value["SHA1"], "a\"}{b");
        assert_eq!(value["Erase"], "1");
    }

    #[test]
    fn parse_validate_json_rejects_truncated_and_trailing_text() {
        assert!(parse_validate_json(r#"{"a":1"#).is_err());
        assert!(parse_validate_json(r#"{"a":1} garbage"#).is_err());
        assert!(parse_validate_json("").is_err());
    }

    #[test]
    fn check_roms_skips_mismatched_md5_and_failed_roms() {
        // Doble del servidor: la ROM "aaa" devuelve un MD5
        // distinto al consultado, la "bbb" falla la
        // revalidación y la "ccc" es correcta. El listado
        // trae solo la "ccc": un fallo secundario no tumba
        // el resto, y el Erase del listado no es verificado.
        let list = json!({
            "A": { "md5": "aaa", "Validate": "tok-a", "Erase": "0" },
            "B": { "md5": "bbb", "Validate": "tok-b", "Erase": "1" },
            "C": { "md5": "ccc", "Validate": "tok-c", "Erase": "0" }
        });
        let validate = |_info: &DeviceInfo, md5: &str| -> Result<Value, MiAssistantError> {
            match md5 {
                "" => Ok(list.clone()),
                "aaa" => Ok(json!({ "PkgRom": {
                    "md5": "different",
                    "version": "V1",
                    "filename": "a.zip",
                    "Validate": "tok-a"
                } })),
                "bbb" => Err(MiAssistantError::Http("boom".to_string())),
                "ccc" => Ok(json!({ "PkgRom": {
                    "md5": "ccc",
                    "version": "OS3",
                    "filename": "c.zip",
                    "Validate": "tok-c"
                } })),
                _ => Err(MiAssistantError::Server("unexpected md5".to_string())),
            }
        };
        let roms = check_roms_with(&test_info(), validate).unwrap();
        assert_eq!(roms.len(), 1);
        assert_eq!(roms[0].md5, "ccc");
        assert_eq!(roms[0].version, "OS3");
        assert_eq!(roms[0].filename, "c.zip");
        assert!(!roms[0].erase_verified);
    }

    #[test]
    fn check_roms_accepts_missing_md5_in_pkg_rom() {
        // Sin "md5" en la respuesta no hay nada que difiera:
        // se acepta con el MD5 consultado.
        let list = json!({
            "A": { "md5": "ddd", "Validate": "tok-d", "Erase": "0" }
        });
        let validate = |_info: &DeviceInfo, md5: &str| -> Result<Value, MiAssistantError> {
            match md5 {
                "" => Ok(list.clone()),
                "ddd" => Ok(json!({ "PkgRom": {
                    "version": "OS3",
                    "filename": "d.zip",
                    "Validate": "tok-d"
                } })),
                _ => Err(MiAssistantError::Server("unexpected md5".to_string())),
            }
        };
        let roms = check_roms_with(&test_info(), validate).unwrap();
        assert_eq!(roms.len(), 1);
        assert_eq!(roms[0].md5, "ddd");
    }
}
