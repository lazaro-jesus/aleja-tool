// Tests del protocolo Odin (extraídos de samsung/odin.rs).
// Módulo hijo de odin: `use super::*` sigue viendo los ítems
// privados de odin/mod.rs y los re-exports de pit.rs y lz4.rs.

use super::super::transport::SerialTransport;
use super::fake_transport::FakeOdinTransport;
use super::opener::OdinOpener;
use super::pit::{save_pit_backup_to, serialize_pit, PIT_ENTRY_SIZE, PIT_HEADER_SIZE, PIT_MAGIC};
use super::*;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn odin_session_is_send() {
    // La sesión guardada viaja entre el hilo del job de
    // lectura y el del job de escritura (compartida en un
    // Arc<Mutex<...>>): OdinSession debe ser Send.
    fn assert_send<T: Send>() {}
    assert_send::<OdinSession>();
}

#[test]
fn odin_session_slot_is_send() {
    // El hueco viaja en un Arc entre el hilo de UI y los
    // hilos de los dos jobs: debe ser Send.
    fn assert_send<T: Send>() {}
    assert_send::<OdinSessionSlot>();
    assert_send::<std::sync::Arc<OdinSessionSlot>>();
}

/// Sesión falsa con handshake de protocolo 2 + LZ4 y las
/// respuestas exactas dadas (tras las dos del inicio).
/// Cada sesión tarda ~3 s por la pausa de inicio (como
/// los demás tests con begin_with_transport). Devuelve
/// la sesión, el búfer de lo escrito y el flag que se
/// pone a true al soltar el transporte.
fn fake_session_for_slot(
    exact_replies: Vec<Vec<u8>>,
) -> (
    OdinSession,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let mut replies = vec![
        odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
        odin_response(ODIN_CMD_SESSION, 0),
    ];
    replies.extend(exact_replies);
    super::fake_transport::session_with_replies(vec![b"LOKE".to_vec()], replies)
}

#[test]
fn slice_commit_data_carries_boot_update_at_int_data_7() {
    // El commit Unified (AP, protocolo 2) y el Legacy (CP,
    // protocolo 2) llevan el flag boot update en intData[7]
    // y dejan el resto igual: por defecto 0, 1 con
    // set_boot_update(true). Es el flag "Boot update" de
    // Freya/SharpOdinClient (Odin.cs SendAsync).
    let (mut session, _written, _dropped) = fake_session_for_slot(vec![]);
    let ap = super_entry();
    let commit = session.slice_commit_data(&ap, 1024, true);
    assert_eq!(commit, vec![0, 1024, 0, 1, 7, 1, 0, 0]);
    session.set_boot_update(true);
    assert_eq!(
        session.slice_commit_data(&ap, 1024, true),
        vec![0, 1024, 0, 1, 7, 1, 0, 1]
    );
    let mut cp = super_entry();
    cp.binary_type = 1;
    cp.partition_id = 9;
    assert_eq!(
        session.slice_commit_data(&cp, 512, false),
        vec![1, 512, 1, 1, 0, 0, 9, 1]
    );
    session.set_boot_update(false);
    assert_eq!(
        session.slice_commit_data(&cp, 512, false),
        vec![1, 512, 1, 1, 0, 0, 9, 0]
    );
}

#[test]
fn slot_take_returns_stored_session_and_empties() {
    let slot = OdinSessionSlot::new();
    assert!(slot.take().is_none());
    let (session, _written, dropped) = fake_session_for_slot(vec![]);
    slot.store(session);
    let taken = slot.take().expect("stored session must come back");
    assert_eq!(taken.protocol_version, 2);
    assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));
    assert!(slot.take().is_none());
    drop(taken);
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn slot_store_replaces_and_drops_previous() {
    // Guardar otra sesión descarta la anterior (drop: el
    // puerto se cierra), nunca quedan dos guardadas.
    let slot = OdinSessionSlot::new();
    let (first, _written_first, dropped_first) = fake_session_for_slot(vec![]);
    let (second, _written_second, dropped_second) = fake_session_for_slot(vec![]);
    slot.store(first);
    slot.store(second);
    assert!(dropped_first.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!dropped_second.load(std::sync::atomic::Ordering::SeqCst));
    assert!(slot.take().is_some());
}

#[test]
fn slot_discard_drops_stored_session() {
    let slot = OdinSessionSlot::new();
    assert!(!slot.discard());
    let (session, _written, dropped) = fake_session_for_slot(vec![]);
    slot.store(session);
    assert!(slot.discard());
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!slot.discard());
}

#[test]
fn slot_take_or_open_uses_kept_session_without_opening() {
    // El contador de aperturas NO crece si hay sesión
    // guardada: el job de escritura no abre una nueva.
    let slot = OdinSessionSlot::new();
    let (session, _written, _dropped) = fake_session_for_slot(vec![]);
    slot.store(session);
    let opens = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let opens_probe = std::sync::Arc::clone(&opens);
    let (taken, kept) = slot
        .take_or_open(|| {
            opens_probe.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err::<OdinSession, ChannelError>(ChannelError::Protocol(
                "must not open when a session is kept".to_string(),
            ))
        })
        .expect("kept session must be returned");
    assert!(kept);
    assert_eq!(taken.protocol_version, 2);
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(slot.take().is_none());
}

#[test]
fn slot_take_or_open_opens_only_when_empty() {
    // Sin sesión guardada, el fallback SÍ abre (aquí, el
    // abridor de prueba que devuelve una sesión falsa).
    let slot = OdinSessionSlot::new();
    let opens = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let opens_probe = std::sync::Arc::clone(&opens);
    let (opened, kept) = slot
        .take_or_open(|| {
            opens_probe.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (session, _written, _dropped) = fake_session_for_slot(vec![]);
            Ok(session)
        })
        .expect("opener session must be returned");
    assert!(!kept);
    assert_eq!(opened.protocol_version, 2);
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Y si el abridor falla, el error sube tal cual.
    let failed: Result<(OdinSession, bool), ChannelError> =
        slot.take_or_open(|| Err(ChannelError::Protocol("no device".to_string())));
    assert!(failed.is_err());
}

/// Lee el búfer compartido de un transporte falso (copia):
/// con Mutex no se puede mantener el guarda mientras se
/// vuelve a bloquear, así que los tests trabajan con la copia.
fn written_bytes(written: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<u8> {
    written
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn pit_with_partition_fields(device_type: u32, block_size: u32, block_count: u32) -> Vec<u8> {
    let mut pit = vec![0; PIT_HEADER_SIZE + PIT_ENTRY_SIZE];
    pit[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
    pit[4..8].copy_from_slice(&1u32.to_le_bytes());

    let entry = &mut pit[PIT_HEADER_SIZE..];
    entry[4..8].copy_from_slice(&device_type.to_le_bytes());
    entry[8..12].copy_from_slice(&1u32.to_le_bytes());
    entry[20..24].copy_from_slice(&block_size.to_le_bytes());
    entry[24..28].copy_from_slice(&block_count.to_le_bytes());
    entry[36..41].copy_from_slice(b"cache");
    pit
}

#[test]
fn pit_backup_preserves_the_original_bytes() {
    let bytes = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8);
    let pit = parse_pit(&bytes).unwrap();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("aleja-pit-backup-{}-{nonce}", std::process::id()));

    let backup_path = save_pit_backup_to(&directory, &pit).unwrap();
    assert_eq!(fs::read(&backup_path).unwrap(), bytes);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn parse_pit_capacity_uses_block_count_not_offset() {
    let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 49_152, 131_072);
    let parsed = parse_pit(&pit).unwrap();
    let capacity = 67_108_864u64;

    assert_eq!(
        partition_capacity(&parsed.entries[0]).unwrap(),
        Some(capacity)
    );
    assert!(check_flash_bounds(&parsed.entries[0], capacity).is_ok());
}

#[test]
fn parse_pit_rejects_short_and_truncated_buffers() {
    // Vacío, cabecera a medias y cabecera sin entradas: error,
    // no pánico (los datos vienen del equipo).
    assert!(parse_pit(&[]).is_err());
    assert!(parse_pit(&[0x76, 0x98, 0x34, 0x12]).is_err());
    let mut header_only = vec![0; PIT_HEADER_SIZE];
    header_only[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
    header_only[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert!(parse_pit(&header_only).is_err());
    // Una entrada truncada a la mitad también es error.
    let full = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8);
    assert!(parse_pit(&full[..PIT_HEADER_SIZE + PIT_ENTRY_SIZE / 2]).is_err());
    // Y el PIT completo sigue valiendo.
    assert!(parse_pit(&full).is_ok());
}

#[test]
fn odin_response_parse_rejects_wrong_size() {
    // 8 bytes exactos o error, no pánico.
    assert!(OdinResponse::parse(&[]).is_err());
    assert!(OdinResponse::parse(&[0; 7]).is_err());
    assert!(OdinResponse::parse(&[0; 9]).is_err());
    let parsed = OdinResponse::parse(&[0x01, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]).unwrap();
    assert_eq!(parsed.response_type, 1);
    assert_eq!(parsed.value, 0xffff_ffff);
}

#[test]
fn partition_capacity_accepts_zero_start_offset() {
    let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8);
    let parsed = parse_pit(&pit).unwrap();

    assert_eq!(partition_capacity(&parsed.entries[0]).unwrap(), Some(4_096));
}

#[test]
fn parse_pit_accepts_large_mmc_partition_capacity() {
    // Valores de la partición super del PIT SM-A137F compartido:
    // block_size es el offset, block_count son sectores de 512 bytes.
    let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 1_343_488, 12_533_760);
    let parsed = parse_pit(&pit).unwrap();
    let capacity = 6_417_285_120u64;

    assert!(capacity > u32::MAX as u64);
    assert_eq!(
        partition_capacity(&parsed.entries[0]).unwrap(),
        Some(capacity)
    );
    assert!(check_flash_bounds(&parsed.entries[0], capacity).is_ok());
}

#[test]
fn parse_pit_uses_ufs_block_size_for_capacity() {
    // Los PIT A156U/A165M usan device_type 8 y 1/8 de los bloques
    // que los PIT MMC muestran para particiones del mismo tamaño.
    let pit = pit_with_partition_fields(PIT_DEVICE_TYPE_UFS, 6_144, 16_384);
    let parsed = parse_pit(&pit).unwrap();

    assert_eq!(
        partition_capacity(&parsed.entries[0]).unwrap(),
        Some(67_108_864)
    );
}

