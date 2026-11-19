// samsung — Samsung MTP y Download Mode (Odin), con Rust y nusb 0.2.9
//
// Dos protocolos en un módulo, porque los dos viven en equipos Samsung:
// - MTP (Media Transfer Protocol): acceso a archivos del teléfono en
//   modo "Transferencia de archivos" (mtp.rs).
// - Download Mode (Odin): flasheo de firmware con el protocolo
//   propietario de Samsung (odin.rs): handshake ODIN/LOKE, cajas de
//   1024 bytes, PIT y transferencia de archivos.
// El transporte bulk local vive en transport.rs (duplica la lógica de
// BulkChannel::open(): ver su cabecera). El bypass FRP por comandos AT
// vive en frp/mod.rs (y frp14.rs dentro de frp/).
//
// Notas de Windows: MTP necesita el driver WinUSB en la
// interfaz (como ADB): si otro driver tiene el equipo (WPD para
// MTP), claim_interface falla con Busy. Download ya no lo
// exige: Odin prefiere el COM serie de Download (driver
// Samsung, sin WinUSB) y solo cae al bulk USB —que sí pide
// WinUSB— si no hay un único COM Samsung.

pub mod frp;
pub mod mtp;
pub mod odin;
mod transport;

pub use self::frp::frp14::{
    Frp14AdbReport, Frp14AttemptLog, Frp14Guide, Frp14Step, Frp14StepKind, Frp14StepStatus,
    Frp14Version, probe_android_version, run_frp14_adb_bypass, verify_setup_flags,
};
pub use self::mtp::{
    MTP_FORMAT_ASSOCIATION, MTP_FORMAT_UNDEFINED, MTP_PARENT_ALL, MTP_PARENT_ROOT, MtpDeviceInfo,
    MtpObject, MtpObjectInfo, MtpSession, MtpStorage,
};
pub use self::odin::{OdinSession, PitData, PitEntry, parse_pit};
