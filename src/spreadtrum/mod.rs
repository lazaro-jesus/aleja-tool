// spreadtrum/ — Unisoc / Spreadtrum (SPD) download mode (BSL/FDL), con Rust y nusb 0.2.9
//
// Repartido en tres ficheros (reorganización 2026-11-18, sin cambios
// de comportamiento): protocol.rs (tramas HDLC, checksums, paquetes
// BSL y SpdError), transport.rs (apertura bulk + CDC y lectura de
// tramas) y commands.rs (SpdSession y los comandos). La API pública
// se re-exporta aquí, así que `crate::spreadtrum::SpdSession` y
// demás rutas siguen funcionando sin cambios.
//
// Qué es: la parte de la herramienta que habla con un teléfono Unisoc /
// Spreadtrum cuando está en modo descarga (BootROM). Es el protocolo que
// usan ResearchDownload / SPD Upgrade Tool y la herramienta abierta
// spd_dump: handshake con el BootROM, carga de FDL1 y FDL2 en RAM y, una
// vez FDL2 está corriendo, lectura y escritura de flash por dirección.
//
// Cómo se entra: con el teléfono apagado, se conecta el USB manteniendo
// pulsada la tecla de arranque (normalmente Volumen Abajo, varía por
// modelo). El equipo aparece como USB 1782:4d00 durante unos ~20 s;
// pasado ese tiempo el BootROM deja de responder ("deaf") y hay que
// desenchufar y volver a intentarlo. Por eso connect() hay que llamarlo
// en cuanto aparece el dispositivo, no minutos después.
//
// Secuencia completa (verificada):
//   1. CHECK_BAUD (byte 0x7E "pelado") -> BSL_REP_VER ("SPRD3").
//   2. CONNECT (0x00) -> ACK (0x80).
//   3. Subir FDL1: START_DATA (dirección + tamaño) -> MIDST_DATA en
//      trozos de 528 bytes -> END_DATA -> EXEC_DATA (dirección).
//   4. Al ejecutar FDL1 el equipo se re-enumera: hay que reabrir el
//      transporte y repetir el handshake, ya con el checksum FDL.
//      La versión pasa a ser "Spreadtrum Boot Block version 1.1".
//   5. Subir FDL2 igual que FDL1, pero SIN reconectar después.
//      Se verifica con CHANGE_BAUD a 921600.
//   6. Operaciones de flash con FDL2: READ_FLASH por dirección,
//      escritura con START_DATA / MIDST_DATA / END_DATA, RESET.
//
// El protocolo (trama HDLC, checksums, comandos 0x00-0x09, respuestas
// 0x80/0x81) está verificado contra varias fuentes independientes:
//   - "Opus Spreadtrum", de chronovirus (autor de uniflash):
//     https://archive.luxferre.top/chronovirus/2021/12/18/Opus-Spreadtrum/
//   - UltronTool docs/PROTOCOL.md §13, portado de spd_dump.c + spd_cmd.h:
//     https://github.com/redminote11tech/ultrontool/blob/HEAD/docs/PROTOCOL.md
//   - La respuesta BSL_REP_VER = 0x81 se confirma además con los bytes
//     en crudo de un log real (issue #13 de spreadtrum_flash):
//     `7e 00 81 00 22 "Spreadtrum Boot Block version 1.2\0" ...`
//   - La tabla de particiones (nombre UTF-16LE de 36 unidades + tamaño
//     LE u32 en el offset 0x48) se confirma con el diff del commit
//     6ba15ed de spreadtrum_flash ("partition_list_4k command").
//   - ERASE_FLASH (0x0A, dirección + tamaño BE) y READ_PARTITION
//     (0x2D, sin parámetros, respuesta BSL_REP_READ_PARTITION = 0xBA)
//     se verificaron contra spd_cmd.h del propio spreadtrum_flash
//     (rama main, commit 3d05825, leído 2026-11-17):
//     https://github.com/ilyakurdyukov/spreadtrum_flash/blob/main/spd_cmd.h
//     Esa misma fuente corrige BSL_REP_READ_FLASH a 0x93 (antes 0x82,
//     inferido y erróneo: 0x82 es BSL_REP_INVALID_CMD).
// Otras fuentes consultadas: README de ilyakurdyukov/spreadtrum_flash
// (spd_dump), notas de protocolo de xun404/spd_dump-macos, y la página
// de FDL2 en DeepWiki (fxsheep/sprd-u-boot-kyletd).
//
// Qué NO hace (huecos honestos, ver los TODO del código):
// - erase() por dirección y partition_list() SÍ están implementados
//   (2026-11-17, punto 8): ERASE_FLASH = 0x0A (dirección + tamaño BE,
//   respuesta ACK) y READ_PARTITION = 0x2D (sin parámetros, respuesta
//   0xBA con la tabla), verificados contra spd_cmd.h. El borrado por
//   NOMBRE de partición no está implementado: spd_dump lo resuelve por
//   nombre, pero el formato del payload con el nombre no se verificó
//   (spd_cmd.h solo documenta la forma por dirección). En FDL2 la
//   escritura con write_flash() ya borra la zona destino como parte
//   de START_DATA, así que erase() solo hace falta para borrar sin
//   escribir después.
// - No implementa disable_transcode (comando del dispositivo): solo el
//   flag local set_transcode(). El transcode va activado por defecto.
// - No implementa keep_charge, read_mem ni repartition.
// - No implementa el bypass CVE-2022-38694 (exec_addr): los FDL que se
//   suben tienen que ser los firmados del firmware del equipo (o los
//   de otro equipo con el mismo chipset). Sin FDL válidos no hay nada
//   que hacer: el BootROM rechaza ejecutar código sin firmar.
//
// Direcciones de carga de FDL (dependen del chipset, las da el XML del
// .pac del equipo; el llamador las pasa como parámetros, no van
// cableadas aquí):
//   Tiger T310:            FDL1 0x5500,     FDL2 0x9efffe00
//   UMS9230 (T606 / T615): FDL1 0x65000800, FDL2 0x9efffe00
//   UMS9117 (T107 / T117): FDL1 0x6200,     FDL2 0x80100000
//   SC6531E (feature):     FDL1 0x40004000, FDL2 0x14000000
//
// Seguridad: leer, escribir y borrar flash son operaciones destructivas.
// Un FDL o una dirección equivocados pueden dejar el equipo inservible.
// write_flash() no verifica lo escrito: el llamador debe leer de vuelta
// y comparar. No hay confirmación interactiva en este módulo; la pide
// quien lo usa, como hacen spd_dump y ResearchDownload.
//
// Transporte: la apertura usa BulkChannel (consolidado 2026-11-18)
// con los respaldos propios de SPD: cualquier interfaz con un par
// bulk IN + OUT, interfaz 0 si no hay ninguna, y último recurso
// solo el par 0x01/0x81 (ver SpdTransport::open). El
// SET_CONTROL_LINE_STATE (CDC, wValue 0x601) va tras reclamar, por
// BulkChannel::control_out() sobre la interfaz retenida, antes de
// cualquier tráfico bulk. La lectura/escritura bulk sigue siendo
// local (HDLC con su propio búfer rx, petición de max_packet_size
// * 4), no la de BulkChannel.
//
// Compila: `cargo check` y `cargo build` pasan (cargo 1.100.0,
// verificado 2026-11-17); la prueba con un equipo real sigue
// pendiente en Windows.
//
// Cargo.toml: no hace falta ninguna dependencia nueva, solo std + nusb
// 0.2.9 + futures-lite 2.6.1, que ya están.

