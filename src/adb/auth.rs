// adb/auth.rs — Clave RSA del host para la autenticación ADB, con Rust
//
// Gestiona la identidad RSA del host (la "adbkey" de adb):
// - Carga la clave privada de disco, o genera una nueva de 2048 bits
//   y la guarda, igual que hace adb.
// - Firma el token AUTH con RSASSA-PKCS1-v1_5 y SHA-1.
// - Codifica la clave pública en el formato binario propio de Android
//   (struct RSAPublicKey de libcrypto_utils/android_pubkey.cpp).
//
// Archivos, como en adb:
// - `<ruta>` (por defecto %USERPROFILE%\.android\adbkey en Windows):
//   clave privada en PEM PKCS#8, sin cifrar.
// - `<ruta>.pub`: clave pública en formato Android, en base64, seguida
//   de " usuario@equipo".
//
// Formato de la clave pública (524 bytes, little-endian, base64):
//   uint32 modulus_size_words = 64
//   uint32 n0inv              = -1 / n[0] mod 2^32 (parámetro Montgomery)
//   uint8  modulus[256]       = módulo RSA, little-endian
//   uint8  rr[256]            = (2^2048)^2 mod n, little-endian
//   uint32 exponent           = exponente público (65537)
//
// Seguridad:
// - SHA-1 está roto como hash general, pero el protocolo ADB exige
//   firmar el token con RSASSA-PKCS1-v1_5 y SHA-1; no hay otra opción
//   para hablar con adbd. Se usa solo para eso.
// - La clave privada se guarda sin cifrar en el disco del usuario,
//   como hace adb. Protégela como protegerías tu adbkey: quien la
//   tenga puede autorizarse en tus teléfonos.
// - rsa 0.10.0 exige PKCS#1 v1.5 como opt-in (feature "pkcs1v15")
//   justo porque es un esquema legacy.
//
// Cargo.toml:
//   [dependencies]
//   rsa = { version = "0.10.0", features = ["pkcs1v15", "sha1"] }
//   sha1 = "0.11.0"
//   base64 = "0.23.1"
//   rand = "0.10"
//   num-bigint = "0.5.1"

use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use num_bigint::BigUint;
use rand::rngs::SysRng;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rsa::signature::{SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use rsa::{PrivateKey, PublicKey};
use sha1::Sha1;

use crate::core::bulk_channel::ChannelError;

/// Tamaño de la clave RSA en bits, como en adb.
pub const ADB_KEY_BITS: usize = 2048;
/// Tamaño del módulo RSA en bytes (2048 / 8).
pub const ADB_MODULUS_SIZE: usize = 256;
/// Palabras de 32 bits del módulo (256 / 4).
pub const ADB_MODULUS_SIZE_WORDS: u32 = 64;

/// Error de la clave ADB (generar, cargar, guardar o firmar).
#[derive(Debug)]
pub enum AdbKeyError {
    Io(String),
    Key(String),
}

impl fmt::Display for AdbKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdbKeyError::Io(message) => write!(f, "key file error: {message}"),
            AdbKeyError::Key(message) => write!(f, "key error: {message}"),
        }
    }
}

impl std::error::Error for AdbKeyError {}

impl From<AdbKeyError> for ChannelError {
    fn from(error: AdbKeyError) -> Self {
        ChannelError::Auth(error.to_string())
    }
}

/// Clave RSA del host para ADB: privada para firmar y pública en el
/// formato que adbd espera.
pub struct AdbKey {
    private: PrivateKey,
    public_key_string: String,
}

impl AdbKey {
    /// Carga la clave de `path` si existe; si no, genera una nueva de
    /// 2048 bits y la guarda junto con su .pub.
    pub fn load_or_generate(path: &Path) -> Result<Self, AdbKeyError> {
        if path.exists() {
            let key = Self::load(path)?;
            key.ensure_public_key_file(path)?;
            Ok(key)
        } else {
            Self::generate(path)
        }
    }

    /// Carga una clave privada PKCS#8 PEM existente.
    pub fn load(path: &Path) -> Result<Self, AdbKeyError> {
        let pem = fs::read_to_string(path)
            .map_err(|e| AdbKeyError::Io(format!("cannot read {}: {e}", path.display())))?;
        let private = PrivateKey::from_pkcs8_pem(&pem)
            .map_err(|e| AdbKeyError::Key(format!("cannot parse {}: {e}", path.display())))?;
        let public_key_string = encode_public_key(&private)?;
        Ok(Self {
            private,
            public_key_string,
        })
    }