/// PIT sintético de 3 entradas (persistent, frp, userdata) con
/// direcciones INVENTADAS: nada de aquí viene de ningún equipo
/// real. La cabecera y los campos obsoletos llevan valores
/// centinela para comprobar que la serialización los preserva.
fn synthetic_pit_bytes() -> Vec<u8> {
    let mut pit = vec![0; PIT_HEADER_SIZE + 3 * PIT_ENTRY_SIZE];
    pit[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
    pit[4..8].copy_from_slice(&3u32.to_le_bytes());
    pit[8..16].copy_from_slice(b"comtar2\0");
    pit[16..24].copy_from_slice(b"cpublid\0");
    pit[24..26].copy_from_slice(&7u16.to_le_bytes());
    // (nombre, id, bloque inicial, nº de bloques, flash filename)
    let entries = [
        ("persistent", 1u32, 2000u32, 128u32, "persistent.bin"),
        ("frp", 2u32, 3000u32, 256u32, "frp.bin"),
        ("userdata", 3u32, 1000u32, 500u32, "userdata.bin"),
    ];
    for (i, (name, id, start, count, flash)) in entries.iter().enumerate() {
        let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
        let e = &mut pit[base..base + PIT_ENTRY_SIZE];
        e[0..4].copy_from_slice(&0u32.to_le_bytes());
        e[4..8].copy_from_slice(&PIT_DEVICE_TYPE_MMC.to_le_bytes());
        e[8..12].copy_from_slice(&id.to_le_bytes());
        e[12..16].copy_from_slice(&0x0000_0001u32.to_le_bytes());
        e[16..20].copy_from_slice(&0x0000_0002u32.to_le_bytes());
        e[20..24].copy_from_slice(&start.to_le_bytes());
        e[24..28].copy_from_slice(&count.to_le_bytes());
        // Campos obsoletos no parseados: deben sobrevivir intactos.
        e[28..32].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        e[32..36].copy_from_slice(&0x5566_7788u32.to_le_bytes());
        e[36..36 + name.len()].copy_from_slice(name.as_bytes());
        e[68..68 + flash.len()].copy_from_slice(flash.as_bytes());
        e[100..104].copy_from_slice(b"fota");
    }
    pit
}

#[test]
fn serialize_pit_round_trip_is_byte_identical() {
    let bytes = synthetic_pit_bytes();
    let pit = parse_pit(&bytes).unwrap();

    assert_eq!(serialize_pit(&pit).unwrap(), bytes);
}

#[test]
fn serialize_pit_changes_only_the_modified_block_fields() {
    // Alias de userdata a los bloques de persistent: solo
    // block_size y block_count de esa entrada cambian.
    let bytes = synthetic_pit_bytes();
    let mut pit = parse_pit(&bytes).unwrap();
    let userdata = pit
        .entries
        .iter_mut()
        .find(|entry| entry.name == "userdata")
        .unwrap();
    userdata.block_size = 2000;
    userdata.block_count = 128;

    let out = serialize_pit(&pit).unwrap();
    assert_eq!(out.len(), bytes.len());
    let base = PIT_HEADER_SIZE + 2 * PIT_ENTRY_SIZE;
    assert_eq!(
        &out[base + 20..base + 24],
        &2000u32.to_le_bytes(),
        "block_size must hold the new start block"
    );
    assert_eq!(
        &out[base + 24..base + 28],
        &128u32.to_le_bytes(),
        "block_count must hold the new block count"
    );
    let diffs: Vec<usize> = bytes
        .iter()
        .zip(out.iter())
        .enumerate()
        .filter_map(|(i, (a, b))| if a != b { Some(i) } else { None })
        .collect();
    assert!(
        !diffs.is_empty(),
        "the modified fields must actually change bytes"
    );
    assert!(
        diffs.iter().all(|i| (base + 20..base + 28).contains(i)),
        "only the 8 block bytes of userdata may change, got {diffs:?}"
    );
}

#[test]
fn serialize_pit_rejects_truncated_raw() {
    let bytes = synthetic_pit_bytes();
    let mut pit = parse_pit(&bytes).unwrap();
    // raw con hueco solo para 1 entrada, pero 3 parseadas.
    pit.raw.truncate(PIT_HEADER_SIZE + PIT_ENTRY_SIZE);
    assert!(serialize_pit(&pit).is_err());
    // raw vacío también es error, no pánico.
    pit.raw.clear();
    assert!(serialize_pit(&pit).is_err());
}

#[test]
fn serialize_pit_rejects_header_count_mismatch() {
    let bytes = synthetic_pit_bytes();
    let mut pit = parse_pit(&bytes).unwrap();
    pit.raw[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert!(serialize_pit(&pit).is_err());
}

#[test]
fn serialize_pit_rejects_empty_entries() {
    let empty = PitData {
        raw: vec![0; PIT_HEADER_SIZE],
        entries: vec![],
    };
    assert!(serialize_pit(&empty).is_err());
}

#[test]
fn erase_userdata_request_box() {
    // El borrado es 0x64/0x07 sin intData: caja de 1024
    // bytes con id y subcomando en little-endian y el resto
    // a cero. Verificado en samloader-rs (NandErase, magic
    // 7) y libmjolnir (EraseUserdata = 7, Session = 0x64).
    let request = build_request_box(ODIN_CMD_SESSION, ODIN_SESSION_ERASE_USERDATA, &[]);
    assert_eq!(request.len(), ODIN_REQUEST_SIZE);
    assert_eq!(u32::from_le_bytes(request[0..4].try_into().unwrap()), 0x64);
    assert_eq!(u32::from_le_bytes(request[4..8].try_into().unwrap()), 0x07);
    assert!(request[8..].iter().all(|byte| *byte == 0));
}

#[test]
fn erase_userdata_subcommand_is_seven() {
    assert_eq!(ODIN_SESSION_ERASE_USERDATA, 0x07);
    assert_eq!(ODIN_CMD_SESSION, 0x64);
}

#[test]
fn finish_to_download_ends_session_and_requests_download_reboot() {
    let (mut session, written) = fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
    session.finish_to_download().unwrap();

    let bytes = written_bytes(&written);
    assert_eq!(written_box(&bytes, 2), (ODIN_CMD_CLOSE, 0x00));
    assert_eq!(written_box(&bytes, 3), (ODIN_CMD_CLOSE, 0x02));
}

/// Caja de comando en `written` en el índice `n` (tras la
/// sonda "DVIF" de 4 bytes y el "ODIN" inicial de 4 bytes):
/// devuelve (id, subcomando).
fn written_box(bytes: &[u8], n: usize) -> (u32, u32) {
    let base = 8 + n * ODIN_REQUEST_SIZE;
    let id = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
    let sub = u32::from_le_bytes(bytes[base + 4..base + 8].try_into().unwrap());
    (id, sub)
}

/// Sesión falsa con handshake de protocolo 2 + LZ4 (como
/// begin_with_transport_handshake_proto2): consume las dos
/// respuestas del inicio y deja `exact_replies` para el
/// resto. Devuelve la sesión y el búfer de lo escrito.
fn fake_session_with_replies(
    exact_replies: Vec<Vec<u8>>,
) -> (OdinSession, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
    let mut replies = vec![
        odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
        odin_response(ODIN_CMD_SESSION, 0),
    ];
    replies.extend(exact_replies);
    let (session, written, _) =
        super::fake_transport::session_with_replies(vec![b"LOKE".to_vec()], replies);
    (session, written)
}

/// Entrada PIT sintética para los tests de flasheo: AP,
/// sin límite de capacidad (device_type FAT no da
/// capacidad en partition_capacity), nombre SUPER.
fn super_entry() -> PitEntry {
    PitEntry {
        binary_type: 0,
        device_type: 1,
        partition_id: 7,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: 100,
        name: "SUPER".to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    }
}

/// Respuestas exactas que consume un flash() de 300 B en
/// protocolo 2 (1 slice, 1 trozo de 1 MiB): set_total,
/// 0x66/0x00, 0x66/0x02, ACK del trozo 0, 0x66/0x03.
fn flash_300b_replies() -> Vec<Vec<u8>> {
    vec![
        odin_response(ODIN_CMD_SESSION, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
    ]
}

/// PIT de 9 entradas (28 + 9*132 = 1216 bytes) para los
/// tests de send_pit.
fn nine_entry_pit() -> Vec<u8> {
    let mut pit = vec![0u8; 28 + 9 * 132];
    pit[0..4].copy_from_slice(&0x1234_9876u32.to_le_bytes());
    pit[4..8].copy_from_slice(&9u32.to_le_bytes());
    for i in 0..9 {
        let base = 28 + i * 132;
        pit[base + 8..base + 12].copy_from_slice(&(i as u32 + 1).to_le_bytes());
        let name = format!("P{i}");
        pit[base + 36..base + 36 + name.len()].copy_from_slice(name.as_bytes());
    }
    pit
}

#[test]
fn send_pit_uses_odin4_subcommands_not_dump_ones() {
    // La subida del PIT usa 0x65/0x01 con el tamaño y 0x65/0x02
    // con el tamaño (odin4 odin_send_pit). La versión anterior
    // mandaba 0x02 / 0x03 (copiado del volcado: 0x01 tamaño /
    // 0x02 bloque / 0x03 fin) y el A115F lo rechazó en hardware
    // (2026-11-23): LOKE error en 0x65/0x03 y "SECURE CHECK
    // FAIL : PIT" en pantalla, sin escribir nada.
    // PIT de 9 entradas (28 + 9*132 = 1216 bytes): más de
    // 1024, para fijar que un PIT mayor que el trozo viejo
    // va en UN SOLO write (odin4-exacto) y el ACK se lee
    // una sola vez al final.
    let pit = nine_entry_pit();
    let size = pit.len() as u32;
    // La respuesta a 0x65/0x01 es 12.288 (el tamaño del PIT
    // actual del A115F, observado en hardware 2026-11-23),
    // no 0: el paso debe aceptarla (odin_fail_check), no
    // exigir 0 como request_ok.
    let replies = vec![
        odin_response(ODIN_CMD_PIT, 0),
        odin_response(ODIN_CMD_PIT, 12288),
        odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
        odin_response(ODIN_CMD_PIT, 0),
    ];
    let (mut session, written) = fake_session_with_replies(replies);
    session.send_pit(&pit).expect("fake send_pit must succeed");
    let bytes = written_bytes(&written);
    // Cajas 0-1: inicio de sesión (0x64/0x00, 0x64/0x05).
    assert_eq!(written_box(&bytes, 2), (ODIN_CMD_PIT, 0x00));
    assert_eq!(written_box(&bytes, 3), (ODIN_CMD_PIT, 0x01));
    assert_eq!(written_int_data(&bytes, 3, 0), size);
    // Datos en bruto tras la caja 3, y caja final 0x65/0x02.
    let data_at = 8 + 4 * ODIN_REQUEST_SIZE;
    assert_eq!(&bytes[data_at..data_at + pit.len()], pit.as_slice());
    let end_at = data_at + pit.len();
    assert_eq!(box_at(&bytes, end_at), (ODIN_CMD_PIT, 0x02));
    assert_eq!(int_data_at(&bytes, end_at, 0), size);
}

#[test]
fn send_pit_error_names_the_failing_step() {
    // El reintento 2026-11-24 04:04 UTC falló con "short
    // read: got 0 of 8 bytes" sin decir en qué paso de
    // send_pit se quedó mudo el teléfono. Cada paso lleva
    // su nombre en el error: aquí se acaban las respuestas
    // tras 0x65/0x01, así que el fallo debe decir
    // "send_pit data ACK".
    let pit = nine_entry_pit();
    let replies = vec![
        odin_response(ODIN_CMD_PIT, 0),
        odin_response(ODIN_CMD_PIT, 12288),
    ];
    let (mut session, _written) = fake_session_with_replies(replies);
    let error = session
        .send_pit(&pit)
        .expect_err("send_pit must fail without an ACK reply");
    assert!(
        error.to_string().contains("send_pit data ACK"),
        "error must name the step, got: {error}"
    );
}

#[test]
fn send_pit_error_names_first_step_when_no_reply() {
    // Sin respuestas: el fallo debe decir "send_pit 0x65/0x00".
    let pit = nine_entry_pit();
    let (mut session, _written) = fake_session_with_replies(vec![]);
    let error = session
        .send_pit(&pit)
        .expect_err("send_pit must fail without any PIT reply");
    assert!(
        error.to_string().contains("send_pit 0x65/0x00"),
        "error must name the step, got: {error}"
    );
}

#[test]
fn send_pit_error_names_final_step_when_no_reply() {
    // Respuestas hasta el ACK: el fallo debe decir
    // "send_pit 0x65/0x02 (PitSendComplete)".
    let pit = nine_entry_pit();
    let replies = vec![
        odin_response(ODIN_CMD_PIT, 0),
        odin_response(ODIN_CMD_PIT, 12288),
        odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
    ];
    let (mut session, _written) = fake_session_with_replies(replies);
    let error = session
        .send_pit(&pit)
        .expect_err("send_pit must fail without a PitSendComplete reply");
    assert!(
        error.to_string().contains("send_pit 0x65/0x02"),
        "error must name the step, got: {error}"
    );
}

#[test]
fn flash_progress_reports_partition_and_overall() {
    // Un flasheo pequeño (300 B, 1 slice, 1 trozo): el
    // callback ve la partición, llega al 100% y el total
    // general coincide con el del plan.
    let data = vec![0xABu8; 300];
    let (mut session, _written) = fake_session_with_replies(flash_300b_replies());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_for_callback = std::sync::Arc::clone(&seen);
    let callback: FlashProgressCallback = std::sync::Arc::new(move |snapshot: &FlashProgress| {
        if let Ok(mut guard) = seen_for_callback.lock() {
            guard.push(snapshot.clone());
        }
    });
    session.set_flash_progress(callback, data.len() as u64, 1);
    session
        .flash(&super_entry(), &data)
        .expect("fake flash must succeed");
    let seen = seen.lock().expect("progress snapshots");
    assert!(!seen.is_empty(), "the callback must fire during the flash");
    let last = seen.last().expect("at least one snapshot");
    assert_eq!(last.partition, "SUPER");
    assert_eq!(last.partition_done_bytes, 300);
    assert_eq!(last.partition_total_bytes, 300);
    assert_eq!(last.overall_done_bytes, 300);
    assert_eq!(last.overall_total_bytes, 300);
    assert_eq!(last.partitions_done, 1);
    assert_eq!(last.partitions_total, 1);
    assert!((last.partition_fraction() - 1.0).abs() < f32::EPSILON);
    assert!((last.overall_fraction() - 1.0).abs() < f32::EPSILON);
}

#[test]
fn progress_callback_dedups_and_steps() {
    // Constructor compartido, modo consola (paso 10, solo
    // partición, sin registrar el primer trozo de una
    // partición nueva): por debajo del paso no hay línea,
    // el mismo snapshot no se repite, el 100% sale una
    // sola vez aunque finish_partition lo re-emita, y el
    // 100% también sale una vez cuando el último trozo
    // quedó por debajo del 100% (97% -> 100%).
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_lines = std::sync::Arc::clone(&lines);
    let callback = progress_callback(ProgressCallbackConfig {
        step_percent: 10,
        show_overall: false,
        log_on_partition_change: false,
        sink: std::sync::Arc::new(move |line: &str| {
            if let Ok(mut guard) = sink_lines.lock() {
                guard.push(line.to_string());
            }
        }),
        progress_state: None,
    });
    let mut snap = FlashProgress {
        partition: "BOOT".to_string(),
        partition_total_bytes: 100,
        ..Default::default()
    };
    snap.partition_done_bytes = 5; // 5% < 10: nada.
    callback(&snap);
    callback(&snap); // mismo snapshot: nada.
    snap.partition_done_bytes = 10; // 10%: una línea.
    callback(&snap);
    callback(&snap); // duplicado: nada.
    snap.partition_done_bytes = 97; // 97%: una línea.
    callback(&snap);
    snap.partition_done_bytes = 100; // 100%: una línea.
    callback(&snap);
    callback(&snap); // 100% repetido: nada.
    let lines = lines.lock().expect("progress lines");
    assert_eq!(lines.len(), 3);
    assert!(lines[0].contains("BOOT") && lines[0].contains("(10%)"));
    assert!(lines[1].contains("BOOT") && lines[1].contains("(97%)"));
    assert!(lines[2].contains("BOOT") && lines[2].contains("(100%)"));
    // show_overall: false: ninguna línea lleva el total.
    assert!(lines.iter().all(|line| !line.contains("total")));
}

#[test]
fn progress_callback_does_not_log_new_partition_first_chunk_when_disabled() {
    // Modo consola (log_on_partition_change: false): el
    // primer snapshot de una partición nueva no se
    // registra si el paso no avanzó, ni siquiera al
    // cambiar de partición.
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_lines = std::sync::Arc::clone(&lines);
    let callback = progress_callback(ProgressCallbackConfig {
        step_percent: 10,
        show_overall: false,
        log_on_partition_change: false,
        sink: std::sync::Arc::new(move |line: &str| {
            if let Ok(mut guard) = sink_lines.lock() {
                guard.push(line.to_string());
            }
        }),
        progress_state: None,
    });
    let mut snap = FlashProgress {
        partition: "BOOT".to_string(),
        partition_total_bytes: 100,
        ..Default::default()
    };
    snap.partition_done_bytes = 5; // 5% < 10: nada.
    callback(&snap);
    snap.partition = "SUPER".to_string(); // Cambio de partición...
    snap.partition_done_bytes = 3; // ...al 3%: tampoco nada.
    callback(&snap);
    snap.partition_done_bytes = 10; // 10%: una línea.
    callback(&snap);
    let lines = lines.lock().expect("progress lines");
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("SUPER") && lines[0].contains("(10%)"));
}

#[test]
fn progress_callback_logs_first_chunk_of_new_partition_when_configured() {
    // Modo GUI (paso 5, total general, primer trozo de
    // partición nueva): el primer snapshot se registra
    // aunque quede por debajo del paso, y el estado
    // compartido se actualiza en cada snapshot.
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_lines = std::sync::Arc::clone(&lines);
    let state = std::sync::Arc::new(std::sync::Mutex::new(FlashProgress::default()));
    let callback = progress_callback(ProgressCallbackConfig {
        step_percent: 5,
        show_overall: true,
        log_on_partition_change: true,
        sink: std::sync::Arc::new(move |line: &str| {
            if let Ok(mut guard) = sink_lines.lock() {
                guard.push(line.to_string());
            }
        }),
        progress_state: Some(std::sync::Arc::clone(&state)),
    });
    let snap = FlashProgress {
        partition: "BOOT".to_string(),
        partition_done_bytes: 1,
        partition_total_bytes: 100,
        overall_done_bytes: 1,
        overall_total_bytes: 200,
        ..Default::default()
    };
    callback(&snap);
    let lines = lines.lock().expect("progress lines");
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("total"));
    assert_eq!(state.lock().expect("progress state").partition, "BOOT");
}

#[test]
fn announce_session_total_sent_once_not_per_partition() {
    // Total de sesión anunciado una sola vez (0x64/0x02 con
    // el total del plan) y no re-anunciado en cada partición:
    // la barra del teléfono sigue el flasheo completo
    // (log 2026-11-23 20:40 EST; odin4 arregló el mismo bug
    // en su PR #20). Dos flasheos de 300 B con total 10 000:
    // una sola caja 0x64/0x02, con el total de sesión.
    let mut replies = vec![odin_response(ODIN_CMD_SESSION, 0)];
    // Con el total ya anunciado, flash() no llama a
    // set_total: cada flasheo consume 4 respuestas, no 5
    // (sin la SESSION inicial de flash_300b_replies, que
    // era la respuesta al set_total interno de flash).
    let mut announced_flash_replies = flash_300b_replies();
    announced_flash_replies.remove(0);
    replies.extend(announced_flash_replies.clone());
    replies.extend(announced_flash_replies);
    let (mut session, written) = fake_session_with_replies(replies);
    session
        .announce_session_total_bytes(10_000)
        .expect("announce must succeed");
    session
        .announce_session_total_bytes(10_000)
        .expect("re-announcing the same total is a no-op");
    let data = vec![0xABu8; 300];
    session
        .flash(&super_entry(), &data)
        .expect("flash 1 must succeed");
    session
        .flash(&super_entry(), &data)
        .expect("flash 2 must succeed");
    let bytes = written_bytes(&written);
    // "DVIF" + "ODIN" + inicio (2 cajas) + anuncio (1 caja) + 2
    // flasheos (0x66/0x00, 0x66/0x02, trozo de 1 MiB,
    // 0x66/0x03 cada uno): 9 cajas + 2 MiB de datos.
    assert_eq!(bytes.len(), 8 + 9 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
    // La única caja 0x64/0x02 es el anuncio, con el total
    // de sesión (10 000), no el tamaño de la partición.
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    assert_eq!(written_int_data(&bytes, 2, 0), 10_000);
    assert_eq!(written_int_data(&bytes, 2, 1), 0);
    // Primer flasheo: 0x66/0x00 directo, sin 0x64/0x02.
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
    assert_eq!(written_box(&bytes, 4), (0x66, 0x02));
    // Segundo flasheo: 0x66/0x00 directo, sin 0x64/0x02.
    let second = 8 + 6 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, second), (0x66, 0x00));
    assert_eq!(box_at(&bytes, second + ODIN_REQUEST_SIZE), (0x66, 0x02));
}

#[test]
fn announce_session_total_zero_is_noop() {
    // Un total 0 no se anuncia: no hay nada que flashear.
    let (mut session, written) = fake_session_with_replies(vec![]);
    session
        .announce_session_total_bytes(0)
        .expect("zero total is a no-op");
    let bytes = written_bytes(&written);
    // Solo el inicio: "DVIF" + "ODIN" + 2 cajas, sin 0x64/0x02.
    assert_eq!(bytes.len(), 8 + 2 * ODIN_REQUEST_SIZE);
}

#[test]
fn finish_with_reboot_closes_then_reboots_in_order() {
    // finish(true): primero el cierre (0x67/0x00) y luego
    // el reinicio (0x67/0x01), en ese orden. El éxito solo
    // dice que la orden se envió, no que el teléfono reinició.
    let (mut session, written) = fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
    session.finish(true).expect("finish must succeed");
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2 cajas) + cierre + reinicio.
    assert_eq!(bytes.len(), 8 + 4 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
    assert_eq!(written_box(&bytes, 3), (0x67, 0x01));
}

