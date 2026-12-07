// core — Código compartido por todos los protocolos: detección USB
// (usb_monitor), transporte bulk (bulk_channel), tipo de datos de
// la información del equipo (device; los lectores por modo viven
// en device_info/, fuera de core porque importan protocolos),
// tabla de particiones GPT (gpt),
// tabla de particiones PMT de MediaTek (pmt) y registro
// persistente en archivo (file_log, logs/ junto al exe).
// failure_report escribe en ese log un bloque FALLO por
// trabajo MTK fallido (paso, VID/PID, SoC y hora).
// `assets` resuelve y verifica los binarios en disco que viajan
// en el zip junto al .exe (DA/payloads MTK, platform-tools).
// `format` da formato legible a tamaños (human_size).

pub mod assets;
pub mod bulk_channel;
pub mod cancel;
pub mod device;
pub mod failure_report;
pub mod file_log;
pub mod format;
pub mod gpt;
pub mod parse;
pub mod partition_names;
pub mod pmt;
pub mod port_wait;
pub mod tested_devices;
pub mod usb_monitor;
