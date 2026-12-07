use std::fs::File;
use std::path::PathBuf;

use super::inspect::{inspect_tar_with_reader, planned_session_total_bytes_with_plans};
use super::mapping::compare_pit_with_device;
use crate::samsung::odin::{PitData, PitEntry};

// El crate md5, no el submódulo local `md5` (que `use super::*`
// también trae a la vista): la ruta absoluta lo desambigua.
use ::md5::{Digest, Md5};

/// md5 de `data` en hex minúsculas (32 caracteres). A mano
/// (byte a byte) porque el digest de md-5 0.11 no implementa
/// LowerHex en este árbol. Solo tests: el verificador hashea en
/// streaming y convierte el digest en línea.
#[cfg(test)]
fn md5_hex(data: &[u8]) -> String {
    let digest = Md5::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

use super::*;
use std::io::Read;
use std::io::Seek;
use std::io::Write;

/// Una entrada ustar mínima en memoria (cabecera de 512
/// bytes + datos + relleno a 512).
fn ustar_entry(name: &str, data: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_oct = format!("{:011o} ", data.len());
    header[124..136].copy_from_slice(size_oct.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    // El campo de checksum va en espacios mientras se calcula.
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|b| *b as u32).sum();
    let chk = format!("{:06o}\0 ", sum);
    header[148..156].copy_from_slice(chk.as_bytes());
    let mut out = header.to_vec();
    out.extend_from_slice(data);
    let pad = (512 - data.len() % 512) % 512;
    out.extend(std::iter::repeat(0u8).take(pad));
    out
}

/// Un tar en memoria con las entradas dadas + los dos
/// bloques cero del final.
fn ustar_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        out.extend(ustar_entry(name, data));
    }
    out.extend([0u8; 1024]);
    out
}

/// Un PIT mínimo válido en memoria (magic + 1 entrada):
/// magic 0x12349876, count 1, entrada BOOT id 1.
fn minimal_pit_bytes() -> Vec<u8> {
    let mut out = vec![0u8; 28 + 132];
    out[0..4].copy_from_slice(&0x1234_9876u32.to_le_bytes());
    out[4..8].copy_from_slice(&1u32.to_le_bytes());
    let entry = 28;
    out[entry + 8..entry + 12].copy_from_slice(&1u32.to_le_bytes());
    out[entry + 36..entry + 40].copy_from_slice(b"BOOT");
    out[entry + 68..entry + 76].copy_from_slice(b"boot.img");
    out
}

/// Carpeta temporal única para un test, con el fichero
/// `name` dentro (con su nombre real, no prefijado).
fn temp_file(dir_name: &str, file_name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "aleja-firmware-tar-test-{}-{dir_name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(file_name);
    let mut file = File::create(&path).unwrap();
    file.write_all(bytes).unwrap();
    path
}

fn pit_entry(name: &str, flash_filename: &str) -> PitEntry {
    PitEntry {
        binary_type: 0,
        device_type: 1,
        partition_id: 1,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: 0,
        name: name.to_string(),
        flash_filename: flash_filename.to_string(),
        fota_filename: String::new(),
    }
}

fn test_pit() -> PitData {
    PitData {
        raw: Vec::new(),
        entries: vec![
            pit_entry("BOOT", "boot.img"),
            pit_entry("SYSTEM", "system.img"),
            pit_entry("userdata", "userdata.img"),
            pit_entry("PARAM", "param.bin"),
        ],
    }
}

/// Entrada PIT de test con id y bloques propios (MMC:
/// device_type 2, 512 B por bloque), para
/// compare_pit_with_device.
fn pit_entry_sized(name: &str, id: u32, blocks: u32) -> PitEntry {
    PitEntry {
        binary_type: 0,
        device_type: 2,
        partition_id: id,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: blocks,
        name: name.to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    }
}

/// Como pit_entry_sized, pero con bloque inicial: para
/// probar la reubicación (mismo tamaño, distinta posición).
fn pit_entry_sized_at(name: &str, id: u32, blocks: u32, start_block: u32) -> PitEntry {
    let mut entry = pit_entry_sized(name, id, blocks);
    entry.block_size = start_block;
    entry
}

fn pit_data(entries: Vec<PitEntry>) -> PitData {
    PitData {
        raw: Vec::new(),
        entries,
    }
}

fn planned(
    entry_name: &str,
    partition_base: &str,
    size_bytes: u64,
    compressed: bool,
    is_pit: bool,
    slot: FirmwareSlot,
) -> PlannedEntry {
    PlannedEntry {
        entry_name: entry_name.to_string(),
        partition_base: partition_base.to_string(),
        size_bytes,
        compressed,
        // Sin tamaño descomprimido guardado: los tests que
        // usan este helper ejercen la lectura perezosa del
        // total (ver planned_with_size para el camino con
        // tamaño guardado).
        decompressed_size_bytes: None,
        is_pit,
        source_file: "AP.tar.md5".to_string(),
        slot,
    }
}

/// Como `planned()`, con el tamaño descomprimido ya guardado
/// (el que deja la inspección en la misma pasada).
fn planned_with_size(
    entry_name: &str,
    partition_base: &str,
    size_bytes: u64,
    compressed: bool,
    decompressed_size_bytes: Option<u64>,
) -> PlannedEntry {
    let mut entry = planned(
        entry_name,
        partition_base,
        size_bytes,
        compressed,
        false,
        FirmwareSlot::Ap,
    );
    entry.decompressed_size_bytes = decompressed_size_bytes;
    entry
}

#[test]
fn md5_trailer_len_detects_32_hex_chars() {
    // Con salto de línea final (como lo escribe md5sum).
    assert_eq!(md5_trailer_len(b"0123456789abcdef0123456789abcdef\n"), 33);
    // Sin salto de línea.
    assert_eq!(md5_trailer_len(b"0123456789ABCDEF0123456789ABCDEF"), 32);
    // Cola de ceros (fin de un .tar puro): no hay trailer.
    assert_eq!(md5_trailer_len(&[0u8; 64]), 0);
    // 31 hex no bastan.
    assert_eq!(md5_trailer_len(b"0123456789abcdef0123456789abcde"), 0);
    // Caracteres no hex al final: no hay trailer.
    assert_eq!(md5_trailer_len(b"0123456789abcdef0123456789abcdeg"), 0);
    // Cola corta.
    assert_eq!(md5_trailer_len(b"abc"), 0);
}

#[test]
fn md5_trailer_len_detects_samsung_trailer() {
    // Formato real de Samsung: `<hex>  <nombre>.tar\n` pegado
    // al cuerpo (el tar termina en bloques cero, sin salto de
    // línea antes del hex): el trailer son 32 + 2 + 12 + 1.
    let hex = b"0123456789abcdef0123456789abcdef";
    let mut tail = vec![0u8; 1024];
    tail.extend_from_slice(hex);
    tail.extend_from_slice(b"  AP_A115F.tar\n");
    assert_eq!(md5_trailer_len(&tail), 47);
    // Sin salto final, y sin bloques cero delante: igual.
    let mut short = hex.to_vec();
    short.extend_from_slice(b"  AP_A115F.tar");
    assert_eq!(md5_trailer_len(&short), 46);
    // Nombre con un espacio no es un trailer Samsung válido.
    let mut spaced = hex.to_vec();
    spaced.extend_from_slice(b"  AP A115F.tar\n");
    assert_eq!(md5_trailer_len(&spaced), 0);
}

#[test]
fn effective_len_strips_trailer_only_for_md5_files() {
    let tar = ustar_archive(&[("boot.img.lz4", b"fake-lz4")]);
    let mut tar_md5 = tar.clone();
    // Trailer md5 INCORRECTO a propósito: no se verifica,
    // solo se quita (orden del usuario).
    tar_md5.extend_from_slice(b"00000000000000000000000000000000\n");
    let tar_path = temp_file("a", "a.tar", &tar);
    let md5_path = temp_file("b", "b.tar.md5", &tar_md5);
    assert_eq!(
        firmware_tar_effective_len(&tar_path).unwrap(),
        tar.len() as u64
    );
    assert_eq!(
        firmware_tar_effective_len(&md5_path).unwrap(),
        tar.len() as u64
    );
    let _ = std::fs::remove_file(tar_path);
    let _ = std::fs::remove_file(md5_path);
}