    /// Genera una clave nueva de 2048 bits, la guarda en `path` (PEM
    /// PKCS#8) y su pública en `path` + ".pub". Crea el directorio si
    /// no existe. Generar la clave tarda unos segundos: es normal.
    pub fn generate(path: &Path) -> Result<Self, AdbKeyError> {
        let mut rng = SysRng;
        let private = PrivateKey::new(&mut rng, ADB_KEY_BITS)
            .map_err(|e| AdbKeyError::Key(format!("cannot generate key: {e}")))?;
        let public_key_string = encode_public_key(&private)?;
        let key = Self {
            private,
            public_key_string,
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    AdbKeyError::Io(format!("cannot create {}: {e}", parent.display()))
                })?;
            }
        }
        let pem = key
            .private
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| AdbKeyError::Key(format!("cannot encode key: {e}")))?;
        fs::write(path, pem.as_str())
            .map_err(|e| AdbKeyError::Io(format!("cannot write {}: {e}", path.display())))?;
        key.ensure_public_key_file(path)?;
        Ok(key)
    }

    /// Ruta por defecto de adb: %USERPROFILE%\.android\adbkey en
    /// Windows (o $HOME/.android/adbkey en otros sistemas).
    pub fn default_path() -> Option<PathBuf> {
        let home = env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .ok()?;
        Some(PathBuf::from(home).join(".android").join("adbkey"))
    }

    /// Clave pública lista para enviar en AUTH RSAPUBLICKEY:
    /// "<base64> usuario@equipo".
    pub fn public_key_string(&self) -> &str {
        &self.public_key_string
    }

    /// Firma el token AUTH (20 bytes) con RSASSA-PKCS1-v1_5 y SHA-1.
    /// Devuelve la firma de 256 bytes.
    pub fn sign(&self, token: &[u8]) -> Result<Vec<u8>, AdbKeyError> {
        let signing_key = SigningKey::<Sha1>::new(self.private.clone());
        let signature = signing_key.sign(token);
        Ok(signature.to_bytes().to_vec())
    }

    fn public_key_path(path: &Path) -> PathBuf {
        path.with_extension("pub")
    }

    fn ensure_public_key_file(&self, path: &Path) -> Result<(), AdbKeyError> {
        let public_path = Self::public_key_path(path);
        if !public_path.exists() {
            fs::write(&public_path, self.public_key_string.as_bytes()).map_err(|e| {
                AdbKeyError::Io(format!("cannot write {}: {e}", public_path.display()))
            })?;
        }
        Ok(())
    }
}

/// "usuario@equipo" para el .pub y el AUTH RSAPUBLICKEY.
fn user_host() -> String {
    let user = env::var("USERNAME")
        .or_else(|_| env::var("USER"))
        .unwrap_or_else(|_| "unknown".to_string());
    let host = env::var("COMPUTERNAME")
        .or_else(|_| env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_string());
    format!("{user}@{host}")
}

/// Codifica la clave pública en el formato binario propio de Android
/// (struct RSAPublicKey, 524 bytes little-endian) y la devuelve como
/// "<base64> usuario@equipo".
fn encode_public_key(private: &PrivateKey) -> Result<String, AdbKeyError> {
    let public_key: PublicKey = private.to_public_key();
    let modulus = BigUint::from_bytes_be(&public_key.n().to_be_bytes());
    let exponent_bytes = public_key.e().to_be_bytes();
    // to_be_bytes devuelve el exponente con la precisión completa del
    // módulo (256 bytes, casi todo ceros a la izquierda): recorta los
    // ceros iniciales antes de interpretarlo como u32.
    let exponent_start = exponent_bytes
        .iter()
        .position(|b| *b != 0)
        .unwrap_or(exponent_bytes.len());
    let exponent = u32_from_be_bytes(&exponent_bytes[exponent_start..])
        .ok_or_else(|| AdbKeyError::Key("public exponent too large".to_string()))?;

    // n0inv = -1 / n[0] mod 2^32, por iteración de Newton en u32.
    let mut modulus_le = modulus.to_bytes_le();
    modulus_le.resize(ADB_MODULUS_SIZE, 0);
    let n0 = u32::from_le_bytes(modulus_le[0..4].try_into().unwrap());
    let mut inverse: u32 = 1;
    for _ in 0..5 {
        inverse = inverse.wrapping_mul(2u32.wrapping_sub(n0.wrapping_mul(inverse)));
    }
    let n0inv = 0u32.wrapping_sub(inverse);

    // rr = (2^2048)^2 mod n.
    let r = BigUint::from(1u32) << (ADB_MODULUS_SIZE * 8);
    let rr = (&r * &r) % &modulus;
    let mut rr_le = rr.to_bytes_le();
    rr_le.resize(ADB_MODULUS_SIZE, 0);

    let mut blob = Vec::with_capacity(524);
    blob.extend_from_slice(&ADB_MODULUS_SIZE_WORDS.to_le_bytes());
    blob.extend_from_slice(&n0inv.to_le_bytes());
    blob.extend_from_slice(&modulus_le);
    blob.extend_from_slice(&rr_le);
    blob.extend_from_slice(&exponent.to_le_bytes());
    debug_assert_eq!(blob.len(), 524);

    let encoded = base64::engine::general_purpose::STANDARD.encode(&blob);
    Ok(format!("{} {}", encoded, user_host()))
}

/// Interpreta bytes big-endian como u32 (el exponente, 3 o 65537).
fn u32_from_be_bytes(bytes: &[u8]) -> Option<u32> {
    if bytes.len() > 4 {
        return None;
    }
    let mut padded = [0u8; 4];
    padded[4 - bytes.len()..].copy_from_slice(bytes);
    Some(u32::from_be_bytes(padded))
}