#[test]
fn finish_with_reboot_skips_reboot_when_close_fails() {
    // Si el cierre (0x67/0x00) falla (ack no cero), NO se
    // envía el reinicio y el error del cierre se propaga
    // (bug real: finish() lo enviaba igual).
    let (mut session, written) = fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 1)]);
    let result = session.finish(true);
    assert!(result.is_err(), "a failed close must fail finish");
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2 cajas) + cierre: sin 0x67/0x01.
    assert_eq!(bytes.len(), 8 + 3 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
}

#[test]
fn finish_without_reboot_sends_close_only() {
    // finish(false): solo el cierre, sin reinicio.
    let (mut session, written) = fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
    session.finish(false).expect("finish must succeed");
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 3 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
}

#[test]
fn flash_stops_on_cancel_before_first_chunk() {
    // Stop durante un flasheo: el primer trozo ya no se
    // escribe y el error es Cancelled, no un fallo de
    // transporte (log 2026-11-23 13:15 UTC: 10 Stop sin
    // efecto durante el super).
    crate::core::cancel::clear_cancel();
    let data = vec![0xABu8; 300];
    let (mut session, _written) = fake_session_with_replies(flash_300b_replies());
    crate::core::cancel::request_cancel();
    let result = session.flash(&super_entry(), &data);
    // Limpiar el flag ANTES de afirmar: es global y un
    // test que lo deja puesto envenena los demás.
    crate::core::cancel::clear_cancel();
    assert!(
        matches!(result, Err(ChannelError::Cancelled)),
        "expected Cancelled, got {result:?}"
    );
}

#[test]
fn flash_progress_fractions_handle_zero_total() {
    let empty = FlashProgress::default();
    assert_eq!(empty.partition_fraction(), 0.0);
    assert_eq!(empty.overall_fraction(), 0.0);
    let over = FlashProgress {
        partition_done_bytes: 150,
        partition_total_bytes: 100,
        overall_done_bytes: 300,
        overall_total_bytes: 200,
        ..FlashProgress::default()
    };
    assert_eq!(over.partition_fraction(), 1.0);
    assert_eq!(over.overall_fraction(), 1.0);
}

#[test]
fn flash_progress_snapshot_never_exceeds_total() {
    // written_done por encima del total (fichero cambiado
    // entre el plan y el flasheo): el display se satura en
    // el total, la barra nunca pasa del 100%. Y con
    // written_total 0 no hay división por cero.
    let mut tracker = FlashProgressTracker {
        callback: std::sync::Arc::new(|_| {}),
        overall_total_bytes: 50,
        partitions_total: 1,
        completed_bytes: 0,
        partitions_done: 0,
        partition: "SUPER".to_string(),
        written_total: 100,
        written_done: 0,
        display_total: 50,
        current_partition_finished: false,
    };
    tracker.add_written(200);
    let snapshot = tracker.snapshot();
    assert_eq!(snapshot.partition_done_bytes, 50);
    assert_eq!(snapshot.overall_done_bytes, 50);
    assert_eq!(snapshot.partition_fraction(), 1.0);
    assert_eq!(snapshot.overall_fraction(), 1.0);
    let zero = FlashProgressTracker {
        callback: std::sync::Arc::new(|_| {}),
        overall_total_bytes: 0,
        partitions_total: 1,
        completed_bytes: 0,
        partitions_done: 0,
        partition: "X".to_string(),
        written_total: 0,
        written_done: 0,
        display_total: 0,
        current_partition_finished: false,
    };
    assert_eq!(zero.snapshot().partition_done_bytes, 0);
    assert_eq!(zero.snapshot().overall_done_bytes, 0);
}

#[test]
fn flash_progress_overall_never_dips_after_finish_partition() {
    // Regresión del bache 2026-11-23 (log del A115F): al
    // terminar el super el total general llegaba al 100%
    // (la partición terminada se sumaba dos veces) y al
    // empezar vbmeta bajaba al 96%. El total general nunca
    // baja: tras terminar una partición vale exactamente
    // lo completado, y la partición terminada sigue al
    // 100% en pantalla.
    let mut tracker = FlashProgressTracker {
        callback: std::sync::Arc::new(|_| {}),
        overall_total_bytes: 400,
        partitions_total: 2,
        completed_bytes: 0,
        partitions_done: 0,
        partition: String::new(),
        written_total: 0,
        written_done: 0,
        display_total: 0,
        current_partition_finished: false,
    };
    tracker.begin_partition("A", 100, 100);
    tracker.add_written(100);
    assert_eq!(tracker.snapshot().overall_done_bytes, 100);
    tracker.finish_partition();
    let after_finish = tracker.snapshot();
    assert_eq!(after_finish.overall_done_bytes, 100);
    assert_eq!(after_finish.partition_done_bytes, 100);
    assert_eq!(after_finish.partitions_done, 1);
    tracker.begin_partition("B", 300, 300);
    assert_eq!(tracker.snapshot().overall_done_bytes, 100);
    tracker.add_written(150);
    assert_eq!(tracker.snapshot().overall_done_bytes, 250);
    tracker.add_written(150);
    assert_eq!(tracker.snapshot().overall_done_bytes, 400);
    tracker.finish_partition();
    let done = tracker.snapshot();
    assert_eq!(done.overall_done_bytes, 400);
    assert_eq!(done.partition_done_bytes, 300);
    assert_eq!(done.partitions_done, 2);
}

#[test]
fn dump_pit_respects_cancel_before_first_block() {
    // Stop antes del volcado del PIT: no se lee ningún
    // bloque del teléfono (Gemini tanda 8).
    crate::core::cancel::clear_cancel();
    let (mut session, _written) = fake_session_with_replies(vec![odin_response(ODIN_CMD_PIT, 500)]);
    crate::core::cancel::request_cancel();
    let result = session.dump_pit();
    // Limpiar el flag ANTES de afirmar: es global y un
    // test que lo deja puesto envenena los demás.
    crate::core::cancel::clear_cancel();
    assert!(
        matches!(result, Err(ChannelError::Cancelled)),
        "expected Cancelled, got {result:?}"
    );
}

/// PIT de 160 bytes (1 entrada) para los tests de volcado:
/// 28 de cabecera + 132 de entrada, 1 solo bloque de 500.
fn dump_pit_160b_bytes() -> Vec<u8> {
    pit_with_partition_fields(PIT_DEVICE_TYPE_MMC, 0, 8)
}

#[test]
fn dump_pit_close_failure_records_warning_but_returns_pit() {
    // El cierre 0x65/0x03 contesta valor != 0: el volcado
    // sigue siendo válido (best-effort), pero el fallo queda
    // registrado para que el llamador lo vea en su log.
    let pit = dump_pit_160b_bytes();
    let replies = vec![
        odin_response(ODIN_CMD_PIT, pit.len() as u32),
        pit.clone(),
        odin_response(ODIN_CMD_PIT, 1),
    ];
    let (mut session, _written) = fake_session_with_replies(replies);
    let dumped = session
        .dump_pit()
        .expect("PIT must dump despite the failed close");
    assert_eq!(dumped.raw, pit, "dumped PIT must be the canned one");
    let warning = session
        .take_pit_close_warning()
        .expect("a close failure must leave a warning");
    assert!(
        warning.contains("0x65/0x03"),
        "warning must name the close step, got: {warning}"
    );
    assert!(
        session.take_pit_close_warning().is_none(),
        "taking the warning must consume it"
    );
}

#[test]
fn dump_pit_clean_close_leaves_no_warning() {
    let pit = dump_pit_160b_bytes();
    let replies = vec![
        odin_response(ODIN_CMD_PIT, pit.len() as u32),
        pit.clone(),
        odin_response(ODIN_CMD_PIT, 0),
    ];
    let (mut session, _written) = fake_session_with_replies(replies);
    session
        .dump_pit()
        .expect("PIT must dump with a clean close");
    assert!(
        session.take_pit_close_warning().is_none(),
        "a clean close must leave no warning"
    );
}

#[test]
fn dump_pit_second_clean_close_clears_previous_warning() {
    // Un aviso viejo no sobrevive a un volcado nuevo: el
    // segundo volcado (cierre limpio) lo borra aunque nadie
    // lo haya leído.
    let pit = dump_pit_160b_bytes();
    let replies = vec![
        odin_response(ODIN_CMD_PIT, pit.len() as u32),
        pit.clone(),
        odin_response(ODIN_CMD_PIT, 1),
        odin_response(ODIN_CMD_PIT, pit.len() as u32),
        pit.clone(),
        odin_response(ODIN_CMD_PIT, 0),
    ];
    let (mut session, _written) = fake_session_with_replies(replies);
    session.dump_pit().expect("first PIT must dump");
    session.dump_pit().expect("second PIT must dump");
    assert!(
        session.take_pit_close_warning().is_none(),
        "a clean second dump must clear the previous warning"
    );
}

#[test]
fn flash_chunk_rejection_names_partial_write() {
    // LOKE rechaza el trozo 0: el error envuelve el rechazo
    // con la partición y el aviso de escritura parcial (mismo
    // patrón que el zero-overwrite).
    let data = vec![0xABu8; 300];
    let replies = vec![
        odin_response(ODIN_CMD_SESSION, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_STATUS_FAIL, 0),
    ];
    let (mut session, _written) = fake_session_with_replies(replies);
    let error = session
        .flash(&super_entry(), &data)
        .expect_err("a rejected chunk must fail the flash");
    let text = error.to_string();
    assert!(
        text.contains("partial write to partition SUPER (id 7)"),
        "error must name the partition, got: {text}"
    );
    assert!(
        text.contains("chunk 0 rejected"),
        "error must keep the chunk rejection, got: {text}"
    );
    assert!(
        text.contains("previous slices committed"),
        "error must say previous slices were committed, got: {text}"
    );
    assert!(
        text.contains("reflash recommended"),
        "error must recommend a reflash, got: {text}"
    );
}

#[test]
fn flash_cancel_passes_through_unchanged() {
    // Stop a mitad de flasheo: el Cancelled sube tal cual,
    // sin envolverse en un error de escritura parcial.
    crate::core::cancel::clear_cancel();
    let data = vec![0xABu8; 300];
    let (mut session, _written) = fake_session_with_replies(flash_300b_replies());
    crate::core::cancel::request_cancel();
    let result = session.flash(&super_entry(), &data);
    // Limpiar el flag ANTES de afirmar: es global y un
    // test que lo deja puesto envenena los demás.
    crate::core::cancel::clear_cancel();
    assert!(
        matches!(result, Err(ChannelError::Cancelled)),
        "expected Cancelled, got {result:?}"
    );
}

#[test]
fn overwrite_partitions_with_zeros_respects_cancel() {
    // Stop antes de poner a cero: no se asigna el búfer
    // ni se escribe nada (Gemini tanda 8).
    crate::core::cancel::clear_cancel();
    let (mut session, _written) = fake_session_with_replies(vec![]);
    let entry = PitEntry {
        binary_type: 0,
        device_type: PIT_DEVICE_TYPE_MMC,
        partition_id: 31,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: 100,
        name: "PERSISTENT".to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    };
    crate::core::cancel::request_cancel();
    let result = session.overwrite_partitions_with_zeros_and_reboot(std::slice::from_ref(&entry));
    crate::core::cancel::clear_cancel();
    assert!(
        matches!(result, Err(ChannelError::Cancelled)),
        "expected Cancelled, got {result:?}"
    );
}

#[test]
fn begin_with_transport_handshake_stops_on_cancel() {
    // Con Stop pulsado, la apertura no agota los 5
    // intentos de 2 s: sale en el primer reintento con
    // Cancelled (el teléfono en silencio tardaba ~39 s
    // en rendirse; Gemini tanda 8).
    crate::core::cancel::clear_cancel();
    let fake = FakeOdinTransport::new(vec![Vec::new()], vec![]);
    crate::core::cancel::request_cancel();
    let result = OdinSession::begin_with_transport(Box::new(fake));
    crate::core::cancel::clear_cancel();
    // Sin {:?}: OdinSession no implementa Debug (el
    // transporte y el callback de progreso no lo hacen).
    match result {
        Err(ChannelError::Cancelled) => {}
        Err(error) => panic!("expected Cancelled, got error: {error}"),
        Ok(_) => panic!("expected Cancelled, got a session"),
    }
}

#[test]
fn erase_and_reboot_real_sends_reboot() {
    // Borrado real: caja 0x64/0x07, cierre 0x67/0x00 y
    // reinicio 0x67/0x01, en ese orden; el tamaño de
    // sector viene del ack del borrado.
    let (mut session, written) = fake_session_with_replies(vec![
        odin_response(ODIN_CMD_SESSION, 512),
        odin_response(ODIN_CMD_CLOSE, 0),
    ]);
    let outcome = session.erase_userdata_and_reboot().unwrap();
    assert_eq!(outcome.sectors, 512);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (0x64/0x00, 0x64/0x05) + borrado
    // (0x64/0x07) + cierre (0x67/0x00) + reinicio
    // (0x67/0x01): 5 cajas.
    assert_eq!(bytes.len(), 8 + 5 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x07));
    assert_eq!(written_box(&bytes, 3), (0x67, 0x00));
    assert_eq!(written_box(&bytes, 4), (0x67, 0x01));
}

#[test]
fn erase_failure_sends_no_reboot() {
    // Si el borrado falla, no se manda ni el cierre ni
    // el reinicio: el equipo se queda en Download.
    let (mut session, written) = fake_session_with_replies(vec![odin_response(0xffff_ffff, 0)]);
    let result = session.erase_userdata_and_reboot();
    assert!(result.is_err());
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 3 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x07));
}

// --- Borrado por partición (PIT real del A505G) ---
//
// Tabla (nombre, id, bloques, offset) copiada del log real
// 2026-11-20 03:37 UTC (A505G en Download, dump PIT por
// serie COM6, 55 entradas). userdata: id=50, blocks=0,
// offset=14817280 — el PIT no declara longitud fija para
// ella, así que su capacidad queda sin inferir.