#[test]
fn effective_len_strips_samsung_trailer_with_long_name() {
    // Trailer Samsung con nombre largo: la línea mide 69
    // bytes (32 + 2 + 34 + 1), más que la ventana vieja de
    // 64 bytes: la longitud efectiva tiene que seguir
    // quitando el trailer entero.
    let tar = ustar_archive(&[("boot.img.lz4", b"fake-lz4")]);
    let mut tar_md5 = tar.clone();
    tar_md5.extend_from_slice(
        b"00000000000000000000000000000000  AP_A115FXXU1AXXX_A115FOWO1AXXX.tar\n",
    );
    let md5_path = temp_file("c", "c.tar.md5", &tar_md5);
    assert_eq!(
        firmware_tar_effective_len(&md5_path).unwrap(),
        tar.len() as u64
    );
    let _ = std::fs::remove_file(md5_path);
}

#[test]
fn classify_firmware_file_recognizes_slots_by_prefix() {
    assert_eq!(
        classify_firmware_file("BL_A115FXXS6CWK2.tar.md5"),
        Some(FirmwareSlot::Bl)
    );
    assert_eq!(
        classify_firmware_file("ap_a115f.tar"),
        Some(FirmwareSlot::Ap)
    );
    assert_eq!(
        classify_firmware_file("CP_A115FXXS6CWK1.tar.md5"),
        Some(FirmwareSlot::Cp)
    );
    assert_eq!(
        classify_firmware_file("CSC_OJM_A115FOJM6CWK1.tar.md5"),
        Some(FirmwareSlot::Csc)
    );
    assert_eq!(
        classify_firmware_file("HOME_CSC_OJM_A115F.tar.md5"),
        Some(FirmwareSlot::Csc)
    );
    assert_eq!(
        classify_firmware_file("USERDATA_A115F.tar.md5"),
        Some(FirmwareSlot::Userdata)
    );
    assert_eq!(
        classify_firmware_file("userdata_a115f.tar"),
        Some(FirmwareSlot::Userdata)
    );
}

#[test]
fn classify_firmware_file_rejects_non_firmware_names() {
    assert_eq!(classify_firmware_file("boot.img.lz4"), None);
    assert_eq!(classify_firmware_file("BL_A115F.zip"), None);
    assert_eq!(classify_firmware_file("random.tar.md5"), None);
    assert_eq!(classify_firmware_file("BLA_A115F.tar.md5"), None);
    assert_eq!(classify_firmware_file("BL.tar"), None);
    assert_eq!(classify_firmware_file(""), None);
}

