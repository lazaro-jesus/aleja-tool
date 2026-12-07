use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use md5::{Digest, Md5};

/// Longitud del trailer md5 de un .tar.md5: 32 caracteres hex
/// (el hash, sin verificar jamás) al final del fichero.
pub const MD5_TRAILER_LEN: usize = 32;

/// Longitud del trailer md5 al final de `tail` (últimos bytes del
/// fichero): 0 si no lo hay; si lo hay, su longitud completa
/// (hex + nombre + saltos finales). Dos formatos (ver
/// md5_trailer_span): md5sum pelado (`<32 hex>`) y Samsung
/// (`<32 hex>  <nombre>.tar`). Solo se llama para ficheros
/// *.tar.md5: un .tar puro termina en bloques cero, nunca en
/// hex ni en un nombre, así que no hay falsos positivos.
pub fn md5_trailer_len(tail: &[u8]) -> usize {
    md5_trailer_span(tail).map_or(0, |(_start, len)| len)
}

/// Alcance del trailer md5 dentro de `tail`: (inicio,
/// longitud) o None si no hay trailer. El trailer NO es
/// "la última línea": el cuerpo del tar termina en bloques
/// cero, sin salto de línea, así que el hex va pegado al
/// cuerpo y buscar el último `\n` se comería el cuerpo (o
/// no encontraría la línea). Se decide por el final, tras
/// quitar los saltos y espacios finales:
/// - si los últimos 32 bytes son hex, es el formato pelado
///   de md5sum y el trailer son esos 32;
/// - si no, se busca el último grupo de espacios: el nombre
///   es lo que sigue hasta el final y el hex son los 32
///   bytes justo antes del grupo (formato Samsung).
/// El orden importa: un cuerpo que termina en espacios (o
/// con un espacio dentro, p. ej. "hello world") no debe
/// confundirse con el separador del trailer Samsung.
fn md5_trailer_span(tail: &[u8]) -> Option<(usize, usize)> {
    let mut end = tail.len();
    while end > 0
        && (tail[end - 1] == b'\n'
            || tail[end - 1] == b'\r'
            || tail[end - 1] == b' '
            || tail[end - 1] == b'\t')
    {
        end -= 1;
    }
    if end >= MD5_TRAILER_LEN
        && tail[end - MD5_TRAILER_LEN..end]
            .iter()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        let start = end - MD5_TRAILER_LEN;
        return Some((start, tail.len() - start));
    }
    // Samsung: `<hex>  <nombre>`: el nombre es el último
    // token (sin espacios) y antes van los espacios y el hex.
    // El último espacio de la cola es el del separador, porque
    // el trailer es lo último del fichero.
    let name_start = tail[..end]
        .iter()
        .rposition(|byte| *byte == b' ' || *byte == b'\t')
        .map_or(0, |pos| pos + 1);
    if name_start >= end {
        return None;
    }
    let mut hex_end = name_start;
    while hex_end > 0 && (tail[hex_end - 1] == b' ' || tail[hex_end - 1] == b'\t') {
        hex_end -= 1;
    }
    if hex_end < MD5_TRAILER_LEN {
        return None;
    }
    let hex_start = hex_end - MD5_TRAILER_LEN;
    if tail[hex_start..hex_end]
        .iter()
        .all(|byte| byte.is_ascii_hexdigit())
    {
        Some((hex_start, tail.len() - hex_start))
    } else {
        None
    }
}

/// Longitud efectiva del fichero para el parser del tar: el tamaño
/// en disco menos el trailer md5 (solo en *.tar.md5; en un .tar
/// puro es el tamaño entero). Por defecto el md5 no se verifica,
/// solo se quita (ver verify_tar_md5 para la comprobación opt-in).
pub fn firmware_tar_effective_len(path: &Path) -> std::io::Result<u64> {
    let len = std::fs::metadata(path)?.len();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !name.ends_with(".md5") {
        return Ok(len);
    }
    // Solo se mira la cola del fichero: el md5 va al final.
    // 256 bytes sobran para la línea del trailer Samsung
    // (`<32 hex>  <nombre>.tar`: el nombre puede pasar de
    // 30 caracteres y la línea superar los 64 bytes).
    let mut file = File::open(path)?;
    let take = len.min(256);
    file.seek(SeekFrom::End(-(take as i64)))?;
    let mut tail = vec![0u8; take as usize];
    file.read_exact(&mut tail)?;
    let trailer = md5_trailer_len(&tail);
    Ok(len.saturating_sub(trailer as u64))
}