/// Bytes de un PIT con las 55 entradas del A505G real.
fn a505g_pit_bytes() -> Vec<u8> {
    let entries: [(&str, u32, u32, u32); 55] = [
        ("bootloader", 80, 8192, 0),
        ("pgpt", 70, 34, 0),
        ("pit", 71, 32, 34),
        ("md5hdr", 72, 8126, 66),
        ("efs", 1, 16384, 8192),
        ("sec_efs", 2, 16384, 24576),
        ("steady", 3, 8192, 40960),
        ("nvram", 4, 131072, 49152),
        ("spmfw", 5, 2048, 180224),
        ("scp1", 6, 2048, 182272),
        ("sspm_1", 7, 2048, 184320),
        ("uh", 8, 4096, 186368),
        ("tee1", 9, 4096, 190464),
        ("tzar", 10, 8192, 194560),
        ("gz1", 11, 32768, 202752),
        ("lk", 12, 4096, 235520),
        ("dtbo", 13, 16384, 239616),
        ("vbmeta", 14, 128, 256000),
        ("btd", 15, 6016, 256128),
        ("protect1", 16, 16384, 262144),
        ("protect2", 17, 16384, 278528),
        ("seccfg", 18, 16384, 294912),
        ("bota", 19, 92160, 311296),
        ("boot_para", 20, 2048, 403456),
        ("para", 21, 1024, 405504),
        ("misc", 22, 1024, 406528),
        ("expdb", 23, 40960, 407552),
        ("frp", 24, 2048, 448512),
        ("nvcfg", 25, 65536, 450560),
        ("nvdata", 26, 131072, 516096),
        ("metadata", 27, 65536, 647168),
        ("keyrefuge", 28, 32768, 712704),
        ("keydata", 29, 32768, 745472),
        ("md_udc", 30, 46288, 778240),
        ("persistent", 31, 1024, 824528),
        ("proinfo", 32, 6144, 825552),
        ("md1img", 33, 204800, 831696),
        ("param", 34, 8192, 1036496),
        ("up_param", 35, 8192, 1044688),
        ("boot", 36, 65536, 1052880),
        ("recovery", 37, 65536, 1118416),
        ("vbmeta_samsung", 38, 128, 1183952),
        ("vbmeta_vendor", 39, 128, 1184080),
        ("efuse", 40, 1024, 1184208),
        ("reserved", 41, 10800, 1185232),
        ("sec1", 42, 16384, 1196032),
        ("super", 43, 11878400, 1212416),
        ("prism", 44, 409600, 13090816),
        ("optics", 45, 49152, 13500416),
        ("cache", 46, 1032192, 13549568),
        ("carrier", 47, 92160, 14581760),
        ("omr", 48, 40960, 14673920),
        ("spu", 49, 102400, 14714880),
        ("userdata", 50, 0, 14817280),
        ("sgpt", 73, 33, 61000000),
    ];
    let mut pit = vec![0u8; PIT_HEADER_SIZE + PIT_ENTRY_SIZE * entries.len()];
    pit[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
    pit[4..8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    for (i, (name, id, blocks, offset)) in entries.iter().enumerate() {
        let base = PIT_HEADER_SIZE + i * PIT_ENTRY_SIZE;
        let entry = &mut pit[base..base + PIT_ENTRY_SIZE];
        entry[0..4].copy_from_slice(&0u32.to_le_bytes());
        entry[4..8].copy_from_slice(&2u32.to_le_bytes());
        entry[8..12].copy_from_slice(&id.to_le_bytes());
        entry[20..24].copy_from_slice(&offset.to_le_bytes());
        entry[24..28].copy_from_slice(&blocks.to_le_bytes());
        entry[36..36 + name.len()].copy_from_slice(name.as_bytes());
    }
    pit
}

#[test]
fn a505g_pit_parses_55_entries() {
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    assert_eq!(parsed.entries.len(), 55);
    assert_eq!(parsed.entries[0].name, "bootloader");
    assert_eq!(parsed.entries[54].name, "sgpt");
    let userdata = parsed.find_entry("userdata").unwrap();
    assert_eq!(userdata.partition_id, 50);
    assert_eq!(userdata.block_count, 0);
    assert_eq!(userdata.block_size, 14817280);
    // blocks=0: sin capacidad inferida (no es un tamaño).
    assert_eq!(partition_capacity(userdata).unwrap(), None);
    let super_entry = parsed.find_entry("super").unwrap();
    assert_eq!(super_entry.block_count, 11878400);
    assert_eq!(
        partition_capacity(super_entry).unwrap(),
        Some(11878400u64 * 512)
    );
}

#[test]
fn zeroable_partitions_excludes_userdata_a505g() {
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let zeroable = zeroable_partitions(&parsed);
    // 55 entradas menos userdata y las 10 críticas
    // (bootloader, pgpt, sgpt, efs, sec_efs, nvram,
    // nvdata, protect1, protect2, seccfg: ver
    // CRITICAL_PARTITION_NAMES en core/partition_names).
    assert_eq!(zeroable.len(), 44);
    assert!(zeroable.iter().all(|e| e.name != "userdata"));
    assert!(zeroable
        .iter()
        .all(|e| !crate::core::partition_names::is_critical_partition_name(&e.name)));
    assert!(zeroable.iter().any(|e| e.name == "frp"));
    assert!(zeroable.iter().any(|e| e.name == "cache"));
}

#[test]
fn is_userdata_partition_matches_usrdata_alias() {
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let userdata = parsed.find_entry("userdata").unwrap();
    assert!(is_userdata_partition(userdata));
    let mut alias = userdata.clone();
    alias.name = "USRDATA".to_string();
    assert!(is_userdata_partition(&alias));
    let mut upper = userdata.clone();
    upper.name = "USERDATA".to_string();
    assert!(is_userdata_partition(&upper));
    let mut extra = userdata.clone();
    extra.name = "USRDATA_EXTRA".to_string();
    assert!(!is_userdata_partition(&extra));
    let frp = parsed.find_entry("frp").unwrap();
    assert!(!is_userdata_partition(frp));
}

#[test]
fn zeroable_partitions_excludes_usrdata_alias() {
    let mut parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    parsed
        .entries
        .iter_mut()
        .find(|e| e.name == "userdata")
        .unwrap()
        .name = "USRDATA".to_string();
    let zeroable = zeroable_partitions(&parsed);
    // Como arriba: 55 menos userdata (aquí "USRDATA") y
    // las 10 críticas.
    assert_eq!(zeroable.len(), 44);
    assert!(zeroable.iter().all(|e| e.name != "USRDATA"));
    assert!(zeroable.iter().any(|e| e.name == "frp"));
}

#[test]
fn parse_partition_selection_a505g_numbers() {
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    // boot es la 40ª entrada y recovery la 41ª en el
    // orden del PIT real.
    let selected = parse_partition_selection("40,41", &parsed).unwrap();
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].name, "boot");
    assert_eq!(selected[1].name, "recovery");
    // Duplicados se eliminan, el orden se conserva.
    let selected = parse_partition_selection("41, 40, 40", &parsed).unwrap();
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].name, "recovery");
    assert_eq!(selected[1].name, "boot");
}

#[test]
fn parse_partition_selection_rejects_userdata_and_bad_input() {
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    // userdata es la 54ª entrada del PIT real.
    match parse_partition_selection("54", &parsed) {
        Ok(_) => assert!(false, "userdata must not be selectable here"),
        Err(error) => assert!(
            error.to_string().contains("userdata"),
            "unexpected error: {error}"
        ),
    }
    for bad in ["", "0", "56", "x", "40,,"] {
        // "40,," tiene tokens vacíos que se saltan y deja
        // solo el 40, así que es válido: se excluye aquí
        // y se comprueba aparte.
        if bad == "40,," {
            continue;
        }
        assert!(
            parse_partition_selection(bad, &parsed).is_err(),
            "{bad:?} should be rejected"
        );
    }
    let selected = parse_partition_selection("40,,", &parsed).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name, "boot");
}

#[test]
fn validate_selection_rejects_unknown_name_and_userdata() {
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    assert!(validate_partition_zero_selection(&parsed, &["nope".to_string()]).is_err());
    assert!(validate_partition_zero_selection(&parsed, &[]).is_err());
    match validate_partition_zero_selection(&parsed, &["userdata".to_string()]) {
        Ok(_) => assert!(false, "userdata must be rejected"),
        Err(error) => assert!(
            error.to_string().contains("erase userdata"),
            "unexpected error: {error}"
        ),
    }
    let ok =
        validate_partition_zero_selection(&parsed, &["cache".to_string(), "cache".to_string()])
            .unwrap();
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].name, "cache");
}

/// Respuestas enlatadas para flashear UNA partición de
/// como mucho 1 MiB (un solo trozo): set_total_bytes,
/// 0x66/0x00, 0x66/0x02, ACK del trozo 0 y 0x66/0x03.
fn one_partition_flash_replies() -> Vec<Vec<u8>> {
    vec![
        odin_response(ODIN_CMD_SESSION, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
    ]
}

/// intData[i] de la caja de comando `n` en `written`
/// (tras la sonda "DVIF" de 4 bytes y el "ODIN" inicial
/// de 4 bytes). Solo vale para cajas consecutivas: tras un
/// trozo de datos, las cajas siguientes se desplazan
/// (ver box_at).
fn written_int_data(bytes: &[u8], n: usize, i: usize) -> u32 {
    let base = 8 + n * ODIN_REQUEST_SIZE + 8 + i * 4;
    u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap())
}

/// (id, subcomando) de la caja que empieza en el offset
/// absoluto `offset` de `written`.
fn box_at(bytes: &[u8], offset: usize) -> (u32, u32) {
    (
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()),
        u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()),
    )
}

/// intData[i] de la caja que empieza en el offset
/// absoluto `offset` de `written`.
fn int_data_at(bytes: &[u8], offset: usize, i: usize) -> u32 {
    let base = offset + 8 + i * 4;
    u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap())
}

/// Offset de la primera caja commit 0x66/0x03 en `written`:
/// tras el trozo de datos las cajas ya no van alineadas a
/// 1024, así que se busca por cabecera en vez de calcular
/// el offset. Solo hay un commit por flasheo de partición.
fn find_commit_box(bytes: &[u8]) -> usize {
    // Las cajas empiezan tras "DVIF" (4) + "ODIN" (4).
    let mut offset = 8;
    while offset + 8 <= bytes.len() {
        if box_at(bytes, offset) == (ODIN_CMD_TRANSMIT, 0x03) {
            return offset;
        }
        offset += 1;
    }
    panic!("no 0x66/0x03 commit box in written bytes");
}

/// Layout del commit de slice (0x66/0x03) fijado contra
/// samloader-rs: SharpOdinClient manda otro layout en el commit
/// (intData[0] = binary_type, intData[1] = tamaño) y otra
/// numeración en la subida del PIT, propios de una generación
/// Odin anterior. Estos tests dejan constancia de que el layout
/// de ALEJA es el verificado y no debe "corregirse" para igualar
/// a SharpOdinClient sin evidencia en hardware.
#[test]
fn slice_commit_unified_layout_for_ap_on_protocol_2() {
    let entry = PitEntry {
        binary_type: 0,
        device_type: 2,
        partition_id: 7,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: 100,
        name: "BOOT".to_string(),
        flash_filename: "boot.img".to_string(),
        fota_filename: String::new(),
    };
    let (mut session, written, _dropped) = fake_session_for_slot(one_partition_flash_replies());
    session
        .flash(&entry, &[0xAA; 8])
        .expect("AP flash must succeed");
    let bytes = written_bytes(&written);
    // El commit 0x66/0x03 se busca por su cabecera, no por
    // offset fijo: tras el trozo de datos las cajas se
    // desplazan (ver el aviso de written_int_data) y la
    // aritmética 8 + 5*1024 + 1 MiB no cae en la caja.
    let commit = find_commit_box(&bytes);
    assert_eq!(box_at(&bytes, commit), (ODIN_CMD_TRANSMIT, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 0), 0);
    assert_eq!(int_data_at(&bytes, commit, 1), 8);
    assert_eq!(int_data_at(&bytes, commit, 2), 0);
    assert_eq!(int_data_at(&bytes, commit, 3), 2);
    assert_eq!(int_data_at(&bytes, commit, 4), 7);
    assert_eq!(int_data_at(&bytes, commit, 5), 1);
    assert_eq!(int_data_at(&bytes, commit, 6), 0);
    assert_eq!(int_data_at(&bytes, commit, 7), 0);
}

#[test]
fn slice_commit_legacy_layout_for_cp_on_protocol_2() {
    let entry = PitEntry {
        binary_type: 1,
        device_type: 2,
        partition_id: 9,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: 100,
        name: "MODEM".to_string(),
        flash_filename: "modem.bin".to_string(),
        fota_filename: String::new(),
    };
    let (mut session, written, _dropped) = fake_session_for_slot(one_partition_flash_replies());
    session
        .flash(&entry, &[0xAA; 8])
        .expect("CP flash must succeed");
    let bytes = written_bytes(&written);
    let commit = find_commit_box(&bytes);
    assert_eq!(box_at(&bytes, commit), (ODIN_CMD_TRANSMIT, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 0), 1);
    assert_eq!(int_data_at(&bytes, commit, 1), 8);
    assert_eq!(int_data_at(&bytes, commit, 2), 1);
    assert_eq!(int_data_at(&bytes, commit, 3), 2);
    assert_eq!(int_data_at(&bytes, commit, 4), 1);
    assert_eq!(int_data_at(&bytes, commit, 5), 0);
    assert_eq!(int_data_at(&bytes, commit, 6), 9);
    assert_eq!(int_data_at(&bytes, commit, 7), 0);
}

#[test]
fn zero_overwrite_frp_a505g_writes_only_zeros_and_reboots() {
    // frp del PIT real del A505G: id=24, blocks=2048
    // (MMC, 512 B) = 1 MiB exacto de ceros por 0x66,
    // cierre 0x67/0x00 y reinicio al sistema 0x67/0x01.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    assert_eq!(partition_capacity(&frp).unwrap(), Some(1_048_576));
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0)); // end_session
    let (mut session, written) = fake_session_with_replies(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert_eq!(outcome.overwritten, vec![("frp".to_string(), 1_048_576)]);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2 cajas) + flasheo (set_total,
    // 0x66/0x00, 0x66/0x02, trozo de 1 MiB, 0x66/0x03)
    // + cierre + reinicio: 8 cajas + 1 MiB de datos.
    assert_eq!(bytes.len(), 8 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
    assert_eq!(written_box(&bytes, 4), (0x66, 0x02));
    assert_eq!(written_int_data(&bytes, 4, 0), 1_048_576);
    // Tras el trozo de 1 MiB: 0x66/0x03, cierre y reinicio.
    let commit = 8 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, commit), (0x66, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 1), 1_048_576);
    assert_eq!(box_at(&bytes, commit + ODIN_REQUEST_SIZE), (0x67, 0x00));
    assert_eq!(box_at(&bytes, commit + 2 * ODIN_REQUEST_SIZE), (0x67, 0x01));
    // El trozo mandado al equipo es solo ceros, del
    // tamaño exacto de la partición.
    let chunk_start = 8 + 5 * ODIN_REQUEST_SIZE;
    assert!(bytes[chunk_start..chunk_start + 1_048_576]
        .iter()
        .all(|byte| *byte == 0));
}

#[test]
fn zero_overwrite_persistent_a505g_512kib() {
    // persistent del PIT real del A505G: id=31,
    // blocks=1024 = 512 KiB de ceros. El trozo se
    // rellena con ceros hasta el packet_size de 1 MiB,
    // así que lo mandado sigue siendo solo ceros.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let persistent = parsed.find_entry("persistent").unwrap().clone();
    assert_eq!(partition_capacity(&persistent).unwrap(), Some(524_288));
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    let (mut session, written) = fake_session_with_replies(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[persistent])
        .unwrap();
    assert_eq!(
        outcome.overwritten,
        vec![("persistent".to_string(), 524_288)]
    );
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_int_data(&bytes, 4, 0), 524_288);
    let commit = 8 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, commit), (0x66, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 1), 524_288);
    let chunk_start = 8 + 5 * ODIN_REQUEST_SIZE;
    assert!(bytes[chunk_start..chunk_start + 1_048_576]
        .iter()
        .all(|byte| *byte == 0));
}