#[test]
fn autofill_slots_picks_first_alphabetical_per_slot() {
    // Dos BL_: gana el primero en orden alfabético. Una
    // carpeta llamada BL_... se ignora (no es fichero) y
    // boot.img.lz4 también (no es firmware de slot).
    let dir = std::env::temp_dir().join(format!(
        "aleja-firmware-tar-test-{}-autofill",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.join("BL_subdir")).unwrap();
    for name in [
        "BL_B.tar.md5",
        "BL_A.tar.md5",
        "AP_A115F.tar.md5",
        "CP_A115F.tar.md5",
        "HOME_CSC_OJM.tar.md5",
        "USERDATA_A115F.tar",
        "boot.img.lz4",
        "notes.txt",
    ] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let found = autofill_slots(&dir);
    assert_eq!(found.len(), 5);
    assert_eq!(found[0].0, FirmwareSlot::Bl);
    assert!(found[0].1.ends_with("BL_A.tar.md5"));
    assert_eq!(found[1].0, FirmwareSlot::Ap);
    assert_eq!(found[2].0, FirmwareSlot::Cp);
    assert_eq!(found[3].0, FirmwareSlot::Csc);
    assert_eq!(found[4].0, FirmwareSlot::Userdata);
    // Carpeta vacía o que no se puede leer: nada.
    let empty = dir.join("vacia");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(autofill_slots(&empty).is_empty());
    assert!(autofill_slots(&dir.join("no-existe")).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn collect_enabled_slots_excludes_disabled_and_empty() {
    let paths = [
        (FirmwareSlot::Bl, "bl.tar".to_string()),
        (FirmwareSlot::Ap, "ap.tar".to_string()),
        (FirmwareSlot::Cp, String::new()),
        (FirmwareSlot::Csc, "csc.tar".to_string()),
        (FirmwareSlot::Userdata, "userdata.tar".to_string()),
    ];
    let enabled = [true, false, true, true, false];
    let out = collect_enabled_slots(paths, enabled);
    assert_eq!(
        out,
        vec![
            (FirmwareSlot::Bl, "bl.tar".to_string()),
            (FirmwareSlot::Csc, "csc.tar".to_string()),
        ]
    );
    // Todo activado y con fichero: los 5, en orden.
    let all = collect_enabled_slots(
        [
            (FirmwareSlot::Bl, " bl.tar ".to_string()),
            (FirmwareSlot::Ap, "ap.tar".to_string()),
            (FirmwareSlot::Cp, "cp.tar".to_string()),
            (FirmwareSlot::Csc, "csc.tar".to_string()),
            (FirmwareSlot::Userdata, "ud.tar".to_string()),
        ],
        [true; 5],
    );
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].1, "bl.tar");
}

/// Un .tar.md5 en memoria: cuerpo + trailer
/// `<hex>  <nombre>.tar\n` (formato real de Samsung).
fn tar_md5_fixture(body: &[u8], file_name: &str, hex: &str) -> Vec<u8> {
    let mut out = body.to_vec();
    out.extend_from_slice(format!("{hex}  {file_name}\n").as_bytes());
    out
}

#[test]
fn verify_tar_md5_accepts_samsung_trailer() {
    let body = ustar_archive(&[("boot.img", b"1234")]);
    let hex = md5_hex(&body);
    let bytes = tar_md5_fixture(&body, "AP_A115F.tar", &hex);
    let path = temp_file("verify-ok", "AP_A115F.tar.md5", &bytes);
    assert_eq!(verify_tar_md5(&path), Ok(()));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn verify_tar_md5_accepts_bare_hex_trailer() {
    // Formato md5sum: solo el hex + salto de línea.
    let body = b"hello";
    let hex = md5_hex(body);
    let mut bytes = body.to_vec();
    bytes.extend_from_slice(format!("{hex}\n").as_bytes());
    let path = temp_file("verify-bare", "AP_X.tar.md5", &bytes);
    assert_eq!(verify_tar_md5(&path), Ok(()));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn verify_tar_md5_bare_hex_with_space_in_body() {
    // Cuerpo con un espacio: el espacio del cuerpo no es el
    // separador del trailer Samsung — el formato pelado se
    // decide por los últimos 32 hex, no por el último espacio.
    let body = b"hello world";
    let hex = md5_hex(body);
    let mut bytes = body.to_vec();
    bytes.extend_from_slice(format!("{hex}\n").as_bytes());
    let path = temp_file("verify-bare-space", "AP_X.tar.md5", &bytes);
    assert_eq!(verify_tar_md5(&path), Ok(()));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn verify_tar_md5_rejects_wrong_md5() {
    let body = ustar_archive(&[("boot.img", b"1234")]);
    let bytes = tar_md5_fixture(&body, "AP_A115F.tar", &"0".repeat(32));
    let path = temp_file("verify-bad", "AP_A115F.tar.md5", &bytes);
    let error = verify_tar_md5(&path).expect_err("wrong md5 must fail");
    assert!(error.contains("md5 mismatch"), "{error}");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn verify_tar_md5_accepts_plain_tar_without_checking() {
    // .tar puro: no trae md5, se acepta sin verificar.
    let body = ustar_archive(&[("boot.img", b"1234")]);
    let path = temp_file("verify-plain", "AP_A115F.tar", &body);
    assert_eq!(verify_tar_md5(&path), Ok(()));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn verify_tar_md5_rejects_md5_file_without_trailer() {
    // .tar.md5 sin línea final válida: dice traer md5 y no
    // lo trae. El cuerpo de un tar termina en ceros, nunca
    // en 32 hex: no hay falsos positivos.
    let body = ustar_archive(&[("boot.img", b"1234")]);
    let path = temp_file("verify-notrailer", "AP_A115F.tar.md5", &body);
    assert!(verify_tar_md5(&path).is_err());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    // Fichero vacío: tampoco hay trailer.
    let empty = temp_file("verify-empty", "AP_A115F.tar.md5", b"");
    assert!(verify_tar_md5(&empty).is_err());
    let _ = std::fs::remove_dir_all(empty.parent().unwrap());
}

#[test]
fn inspect_tar_lists_entries_without_reading_data() {
    let tar = ustar_archive(&[
        ("boot.img.lz4", b"fake-lz4-data"),
        ("system.img", b"fake-raw-data"),
    ]);
    let path = temp_file("c", "c.tar", &tar);
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].entry_name, "boot.img.lz4");
    assert_eq!(plan[0].partition_base, "boot");
    assert_eq!(plan[0].size_bytes, 13);
    assert!(plan[0].compressed);
    assert!(!plan[0].is_pit);
    assert_eq!(plan[1].entry_name, "system.img");
    assert_eq!(plan[1].partition_base, "system");
    assert!(!plan[1].compressed);
    let _ = std::fs::remove_file(path);
}

#[test]
fn inspect_tar_flags_pit_entries() {
    let tar = ustar_archive(&[
        ("A125U1.pit", &minimal_pit_bytes()),
        ("boot.img.lz4", b"fake-lz4-data"),
    ]);
    let path = temp_file("pit", "CSC.tar.md5", &tar);
    let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
    assert_eq!(plan.len(), 2);
    assert!(plan[0].is_pit);
    assert_eq!(plan[0].partition_base, "a125u1");
    assert!(!plan[1].is_pit);
    let _ = std::fs::remove_file(path);
}

#[test]
fn inspect_tar_md5_ignores_wrong_md5_trailer() {
    let tar = ustar_archive(&[("boot.img.lz4", b"fake-lz4-data")]);
    let mut tar_md5 = tar.clone();
    // Un md5 cualquiera (incluso erróneo) se quita sin verificar.
    tar_md5.extend_from_slice(b"deadbeefdeadbeefdeadbeefdeadbeef");
    let path = temp_file("d", "d.tar.md5", &tar_md5);
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].entry_name, "boot.img.lz4");
    let _ = std::fs::remove_file(path);
}

#[test]
fn inspect_tar_with_no_files_errors() {
    let tar = ustar_archive(&[]);
    let path = temp_file("e", "e.tar", &tar);
    assert!(inspect_firmware_file(FirmwareSlot::Bl, &path).is_err());
    let _ = std::fs::remove_file(path);
}

#[test]
fn inspect_tar_with_seek_stores_decompressed_sizes() {
    // Mismos resultados que antes (nombre, base, tamaño,
    // comprimido, .pit) y además el tamaño descomprimido
    // guardado en la misma pasada: .lz4 con content size
    // 100, crudo con su tamaño, .lz4 sin content size None.
    let header = lz4_frame_header_with_content_size(100);
    let no_size = lz4_frame_header_without_content_size();
    let tar = ustar_archive(&[
        ("boot.img.lz4", header.as_slice()),
        ("system.img", &[0u8; 50]),
        ("other.img.lz4", no_size.as_slice()),
    ]);
    let path = temp_file("seek-sizes", "AP.tar", &tar);
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    assert_eq!(plan.len(), 3);
    assert_eq!(plan[0].entry_name, "boot.img.lz4");
    assert_eq!(plan[0].partition_base, "boot");
    assert_eq!(plan[0].size_bytes, header.len() as u64);
    assert!(plan[0].compressed);
    assert!(!plan[0].is_pit);
    assert_eq!(plan[0].decompressed_size_bytes, Some(100));
    assert_eq!(plan[1].entry_name, "system.img");
    assert_eq!(plan[1].decompressed_size_bytes, Some(50));
    assert_eq!(plan[2].decompressed_size_bytes, None);
    let _ = std::fs::remove_file(path);
}

/// Lector que cuenta los bytes LEÍDOS (los seeks no
/// cuentan): para demostrar que la inspección con seek no
/// lee el contenido de las entradas.
struct CountingReader<R> {
    inner: R,
    read_bytes: std::rc::Rc<std::cell::Cell<u64>>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read_bytes.set(self.read_bytes.get() + n as u64);
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn inspect_tar_reads_only_headers_not_entry_data() {
    // Una entrada de 1 MiB seguida de otras pequeñas: con
    // entries() la inspección leería el MiB entero al saltar
    // a la siguiente cabecera; con seek solo se leen las
    // cabeceras (512 B por entrada + el bloque cero del
    // final) y los 19 bytes de la cabecera LZ4.
    let big = vec![0xAAu8; 1024 * 1024];
    let header = lz4_frame_header_with_content_size(100);
    let tar = ustar_archive(&[
        ("super.img", big.as_slice()),
        ("boot.img.lz4", header.as_slice()),
        ("system.img", b"tiny"),
    ]);
    let read_bytes = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let reader = CountingReader {
        inner: std::io::Cursor::new(tar),
        read_bytes: std::rc::Rc::clone(&read_bytes),
    };
    let plan = inspect_tar_with_reader(FirmwareSlot::Ap, reader, "AP.tar").unwrap();
    assert_eq!(plan.len(), 3);
    assert_eq!(plan[0].entry_name, "super.img");
    assert_eq!(plan[0].size_bytes, 1024 * 1024);
    assert_eq!(plan[0].decompressed_size_bytes, Some(1024 * 1024));
    assert_eq!(plan[1].entry_name, "boot.img.lz4");
    assert_eq!(plan[1].decompressed_size_bytes, Some(100));
    assert_eq!(plan[2].entry_name, "system.img");
    assert_eq!(plan[2].decompressed_size_bytes, Some(4));
    // Cabeceras (3×512) + prefijo LZ4 (19) + bloque cero
    // (512) = 2067 B; el MiB de super.img no se lee. Margen
    // generoso: menos de 64 KiB leídos de un tar de 1 MiB.
    assert!(
        read_bytes.get() < 64 * 1024,
        "inspection read {} bytes of a 1 MiB tar",
        read_bytes.get()
    );
}

#[test]
fn inspect_single_image_is_one_entry() {
    let path = temp_file("f", "boot.img.lz4", b"fake-lz4");
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].entry_name, "boot.img.lz4");
    assert_eq!(plan[0].partition_base, "boot");
    assert!(plan[0].compressed);
    assert!(!plan[0].is_pit);
    let _ = std::fs::remove_file(path);
}

#[test]
fn inspect_single_pit_file_is_a_pit_entry() {
    let path = temp_file("g", "X.pit", &minimal_pit_bytes());
    let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
    assert_eq!(plan.len(), 1);
    assert!(plan[0].is_pit);
    let _ = std::fs::remove_file(path);
}

#[test]
fn partition_base_cases() {
    assert_eq!(partition_base_from_entry_name("boot.img.lz4"), "boot");
    assert_eq!(partition_base_from_entry_name("BOOT.IMG.LZ4"), "boot");
    assert_eq!(partition_base_from_entry_name("system.img"), "system");
    assert_eq!(partition_base_from_entry_name("sboot.bin"), "sboot");
    assert_eq!(partition_base_from_entry_name("up_param.bin"), "up_param");
    assert_eq!(partition_base_from_entry_name("vbmeta.img.lz4"), "vbmeta");
    assert_eq!(partition_base_from_entry_name("userdata"), "userdata");
    assert_eq!(partition_base_from_entry_name("A125U1.pit"), "a125u1");
}

#[test]
fn map_plan_to_pit_matches_name_and_flash_filename() {
    let pit = test_pit();
    let plan = vec![
        planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
        planned("system.img", "system", 200, false, false, FirmwareSlot::Ap),
        planned("param.bin", "param", 50, false, false, FirmwareSlot::Bl),
    ];
    let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 3);
    assert_eq!(mapped.partitions[0].pit_name, "BOOT");
    assert_eq!(mapped.partitions[1].pit_name, "SYSTEM");
    assert_eq!(mapped.partitions[2].pit_name, "PARAM");
    assert!(mapped.skipped.is_empty());
    assert!(mapped.pit.is_none());
}

#[test]
fn map_plan_skips_entries_without_pit_partition_and_empty_files() {
    let pit = test_pit();
    let plan = vec![
        planned(
            "unknown.img",
            "unknown",
            100,
            false,
            false,
            FirmwareSlot::Ap,
        ),
        planned("boot.img.lz4", "boot", 0, true, false, FirmwareSlot::Ap),
    ];
    let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
    assert!(mapped.partitions.is_empty());
    assert_eq!(mapped.skipped.len(), 2);
    assert!(mapped.skipped[0].reason.contains("no partition 'unknown'"));
    assert!(mapped.skipped[1].reason.contains("empty"));
}

#[test]
fn map_plan_to_pit_flags_unknown_partition_and_resolves_loose_images() {
    let pit = pit_data(vec![
        pit_entry("BOOT", "boot.img"),
        pit_entry("RECOVERY", "recovery.img"),
        pit_entry("SYSTEM", "system.img"),
    ]);
    let plan = vec![
        planned("boot.img", "boot", 100, false, false, FirmwareSlot::Ap),
        planned(
            "recovery.img",
            "recovery",
            200,
            false,
            false,
            FirmwareSlot::Ap,
        ),
        planned("mystery.img", "mystery", 50, false, false, FirmwareSlot::Ap),
        planned("system.img", "system", 0, false, false, FirmwareSlot::Ap),
    ];
    let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 2);
    assert_eq!(mapped.partitions[0].pit_name, "BOOT");
    assert_eq!(mapped.partitions[1].pit_name, "RECOVERY");
    assert_eq!(mapped.skipped.len(), 2);
    assert!(mapped.skipped[0].unknown_partition);
    assert_eq!(mapped.skipped[0].planned.entry_name, "mystery.img");
    assert!(!mapped.skipped[1].unknown_partition);
}