/// Verifica el md5 de un fichero .tar.md5 (solo cuando el usuario
/// activa "Check MD5" en el panel): lee el md5 esperado del trailer
/// final y hashea el cuerpo (todo menos el trailer) en streaming,
/// sin cargar el fichero entero en RAM (un AP pesa 2,5 GB). El
/// trailer real de Samsung es `<32 hex>  <nombre>.tar` (dos espacios
/// y el nombre, verificado con un BL .tar.md5 real: el md5 del
/// cuerpo hasta esa línea coincide con el hex); también se acepta
/// solo `<32 hex>` (formato md5sum).
/// Decisión documentada: un .tar puro (sin .md5) se ACEPTA sin
/// verificar — no trae md5 con el que comparar —; un .tar.md5 sin
/// trailer válido se RECHAZA (dice traer md5 y no lo trae). Los
/// errores son texto claro para tar_error del panel.
/// La API simple sin progreso: la usan los tests de
/// firmware_tar (y llamadores que no necesitan progreso);
/// el job de flasheo usa `verify_tar_md5_with_progress`.
#[allow(dead_code)]
pub fn verify_tar_md5(path: &Path) -> Result<(), String> {
    verify_tar_md5_with_progress(path, None)
}

/// Como `verify_tar_md5`, con progreso y cancelación opcionales:
/// tras cada trozo de 1 MiB hasheado se llama a `on_progress`
/// con (bytes hasheados, bytes totales del cuerpo); si devuelve
/// false, la verificación se aborta con un error "cancelled by
/// user". El llamador es el job de flasheo (hilo de trabajo,
/// nunca UI): informa del avance por send_line y comprueba el
/// Stop del usuario en el callback. Sin callback, el
/// comportamiento es idéntico a `verify_tar_md5`.
pub fn verify_tar_md5_with_progress(
    path: &Path,
    mut on_progress: Option<&mut dyn FnMut(u64, u64) -> bool>,
) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.to_lowercase().ends_with(".md5") {
        // .tar puro: no hay nada que verificar.
        return Ok(());
    }
    let mut file = File::open(path).map_err(|error| format!("Could not open {name}: {error}"))?;
    let len = file
        .metadata()
        .map_err(|error| format!("Could not stat {name}: {error}"))?
        .len();
    if len == 0 {
        return Err(format!("{name} is empty: no md5 trailer to check"));
    }
    // Solo se lee la cola: el trailer va al final (la línea puede
    // llevar el nombre del fichero: 1024 bytes sobran).
    let take = len.min(1024);
    file.seek(SeekFrom::End(-(take as i64)))
        .map_err(|error| format!("Could not seek {name}: {error}"))?;
    let mut tail = vec![0u8; take as usize];
    file.read_exact(&mut tail)
        .map_err(|error| format!("Could not read {name}: {error}"))?;
    let Some((span_start, _span_len)) = md5_trailer_span(&tail) else {
        return Err(format!(
            "{name} has no valid md5 trailer (last line is not '<32 hex> [name]')"
        ));
    };
    let expected =
        String::from_utf8_lossy(&tail[span_start..span_start + MD5_TRAILER_LEN]).to_lowercase();
    let trailer_start = len - (tail.len() as u64 - span_start as u64);
    // Hasheo en streaming del cuerpo (sin el trailer).
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("Could not seek {name}: {error}"))?;
    let mut reader = BufReader::new(file.take(trailer_start));
    let mut hasher = Md5::new();
    let mut buf = [0u8; 1024 * 1024];
    let mut hashed: u64 = 0;
    loop {
        let read = reader
            .read(&mut buf)
            .map_err(|error| format!("Could not read {name}: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        hashed += read as u64;
        if let Some(progress) = on_progress.as_deref_mut() {
            if !progress(hashed, trailer_start) {
                return Err(format!("md5 check cancelled by user for {name}"));
            }
        }
    }
    let digest = hasher.finalize();
    let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "md5 mismatch in {name}: expected {expected}, got {actual} (the file may be corrupt or incomplete)"
        ))
    }
}
