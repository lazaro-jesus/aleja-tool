// Tests del protocolo Odin (extraídos de samsung/odin.rs).
// Módulo hijo de odin: `use super::*` sigue viendo los ítems
// privados de odin/mod.rs y los re-exports de pit.rs y lz4.rs.

use super::*;
use super::fake_transport::FakeOdinTransport;
use super::pit::{save_pit_backup_to, PIT_ENTRY_SIZE, PIT_HEADER_SIZE, PIT_MAGIC};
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
    let parsed =
        OdinResponse::parse(&[0x01, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]).unwrap();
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
    let (mut session, written) =
        fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
    session.finish_to_download().unwrap();

    let bytes = written_bytes(&written);
    assert_eq!(written_box(&bytes, 2), (ODIN_CMD_CLOSE, 0x00));
    assert_eq!(written_box(&bytes, 3), (ODIN_CMD_CLOSE, 0x02));
}

/// Caja de comando en `written` en el índice `n` (tras el
/// "ODIN" inicial de 4 bytes): devuelve (id, subcomando).
fn written_box(bytes: &[u8], n: usize) -> (u32, u32) {
    let base = 4 + n * ODIN_REQUEST_SIZE;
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
    let data_at = 4 + 4 * ODIN_REQUEST_SIZE;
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
    let callback: FlashProgressCallback =
        std::sync::Arc::new(move |snapshot: &FlashProgress| {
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
    replies.extend(flash_300b_replies());
    replies.extend(flash_300b_replies());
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
    // "ODIN" + inicio (2 cajas) + anuncio (1 caja) + 2
    // flasheos (0x66/0x00, 0x66/0x02, trozo de 1 MiB,
    // 0x66/0x03 cada uno): 9 cajas + 2 MiB de datos.
    assert_eq!(bytes.len(), 4 + 9 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
    // La única caja 0x64/0x02 es el anuncio, con el total
    // de sesión (10 000), no el tamaño de la partición.
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    assert_eq!(written_int_data(&bytes, 2, 0), 10_000);
    assert_eq!(written_int_data(&bytes, 2, 1), 0);
    // Primer flasheo: 0x66/0x00 directo, sin 0x64/0x02.
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
    assert_eq!(written_box(&bytes, 4), (0x66, 0x02));
    // Segundo flasheo: 0x66/0x00 directo, sin 0x64/0x02.
    let second = 4 + 6 * ODIN_REQUEST_SIZE + 1_048_576;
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
    // Solo el inicio: "ODIN" + 2 cajas, sin 0x64/0x02.
    assert_eq!(bytes.len(), 4 + 2 * ODIN_REQUEST_SIZE);
}

#[test]
fn finish_with_reboot_closes_then_reboots_in_order() {
    // finish(true): primero el cierre (0x67/0x00) y luego
    // el reinicio (0x67/0x01), en ese orden. El éxito solo
    // dice que la orden se envió, no que el teléfono reinició.
    let (mut session, written) =
        fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
    session.finish(true).expect("finish must succeed");
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2 cajas) + cierre + reinicio.
    assert_eq!(bytes.len(), 4 + 4 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
    assert_eq!(written_box(&bytes, 3), (0x67, 0x01));
}

#[test]
fn finish_with_reboot_skips_reboot_when_close_fails() {
    // Si el cierre (0x67/0x00) falla (ack no cero), NO se
    // envía el reinicio y el error del cierre se propaga
    // (bug real: finish() lo enviaba igual).
    let (mut session, written) =
        fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 1)]);
    let result = session.finish(true);
    assert!(result.is_err(), "a failed close must fail finish");
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2 cajas) + cierre: sin 0x67/0x01.
    assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 2), (0x67, 0x00));
}