#[test]
fn flash_selection_marks_and_unmarks_entries() {
    let mut selection = FlashSelection::default();
    assert!(selection.is_empty());
    let boot = planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap);
    assert!(selection.is_selected(&boot));
    assert!(selection.is_selected_named(FirmwareSlot::Ap, "boot.img.lz4"));
    selection.deselect(FirmwareSlot::Ap, "boot.img.lz4");
    assert!(!selection.is_selected(&boot));
    assert!(!selection.is_selected_named(FirmwareSlot::Ap, "boot.img.lz4"));
    assert_eq!(selection.deselected_count(), 1);
    selection.select(FirmwareSlot::Ap, "boot.img.lz4");
    assert!(selection.is_selected(&boot));
    assert!(selection.is_empty());
}

#[test]
fn flash_selection_clear_slot_forgets_only_that_slot() {
    let mut selection = FlashSelection::default();
    selection.deselect(FirmwareSlot::Ap, "boot.img.lz4");
    selection.deselect(FirmwareSlot::Bl, "aboot.mbn");
    assert_eq!(selection.deselected_count(), 2);
    selection.clear_slot(FirmwareSlot::Ap);
    assert_eq!(selection.deselected_count(), 1);
    assert!(selection.is_selected_named(FirmwareSlot::Ap, "boot.img.lz4"));
    assert!(!selection.is_selected_named(FirmwareSlot::Bl, "aboot.mbn"));
}

#[test]
fn map_plan_to_pit_honors_user_selection() {
    let pit = test_pit();
    let plan = vec![
        planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
        planned("system.img", "system", 200, false, false, FirmwareSlot::Ap),
        planned("param.bin", "param", 50, false, false, FirmwareSlot::Bl),
    ];
    // Sin selección: las tres mapean.
    let mapped = map_plan_to_pit(&pit, &plan, true, true, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 3);
    // Desmarcando boot: solo system y param mapean; boot
    // queda en skipped con el motivo de deselección.
    let mut selection = FlashSelection::default();
    selection.deselect(FirmwareSlot::Ap, "boot.img.lz4");
    let mapped = map_plan_to_pit(&pit, &plan, true, true, &selection);
    assert_eq!(mapped.partitions.len(), 2);
    assert_eq!(mapped.partitions[0].pit_name, "SYSTEM");
    assert_eq!(mapped.partitions[1].pit_name, "PARAM");
    assert_eq!(mapped.skipped.len(), 1);
    assert_eq!(mapped.skipped[0].planned.entry_name, "boot.img.lz4");
    assert!(mapped.skipped[0].reason.contains("deselected"));
    // La deselección no toca el .pit: con repartition
    // encendido sigue en mapped.pit aunque se desmarque su entrada.
    let pit_plan = vec![
        planned("A125U1.pit", "a125u1", 100, false, true, FirmwareSlot::Csc),
        planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
    ];
    let mut selection = FlashSelection::default();
    selection.deselect(FirmwareSlot::Csc, "A125U1.pit");
    let mapped = map_plan_to_pit(&pit, &pit_plan, true, true, &selection);
    assert!(mapped.pit.is_some());
    assert_eq!(mapped.partitions.len(), 1);
}

/// Cabecera mínima de un frame LZ4 con content size (15
/// bytes: magic + FLG con content size + BD + content size
/// + checksum de cabecera). Sin bloques: solo vale para
/// leer la cabecera, no para descomprimir.
fn lz4_frame_header_with_content_size(size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0x184D2204u32.to_le_bytes());
    out.push(0x68); // versión 01 + content size + bloques independientes
    out.push(0x60); // bloque máximo 1 MiB
    out.extend_from_slice(&size.to_le_bytes());
    // Checksum de cabecera real (se verifica en lz4_frame_info):
    // antes era un 0 fijo, válido solo porque no se verificaba.
    out.push(crate::samsung::odin::lz4_header_checksum(&out[4..]));
    out
}

/// Cabecera mínima sin content size (7 bytes).
fn lz4_frame_header_without_content_size() -> Vec<u8> {
    let mut out = vec![0x04, 0x22, 0x4D, 0x18, 0x60, 0x60];
    out.push(crate::samsung::odin::lz4_header_checksum(&out[4..]));
    out
}

#[test]
fn session_total_sums_decompressed_sizes_and_skips_the_rest() {
    // AP con boot.img.lz4 (descomprimido 100), boot.img
    // crudo (50 B), userdata.img.lz4 (descomprimido 300),
    // fota.zip (sin partición en el PIT) y un .pit: el total
    // suma solo lo mapeado a particiones — el .pit no se
    // cuenta nunca (se envía por 0x65) y lo saltado tampoco.
    // (borrado, repartition): (NO, NO) = 150; (SÍ, NO) =
    // 450 (userdata mapeada); (NO, SÍ) = 150 (userdata
    // omitida, .pit en mapped.pit pero fuera del total);
    // (SÍ, SÍ) = 450. Desmarcando boot.img, el total es 100.
    let header = lz4_frame_header_with_content_size(100);
    let userdata_header = lz4_frame_header_with_content_size(300);
    let tar = ustar_archive(&[
        ("boot.img.lz4", header.as_slice()),
        ("boot.img", &[0u8; 50]),
        ("userdata.img.lz4", userdata_header.as_slice()),
        ("fota.zip", &[0u8; 10]),
        ("A11Q_EUR_OPEN.pit", &[0u8; 20]),
    ]);
    let path = temp_file("total", "AP.tar.md5", &tar);
    let pit = test_pit();
    // Una sola inspección: las cinco combinaciones se
    // calculan sobre el mismo plan (el total ya no
    // re-inspecciona por su cuenta).
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    let plans = vec![(FirmwareSlot::Ap, path.clone(), plan)];
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        false,
        false,
        &FlashSelection::default(),
    )
    .expect("total computation must not fail");
    assert_eq!(total, Some(150));
    let mut selection = FlashSelection::default();
    selection.deselect(FirmwareSlot::Ap, "boot.img");
    let total = planned_session_total_bytes_with_plans(&plans, &pit, false, false, &selection)
        .expect("total computation must not fail");
    assert_eq!(total, Some(100));
    // Con repartition encendido el .pit va a mapped.pit, no
    // a partitions: el total sigue siendo 150 (el .pit no se
    // cuenta, se envía por 0x65).
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        false,
        true,
        &FlashSelection::default(),
    )
    .expect("total computation must not fail");
    assert_eq!(total, Some(150));
    // Con borrado encendido y repartition apagado, userdata
    // se mapea (300) y el .pit sigue fuera: 450.
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        true,
        false,
        &FlashSelection::default(),
    )
    .expect("total computation must not fail");
    assert_eq!(total, Some(450));
    // Con los dos encendidos: userdata mapeada (300) y .pit
    // en mapped.pit, fuera del total: 450.
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        true,
        true,
        &FlashSelection::default(),
    )
    .expect("total computation must not fail");
    assert_eq!(total, Some(450));
    let _ = std::fs::remove_file(path);
}

#[test]
fn session_total_is_none_without_lz4_content_size() {
    // Un .lz4 sin content size en la cabecera no deja saber
    // su tamaño descomprimido: el total es None y el flasheo
    // sigue con el anuncio por partición de siempre.
    let header = lz4_frame_header_without_content_size();
    let tar = ustar_archive(&[("boot.img.lz4", header.as_slice())]);
    let path = temp_file("total-none", "AP.tar.md5", &tar);
    let pit = test_pit();
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    let plans = vec![(FirmwareSlot::Ap, path.clone(), plan)];
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        false,
        false,
        &FlashSelection::default(),
    )
    .expect("total computation must not fail");
    assert_eq!(total, None);
    let _ = std::fs::remove_file(path);
}