mod commands;
mod protocol;
mod transport;

// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::commands::{
    find_spreadtrum_download_info, is_spreadtrum_device, is_spreadtrum_download_mode,
    parse_partition_table, PartitionInfo, SpdSession, SpdStage, FDL_DEFAULT_BAUD,
};
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::protocol::SpdError;
// Superficie pública del módulo (re-export).
#[allow(unused_imports)]
pub use self::transport::{
    SPD_BULK_IN_ADDRESS, SPD_BULK_OUT_ADDRESS, SPD_DEFAULT_TIMEOUT, SPD_DIAG_PRODUCT_ID,
    SPD_DOWNLOAD_PRODUCT_ID, SPD_MASS_STORAGE_PRODUCT_ID, SPD_NORMAL_PRODUCT_ID, SPD_VENDOR_ID,
};

// Huecos que quedan para después (todos con su TODO en el código):
// - ERASE_FLASH por dirección y partition_list() ya están
//   implementados (2026-11-17, punto 8), verificados contra spd_cmd.h.
//   Falta probarlos en hardware real, y ajustar los timeouts (30 s
//   erase, 15 s partition_list). El borrado por NOMBRE de partición
//   sigue sin implementar (formato del payload con el nombre sin
//   verificar).
// - disable_transcode en el dispositivo: falta verificar su código.
// - keep_charge, read_mem, repartition: no implementados.
// - El bypass CVE-2022-38694 (exec_addr) no está implementado a propósito:
//   es otro módulo. Sin FDL firmados del firmware del equipo no se puede
//   ejecutar código en el BootROM.
// - El checksum FDL tiene una discrepancia sin resolver (ver crc16_fdl).
// - SpdTransport NO se consolidó en BulkChannel: control transfer,
//   interfaz 0 por defecto y SpdError (ver la cabecera del archivo).