#[test]
fn zero_overwrite_two_partitions_a505g() {
    // Dos particiones en una sola llamada: se flashean
    // las dos con ceros y se reinicia una sola vez al final.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let persistent = parsed.find_entry("persistent").unwrap().clone();
    let mut replies = one_partition_flash_replies();
    replies.extend(one_partition_flash_replies());
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    let (mut session, written) = fake_session_with_replies(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp, persistent])
        .unwrap();
    assert_eq!(
        outcome.overwritten,
        vec![
            ("frp".to_string(), 1_048_576),
            ("persistent".to_string(), 524_288),
        ]
    );
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2) + 2 flasheos (4 cajas + trozo
    // de 1 MiB cada uno) + cierre + reinicio.
    assert_eq!(bytes.len(), 8 + 12 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
    // Cierre y reinicio, tras los dos trozos de 1 MiB.
    let close = 8 + 10 * ODIN_REQUEST_SIZE + 2 * 1_048_576;
    assert_eq!(box_at(&bytes, close), (0x67, 0x00));
    assert_eq!(box_at(&bytes, close + ODIN_REQUEST_SIZE), (0x67, 0x01));
    let first_chunk = 8 + 5 * ODIN_REQUEST_SIZE;
    let second_chunk = 8 + 9 * ODIN_REQUEST_SIZE + 1_048_576;
    assert!(bytes[first_chunk..first_chunk + 1_048_576]
        .iter()
        .all(|byte| *byte == 0));
    assert!(bytes[second_chunk..second_chunk + 1_048_576]
        .iter()
        .all(|byte| *byte == 0));
}

#[test]
fn zero_overwrite_rejects_unknown_size_oversize_userdata_and_critical() {
    // Rechazos defensivos, sin enviar nada al equipo:
    // userdata (blocks=0, tamaño desconocido), super
    // (~6 GiB, sobre el límite de 256 MiB) y una entrada
    // de tipo FAT sin tamaño de bloque conocido.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let userdata = parsed.find_entry("userdata").unwrap().clone();
    let super_entry = parsed.find_entry("super").unwrap().clone();
    assert_eq!(
        partition_capacity(&super_entry).unwrap(),
        Some(6_081_740_800)
    );
    let fat = PitEntry {
        binary_type: 0,
        device_type: 1,
        partition_id: 99,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count: 100,
        name: "fatpart".to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    };
    assert_eq!(partition_capacity(&fat).unwrap(), None);
    let (mut session, written) = fake_session_with_replies(vec![]);
    let before = written_bytes(&written).len();
    match session.overwrite_partitions_with_zeros_and_reboot(&[userdata]) {
        Ok(_) => assert!(false, "userdata must not be overwritten with zeros here"),
        Err(error) => assert!(
            error.to_string().contains("userdata"),
            "unexpected error: {error}"
        ),
    }
    match session.overwrite_partitions_with_zeros_and_reboot(&[super_entry]) {
        Ok(_) => assert!(false, "a >256 MiB partition must be rejected"),
        Err(error) => assert!(
            error.to_string().contains("256 MiB"),
            "unexpected error: {error}"
        ),
    }
    match session.overwrite_partitions_with_zeros_and_reboot(&[fat]) {
        Ok(_) => assert!(false, "a partition of unknown size must be rejected"),
        Err(error) => assert!(
            error.to_string().contains("unknown size"),
            "unexpected error: {error}"
        ),
    }
    let critical = PitEntry {
        binary_type: 0,
        device_type: 1,
        partition_id: 98,
        attributes: 0,
        update_attributes: 0,
        block_size: 4096,
        block_count: 256,
        name: "nvdata".to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    };
    match session.overwrite_partitions_with_zeros_and_reboot(&[critical]) {
        Ok(_) => assert!(
            false,
            "a critical partition must not be overwritten with zeros"
        ),
        Err(error) => assert!(
            error.to_string().contains("critical"),
            "unexpected error: {error}"
        ),
    }
    assert!(session
        .overwrite_partitions_with_zeros_and_reboot(&[])
        .is_err());
    assert_eq!(written_bytes(&written).len(), before);
}

#[test]
fn zero_overwrite_flash_failure_sends_no_reboot() {
    // Si la escritura falla, no se manda ni el cierre ni
    // el reinicio: el equipo se queda en Download.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let (mut session, written) = fake_session_with_replies(vec![odin_response(0xffff_ffff, 0)]);
    let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
    assert!(result.is_err());
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 3 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
}

/// Como fake_session_with_replies, pero devuelve además
/// los controles del transporte falso (contador de
/// reaperturas y fallos programables).
fn fake_session_with_controls(
    exact_replies: Vec<Vec<u8>>,
) -> (
    OdinSession,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    super::fake_transport::FakeTransportControls,
) {
    let mut replies = vec![
        odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
        odin_response(ODIN_CMD_SESSION, 0),
    ];
    replies.extend(exact_replies);
    let (session, written, _, controls) =
        super::fake_transport::session_with_controls(vec![b"LOKE".to_vec()], replies);
    (session, written, controls)
}

/// Como fake_session_with_controls, pero la sesión nace
/// sobre un puerto serie exclusivo (COM6): modela el COM
/// de Windows, donde abrir el mismo nombre con un handle
/// vivo falla con acceso denegado.
fn fake_exclusive_session_with_controls(
    exact_replies: Vec<Vec<u8>>,
) -> (
    OdinSession,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    super::fake_transport::FakeTransportControls,
    super::fake_transport::ExclusivePortRegistry,
) {
    let mut replies = vec![
        odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
        odin_response(ODIN_CMD_SESSION, 0),
    ];
    replies.extend(exact_replies);
    super::fake_transport::session_with_exclusive_port(vec![b"LOKE".to_vec()], replies, "COM6")
}

#[test]
fn zero_overwrite_reopens_port_before_first_write() {
    // Log 2026-11-20 12:19 UTC: la sesión guardada
    // mantuvo el COM abierto en espera y el primer
    // write_all falló con acceso denegado. Ahora el
    // overwrite reabre el puerto ANTES de la primera
    // escritura: el contador crece una vez, no hay un
    // segundo handshake (una sola cabecera "ODIN" y las
    // mismas 8 cajas + 1 MiB de datos) y el outcome lo
    // refleja.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    // Puerto exclusivo: el log 12:19 UTC era un COM, y el
    // fake sin puerto ya no afirma reaperturas (reopen()
    // devuelve false sin puerto que reabrir).
    let (mut session, written, controls, _registry) = fake_exclusive_session_with_controls(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert!(outcome.port_reopened);
    assert_eq!(controls.reopen_count(), 1);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
}

#[test]
fn zero_overwrite_retries_first_write_once_after_access_denied() {
    // El primer write tras la reapertura proactiva falla
    // con acceso denegado (el fallo del log 12:19): se
    // reabre UNA vez y se reintenta la misma caja
    // (set_total_bytes, idempotente). La segunda
    // escritura va bien: el overwrite completa, el
    // contador de reaperturas es 2 (proactiva + reintento)
    // y la caja fallida queda registrada dos veces en el
    // búfer (el intento y el reintento).
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    let (mut session, written, controls, _registry) = fake_exclusive_session_with_controls(replies);
    controls.set_fail_writes(1);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert!(outcome.port_reopened);
    assert_eq!(controls.reopen_count(), 2);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2) + set_total fallido + set_total
    // reintentado + resto del flasheo: 9 cajas + 1 MiB.
    assert_eq!(bytes.len(), 8 + 9 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    assert_eq!(written_box(&bytes, 3), (0x64, 0x02));
    assert_eq!(written_box(&bytes, 4), (0x66, 0x00));
}

#[test]
fn zero_overwrite_reopen_failure_is_clear_and_writes_nothing() {
    // Si la reapertura proactiva falla (COM ocupado por
    // SamFw/Odin tras soltar nuestro handle), el error lo
    // dice claro — que la sesión quedó sin puerto y hay que
    // abrir una nueva con handshake — y no se escribe nada:
    // solo quedan las cajas del inicio de sesión.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let (mut session, written, controls) = fake_session_with_controls(vec![]);
    controls.set_fail_reopen(true);
    let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(message.contains("SamFw"), "unexpected error: {message}");
    assert!(
        message.contains("lost its port"),
        "unexpected error: {message}"
    );
    assert_eq!(controls.reopen_count(), 1);
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 2 * ODIN_REQUEST_SIZE);
}

#[test]
fn zero_overwrite_slice_begin_failure_is_retried_once() {
    // Antes, el reintento cubría SOLO la primera escritura
    // (set_total_bytes): si fallaba la 0x66/0x00, el error se
    // propagaba sin reabrir. Ahora el slice entero se
    // reintenta una vez tras reapertura (log 2026-12-09
    // 19:47 UTC, A136U): el overwrite completa, el contador
    // de reaperturas es 2 (proactiva + reintento) y la caja
    // 0x66/0x00 queda registrada dos veces (el intento y el
    // reintento).
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    let (mut session, written, controls, _registry) =
        fake_exclusive_session_with_controls(replies);
    // Escrituras del transporte: 0 "DVIF", 1 "ODIN", 2 y 3
    // inicio de sesión, 4 set_total_bytes, 5 la 0x66/0x00.
    controls.set_fail_write_index(Some(5));
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert!(outcome.port_reopened);
    assert_eq!(controls.reopen_count(), 2);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    // "DVIF" + "ODIN" + inicio (2) + set_total + 0x66/0x00
    // fallida + 0x66/0x00 reintentada + resto: 9 cajas + 1 MiB.
    assert_eq!(bytes.len(), 8 + 9 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
    assert_eq!(written_box(&bytes, 4), (0x66, 0x00));
    assert_eq!(written_box(&bytes, 5), (0x66, 0x02));
}

#[test]
fn slice_chunk_aborted_io_is_retried_once() {
    // El error 995 del SO ("I/O operation aborted", log
    // 2026-12-09 19:47 UTC, A136U) a mitad de un slice: el
    // trozo falla, se reabre el transporte UNA vez y el
    // slice entero se reenvía (mismos bytes, mismo
    // anuncio). El flasheo completa y solo se contó una
    // reapertura (flash_zeros no hace reapertura proactiva).
    // El fallo llega envuelto en "partial write..." (Protocol),
    // así que el test cubre también que is_io_aborted mira
    // el texto del Protocol que envuelve al Usb original.
    let replies = vec![
        odin_response(ODIN_CMD_SESSION, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
        odin_response(ODIN_STREAMING_CHUNK_ACK, 0),
        odin_response(ODIN_CMD_TRANSMIT, 0),
    ];
    let (mut session, written, controls) = fake_session_with_controls(replies);
    // Escrituras: 0 "DVIF", 1 "ODIN", 2 y 3 inicio, 4
    // set_total, 5 begin, 6 anuncio, 7 primer trozo.
    controls.set_fail_write_index(Some(7));
    controls.set_fail_write_message(Some(
        "The I/O operation has been aborted because of either a thread exit or an application request. (os error 995)"
            .to_string(),
    ));
    session
        .flash_zeros(&super_entry(), 300)
        .expect("slice retry after aborted I/O must complete");
    assert_eq!(controls.reopen_count(), 1);
    let bytes = written_bytes(&written);
    // Inicio (2) + set_total + begin + anuncio + trozo
    // fallido (1 MiB) + begin reintentado + anuncio
    // reintentado + trozo reintentado (1 MiB) + commit:
    // 8 cajas + 2 MiB.
    assert_eq!(bytes.len(), 8 + 8 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
    let retry_begin = 8 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, retry_begin), (ODIN_CMD_TRANSMIT, 0x00));
    let retry_announce = retry_begin + ODIN_REQUEST_SIZE;
    assert_eq!(box_at(&bytes, retry_announce), (ODIN_CMD_TRANSMIT, 0x02));
    assert_eq!(int_data_at(&bytes, retry_announce, 0), 131_072);
    let commit = retry_announce + ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, commit), (ODIN_CMD_TRANSMIT, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 1), 300);
}

#[test]
fn slice_retry_gives_up_when_reopen_fails() {
    // Si la reapertura del reintento falla (COM ocupado por
    // SamFw/Odin tras soltar nuestro handle), el error de
    // reapertura se propaga tal cual — que la sesión quedó
    // sin puerto — y no se escribe nada más: solo quedan
    // las cajas hasta la 0x66/0x00 fallida, sin reintento.
    let (mut session, written, controls) = fake_session_with_controls(flash_300b_replies());
    controls.set_fail_reopen(true);
    // Escrituras: 0 "DVIF", 1 "ODIN", 2 y 3 inicio, 4
    // set_total, 5 la 0x66/0x00.
    controls.set_fail_write_index(Some(5));
    let result = session.flash_zeros(&super_entry(), 300);
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(message.contains("SamFw"), "unexpected error: {message}");
    assert!(
        message.contains("lost its port"),
        "unexpected error: {message}"
    );
    assert_eq!(controls.reopen_count(), 1);
    let bytes = written_bytes(&written);
    // "DVIF" + "ODIN" + inicio (2) + set_total + 0x66/0x00 fallida.
    assert_eq!(bytes.len(), 8 + 4 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
}

#[test]
fn io_aborted_and_access_denied_match_wrapped_protocol() {
    // Los errores de slice se envuelven en Protocol
    // ("partial write to partition ...: USB error: ..."),
    // así que los detectores de reintento tienen que mirar
    // también el texto del Protocol, no solo el Usb. Un
    // error de protocolo de LOKE no es ni uno ni otro.
    let aborted = crate::core::bulk_channel::ChannelError::Protocol(
        "partial write to partition frp (id 7): USB error: The I/O operation has been aborted because of either a thread exit or an application request. (os error 995); previous slices committed, reflash recommended"
            .to_string(),
    );
    assert!(aborted.is_io_aborted());
    assert!(!aborted.is_access_denied());
    let denied = crate::core::bulk_channel::ChannelError::Protocol(
        "partial write to partition frp (id 7): USB error: Access is denied. (os error 5); previous slices committed, reflash recommended"
            .to_string(),
    );
    assert!(denied.is_access_denied());
    assert!(!denied.is_io_aborted());
    let loke = crate::core::bulk_channel::ChannelError::Protocol(
        "LOKE error on command 0x66/0x02: -1 (unknown)".to_string(),
    );
    assert!(!loke.is_io_aborted());
    assert!(!loke.is_access_denied());
    assert!(!crate::core::bulk_channel::ChannelError::Cancelled.is_io_aborted());
    assert!(!crate::core::bulk_channel::ChannelError::Cancelled.is_access_denied());
}

#[test]
fn plain_fake_reopen_reports_no_reopen() {
    // El fake sin puerto exclusivo modela un bulk USB: el
    // no-op del trait devuelve false. Antes devolvía true
    // y el outcome afirmaba una reapertura inexistente.
    let mut fake = super::fake_transport::FakeOdinTransport::new(vec![], vec![]);
    let controls = fake.controls();
    assert_eq!(fake.reopen().unwrap(), false);
    assert_eq!(controls.reopen_count(), 1);
}

#[test]
fn exclusive_port_second_open_while_held_fails() {
    // Modelo de la exclusividad del COM en Windows: abrir
    // el mismo nombre mientras un handle está vivo falla
    // con acceso denegado. Esto es exactamente lo que hacía
    // la reapertura anterior (abrir el nuevo antes de
    // soltar el viejo): fallaba el 100% de las veces por
    // nuestro propio handle (log 2026-11-20 13:06 UTC).
    // Al soltar el primero, el nombre vuelve a estar libre.
    let registry = super::fake_transport::ExclusivePortRegistry::default();
    let first = registry.acquire("COM6").unwrap();
    let error = registry.acquire("COM6").unwrap_err();
    assert!(error.is_access_denied());
    drop(first);
    assert!(registry.acquire("COM6").is_ok());
}

#[test]
fn zero_overwrite_reopens_exclusive_port_and_writes() {
    // Log 2026-11-20 13:06 UTC: las lecturas del PIT
    // funcionan siempre y la escritura nunca, porque la
    // reapertura abría el COM nuevo con el viejo en mano.
    // Con el orden corregido (soltar primero), el
    // overwrite sobre un puerto exclusivo reabre OK y la
    // escritura completa: un solo handshake, 8 cajas + 1 MiB.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    let (mut session, written, controls, _registry) = fake_exclusive_session_with_controls(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert!(outcome.port_reopened);
    assert_eq!(controls.reopen_count(), 1);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
}

#[test]
fn zero_overwrite_reopen_failure_releases_handle_and_reports_lost_port() {
    // Si la reapertura falla tras soltar nuestro handle
    // (el puerto lo tomó otro programa en ese momento),
    // la sesión queda SIN puerto: el registro ya no tiene
    // COM6 ocupado (otro puede adquirirlo) y el error dice
    // claro que la sesión se perdió y hay que abrir una
    // nueva con handshake. Nada escrito más allá del
    // inicio de sesión.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let (mut session, written, controls, registry) = fake_exclusive_session_with_controls(vec![]);
    controls.set_fail_reopen(true);
    let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(message.contains("SamFw"), "unexpected error: {message}");
    assert!(
        message.contains("lost its port"),
        "unexpected error: {message}"
    );
    assert_eq!(controls.reopen_count(), 1);
    // El handle viejo se soltó antes de fallar: el puerto
    // quedó libre en el registro.
    assert!(registry.acquire("COM6").is_ok());
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + 2 * ODIN_REQUEST_SIZE);
}

#[test]
fn open_with_retries_succeeds_on_third_attempt() {
    // Dos aperturas fallidas (handshake inestable) y la
    // tercera abre la sesión: el flujo no se rinde al
    // primer LOKE vacío.
    use std::cell::Cell;
    use std::rc::Rc;
    let failures = Rc::new(Cell::new(0));
    let session = OdinOpener::open_with_retries(
        || {
            if failures.get() < 2 {
                failures.set(failures.get() + 1);
                return Err(ChannelError::Protocol(
                    "Odin handshake mismatch: expected LOKE, got \"\"".to_string(),
                ));
            }
            let fake = FakeOdinTransport::new(
                // Primera packet_reply vacía: la consume el
                // probe DVIF (teléfono que no contesta DVIF).
                vec![Vec::new(), b"LOKE".to_vec()],
                vec![
                    odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
                    odin_response(ODIN_CMD_SESSION, 0),
                ],
            );
            OdinSession::begin_with_transport(Box::new(fake))
        },
        3,
    )
    .unwrap();
    assert_eq!(failures.get(), 2);
    assert_eq!(session.protocol_version, 2);
}

#[test]
fn open_with_retries_gives_up_after_all_attempts() {
    match OdinOpener::open_with_retries(
        || {
            Err::<OdinSession, ChannelError>(ChannelError::Protocol(
                "Odin handshake mismatch: expected LOKE, got \"\"".to_string(),
            ))
        },
        3,
    ) {
        Ok(_) => assert!(false, "all attempts fail, open must fail"),
        Err(error) => assert!(
            error.to_string().contains("after 3 attempts"),
            "unexpected error: {error}"
        ),
    }
}