#[test]
fn session_total_errors_on_corrupt_lz4_header() {
    // Una cabecera LZ4 inválida (magic malo) NO es "sin
    // content size": es un error, para que el informe lo
    // diga y el flasheo lo rechace con su propio error
    // (Gemini tanda 10).
    let tar = ustar_archive(&[("boot.img.lz4", b"not-an-lz4-frame-at-all")]);
    let path = temp_file("total-corrupt", "AP.tar.md5", &tar);
    let pit = test_pit();
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    let plans = vec![(FirmwareSlot::Ap, path.clone(), plan)];
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        false,
        false,
        &FlashSelection::default(),
    );
    assert!(total.is_err());
    assert!(total.unwrap_err().contains("invalid LZ4 header"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn session_total_with_plans_uses_stored_sizes_without_reopening_files() {
    // Planes con tamaños guardados y rutas que NO existen:
    // si el total re-abriera los ficheros, fallaría; con los
    // tamaños guardados no toca el disco. El .lz4 sin tamaño
    // guardado sí re-lee su prefijo: ese caso lo cubre
    // session_total_is_none_without_lz4_content_size.
    let pit = test_pit();
    let plans = vec![(
        FirmwareSlot::Ap,
        PathBuf::from("no-such-file.tar"),
        vec![
            planned_with_size("boot.img.lz4", "boot", 15, true, Some(100)),
            planned_with_size("system.img", "system", 50, false, Some(50)),
        ],
    )];
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        false,
        false,
        &FlashSelection::default(),
    )
    .expect("total must not fail");
    assert_eq!(total, Some(150));
}

#[test]
fn session_total_with_plans_matches_expected_total() {
    // El total sobre el plan ya inspeccionado es el mismo
    // que daba el total que re-inspeccionaba (mismo tar,
    // mismos resultados): la reutilización no cambia el
    // número. (borrado SÍ, repartition SÍ: userdata mapeada
    // 300 + boot 100 + boot crudo 50 = 450; el .pit y lo
    // saltado, fuera.)
    let header = lz4_frame_header_with_content_size(100);
    let userdata_header = lz4_frame_header_with_content_size(300);
    let tar = ustar_archive(&[
        ("boot.img.lz4", header.as_slice()),
        ("boot.img", &[0u8; 50]),
        ("userdata.img.lz4", userdata_header.as_slice()),
        ("fota.zip", &[0u8; 10]),
        ("A11Q_EUR_OPEN.pit", &[0u8; 20]),
    ]);
    let path = temp_file("total-plans", "AP.tar.md5", &tar);
    let pit = test_pit();
    let selection = FlashSelection::default();
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    let plans = vec![(FirmwareSlot::Ap, path.clone(), plan)];
    let reused =
        planned_session_total_bytes_with_plans(&plans, &pit, true, true, &selection).unwrap();
    assert_eq!(reused, Some(450));
    let _ = std::fs::remove_file(path);
}

/// Una entrada flasheada mínima para los tests de
/// should_reboot_after_flash.
fn flashed_entry() -> FlashedEntry {
    FlashedEntry {
        slot: FirmwareSlot::Ap,
        partition: "BOOT".to_string(),
        entry_name: "boot.img.lz4".to_string(),
        source_file: "AP.tar.md5".to_string(),
        size_bytes: 100,
        compressed: true,
    }
}

#[test]
fn reboot_decision_empty_report_is_false() {
    // Informe vacío (todo saltado): is_success() es true,
    // pero no hubo trabajo: no reinicia.
    let report = FirmwareFlashReport::default();
    assert!(report.is_success());
    assert!(!should_reboot_after_flash(&report, false));
}

#[test]
fn reboot_decision_success_with_partitions_is_true() {
    let report = FirmwareFlashReport {
        flashed: vec![flashed_entry()],
        ..Default::default()
    };
    assert!(should_reboot_after_flash(&report, false));
}

#[test]
fn reboot_decision_success_with_pit_only_is_true() {
    let report = FirmwareFlashReport {
        pit_flashed: Some("[CSC] A125U1.pit".to_string()),
        ..Default::default()
    };
    assert!(should_reboot_after_flash(&report, false));
}

#[test]
fn reboot_decision_success_with_erase_only_is_true() {
    // Solo el NandErase garantizado ejecutado: el teléfono
    // cambió y debe reiniciar.
    let report = FirmwareFlashReport {
        userdata_erased: true,
        ..Default::default()
    };
    assert!(should_reboot_after_flash(&report, false));
}

#[test]
fn reboot_decision_failed_report_is_false() {
    let report = FirmwareFlashReport {
        flashed: vec![flashed_entry()],
        failed: Some("flash failed".to_string()),
        ..Default::default()
    };
    assert!(!should_reboot_after_flash(&report, false));
}

#[test]
fn reboot_decision_cancelled_is_false() {
    let report = FirmwareFlashReport {
        flashed: vec![flashed_entry()],
        ..Default::default()
    };
    assert!(!should_reboot_after_flash(&report, true));
}

#[test]
fn session_total_counts_single_lz4_image() {
    // Una imagen .lz4 suelta (no un tar): su content size
    // es su tamaño descomprimido.
    let header = lz4_frame_header_with_content_size(777);
    let path = temp_file("total-single", "boot.img.lz4", &header);
    let pit = test_pit();
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).unwrap();
    // La imagen suelta ya trae su tamaño descomprimido
    // guardado en la inspección (777).
    assert_eq!(plan[0].decompressed_size_bytes, Some(777));
    let plans = vec![(FirmwareSlot::Ap, path.clone(), plan)];
    let total = planned_session_total_bytes_with_plans(
        &plans,
        &pit,
        false,
        false,
        &FlashSelection::default(),
    )
    .expect("total computation must not fail");
    assert_eq!(total, Some(777));
    let _ = std::fs::remove_file(path);
}

#[test]
fn report_display_shows_guaranteed_userdata_erase() {
    // El informe deja constancia del NandErase garantizado
    // cuando se ejecutó de verdad; sin él, no aparece.
    let mut report = FirmwareFlashReport::default();
    report.userdata_erased = true;
    assert!(report
        .display()
        .contains("userdata erase (NandErase 0x64/0x07): done"));
    let empty = FirmwareFlashReport::default();
    assert!(empty.display().contains("flashed 0 partition(s):"));
    assert!(!empty.display().contains("userdata erase"));
    assert!(empty.is_success());
}

#[test]
fn pit_entry_goes_to_pit_only_when_repartition_is_on() {
    let pit = test_pit();
    let plan = vec![
        planned("A125U1.pit", "a125u1", 160, false, true, FirmwareSlot::Csc),
        planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
    ];
    // Repartition apagado (por defecto): el .pit se omite,
    // aunque el borrado esté encendido.
    let mapped = map_plan_to_pit(&pit, &plan, true, false, &FlashSelection::default());
    assert!(mapped.pit.is_none());
    assert_eq!(mapped.partitions.len(), 1);
    assert_eq!(mapped.skipped.len(), 1);
    assert!(mapped.skipped[0].reason.contains("repartition desactivado"));
    assert!(mapped.skipped[0].reason.contains(".pit"));
    // Repartition encendido, borrado apagado: el .pit va al
    // plan de repartición (no depende del borrado).
    let mapped = map_plan_to_pit(&pit, &plan, false, true, &FlashSelection::default());
    assert!(mapped.pit.is_some());
    assert_eq!(mapped.pit.as_ref().unwrap().entry_name, "A125U1.pit");
    assert_eq!(mapped.partitions.len(), 1);
    assert!(mapped.skipped.is_empty());
}

#[test]
fn userdata_image_is_omitted_without_erase_and_mapped_with_erase() {
    let pit = test_pit();
    let plan = vec![
        planned(
            "userdata.img.lz4",
            "userdata",
            300,
            true,
            false,
            FirmwareSlot::Userdata,
        ),
        planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap),
    ];
    // Borrado apagado (por defecto): userdata se omite.
    let mapped = map_plan_to_pit(&pit, &plan, false, false, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 1);
    assert_eq!(mapped.partitions[0].pit_name, "BOOT");
    assert_eq!(mapped.skipped.len(), 1);
    assert!(mapped.skipped[0].reason.contains("borrado desactivado"));
    assert!(mapped.skipped[0].reason.contains("USERDATA"));
    // Borrado apagado pero repartition encendido: userdata
    // se sigue omitiendo (la repartición no la incluye).
    let mapped = map_plan_to_pit(&pit, &plan, false, true, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 1);
    assert_eq!(mapped.partitions[0].pit_name, "BOOT");
    assert_eq!(mapped.skipped.len(), 1);
    assert!(mapped.skipped[0].reason.contains("borrado desactivado"));
    // Borrado encendido, repartition apagado: userdata se
    // mapea como una más (no depende de la repartición).
    let mapped = map_plan_to_pit(&pit, &plan, true, false, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 2);
    assert_eq!(mapped.partitions[0].pit_name, "userdata");
    assert!(mapped.skipped.is_empty());
}

#[test]
fn is_userdata_image_matches_usrdata_alias() {
    // La grafía PMT "USRDATA" también es userdata: el
    // partition_base llega en minúsculas ("usrdata").
    assert!(planned(
        "USRDATA.img.lz4",
        "usrdata",
        300,
        true,
        false,
        FirmwareSlot::Userdata
    )
    .is_userdata_image());
    assert!(
        !planned("boot.img.lz4", "boot", 100, true, false, FirmwareSlot::Ap).is_userdata_image()
    );
}