#[test]
fn finish_without_reboot_sends_close_only() {
    // finish(false): solo el cierre, sin reinicio.
    let (mut session, written) =
        fake_session_with_replies(vec![odin_response(ODIN_CMD_CLOSE, 0)]);
    session.finish(false).expect("finish must succeed");
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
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
    let (mut session, _written) =
        fake_session_with_replies(vec![odin_response(ODIN_CMD_PIT, 500)]);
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
    let result =
        session.overwrite_partitions_with_zeros_and_reboot(std::slice::from_ref(&entry));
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
fn erase_and_reboot_dry_run_writes_nothing() {
    // En dry-run no se borra ni se reinicia: el helper
    // anota el plan y no manda ni la caja 0x64/0x07 ni
    // el cierre ni el reinicio.
    let (mut session, written) = fake_session_with_replies(vec![]);
    session.set_dry_run(true);
    let before = written_bytes(&written).len();
    let outcome = session.erase_userdata_and_reboot().unwrap();
    assert_eq!(outcome.sectors, 0);
    assert!(!outcome.reboot_sent);
    assert_eq!(written_bytes(&written).len(), before);
    assert!(session.dry_run_plan().contains("odin erase userdata"));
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
    assert_eq!(bytes.len(), 4 + 5 * ODIN_REQUEST_SIZE);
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
    assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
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
    assert_eq!(zeroable.len(), 54);
    assert!(zeroable.iter().all(|e| e.name != "userdata"));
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
    assert_eq!(zeroable.len(), 54);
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
    assert!(validate_partition_zero_selection(
        &parsed,
        &["nope".to_string()]
    )
    .is_err());
    assert!(validate_partition_zero_selection(&parsed, &[]).is_err());
    match validate_partition_zero_selection(&parsed, &["userdata".to_string()]) {
        Ok(_) => assert!(false, "userdata must be rejected"),
        Err(error) => assert!(
            error.to_string().contains("erase userdata"),
            "unexpected error: {error}"
        ),
    }
    let ok = validate_partition_zero_selection(
        &parsed,
        &["cache".to_string(), "cache".to_string()],
    )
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
/// (tras el "ODIN" inicial de 4 bytes). Solo vale para
/// cajas consecutivas: tras un trozo de datos, las cajas
/// siguientes se desplazan (ver box_at).
fn written_int_data(bytes: &[u8], n: usize, i: usize) -> u32 {
    let base = 4 + n * ODIN_REQUEST_SIZE + 8 + i * 4;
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
    assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_box(&bytes, 2), (0x64, 0x02));
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
    assert_eq!(written_box(&bytes, 4), (0x66, 0x02));
    assert_eq!(written_int_data(&bytes, 4, 0), 1_048_576);
    // Tras el trozo de 1 MiB: 0x66/0x03, cierre y reinicio.
    let commit = 4 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, commit), (0x66, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 1), 1_048_576);
    assert_eq!(box_at(&bytes, commit + ODIN_REQUEST_SIZE), (0x67, 0x00));
    assert_eq!(
        box_at(&bytes, commit + 2 * ODIN_REQUEST_SIZE),
        (0x67, 0x01)
    );
    // El trozo mandado al equipo es solo ceros, del
    // tamaño exacto de la partición.
    let chunk_start = 4 + 5 * ODIN_REQUEST_SIZE;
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
    assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
    assert_eq!(written_int_data(&bytes, 4, 0), 524_288);
    let commit = 4 + 5 * ODIN_REQUEST_SIZE + 1_048_576;
    assert_eq!(box_at(&bytes, commit), (0x66, 0x03));
    assert_eq!(int_data_at(&bytes, commit, 1), 524_288);
    let chunk_start = 4 + 5 * ODIN_REQUEST_SIZE;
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
    assert_eq!(bytes.len(), 4 + 12 * ODIN_REQUEST_SIZE + 2 * 1_048_576);
    // Cierre y reinicio, tras los dos trozos de 1 MiB.
    let close = 4 + 10 * ODIN_REQUEST_SIZE + 2 * 1_048_576;
    assert_eq!(box_at(&bytes, close), (0x67, 0x00));
    assert_eq!(box_at(&bytes, close + ODIN_REQUEST_SIZE), (0x67, 0x01));
    let first_chunk = 4 + 5 * ODIN_REQUEST_SIZE;
    let second_chunk = 4 + 9 * ODIN_REQUEST_SIZE + 1_048_576;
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
    assert_eq!(partition_capacity(&super_entry).unwrap(), Some(6_081_740_800));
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
fn zero_overwrite_dry_run_records_plan_and_sends_nothing() {
    // En dry-run se valida y se anota el plan (partición
    // + tamaño de ceros), sin enviar nada ni reiniciar.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let persistent = parsed.find_entry("persistent").unwrap().clone();
    let (mut session, written) = fake_session_with_replies(vec![]);
    session.set_dry_run(true);
    let before = written_bytes(&written).len();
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
    assert!(!outcome.reboot_sent);
    assert_eq!(written_bytes(&written).len(), before);
    let plan = session.dry_run_plan();
    assert!(plan.contains("overwrite partition with zeros"));
    assert!(plan.contains("frp"));
    assert!(plan.contains("1048576"));
    assert!(plan.contains("persistent"));
    assert!(plan.contains("524288"));
    assert!(plan.contains("NOT a real erase"));
}