#[test]
fn request_box_truncates_int_data_at_nine() {
    // intData solo tiene 9 huecos: lo que sobre se ignora,
    // nunca se desborda la caja.
    let request = build_request_box(0x64, 0x00, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    assert_eq!(u32::from_le_bytes(request[8..12].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(request[40..44].try_into().unwrap()), 9);
    assert_eq!(request.len(), ODIN_REQUEST_SIZE);
}
/// Frame sintético para `lz4_compressed_slices`: cabecera de
/// `header_len` ceros + un bloque por longitud dada (prefijo
/// LE de 4 bytes + relleno) + EndMark. No descomprime nada:
/// el divisor solo mide. El content size se pasa aparte
/// para poder construir también frames inconsistentes.
fn synthetic_frame(
    header_len: usize,
    block_lens: &[usize],
    content_size: u64,
) -> (Vec<u8>, Lz4FrameInfo) {
    let mut data = vec![0u8; header_len];
    for len in block_lens {
        data.extend_from_slice(&(*len as u32).to_le_bytes());
        data.resize(data.len() + len, 0xAB);
    }
    data.extend_from_slice(&0u32.to_le_bytes());
    let info = Lz4FrameInfo {
        header_len,
        content_size: Some(content_size),
        block_max_size: 1024 * 1024,
        block_independent: true,
        block_checksum: false,
        content_checksum: false,
        has_dict_id: false,
    };
    (data, info)
}

fn split<'a>(data: &'a [u8], info: &Lz4FrameInfo) -> Vec<Lz4CompressedSlice<'a>> {
    match lz4_compressed_slices(data, info) {
        Ok(slices) => slices,
        Err(error) => {
            assert!(false, "slices failed: {error}");
            Vec::new()
        }
    }
}

#[test]
fn compressed_slices_partial_last_slice() {
    // 2,5 MiB en 3 bloques: el último slice tiene menos de
    // 30 bloques y el EndMark llega enseguida. Antes del
    // corte por cobertura, el divisor seguía leyendo hasta
    // 30 bloques y chocaba con el EndMark.
    let mib = 1024 * 1024;
    let (data, info) = synthetic_frame(11, &[mib, mib, mib / 2], 2 * mib as u64 + mib as u64 / 2);
    let slices = split(&data, &info);
    assert_eq!(slices.len(), 1);
    assert_eq!(slices[0].decompressed_size, 2 * mib + mib / 2);
    let total: usize = slices.iter().map(|s| s.decompressed_size).sum();
    assert_eq!(total, 2 * mib + mib / 2);
}

#[test]
fn compressed_slices_split_at_30_mib() {
    // 31 MiB en 31 bloques: dos slices (30 MiB + 1 MiB) y la
    // suma coincide con el content size.
    let mib = 1024 * 1024;
    let blocks = vec![mib; 31];
    let (data, info) = synthetic_frame(11, &blocks, 31 * mib as u64);
    let slices = split(&data, &info);
    assert_eq!(slices.len(), 2);
    assert_eq!(slices[0].decompressed_size, 30 * mib);
    assert_eq!(slices[1].decompressed_size, mib);
    let total: usize = slices.iter().map(|s| s.decompressed_size).sum();
    assert_eq!(total, 31 * mib);
}

#[test]
fn compressed_slices_rejects_missing_endmark() {
    let mib = 1024 * 1024;
    let (mut data, info) = synthetic_frame(11, &[mib], mib as u64);
    data.truncate(data.len() - 4);
    match lz4_compressed_slices(&data, &info) {
        Ok(_) => assert!(false, "expected an error for a missing EndMark"),
        Err(_) => {}
    }
}

#[test]
fn compressed_slices_rejects_extra_block_after_content() {
    // Contenido de 1 MiB en un bloque, pero hay otro bloque
    // antes del EndMark: sobra, se rechaza.
    let mib = 1024 * 1024;
    let (data, info) = synthetic_frame(11, &[mib, mib], mib as u64);
    match lz4_compressed_slices(&data, &info) {
        Ok(_) => assert!(false, "expected an error for an extra block"),
        Err(_) => {}
    }
}

// --- Descompresión LZ4: round-trip con FrameEncoder ---
// (TOP 10 ítem 9b: decompress_lz4_frame y parse_lz4_frame_header
// no tenían ningún test; el divisor lz4_compressed_slices sí se
// probaba, pero con synthetic_frame, que nunca pasa por el
// parseo de cabecera. Los frames aquí los genera el encoder de
// lz4_flex, no bytes escritos a mano. No hay ningún .img.lz4
// real en el repo para usar como fixture: un fixture real sigue
// pendiente.)

/// Comprime `data` en un frame LZ4 con el `FrameEncoder` de
/// lz4_flex (bloques de 64 KiB, content size opcional). El
/// encoder es la fuente independiente del frame: si el
/// content size declarado es mentira, `finish()` se niega
/// (ContentLengthError), así que los frames mentirosos se
/// construyen aparte (ver frame_with_lying_content_size).
fn encode_lz4_frame(data: &[u8], content_size: Option<u64>) -> Vec<u8> {
    encode_lz4_frame_with_block_size(data, content_size, lz4_flex::frame::BlockSize::Max64KB)
}

/// Como encode_lz4_frame(), pero con el tamaño máximo de bloque
/// elegido: Max1MB para los frames que deben cumplir el sobre
/// del passthrough (LOKE solo acepta bloques de 1 MiB).
fn encode_lz4_frame_with_block_size(
    data: &[u8],
    content_size: Option<u64>,
    block_size: lz4_flex::frame::BlockSize,
) -> Vec<u8> {
    use std::io::Write;
    let frame_info = lz4_flex::frame::FrameInfo::new()
        .content_size(content_size)
        .block_size(block_size);
    let mut encoder = lz4_flex::frame::FrameEncoder::with_frame_info(frame_info, Vec::new());
    encoder
        .write_all(data)
        .expect("writing to an in-memory encoder cannot fail");
    encoder
        .finish()
        .expect("finishing an encoder with a truthful content size cannot fail")
}

/// Bytes pseudoaleatorios deterministas (xorshift64*) para
/// los datos incompresibles: sin dependencias externas y con
/// la misma salida en cada pasada.
fn pseudo_random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
        })
        .collect()
}

/// xxhash32 (seed 0), mínimo, para recalcular el checksum de
/// cabecera de un frame LZ4 tras retocar el content size: el
/// decoder de lz4_flex verifica ese byte, así que mentir sin
/// recalcularlo solo probaría el rechazo por checksum y no por
/// el tamaño. Lo valida el test xxh32_matches_encoder_header_checksum.
fn xxh32(data: &[u8]) -> u32 {
    const P1: u32 = 0x9E37_79B1;
    const P2: u32 = 0x85EB_CA77;
    const P3: u32 = 0xC2B2_AE3D;
    const P4: u32 = 0x27D4_EB2F;
    const P5: u32 = 0x1656_67B1;
    let len = data.len();
    let mut pos = 0usize;
    let mut hash: u32;
    if len >= 16 {
        let mut v1 = P1.wrapping_add(P2);
        let mut v2 = P2;
        let mut v3 = 0u32;
        let mut v4 = P1.wrapping_neg();
        while pos + 16 <= len {
            let lane = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            v1 = v1
                .wrapping_add(lane(pos).wrapping_mul(P2))
                .rotate_left(13)
                .wrapping_mul(P1);
            v2 = v2
                .wrapping_add(lane(pos + 4).wrapping_mul(P2))
                .rotate_left(13)
                .wrapping_mul(P1);
            v3 = v3
                .wrapping_add(lane(pos + 8).wrapping_mul(P2))
                .rotate_left(13)
                .wrapping_mul(P1);
            v4 = v4
                .wrapping_add(lane(pos + 12).wrapping_mul(P2))
                .rotate_left(13)
                .wrapping_mul(P1);
            pos += 16;
        }
        hash = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
    } else {
        hash = P5;
    }
    hash = hash.wrapping_add(len as u32);
    while pos + 4 <= len {
        let lane = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        hash = hash
            .wrapping_add(lane.wrapping_mul(P3))
            .rotate_left(17)
            .wrapping_mul(P4);
        pos += 4;
    }
    while pos < len {
        hash = hash
            .wrapping_add((data[pos] as u32).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
        pos += 1;
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(P2);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(P3);
    hash ^= hash >> 16;
    hash
}

/// Frame válido al que se le sustituye el content size por
/// `lie` y se le recalcula el checksum de cabecera: cabecera
/// válida, bloques válidos, solo el tamaño anunciado miente.
fn frame_with_lying_content_size(data: &[u8], lie: u64) -> Vec<u8> {
    let mut frame = encode_lz4_frame(data, Some(data.len() as u64));
    let info = lz4_frame_info(&frame).expect("encoder frame must parse");
    // Cabecera con content size: magic(4) + FLG(1) + BD(1)
    // + content size(8) + checksum(1) = 15 bytes; el content
    // size vive en los bytes 6..14 y el checksum es el último
    // byte de la cabecera.
    assert_eq!(info.header_len, 15, "header with content size is 15 bytes");
    frame[6..14].copy_from_slice(&lie.to_le_bytes());
    frame[info.header_len - 1] = (xxh32(&frame[4..info.header_len - 1]) >> 8) as u8;
    frame
}

#[test]
fn lz4_round_trip_small_with_content_size() {
    let data = b"ALEJA Tool: Odin LZ4 round-trip, datos pequenos.";
    let frame = encode_lz4_frame(data, Some(data.len() as u64));
    let out = decompress_lz4_frame(&frame, u64::MAX).expect("valid frame must decode");
    assert_eq!(out, data);
}

#[test]
fn lz4_round_trip_zeros_multiblock() {
    // 1 MiB de ceros con bloques de 64 KiB: 16 bloques y
    // alta compresibilidad.
    let data = vec![0u8; 1024 * 1024];
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    let out = decompress_lz4_frame(&frame, u64::MAX).expect("valid frame must decode");
    assert_eq!(out, data);
}

#[test]
fn lz4_round_trip_random_incompressible() {
    // 256 KiB pseudoaleatorios: el encoder los guarda casi
    // sin comprimir; el round-trip debe devolver los bytes
    // exactos igualmente.
    let data = pseudo_random_bytes(256 * 1024, 0x1234_5678_9ABC_DEF0);
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    let out = decompress_lz4_frame(&frame, u64::MAX).expect("valid frame must decode");
    assert_eq!(out, data);
}

#[test]
fn lz4_round_trip_pattern_multiblock() {
    // 200 KiB de patrón repetido: cruza varios bloques de
    // 64 KiB con matches entre bloques.
    let mut data = Vec::with_capacity(200 * 1024);
    while data.len() < 200 * 1024 {
        data.extend_from_slice(b"0123456789abcdef");
    }
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    let out = decompress_lz4_frame(&frame, u64::MAX).expect("valid frame must decode");
    assert_eq!(out, data);
}

#[test]
fn lz4_round_trip_without_content_size() {
    // Sin content size en la cabecera, el parseo devuelve
    // None y la descompresión va solo por el EndMark.
    let data = pseudo_random_bytes(100 * 1024, 42);
    let frame = encode_lz4_frame(&data, None);
    assert_eq!(
        parse_lz4_frame_header(&frame).expect("valid header must parse"),
        None
    );
    let out = decompress_lz4_frame(&frame, u64::MAX).expect("valid frame must decode");
    assert_eq!(out, data);
}

#[test]
fn lz4_round_trip_empty() {
    for content_size in [Some(0u64), None] {
        let frame = encode_lz4_frame(&[], content_size);
        let out = decompress_lz4_frame(&frame, u64::MAX).expect("empty frame must decode");
        assert!(
            out.is_empty(),
            "empty frame with {content_size:?} must decode to empty"
        );
    }
}

#[test]
fn lz4_lying_content_size_larger_errors() {
    // La cabecera anuncia 5000 bytes más de los que trae el
    // frame: error, nunca un prefijo ni ceros de relleno.
    let data = pseudo_random_bytes(1024, 7);
    let lie = data.len() as u64 + 5000;
    let frame = frame_with_lying_content_size(&data, lie);
    // La cabecera, tal como la lee el código de producción,
    // anuncia la mentira (no es un rechazo por checksum).
    assert_eq!(
        parse_lz4_frame_header(&frame).expect("lying header still parses"),
        Some(lie)
    );
    match decompress_lz4_frame(&frame, u64::MAX) {
        Ok(out) => assert!(
            false,
            "lying content size must fail, got {} bytes",
            out.len()
        ),
        Err(error) => assert!(
            error.to_string().contains("LZ4"),
            "unexpected error: {error}"
        ),
    }
}

#[test]
fn lz4_lying_content_size_smaller_errors() {
    // La cabecera anuncia la mitad de lo que trae el frame:
    // también error, no truncado silencioso a lo anunciado.
    let data = pseudo_random_bytes(1024, 8);
    let lie = data.len() as u64 / 2;
    let frame = frame_with_lying_content_size(&data, lie);
    assert_eq!(
        parse_lz4_frame_header(&frame).expect("lying header still parses"),
        Some(lie)
    );
    match decompress_lz4_frame(&frame, u64::MAX) {
        Ok(out) => assert!(
            false,
            "lying content size must fail, got {} bytes",
            out.len()
        ),
        Err(error) => assert!(
            error.to_string().contains("LZ4"),
            "unexpected error: {error}"
        ),
    }
}

/// Entrada PIT sintética con capacidad MMC (512 B/bloque):
/// para los tests de flasheo LZ4 con límite de capacidad,
/// donde la capacidad del PIT acota la descompresión.
fn mmc_entry(block_count: u32) -> PitEntry {
    PitEntry {
        binary_type: 0,
        device_type: PIT_DEVICE_TYPE_MMC,
        partition_id: 7,
        attributes: 0,
        update_attributes: 0,
        block_size: 0,
        block_count,
        name: "SUPER".to_string(),
        flash_filename: String::new(),
        fota_filename: String::new(),
    }
}

#[test]
fn lz4_lying_header_decode_error_names_partial_write() {
    // Cabecera que miente a la baja (anuncia 30 MiB, trae 31):
    // el decoder LZ4 solo lo descubre al final del frame,
    // DESPUÉS de flashear el primer slice de 30 MiB; el error
    // de decodificación debe decir que la partición puede
    // quedar escrita a medias y que hay que reflashearla.
    // (El chequeo final de tamaño por cabecera es inalcanzable
    // en la práctica: el decoder valida el content size antes;
    // el que sí se alcanza es el de expected_size, ver el test
    // siguiente.) Capacidad MMC 70000 bloques (35,8 MB): ni el
    // pre-chequeo ni el límite duro saltan antes.
    let mib = 1024 * 1024;
    let data = vec![0u8; 31 * mib];
    let frame = frame_with_lying_content_size(&data, (30 * mib) as u64);
    let total = data.len() as u64;
    let (mut session, _written) = fake_session_with_replies(flash_replies_for_len(total));
    let error = session
        .flash_lz4_from_reader(
            &mmc_entry(70000),
            &mut std::io::Cursor::new(frame.as_slice()),
            frame.len() as u64,
            None,
        )
        .expect_err("lying header must fail at the end of the frame");
    let text = error.to_string();
    assert!(
        text.contains("LZ4 frame decode failed"),
        "error must name the decode failure, got: {text}"
    );
    assert!(
        text.contains("may be partially written"),
        "error must warn about the partial write, got: {text}"
    );
    assert!(
        text.contains("reflash required"),
        "error must say a reflash is required, got: {text}"
    );
}

#[test]
fn lz4_expected_size_mismatch_names_partial_write() {
    // Frame sin content size y expected_size distinto de lo
    // decodificado: el chequeo final por expected_size también
    // llega tras flashear el slice y lleva la misma nota.
    let data = pseudo_random_bytes(1000, 13);
    let frame = encode_lz4_frame(&data, None);
    let (mut session, _written) =
        fake_session_with_replies(flash_replies_for_len(data.len() as u64));
    let error = session
        .flash_lz4_from_reader(
            &mmc_entry(100),
            &mut std::io::Cursor::new(frame.as_slice()),
            frame.len() as u64,
            Some(999),
        )
        .expect_err("expected size mismatch must fail");
    let text = error.to_string();
    assert!(
        text.contains("LZ4 decompressed size mismatch"),
        "error must name the mismatch, got: {text}"
    );
    assert!(
        text.contains("may be partially written"),
        "error must warn about the partial write, got: {text}"
    );
    assert!(
        text.contains("reflash required"),
        "error must say a reflash is required, got: {text}"
    );
}

#[test]
fn lz4_limit_error_names_partial_write() {
    // Capacidad MMC de 1 bloque (512 B) y frame honesto de
    // 2000 B SIN content size en la cabecera (si lo trajera,
    // el pre-chequeo lo rechazaría antes de decodificar): el
    // límite duro salta a mitad de decodificación y el error
    // lleva la nota de escritura parcial.
    let data = pseudo_random_bytes(2000, 14);
    let frame = encode_lz4_frame(&data, None);
    let (mut session, _written) = fake_session_with_replies(vec![]);
    let error = session
        .flash_lz4_from_reader(
            &mmc_entry(1),
            &mut std::io::Cursor::new(frame.as_slice()),
            frame.len() as u64,
            None,
        )
        .expect_err("decoded data over capacity must fail");
    let text = error.to_string();
    assert!(
        text.contains("exceeds limit of 512 bytes"),
        "error must name the limit, got: {text}"
    );
    assert!(
        text.contains("may be partially written"),
        "error must warn about the partial write, got: {text}"
    );
    assert!(
        text.contains("reflash required"),
        "error must say a reflash is required, got: {text}"
    );
}

#[test]
fn lz4_content_size_over_max_bytes_errors() {
    // El content size anunciado ya supera el límite: se
    // rechaza antes de descomprimir nada.
    let data = vec![0xAB; 4096];
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    match decompress_lz4_frame(&frame, 1024) {
        Ok(_) => assert!(false, "content size over max_bytes must fail"),
        Err(error) => assert!(
            error.to_string().contains("exceeds limit"),
            "unexpected error: {error}"
        ),
    }
}

#[test]
fn lz4_decoded_over_max_bytes_without_content_size_errors() {
    // Sin content size en la cabecera, el límite se aplica
    // mientras se descomprime (protección contra bombas).
    let data = pseudo_random_bytes(4096, 99);
    let frame = encode_lz4_frame(&data, None);
    match decompress_lz4_frame(&frame, 1024) {
        Ok(_) => assert!(false, "decoded data over max_bytes must fail"),
        Err(error) => assert!(
            error.to_string().contains("exceeds limit"),
            "unexpected error: {error}"
        ),
    }
}

#[test]
fn parse_lz4_frame_header_valid() {
    let data = b"header check";
    let with_size = encode_lz4_frame(data, Some(data.len() as u64));
    assert_eq!(
        parse_lz4_frame_header(&with_size).expect("valid header must parse"),
        Some(data.len() as u64)
    );
    let info = lz4_frame_info(&with_size).expect("valid header must parse");
    assert_eq!(info.header_len, 15);
    assert_eq!(info.block_max_size, 64 * 1024);
    let without_size = encode_lz4_frame(data, None);
    assert_eq!(
        parse_lz4_frame_header(&without_size).expect("valid header must parse"),
        None
    );
    assert_eq!(
        lz4_frame_info(&without_size)
            .expect("valid header must parse")
            .header_len,
        7
    );
}

#[test]
fn parse_lz4_frame_header_truncated_errors() {
    // Cortes en mitad de la cabecera (incluido en mitad del
    // campo content size): todos error, ninguno None ni 0.
    let frame = encode_lz4_frame(b"truncated header", Some(16));
    for cut in [0usize, 3, 6, 10] {
        match parse_lz4_frame_header(&frame[..cut]) {
            Ok(value) => assert!(
                false,
                "header truncated to {cut} bytes must fail, got {value:?}"
            ),
            Err(_) => {}
        }
    }
}

#[test]
fn parse_lz4_frame_header_bad_magic_errors() {
    let mut frame = encode_lz4_frame(b"bad magic", Some(9));
    frame[0] = 0x00;
    match parse_lz4_frame_header(&frame) {
        Ok(_) => assert!(false, "bad magic must fail"),
        Err(_) => {}
    }
    // Magic de frame "skippable": tampoco es una imagen.
    let mut skippable = encode_lz4_frame(b"skippable", Some(9));
    skippable[0..4].copy_from_slice(&0x184D_2A50u32.to_le_bytes());
    match parse_lz4_frame_header(&skippable) {
        Ok(_) => assert!(false, "skippable magic must fail"),
        Err(_) => {}
    }
}

#[test]
fn parse_lz4_frame_header_bad_version_errors() {
    let mut frame = encode_lz4_frame(b"bad version", Some(11));
    frame[4] &= 0x3F; // versión 00 en vez de 01
    match parse_lz4_frame_header(&frame) {
        Ok(_) => assert!(false, "bad version must fail"),
        Err(_) => {}
    }
}

#[test]
fn parse_lz4_frame_header_reserved_bits_errors() {
    let mut frame = encode_lz4_frame(b"reserved", Some(8));
    frame[4] |= 0x02; // bit reservado de FLG
    match parse_lz4_frame_header(&frame) {
        Ok(_) => assert!(false, "reserved FLG bit must fail"),
        Err(_) => {}
    }
    let mut frame = encode_lz4_frame(b"reserved", Some(8));
    frame[5] = 0x00; // id de tamaño de bloque 0 (reservado)
    match parse_lz4_frame_header(&frame) {
        Ok(_) => assert!(false, "reserved block size id must fail"),
        Err(_) => {}
    }
}

#[test]
fn lz4_truncated_frame_errors() {
    // Frame válido al que le faltan bytes de un bloque de
    // datos: error, nunca un prefijo devuelto como si
    // estuviera completo. (Ojo: recortar SOLO el EndMark no
    // falla: el decoder de lz4_flex toma el EOF como fin de
    // frame y el contenido ya está completo y verificado por
    // el content size; por eso los cortes entran en el último
    // bloque, no en la cola.)
    let data = pseudo_random_bytes(200 * 1024, 1234);
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    for cut in [frame.len() - 5, frame.len() / 2] {
        match decompress_lz4_frame(&frame[..cut], u64::MAX) {
            Ok(out) => assert!(false, "truncated frame must fail, got {} bytes", out.len()),
            Err(_) => {}
        }
    }
}

#[test]
fn xxh32_matches_encoder_header_checksum() {
    // El helper que recalcula el checksum de cabecera en los
    // tests de content size mentiroso: si estuviera mal, esos
    // tests rechazarían por checksum y no por el tamaño.
    // Vectores conocidos de xxhash32 (seed 0).
    assert_eq!(xxh32(&[]), 0x02CC_5D05);
    assert_eq!(xxh32(b"a"), 0x550D_7456);
    assert_eq!(xxh32(b"abc"), 0x32D1_53FF);
    let frame = encode_lz4_frame(b"checksum", Some(8));
    let info = lz4_frame_info(&frame).expect("encoder frame must parse");
    assert_eq!(
        frame[info.header_len - 1],
        (xxh32(&frame[4..info.header_len - 1]) >> 8) as u8,
        "xxh32 must reproduce the header checksum the encoder wrote"
    );
}

#[test]
fn lz4_frame_info_rejects_bad_header_checksum() {
    // Corromper el byte de checksum de cabecera debe rechazarse
    // en lz4_frame_info, con y sin content size; el frame intacto
    // sigue parseando (los frames del encoder traen el checksum
    // correcto).
    for content_size in [Some(8u64), None] {
        let mut frame = encode_lz4_frame(b"checksum", content_size);
        let info = lz4_frame_info(&frame).expect("encoder frame must parse");
        frame[info.header_len - 1] ^= 0xFF;
        let error = lz4_frame_info(&frame).expect_err("bad header checksum must fail");
        assert!(
            error.to_string().contains("header checksum"),
            "error must name the header checksum, got: {error}"
        );
    }
}

// --- Transporte serie / begin_with_transport (sin hardware) ---

/// Respuesta Odin de 8 bytes (id + valor, little-endian).
fn odin_response(id: u32, value: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
    out
}

/// Stream en memoria con lo escrito en un búfer compartido,
/// para el test de framing por serie.
struct SharedStream {
    read_data: Vec<u8>,
    read_pos: usize,
    written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

impl std::io::Read for SharedStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.read_pos >= self.read_data.len() {
            return Ok(0);
        }
        let n = (self.read_data.len() - self.read_pos).min(buf.len());
        buf[..n].copy_from_slice(&self.read_data[self.read_pos..self.read_pos + n]);
        self.read_pos += n;
        Ok(n)
    }
}

impl std::io::Write for SharedStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn begin_with_transport_handshake_proto2() {
    // Handshake con un equipo protocolo 2 + LZ4: LOKE, ack
    // 0x64/0x00 con versión 2 en los bits altos y bit 0x8000,
    // y ack 0 a 0x64/0x05. Tarda ~3 s por la pausa de
    // ODIN_SESSION_SETUP_DELAY (aceptable: es el flujo real).
    let fake = FakeOdinTransport::new(
        // Primera packet_reply vacía: la consume el probe
        // DVIF (teléfono que no contesta DVIF).
        vec![Vec::new(), b"LOKE".to_vec()],
        vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ],
    );
    let written = fake.written_handle();
    let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
    assert_eq!(session.protocol_version, 2);
    assert!(session.lz4_supported);
    assert_eq!(session.packet_size, ODIN_PACKET_SIZE_V2);
    assert_eq!(session.transport_description(), "fake");
    // Lo escrito: "DVIF" + "ODIN" + caja 0x64/0x00
    // (intData[0] = 5) + caja 0x64/0x05 (intData[0] = 1 MiB).
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 8 + ODIN_REQUEST_SIZE * 2);
    assert_eq!(&bytes[..4], b"DVIF");
    assert_eq!(&bytes[4..8], b"ODIN");
    let first = &bytes[8..8 + ODIN_REQUEST_SIZE];
    assert_eq!(u32::from_le_bytes(first[0..4].try_into().unwrap()), 0x64);
    assert_eq!(u32::from_le_bytes(first[4..8].try_into().unwrap()), 0x00);
    assert_eq!(u32::from_le_bytes(first[8..12].try_into().unwrap()), 0x05);
    let second = &bytes[8 + ODIN_REQUEST_SIZE..];
    assert_eq!(u32::from_le_bytes(second[0..4].try_into().unwrap()), 0x64);
    assert_eq!(u32::from_le_bytes(second[4..8].try_into().unwrap()), 0x05);
    assert_eq!(
        u32::from_le_bytes(second[8..12].try_into().unwrap()),
        0x100000
    );
}