#[test]
fn resolve_mapping_pit_uses_tar_pit_when_repartition_is_on() {
    let device_pit = test_pit();
    // El tar CSC trae un PIT nuevo (minimal_pit_bytes: una
    // sola entrada BOOT). El mapeo contra el PIT nuevo debe
    // encontrar BOOT, no las del equipo.
    let tar = ustar_archive(&[
        ("NEW.pit", &minimal_pit_bytes()),
        ("boot.img.lz4", b"fake-lz4-data"),
    ]);
    let path = temp_file("h", "CSC.tar.md5", &tar);
    let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
    let plans = vec![(FirmwareSlot::Csc, path.display().to_string(), plan.clone())];
    // Repartition encendido: el PIT nuevo es el de mapeo.
    let mapping = resolve_mapping_pit(&device_pit, &plans, true).unwrap();
    assert!(mapping.pit_bytes.is_some());
    assert!(mapping.pit_source.is_some());
    assert_eq!(mapping.pit.entries.len(), 1);
    assert_eq!(mapping.pit.entries[0].name, "BOOT");
    // El plan mapeado contra el PIT nuevo solo trae BOOT.
    let mapped = map_plan_to_pit(&mapping.pit, &plan, true, true, &FlashSelection::default());
    assert_eq!(mapped.partitions.len(), 1);
    assert_eq!(mapped.partitions[0].pit_name, "BOOT");
    assert!(mapped.pit.is_some());
    // Repartition apagado: se mapea con el PIT del equipo y
    // no hay bytes que enviar (el .pit se omite).
    let mapping = resolve_mapping_pit(&device_pit, &plans, false).unwrap();
    assert!(mapping.pit_bytes.is_none());
    assert!(mapping.pit_source.is_none());
    assert_eq!(mapping.pit.entries.len(), 4);
    let mapped = map_plan_to_pit(
        &mapping.pit,
        &plan,
        false,
        false,
        &FlashSelection::default(),
    );
    assert_eq!(mapped.partitions.len(), 1);
    assert!(mapped.pit.is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn resolve_mapping_pit_rejects_corrupt_pit() {
    let device_pit = test_pit();
    let tar = ustar_archive(&[("BAD.pit", b"esto no es un PIT")]);
    let path = temp_file("i", "CSC.tar.md5", &tar);
    let plan = inspect_firmware_file(FirmwareSlot::Csc, &path).unwrap();
    let plans = vec![(FirmwareSlot::Csc, path.display().to_string(), plan)];
    assert!(resolve_mapping_pit(&device_pit, &plans, true).is_err());
    let _ = std::fs::remove_file(path);
}

#[test]
fn compare_pit_identical_pits_have_no_diff() {
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert!(diff.is_empty());
    assert!(diff.wrong_model_reason().is_none());
    assert_eq!(diff.unchanged.len(), 2);
    assert!(diff.describe().contains("no differences"));
}

#[test]
fn compare_pit_size_only_change_warns_without_abort() {
    // El caso normal al re-flashear el mismo modelo: mismos
    // nombres e ids, solo cambian los tamaños. Aviso, no aborto.
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 300),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert!(!diff.is_empty());
    assert!(diff.wrong_model_reason().is_none());
    assert_eq!(diff.changed.len(), 1);
    assert_eq!(diff.changed[0].name, "SYSTEM");
    assert_eq!(diff.changed[0].device_blocks, 200);
    assert_eq!(diff.changed[0].csc_blocks, 300);
    // MMC: 512 B por bloque.
    assert_eq!(diff.changed[0].device_bytes, Some(200 * 512));
    assert_eq!(diff.changed[0].csc_bytes, Some(300 * 512));
    assert_eq!(diff.unchanged, vec!["BOOT".to_string()]);
    assert!(diff.describe().contains("SYSTEM"));
}

#[test]
fn compare_pit_start_block_only_change_warns() {
    // Punto ciego (revisión Grok S4a): SYSTEM se MUEVE
    // (mismo tamaño, distinto bloque inicial) sin cambiar
    // nada más. Antes daba diff vacío, sin confirmación, y
    // se flasheaba en silencio; ahora cae en `changed` y el
    // log muestra la reubicación.
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized_at("SYSTEM", 2, 200, 100),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized_at("SYSTEM", 2, 200, 500),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert!(!diff.is_empty());
    assert!(diff.wrong_model_reason().is_none());
    assert_eq!(diff.changed.len(), 1);
    assert_eq!(diff.changed[0].name, "SYSTEM");
    assert_eq!(diff.changed[0].device_blocks, 200);
    assert_eq!(diff.changed[0].csc_blocks, 200);
    assert_eq!(diff.changed[0].device_start_block, 100);
    assert_eq!(diff.changed[0].csc_start_block, 500);
    assert_eq!(diff.unchanged, vec!["BOOT".to_string()]);
    let description = diff.describe();
    assert!(description.contains("SYSTEM"));
    assert!(
        description.contains("start block 100 -> 500"),
        "describe must show the relocation, got: {description}"
    );
    assert!(description.contains("warn only"));
}

#[test]
fn compare_pit_id_change_is_a_warning_not_an_abort() {
    let device = pit_data(vec![pit_entry_sized("BOOT", 1, 100)]);
    let csc = pit_data(vec![pit_entry_sized("BOOT", 5, 100)]);
    let diff = compare_pit_with_device(&csc, &device);
    assert_eq!(diff.changed.len(), 1);
    assert_eq!(diff.changed[0].device_partition_id, 1);
    assert_eq!(diff.changed[0].csc_partition_id, 5);
    assert!(diff.wrong_model_reason().is_none());
}

#[test]
fn compare_pit_missing_device_partition_aborts() {
    // El .pit del CSC no trae PARAM, que el teléfono sí
    // tiene: la repartición la sacaría de la tabla.
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
        pit_entry_sized("PARAM", 3, 10),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert_eq!(diff.missing_from_csc, vec!["PARAM".to_string()]);
    let reason = diff.wrong_model_reason().expect("must abort");
    assert!(reason.contains("PARAM"));
    assert!(diff.describe().contains("ABORT"));
}

#[test]
fn compare_pit_other_model_names_abort() {
    // Nombres totalmente distintos: otro modelo.
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
        pit_entry_sized("PARAM", 3, 10),
        pit_entry_sized("MODEM", 4, 50),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("KERNEL", 1, 100),
        pit_entry_sized("ROOTFS", 2, 200),
        pit_entry_sized("DATA", 3, 10),
        pit_entry_sized("RADIO", 4, 50),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert_eq!(diff.missing_from_csc.len(), 4);
    assert_eq!(diff.new_in_csc.len(), 4);
    assert!(diff.wrong_model_reason().is_some());
}

#[test]
fn compare_pit_majority_new_names_aborts_even_when_nothing_is_missing() {
    // Nada desaparece, pero 3 de las 5 entradas del .pit del
    // CSC son nombres que el teléfono no conoce: parece la
    // tabla de otro modelo que por casualidad contiene los
    // nombres del teléfono.
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
        pit_entry_sized("NEW1", 3, 10),
        pit_entry_sized("NEW2", 4, 10),
        pit_entry_sized("NEW3", 5, 10),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert!(diff.missing_from_csc.is_empty());
    assert_eq!(diff.new_in_csc.len(), 3);
    assert!(diff.wrong_model_reason().is_some());
}

#[test]
fn compare_pit_minority_new_names_only_warn() {
    // Una partición nueva en minoría (una revisión de
    // firmware que añade una partición al mismo modelo):
    // aviso, no aborto.
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
        pit_entry_sized("PARAM", 3, 10),
        pit_entry_sized("MODEM", 4, 50),
    ]);
    let csc = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
        pit_entry_sized("PARAM", 3, 10),
        pit_entry_sized("MODEM", 4, 50),
        pit_entry_sized("EXTRA", 5, 10),
    ]);
    let diff = compare_pit_with_device(&csc, &device);
    assert_eq!(diff.new_in_csc, vec!["EXTRA".to_string()]);
    assert!(diff.wrong_model_reason().is_none());
    assert!(diff.describe().contains("warn only"));
}

#[test]
fn compare_pit_names_match_without_case() {
    // El PIT trae los nombres en mayúsculas o minúsculas
    // según el equipo: "BOOT" y "boot" son la misma partición.
    let device = pit_data(vec![pit_entry_sized("BOOT", 1, 100)]);
    let csc = pit_data(vec![pit_entry_sized("boot", 1, 100)]);
    let diff = compare_pit_with_device(&csc, &device);
    assert!(diff.is_empty());
    assert_eq!(diff.unchanged, vec!["BOOT".to_string()]);
}