#[test]
fn zero_overwrite_flash_failure_sends_no_reboot() {
    // Si la escritura falla, no se manda ni el cierre ni
    // el reinicio: el equipo se queda en Download.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let (mut session, written) =
        fake_session_with_replies(vec![odin_response(0xffff_ffff, 0)]);
    let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
    assert!(result.is_err());
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 4 + 3 * ODIN_REQUEST_SIZE);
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
    super::fake_transport::session_with_exclusive_port(
        vec![b"LOKE".to_vec()],
        replies,
        "COM6",
    )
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
    let (mut session, written, controls, _registry) =
        fake_exclusive_session_with_controls(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert!(outcome.port_reopened);
    assert_eq!(controls.reopen_count(), 1);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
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
    let (mut session, written, controls, _registry) =
        fake_exclusive_session_with_controls(replies);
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
    assert_eq!(bytes.len(), 4 + 9 * ODIN_REQUEST_SIZE + 1_048_576);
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
    assert_eq!(bytes.len(), 4 + 2 * ODIN_REQUEST_SIZE);
}

#[test]
fn zero_overwrite_later_write_failure_is_not_retried() {
    // El reintento cubre SOLO la primera escritura
    // (set_total_bytes). Si falla una escritura posterior
    // (aquí la 0x66/0x00), el error se propaga sin reabrir
    // de nuevo: solo la reapertura proactiva queda contada.
    let parsed = parse_pit(&a505g_pit_bytes()).unwrap();
    let frp = parsed.find_entry("frp").unwrap().clone();
    let mut replies = one_partition_flash_replies();
    replies.push(odin_response(ODIN_CMD_CLOSE, 0));
    let (mut session, written, controls) = fake_session_with_controls(replies);
    // Escrituras del transporte: 0 "ODIN", 1 y 2 inicio
    // de sesión, 3 set_total_bytes, 4 la 0x66/0x00.
    controls.set_fail_write_index(Some(4));
    let result = session.overwrite_partitions_with_zeros_and_reboot(&[frp]);
    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("Access is denied"),
        "unexpected error: {message}"
    );
    assert_eq!(controls.reopen_count(), 1);
    let bytes = written_bytes(&written);
    // "ODIN" + inicio (2) + set_total + 0x66/0x00 fallida.
    assert_eq!(bytes.len(), 4 + 4 * ODIN_REQUEST_SIZE);
    assert_eq!(written_box(&bytes, 3), (0x66, 0x00));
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
    let (mut session, written, controls, _registry) =
        fake_exclusive_session_with_controls(replies);
    let outcome = session
        .overwrite_partitions_with_zeros_and_reboot(&[frp])
        .unwrap();
    assert!(outcome.port_reopened);
    assert_eq!(controls.reopen_count(), 1);
    assert!(outcome.reboot_sent);
    let bytes = written_bytes(&written);
    assert_eq!(bytes.len(), 4 + 8 * ODIN_REQUEST_SIZE + 1_048_576);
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
    let (mut session, written, controls, registry) =
        fake_exclusive_session_with_controls(vec![]);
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
    assert_eq!(bytes.len(), 4 + 2 * ODIN_REQUEST_SIZE);
}

#[test]
fn open_with_retries_succeeds_on_third_attempt() {
    // Dos aperturas fallidas (handshake inestable) y la
    // tercera abre la sesión: el flujo no se rinde al
    // primer LOKE vacío.
    use std::cell::Cell;
    use std::rc::Rc;
    let failures = Rc::new(Cell::new(0));
    let session = OdinSession::open_with_retries(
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
    match OdinSession::open_with_retries(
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
    let (data, info) =
        synthetic_frame(11, &[mib, mib, mib / 2], 2 * mib as u64 + mib as u64 / 2);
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
        self.written.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend_from_slice(buf);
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