#[test]
fn begin_with_transport_handshake_mismatch() {
    // El probe DVIF consume el "NOPE" (no parsea como
    // @#...@#) y el handshake lee vacío: sigue dando
    // error "expected LOKE".
    let fake = FakeOdinTransport::new(vec![b"NOPE".to_vec()], vec![]);
    match OdinSession::begin_with_transport(Box::new(fake)) {
        Ok(_) => assert!(false, "expected a handshake mismatch error"),
        Err(error) => assert!(
            error.to_string().contains("expected LOKE"),
            "unexpected error: {error}"
        ),
    }
}

#[test]
fn is_loke_reply_matches_split_and_fail_forms() {
    assert!(is_loke_reply("LOKE"));
    assert!(is_loke_reply("  LOKE\n"));
    assert!(is_loke_reply("FAILLOKE"));
    assert!(!is_loke_reply(""));
    assert!(!is_loke_reply("FAIL"));
    assert!(!is_loke_reply("NOPE"));
    // Una cola DVIF terminada en LOKE no es un LOKE: el
    // bucle lo resuelve con la lectura extra o el reintento.
    assert!(!is_loke_reply("FWVER=3;LOKE"));
}

#[test]
fn begin_with_transport_handshake_retries_empty_first_read() {
    // Handshake con reintentos (odin4 #284): la primera
    // lectura del handshake sale vacía (ODIN perdido o
    // teléfono aún enumerando) y la segunda trae el LOKE:
    // la sesión abre igual, sin rendir el flujo. Tarda
    // ~3 s por la pausa de ODIN_SESSION_SETUP_DELAY.
    let fake = FakeOdinTransport::new(
        // Primera packet_reply vacía: la consume el probe
        // DVIF (teléfono que no contesta DVIF); segunda
        // vacía: primer intento de handshake sin respuesta;
        // tercera: el LOKE del segundo intento.
        vec![Vec::new(), Vec::new(), b"LOKE".to_vec()],
        vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ],
    );
    let written = fake.written_handle();
    let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
    assert_eq!(session.protocol_version, 2);
    // Lo escrito: "DVIF" + "ODIN" (intento 1, sin
    // respuesta) + "ODIN" (intento 2) + las dos cajas.
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 12 + ODIN_REQUEST_SIZE * 2);
    assert_eq!(&bytes[..4], b"DVIF");
    assert_eq!(&bytes[4..8], b"ODIN");
    assert_eq!(&bytes[8..12], b"ODIN");
}

#[test]
fn begin_with_transport_handshake_silent_phone_reports_no_reply() {
    // Teléfono en silencio total (ni DVIF ni ODIN, 5
    // intentos): el error sigue diciendo "expected LOKE"
    // pero añade el diagnóstico (no contestó a nada).
    // Tarda ~2 s por las pausas entre intentos.
    let fake = FakeOdinTransport::new(vec![Vec::new()], vec![]);
    match OdinSession::begin_with_transport(Box::new(fake)) {
        Ok(_) => assert!(false, "expected a handshake error"),
        Err(error) => {
            let text = error.to_string();
            assert!(text.contains("expected LOKE"), "unexpected error: {text}");
            assert!(
                text.contains("no contestó ni a DVIF ni a ODIN"),
                "unexpected error: {text}"
            );
        }
    }
}

#[test]
fn begin_with_transport_dvif_split_across_reads() {
    // La respuesta DVIF partida en dos lecturas (lo que pasa
    // por serie: un read() devuelve lo que hay en el buffer).
    // El probe la acumula hasta el cierre "=@#", el handshake
    // lee su LOKE y la sesión abre con la info DVIF. Sin el
    // arreglo, el handshake leía el segundo trozo ("FWVER=...")
    // y fallaba con "expected LOKE" (flasheo del A115F por
    // COM6, 2026-11-23). Tarda ~3 s por la pausa de
    // ODIN_SESSION_SETUP_DELAY (aceptable: es el flujo real).
    let fake = FakeOdinTransport::new(
        vec![
            b"@#MODEL=SM-A115F;UN=00112233445566778899;CAPA=32;".to_vec(),
            format!(
                "VENDOR=SAMSUNG;FWVER=3;PRODUCT=QX63AB;SALES=SER;VER=A115FXXS6CWK2;DID=000012345678;RAND={}=@#",
                "A".repeat(43)
            )
            .into_bytes(),
            b"LOKE".to_vec(),
        ],
        vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ],
    );
    let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
    assert_eq!(session.protocol_version, 2);
    let info = session.download_info.expect("DVIF info must be present");
    assert_eq!(info.model.as_deref(), Some("SM-A115F"));
    assert_eq!(info.ver.as_deref(), Some("A115FXXS6CWK2"));
    assert_eq!(info.vendor.as_deref(), Some("SAMSUNG"));
}

/// Cadena DVIF con la forma de la real (valores sintéticos):
/// todos los campos parsean, incluido RAND con su padding
/// base64, y las claves desconocidas se ignoran.
#[test]
fn parse_download_info_full_string() {
    let text = format!(
        "@#MODEL=SM-A115F;UN=00112233445566778899;CAPA=32;VENDOR=SAMSUNG;FWVER=3;PRODUCT=QX63AB;SALES=SER;VER=A115FXXS6CWK2;DID=000012345678;RAND={}=@#",
        "A".repeat(43)
    );
    let info = parse_download_info(&text).expect("full DVIF string must parse");
    assert_eq!(info.model.as_deref(), Some("SM-A115F"));
    assert_eq!(info.un.as_deref(), Some("00112233445566778899"));
    assert_eq!(info.capa.as_deref(), Some("32"));
    assert_eq!(info.vendor.as_deref(), Some("SAMSUNG"));
    assert_eq!(info.fwver.as_deref(), Some("3"));
    assert_eq!(info.product.as_deref(), Some("QX63AB"));
    assert_eq!(info.sales.as_deref(), Some("SER"));
    assert_eq!(info.ver.as_deref(), Some("A115FXXS6CWK2"));
    assert_eq!(info.did.as_deref(), Some("000012345678"));
    let rand = info.rand.as_deref().expect("RAND must parse");
    assert_eq!(rand.len(), 44);
    assert!(rand.ends_with('='));
}

/// DVIF con las dos claves que SharpOdinClient lista en
/// PrintInfo y ALEJA no parseaba: TMU_TEMP y PROV.
/// (PROV va en medio: el último valor de la cadena se queda
/// con el '=' final — el padding base64 de RAND — y aquí se
/// prueba el valor limpio.)
#[test]
fn parse_download_info_tmu_temp_and_prov() {
    let info = parse_download_info("@#MODEL=SM-A115F;TMU_TEMP=42;PROV=1;VER=A115FXXS6CWK2=@#")
        .expect("DVIF with TMU_TEMP and PROV must parse");
    assert_eq!(info.model.as_deref(), Some("SM-A115F"));
    assert_eq!(info.tmu_temp.as_deref(), Some("42"));
    assert_eq!(info.prov.as_deref(), Some("1"));
}