#[test]
fn compare_pit_empty_pit_aborts() {
    // Un .pit vacío (0 entradas) nunca es "sin diff": si el
    // CSC no trae nada, desaparecen todas las del teléfono;
    // si el teléfono no trae nada, todo lo del CSC es nuevo
    // (más de la mitad). Un .pit corrupto ni siquiera llega
    // aquí: resolve_mapping_pit lo rechaza con parse_pit
    // (ver resolve_mapping_pit_rejects_corrupt_pit).
    let device = pit_data(vec![
        pit_entry_sized("BOOT", 1, 100),
        pit_entry_sized("SYSTEM", 2, 200),
    ]);
    let empty = pit_data(vec![]);
    let diff = compare_pit_with_device(&empty, &device);
    assert_eq!(diff.missing_from_csc.len(), 2);
    assert!(diff.wrong_model_reason().is_some());
    let diff = compare_pit_with_device(&device, &empty);
    assert_eq!(diff.new_in_csc.len(), 2);
    assert!(diff.wrong_model_reason().is_some());
    // Los dos vacíos: sin diff (degenerado; parse_pit no
    // acepta un PIT con 0 entradas, así que no ocurre en el
    // flujo real).
    let diff = compare_pit_with_device(&empty, &empty);
    assert!(diff.is_empty());
    assert!(diff.wrong_model_reason().is_none());
}

/// Respuesta Odin de 8 bytes (id + valor, little-endian),
/// como odin_response() en odin/tests.rs (allí privado).
fn odin_response_8(id: u32, value: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
    out
}

/// Frame LZ4 mínimo válido para passthrough (bloque sin
/// comprimir de 8 bytes, content size presente, bloques
/// independientes, sin checksum) + 4 bytes de basura tras
/// el EndMark: el flasheo por passthrough manda el slice y
/// SOLO al final rechaza los bytes sobrantes ("trailing
/// bytes"). La inspección solo lee la cabecera, así que el
/// plan pasa y el fallo llega en el flasheo.
fn lz4_passthrough_frame_with_trailing_bytes() -> Vec<u8> {
    let content: [u8; 8] = *b"ABCDEFGH";
    let mut frame = vec![0x04, 0x22, 0x4D, 0x18];
    // FLG: versión 01, bloques independientes, content size
    // presente, sin checksum de contenido ni de bloque.
    frame.push(0x68);
    // BD: bloque máximo de 1 MiB.
    frame.push(0x60);
    frame.extend_from_slice(&8u64.to_le_bytes());
    frame.push(crate::samsung::odin::lz4_header_checksum(&frame[4..]));
    // Un bloque sin comprimir (bit alto del prefijo).
    let prefix = 8u32 | 0x8000_0000;
    frame.extend_from_slice(&prefix.to_le_bytes());
    frame.extend_from_slice(&content);
    // EndMark.
    frame.extend_from_slice(&0u32.to_le_bytes());
    // Basura tras el EndMark: 4 bytes sobrantes.
    frame.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
    frame
}

/// Respuestas exactas del transporte falso para un flasheo
/// por passthrough de un solo slice (tras las dos del
/// inicio): anuncio de total, 0x66/0x05, 0x66/0x06, ACK del
/// trozo y 0x66/0x07. Los comandos son 0x64 (sesión) y 0x66
/// (transmisión); el ACK de trozo es tipo 0x00, valor = índice.
fn passthrough_flash_replies() -> Vec<Vec<u8>> {
    vec![
        odin_response_8(0x64, (2 << 16) | 0x8000),
        odin_response_8(0x64, 0),
        odin_response_8(0x64, 0),
        odin_response_8(0x66, 0),
        odin_response_8(0x66, 0),
        odin_response_8(0x00, 0),
        odin_response_8(0x66, 0),
    ]
}

#[test]
fn flash_failed_mid_partition_reports_partial_write() {
    // Revisión Grok S4a, hallazgo 1: el error que cae en
    // report.failed debe avisar de posible escritura parcial.
    // El camino de passthrough no trae la nota interna del
    // lote S1+S2 (esa solo cubre crudo y LZ4 en host), así
    // que aquí la pone la nota a nivel de informe. El frame
    // trae basura tras el EndMark: el slice se manda y el
    // fallo llega al final, con la partición ya escrita.
    let frame = lz4_passthrough_frame_with_trailing_bytes();
    let tar = ustar_archive(&[("boot.img.lz4", &frame)]);
    let path = temp_file("s4a", "AP.tar.md5", &tar);
    let plan = inspect_firmware_file(FirmwareSlot::Ap, &path).expect("plan must inspect");
    let device_pit = pit_data(vec![pit_entry_sized("BOOT", 1, 100)]);
    let mapping = MappingPit {
        pit: device_pit,
        pit_bytes: None,
        pit_source: None,
    };
    // Sesión falsa (protocolo 2 + LZ4). Tarda ~3 s por la
    // pausa de inicio, como los demás tests con begin.
    let (mut session, _written, _dropped, _controls) =
        crate::samsung::odin::fake_transport::session_with_controls(
            vec![b"LOKE".to_vec()],
            passthrough_flash_replies(),
        );
    let plans = vec![(FirmwareSlot::Ap, path.clone(), Ok(plan))];
    let report = flash_firmware_slots_with_plans(
        &mut session,
        &mapping,
        &plans,
        false,
        false,
        &FlashSelection::default(),
        &mut |_| {},
    );
    let failed = report.failed.expect("flash must fail on trailing bytes");
    assert!(
        failed.contains("trailing bytes"),
        "failed must name the trailing bytes, got: {failed}"
    );
    assert!(
        failed.contains("one or more partitions may be partially written"),
        "failed must warn about a possible partial write, got: {failed}"
    );
    let _ = std::fs::remove_file(path);
}

/// Un mismo nombre de entrada en dos slots (BL y AP) solo se
/// flashea una vez por sesión: el segundo es un duplicado y se
/// salta (SharpOdinClient dedup por nombre en su programa de
/// ejemplo; aquí gana el primer slot, como el duplicado dentro
/// de un mismo tar).
#[test]
fn duplicate_entry_across_slots_flashed_once() {
    let image = b"BOOTDATA";
    let bl_tar = ustar_archive(&[("boot.img", image)]);
    let ap_tar = ustar_archive(&[("boot.img", image)]);
    let bl_path = temp_file("dup-slots", "BL.tar.md5", &bl_tar);
    let ap_path = temp_file("dup-slots", "AP.tar.md5", &ap_tar);
    let bl_plan = inspect_firmware_file(FirmwareSlot::Bl, &bl_path).expect("BL plan must inspect");
    let ap_plan = inspect_firmware_file(FirmwareSlot::Ap, &ap_path).expect("AP plan must inspect");
    let device_pit = pit_data(vec![pit_entry_sized("BOOT", 1, 100)]);
    let mapping = MappingPit {
        pit: device_pit,
        pit_bytes: None,
        pit_source: None,
    };
    // Respuestas para UN solo flasheo crudo (protocolo 2):
    // inicio, tamaño de trozo, total de sesión, 0x66/0x00,
    // 0x66/0x02, ACK del trozo y 0x66/0x03. Si el duplicado
    // se flasheara, el transporte falso se quedaría sin
    // respuestas y el informe traería el fallo.
    let replies = vec![
        odin_response_8(0x64, 2 << 16),
        odin_response_8(0x64, 0),
        odin_response_8(0x64, 0),
        odin_response_8(0x66, 0),
        odin_response_8(0x66, 0),
        odin_response_8(0x00, 0),
        odin_response_8(0x66, 0),
    ];
    let (mut session, _written, _dropped, _controls) =
        crate::samsung::odin::fake_transport::session_with_controls(
            vec![b"LOKE".to_vec()],
            replies,
        );
    let plans = vec![
        (FirmwareSlot::Bl, bl_path.clone(), Ok(bl_plan)),
        (FirmwareSlot::Ap, ap_path.clone(), Ok(ap_plan)),
    ];
    let report = flash_firmware_slots_with_plans(
        &mut session,
        &mapping,
        &plans,
        false,
        false,
        &FlashSelection::default(),
        &mut |_| {},
    );
    assert!(
        report.failed.is_none(),
        "flash must succeed, got: {:?}",
        report.failed
    );
    assert_eq!(
        report.flashed.len(),
        1,
        "same entry name in two slots must flash once"
    );
    assert_eq!(report.flashed[0].entry_name, "boot.img");
    let _ = std::fs::remove_file(bl_path);
    let _ = std::fs::remove_file(ap_path);
}

#[test]
fn read_firmware_entry_bytes_roundtrip() {
    let tar = ustar_archive(&[
        ("boot.img.lz4", b"fake-lz4-data"),
        ("system.img", b"fake-raw"),
    ]);
    let path = temp_file("j", "AP.tar.md5", &tar);
    assert_eq!(
        read_firmware_entry_bytes(&path, "boot.img.lz4").unwrap(),
        b"fake-lz4-data"
    );
    assert_eq!(
        read_firmware_entry_bytes(&path, "system.img").unwrap(),
        b"fake-raw"
    );
    assert!(read_firmware_entry_bytes(&path, "nope.img").is_err());
    let _ = std::fs::remove_file(path);
}

#[test]
fn read_firmware_entry_bytes_finds_pit_after_large_entry() {
    // El .pit NO es la primera entrada del CSC: va detrás de
    // una de 1 MiB. Con entries() se leería y descartaría el
    // MiB entero para llegar a él; con seek se salta.
    let big = vec![0xAAu8; 1024 * 1024];
    let pit = minimal_pit_bytes();
    let tar = ustar_archive(&[("super.img", big.as_slice()), ("A125U1.pit", &pit)]);
    let path = temp_file("pit-after-big", "CSC.tar.md5", &tar);
    assert_eq!(read_firmware_entry_bytes(&path, "A125U1.pit").unwrap(), pit);
    let _ = std::fs::remove_file(path);
}

#[test]
fn flash_report_display_lists_flashed_skipped_and_failure() {
    let mut report = FirmwareFlashReport::default();
    report.pit_flashed = Some("[CSC] A125U1.pit".to_string());
    report.flashed.push(FlashedEntry {
        slot: FirmwareSlot::Ap,
        partition: "BOOT".to_string(),
        entry_name: "boot.img.lz4".to_string(),
        source_file: "AP.tar.md5".to_string(),
        size_bytes: 100,
        compressed: true,
    });
    report.skipped.push(SkippedEntry {
        planned: planned(
            "unknown.img",
            "unknown",
            100,
            false,
            false,
            FirmwareSlot::Ap,
        ),
        reason: "no partition 'unknown' in the PIT".to_string(),
        unknown_partition: true,
    });
    let text = report.display();
    assert!(text.contains("A125U1.pit"));
    assert!(text.contains("boot.img.lz4 -> BOOT"));
    assert!(text.contains("unknown.img"));
    assert!(report.is_success());
    report.failed = Some("flash of system.img failed".to_string());
    assert!(!report.is_success());
    assert!(report.display().contains("FAILED"));
}

#[test]
fn slots_are_ordered_bl_ap_cp_csc_userdata() {
    let labels: Vec<&str> = FirmwareSlot::ALL.iter().map(|s| s.label()).collect();
    assert_eq!(labels, vec!["BL", "AP", "CP", "CSC", "USERDATA"]);
}

/// Los mensajes del flujo tar, en los dos idiomas, con las
/// líneas exactas que emitían la consola y la GUI antes de
/// la unificación (P1-1). Si cambia una línea visible hay
/// que cambiarla aquí también: el test es el registro.
#[test]
fn tar_flash_messages_render_both_languages() {
    use TarFlashLang::*;
    assert_eq!(
        TarFlashMsg::OpenFailed("boom".to_string()).render(English),
        "Could not open Download/Odin: boom"
    );
    assert_eq!(
        TarFlashMsg::OpenFailed("boom".to_string()).render(Spanish),
        "No se pudo abrir Download/Odin: boom"
    );
    assert_eq!(
        TarFlashMsg::PitDumpFailed("boom".to_string()).render(English),
        "Could not back up PIT file: boom"
    );
    assert_eq!(
        TarFlashMsg::PitDumpFailed("boom".to_string()).render(Spanish),
        "No se pudo respaldar el archivo PIT: boom"
    );
    assert_eq!(
        TarFlashMsg::WrongModelAbort("why".to_string()).render(English),
        "ABORTED: refusing to repartition: why — flash the firmware for this phone model instead."
    );
    assert_eq!(
        TarFlashMsg::WrongModelAbort("why".to_string()).render(Spanish),
        "ABORTADO: no se reparticiona: why — flashea el firmware de este modelo."
    );
    assert_eq!(
        TarFlashMsg::NothingToFlash { repartition: true }.render(English),
        "Nothing to flash: no entry has a partition in the PIT, and no .pit was found for the requested repartition."
    );
    assert_eq!(
        TarFlashMsg::NothingToFlash { repartition: false }.render(Spanish),
        "Nada que flashear: ninguna entrada tiene partición en el PIT."
    );
    assert_eq!(
        TarFlashMsg::EraseLine(true).render(English),
        "  Erase user data: YES — userdata erase (NandErase) will run at the end of the flash, even if neither CSC nor USERDATA is flashed"
    );
    assert_eq!(
        TarFlashMsg::EraseLine(false).render(Spanish),
        "  Borrar datos: NO"
    );
    assert_eq!(
        TarFlashMsg::RepartitionLine(true).render(English),
        "  Re-partition: YES — the .pit from the CSC file will be sent first (0x65), before the partitions"
    );
    assert_eq!(
        TarFlashMsg::RepartitionLine(false).render(Spanish),
        "  Repartición: NO"
    );
    assert_eq!(
        TarFlashMsg::RepartitionEntry("A125U1.pit".to_string()).render(English),
        "    A125U1.pit: REPARTITION — flashing the PIT wipes ALL data (the bootloader applies the new partition table and reformats)"
    );
    assert_eq!(
        TarFlashMsg::SkippedEntry {
            name: "x.img".to_string(),
            reason: "deselected by user".to_string(),
        }
        .render(Spanish),
        "    x.img: se salta (deselected by user)"
    );
    assert_eq!(
        TarFlashMsg::UnknownPartitionWarn {
            names: vec!["mystery.img".to_string(), "other.img".to_string()],
        }
        .render(English),
        "WARNING: no partition in the PIT for: mystery.img, other.img — skipping these images and flashing the rest."
    );
    assert_eq!(
        TarFlashMsg::UnknownPartitionWarn {
            names: vec!["mystery.img".to_string()],
        }
        .render(Spanish),
        "ATENCIÓN: sin partición en el PIT para: mystery.img — se saltan estas imágenes y se flashea el resto."
    );
    assert_eq!(
        TarFlashMsg::Md5Line(true).render(English),
        "  The md5 of .tar.md5 files was verified in this job before opening the Odin session."
    );
    assert_eq!(
        TarFlashMsg::Md5Line(false).render(Spanish),
        "  Los md5 de los .tar.md5 NO se verifican (solo se quita el trailer): verificarlos demora como en Odin 3."
    );
    assert_eq!(
        TarFlashMsg::NoBackup.render(English),
        "  Odin cannot read partition contents back: no backup of the original content, only the PIT was backed up."
    );
    assert_eq!(
        TarFlashMsg::NoBackup.render(Spanish),
        "  ATENCIÓN: en Odin no hay backup del contenido original (no hay comando de lectura verificado); solo se respaldó el PIT."
    );
    assert_eq!(
        TarFlashMsg::RepartitionWarning.render(English),
        "  WARNING: the plan includes repartition with the .pit: ALL DATA WILL BE WIPED."
    );
    assert_eq!(
        TarFlashMsg::RepartitionNoPit.render(Spanish),
        "  ATENCIÓN: pediste repartición pero no hay ningún .pit en el CSC: el flasheo seguirá SIN reparticionar."
    );
    assert_eq!(
        TarFlashMsg::UserdataWarning.render(English),
        "  WARNING: flashing USERDATA erases all user data (factory image)."
    );
    assert_eq!(
        TarFlashMsg::EraseWarning.render(Spanish),
        "  ATENCIÓN: con el borrado activado se ejecutará NandErase al final del flasheo (borra todos los datos), aunque no se flasheen CSC ni USERDATA."
    );
    assert_eq!(
        TarFlashMsg::CancelledTail.render(English),
        "Stopped by user: the flash was interrupted. The partitions listed above as flashed are already written; run the flash again for the rest (the partition selector lets you skip the ones already done)."
    );
    assert_eq!(
        TarFlashMsg::RebootSent.render(English),
        "Flash OK. Reboot order sent to the phone."
    );
    assert_eq!(
        TarFlashMsg::RebootFailed("boom".to_string()).render(Spanish),
        "Flasheo OK, pero falló la orden de reinicio: boom"
    );
    assert_eq!(
        TarFlashMsg::ManualReboot.render(English),
        "Flash OK. Reboot the phone by hand to apply the change."
    );
    assert_eq!(
        TarFlashMsg::NothingWritten.render(Spanish),
        "Flasheo OK: no se escribió nada (todo saltado)."
    );
}