#[test]
fn parse_download_info_rejects_without_wrapper() {
    assert!(parse_download_info("MODEL=SM-A115F;VER=A115FXXS6CWK2").is_none());
    assert!(parse_download_info("@#MODEL=SM-A115F;VER=A115FXXS6CWK2").is_none());
    assert!(parse_download_info("MODEL=SM-A115F;VER=A115FXXS6CWK2@#").is_none());
}

#[test]
fn parse_download_info_empty_and_unknown_only() {
    assert!(parse_download_info("").is_none());
    assert!(parse_download_info("@#@#").is_none());
    assert!(parse_download_info("@#FOO=bar;BAZ=qux=@#").is_none());
    // Par sin `=` se ignora, pero un campo conocido basta.
    let info = parse_download_info("@#GARBAGE;MODEL=SM-A115F;NOEQUALS=@#")
        .expect("known field must parse");
    assert_eq!(info.model.as_deref(), Some("SM-A115F"));
    assert!(info.ver.is_none());
}

#[test]
fn begin_with_transport_keeps_dvif_info() {
    // El teléfono contesta DVIF con la cadena @#...@# y
    // luego LOKE al handshake: la sesión guarda la info.
    // Tarda ~3 s por la pausa de inicio.
    let dvif = format!(
        "@#MODEL=SM-A115F;UN=00112233445566778899;CAPA=32;VENDOR=SAMSUNG;FWVER=3;PRODUCT=QX63AB;SALES=SER;VER=A115FXXS6CWK2;DID=000012345678;RAND={}=@#",
        "A".repeat(43)
    );
    let fake = FakeOdinTransport::new(
        vec![dvif.into_bytes(), b"LOKE".to_vec()],
        vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ],
    );
    let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
    let info = session
        .download_info
        .as_ref()
        .expect("DVIF info must be kept");
    assert_eq!(info.model.as_deref(), Some("SM-A115F"));
    assert_eq!(info.ver.as_deref(), Some("A115FXXS6CWK2"));
    assert_eq!(session.protocol_version, 2);
}

#[test]
fn begin_with_transport_without_dvif_reply_opens_normally() {
    // El teléfono no contesta DVIF (primera lectura vacía):
    // la sesión abre igual y download_info queda en None.
    // Tarda ~3 s por la pausa de inicio.
    let fake = FakeOdinTransport::new(
        vec![Vec::new(), b"LOKE".to_vec()],
        vec![
            odin_response(ODIN_CMD_SESSION, (2 << 16) | 0x8000),
            odin_response(ODIN_CMD_SESSION, 0),
        ],
    );
    let session = OdinSession::begin_with_transport(Box::new(fake)).unwrap();
    assert!(session.download_info.is_none());
    assert_eq!(session.protocol_version, 2);
}

#[test]
fn framing_serial_matches_request_box() {
    // Por serie salen los mismos 1024 bytes que por bulk:
    // la caja de comando se escribe íntegra, con id,
    // subcomando e intData en little-endian y el resto a cero.
    let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let stream = SharedStream {
        read_data: Vec::new(),
        read_pos: 0,
        written: std::sync::Arc::clone(&written),
    };
    let mut transport = SerialTransport::from_stream(Box::new(stream), "COM6");
    let request = build_request_box(ODIN_CMD_SESSION, 0x00, &[0x05]);
    transport.write(&request, ODIN_COMMAND_TIMEOUT).unwrap();
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), ODIN_REQUEST_SIZE);
    assert_eq!(&bytes[..], &request[..]);
    assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0x64);
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0x00);
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0x05);
    assert!(bytes[12..].iter().all(|byte| *byte == 0));
}

// --- Flasheo por streaming (TOP 10 ítem 8) ---
// El camino nuevo (flash_from_reader / flash_lz4_from_reader /
// flash_lz4_compressed_from_reader / flash_zeros) debe mandar
// exactamente los mismos bytes por el cable que el camino viejo
// con la imagen entera en RAM: misma secuencia de cajas y mismos
// trozos. Cada test corre los dos caminos contra dos sesiones
// falsas con las mismas respuestas enlatadas y compara el búfer
// completo de lo escrito.

/// Respuestas enlatadas para flashear `total_len` bytes por el
/// camino crudo o LZ4 con descompresión en el host: set_total,
/// y por slice (30 MiB) 0x66/0x00, 0x66/0x02, un ACK por trozo
/// de 1 MiB (con el índice del trozo, como exige
/// send_slice_chunks) y 0x66/0x03. Los valores de las cajas no
/// importan (el fake las sirve en orden); solo el conteo, el
/// orden y el índice del ACK.
fn flash_replies_for_len(total_len: u64) -> Vec<Vec<u8>> {
    let mut replies = vec![odin_response(ODIN_CMD_SESSION, 0)];
    let mut remaining = total_len;
    while remaining > 0 {
        let slice = remaining.min(OdinSession::MAX_SLICE_SIZE as u64);
        replies.push(odin_response(ODIN_CMD_TRANSMIT, 0));
        replies.push(odin_response(ODIN_CMD_TRANSMIT, 0));
        let chunks = slice.div_ceil(ODIN_PACKET_SIZE_V2 as u64);
        for index in 0..chunks {
            replies.push(odin_response(ODIN_STREAMING_CHUNK_ACK, index as u32));
        }
        replies.push(odin_response(ODIN_CMD_TRANSMIT, 0));
        remaining -= slice;
    }
    replies
}

#[test]
fn flash_from_reader_matches_flash_byte_for_byte() {
    // 300 B, 1 slice, 1 trozo: el camino por streaming manda
    // exactamente lo mismo que flash() con la imagen entera.
    let data = vec![0xABu8; 300];
    let (mut old_session, old_written) = fake_session_with_replies(flash_300b_replies());
    old_session
        .flash(&super_entry(), &data)
        .expect("fake flash must succeed");
    let (mut new_session, new_written) = fake_session_with_replies(flash_300b_replies());
    new_session
        .flash_from_reader(
            &super_entry(),
            &mut std::io::Cursor::new(data.as_slice()),
            data.len() as u64,
        )
        .expect("fake streaming flash must succeed");
    assert_eq!(written_bytes(&old_written), written_bytes(&new_written));
    // Y el contenido del trozo es la imagen tal cual (300 B
    // de 0xAB + relleno a 1 MiB con ceros): comprobación
    // independiente del camino viejo.
    let bytes = written_bytes(&new_written);
    let chunk_start = 8 + 5 * ODIN_REQUEST_SIZE;
    assert_eq!(&bytes[chunk_start..chunk_start + 300], data.as_slice());
    assert!(bytes[chunk_start + 300..chunk_start + 1_048_576]
        .iter()
        .all(|byte| *byte == 0));
}

#[test]
fn flash_from_reader_streams_31_mib_in_two_slices() {
    // 31 MiB: dos slices (30 MiB + 1 MiB) y 31 trozos de 1 MiB.
    // La comparación del búfer entero fija el corte entre
    // slices y el flag de último slice del commit.
    let mib = 1024 * 1024;
    let data = vec![0xABu8; 31 * mib];
    let total = data.len() as u64;
    let (mut old_session, old_written) = fake_session_with_replies(flash_replies_for_len(total));
    old_session
        .flash(&super_entry(), &data)
        .expect("fake flash must succeed");
    let (mut new_session, new_written) = fake_session_with_replies(flash_replies_for_len(total));
    new_session
        .flash_from_reader(
            &super_entry(),
            &mut std::io::Cursor::new(data.as_slice()),
            total,
        )
        .expect("fake streaming flash must succeed");
    let old_bytes = written_bytes(&old_written);
    let new_bytes = written_bytes(&new_written);
    assert_eq!(old_bytes, new_bytes);
    // "ODIN" + inicio (2 cajas) + set_total (1) + 2 slices
    // (3 cajas cada uno) + 31 trozos de 1 MiB.
    assert_eq!(old_bytes.len(), 8 + 9 * ODIN_REQUEST_SIZE + 31 * mib);
    // El segundo slice empieza tras el commit del primero:
    // 0x66/0x00 en ese offset.
    let second_slice = 8 + 6 * ODIN_REQUEST_SIZE + 30 * mib;
    assert_eq!(box_at(&old_bytes, second_slice), (ODIN_CMD_TRANSMIT, 0x00));
    // Contenido independiente: los 31 trozos llevan 0xAB.
    let chunk1 = 8 + 5 * ODIN_REQUEST_SIZE;
    assert!(old_bytes[chunk1..chunk1 + 30 * mib]
        .iter()
        .all(|byte| *byte == 0xAB));
    let chunk2 = 8 + 8 * ODIN_REQUEST_SIZE + 30 * mib;
    assert!(old_bytes[chunk2..chunk2 + mib]
        .iter()
        .all(|byte| *byte == 0xAB));
}

#[test]
fn flash_from_reader_rejects_truncated_stream() {
    // El lector trae 100 bytes pero anuncia 300: read_exact
    // falla antes de confirmar ningún slice.
    let data = vec![0xABu8; 100];
    let (mut session, _written) =
        fake_session_with_replies(vec![odin_response(ODIN_CMD_SESSION, 0)]);
    let error = session
        .flash_from_reader(
            &super_entry(),
            &mut std::io::Cursor::new(data.as_slice()),
            300,
        )
        .expect_err("a truncated stream must fail");
    assert!(
        error.to_string().contains("short image data"),
        "got: {error}"
    );
}

#[test]
fn flash_lz4_from_reader_matches_flash_lz4() {
    // 200 KiB de patrón, 1 slice, 1 trozo: la descompresión
    // por bloques manda exactamente lo mismo que descomprimir
    // el frame entero y flashear el Vec resultante.
    let mut data = Vec::with_capacity(200 * 1024);
    while data.len() < 200 * 1024 {
        data.extend_from_slice(b"0123456789abcdef");
    }
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    let (mut old_session, old_written) = fake_session_with_replies(flash_300b_replies());
    old_session
        .flash_lz4(&super_entry(), &frame, None)
        .expect("fake flash_lz4 must succeed");
    let (mut new_session, new_written) = fake_session_with_replies(flash_300b_replies());
    new_session
        .flash_lz4_from_reader(
            &super_entry(),
            &mut std::io::Cursor::new(frame.as_slice()),
            frame.len() as u64,
            None,
        )
        .expect("fake streaming flash_lz4 must succeed");
    assert_eq!(written_bytes(&old_written), written_bytes(&new_written));
    // Contenido independiente: el trozo lleva los 200 KiB
    // descomprimidos tal cual (no el frame LZ4).
    let bytes = written_bytes(&new_written);
    let chunk_start = 8 + 5 * ODIN_REQUEST_SIZE;
    assert_eq!(
        &bytes[chunk_start..chunk_start + data.len()],
        data.as_slice()
    );
}

#[test]
fn flash_lz4_from_reader_streams_31_mib_in_two_slices() {
    // 31 MiB de ceros (frame pequeño, bloques de 64 KiB):
    // la descompresión por bloques corta en los mismos dos
    // slices que el camino viejo (30 MiB + 1 MiB).
    let mib = 1024 * 1024;
    let data = vec![0u8; 31 * mib];
    let frame = encode_lz4_frame(&data, Some(data.len() as u64));
    let total = data.len() as u64;
    let (mut old_session, old_written) = fake_session_with_replies(flash_replies_for_len(total));
    old_session
        .flash_lz4(&super_entry(), &frame, None)
        .expect("fake flash_lz4 must succeed");
    let (mut new_session, new_written) = fake_session_with_replies(flash_replies_for_len(total));
    new_session
        .flash_lz4_from_reader(
            &super_entry(),
            &mut std::io::Cursor::new(frame.as_slice()),
            frame.len() as u64,
            None,
        )
        .expect("fake streaming flash_lz4 must succeed");
    let old_bytes = written_bytes(&old_written);
    let new_bytes = written_bytes(&new_written);
    assert_eq!(old_bytes, new_bytes);
    assert_eq!(old_bytes.len(), 8 + 9 * ODIN_REQUEST_SIZE + 31 * mib);
    // Contenido independiente: los 31 trozos llevan ceros
    // (la imagen eran 31 MiB de ceros).
    let chunk1 = 8 + 5 * ODIN_REQUEST_SIZE;
    assert!(old_bytes[chunk1..chunk1 + 30 * mib]
        .iter()
        .all(|byte| *byte == 0));
    let chunk2 = 8 + 8 * ODIN_REQUEST_SIZE + 30 * mib;
    assert!(old_bytes[chunk2..chunk2 + mib]
        .iter()
        .all(|byte| *byte == 0));
}

#[test]
fn flash_lz4_compressed_from_reader_matches_passthrough() {
    // Frame con bloques de 1 MiB (lo que LOKE acepta): 2,5 MiB
    // en 3 bloques, un solo slice comprimido. El camino por
    // streaming manda exactamente lo mismo que
    // flash_lz4_compressed() con el frame entero.
    let mib = 1024 * 1024;
    let mut data = Vec::with_capacity(2 * mib + mib / 2);
    while data.len() < 2 * mib + mib / 2 {
        data.extend_from_slice(b"0123456789abcdef");
    }
    let frame = encode_lz4_frame_with_block_size(
        &data,
        Some(data.len() as u64),
        lz4_flex::frame::BlockSize::Max1MB,
    );
    let (mut old_session, old_written) = fake_session_with_replies(flash_300b_replies());
    assert!(
        old_session.accepts_lz4_passthrough(&frame),
        "the 1 MiB-block fixture must satisfy the passthrough envelope"
    );
    old_session
        .flash_lz4_compressed(&super_entry(), &frame)
        .expect("fake passthrough must succeed");
    let (mut new_session, new_written) = fake_session_with_replies(flash_300b_replies());
    new_session
        .flash_lz4_compressed_from_reader(
            &super_entry(),
            &mut std::io::Cursor::new(frame.as_slice()),
            frame.len() as u64,
        )
        .expect("fake streaming passthrough must succeed");
    assert_eq!(written_bytes(&old_written), written_bytes(&new_written));
    // Contenido independiente: el trozo lleva los bloques
    // comprimidos tal cual (frame sin cabecera ni EndMark),
    // no la imagen descomprimida.
    let info = lz4_frame_info(&frame).expect("fixture frame must parse");
    let slice_len = frame.len() - info.header_len - 4;
    let bytes = written_bytes(&new_written);
    // DVIF (4) + ODIN (4) + 5 cajas antes del trozo: 0x64/0x00,
    // 0x64/0x05, 0x64/0x02 (total), 0x66/0x05 y 0x66/0x06.
    let chunk_start = 8 + 5 * ODIN_REQUEST_SIZE;
    assert_eq!(
        &bytes[chunk_start..chunk_start + slice_len],
        &frame[info.header_len..frame.len() - 4]
    );
}

#[test]
fn flash_zeros_writes_only_zeros() {
    // 300 ceros por streaming: el trozo mandado es solo ceros
    // (relleno a packet_size incluido), sin construir la imagen
    // en RAM. El anuncio del slice es 300 redondeado a 128 KiB.
    let (mut session, written) = fake_session_with_replies(flash_300b_replies());
    session
        .flash_zeros(&super_entry(), 300)
        .expect("fake flash_zeros must succeed");
    let bytes = written_bytes(&written);
    // "DVIF" + "ODIN" + inicio (2 cajas) + set_total (1) +
    // slice (3 cajas) + 1 trozo de 1 MiB. El prefijo es de
    // 8 bytes, no 4: el probe DVIF escribe "DVIF" antes del
    // handshake "ODIN" (mismo desfase que el fix O1 en
    // flash_lz4_compressed_from_reader). Los helpers
    // written_box/written_int_data asumen solo "ODIN" (base
    // 4), así que aquí se usan box_at/int_data_at con
    // offsets absolutos de base 8.
    assert_eq!(bytes.len(), 8 + 6 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(box_at(&bytes, 8 + 2 * ODIN_REQUEST_SIZE), (0x64, 0x02));
    assert_eq!(int_data_at(&bytes, 8 + 2 * ODIN_REQUEST_SIZE, 0), 300);
    assert_eq!(
        box_at(&bytes, 8 + 4 * ODIN_REQUEST_SIZE),
        (ODIN_CMD_TRANSMIT, 0x02)
    );
    assert_eq!(int_data_at(&bytes, 8 + 4 * ODIN_REQUEST_SIZE, 0), 131_072);
    let chunk_start = 8 + 5 * ODIN_REQUEST_SIZE;
    assert!(bytes[chunk_start..chunk_start + 1_048_576]
        .iter()
        .all(|byte| *byte == 0));
    // El commit lleva el tamaño REAL del slice (300), no el
    // anunciado.
    let commit = 8 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, commit), (ODIN_CMD_TRANSMIT, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 1), 300);
}
