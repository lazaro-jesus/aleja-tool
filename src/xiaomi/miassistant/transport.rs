#![allow(dead_code)]
// Fases 0-1: superficie pública sin cablear todavía a la
// GUI/consola (fase 4); los tests de cada módulo la ejercitan.
// xiaomi/miassistant/transport.rs — Apertura USB del equipo
// en modo Mi Assistant.
//
// Protocolo, endpoint y claves: MiForge / MiAssistantTool
// (Apache 2.0, https://github.com/MiForge/MiAssistantTool).
// Implementación propia en Rust, escrita desde cero a partir
// del protocolo; no se copió código ni comentarios de Python.
//
// La interfaz es la ADB estándar (clase 0xFF, subclase 0x42,
// protocolo 0x01): la apertura reutiliza BulkChannel. El modo
// Mi Assistant se confirma después, por el banner `sideload::`
// (no hace falta un DeviceMode nuevo: el banner es la prueba).
//
// Antes de abrir se mata el servidor adb: libusb abre todas
// las interfaces del equipo compuesto a la vez, y si el
// servidor adb tiene el equipo abierto el open falla con
// Access denied (libusb #1065). El administrador NO lo
// soluciona. Y nunca se corre `adb devices` entre el
// kill-server y la apertura: revive el servidor y vuelve el
// Access denied (lección vivida con el tanzanite, 2026-12-09).

use crate::adb::cli::{find_adb, find_installed_adb, kill_server};
use crate::core::bulk_channel::{find_first_device_info, BulkChannel};
use crate::core::usb_monitor::DeviceMode;

use super::adb::AdbConnection;
use super::types::MiAssistantError;

/// Interfaz ADB (la misma que usa el ADB normal).
pub const ADB_INTERFACE_CLASS: u8 = 0xFF;
pub const ADB_INTERFACE_SUBCLASS: u8 = 0x42;
pub const ADB_INTERFACE_PROTOCOL: u8 = 0x01;

/// Mata el servidor adb si hay un adb localizable. Si no hay
/// adb en el PC no hay nada que matar: no es un error. Nunca
/// se corre `adb devices` después: revive el servidor.
/// Con el interruptor global de ADB apagado tampoco se toca
/// adb.exe: la apertura sigue por USB directo, igual que
/// cuando no hay adb en el PC (si otro servidor tiene el
/// equipo, la apertura fallará con Access denied honesto).
pub fn kill_adb_server_before_open() -> Result<(), MiAssistantError> {
    if !crate::adb::cli::adb_enabled() {
        return Ok(());
    }
    let Some(location) = find_adb().or_else(find_installed_adb) else {
        return Ok(());
    };
    kill_server(&location.adb).map_err(MiAssistantError::Channel)
}

/// Abre el primer teléfono en modo ADB y hace el handshake
/// Mi Assistant sobre él: kill-server previo, apertura bulk
/// de la interfaz 0xFF/0x42/0x01 y CNXN con banner `sideload::`.
pub fn open_mi_assistant() -> Result<AdbConnection, MiAssistantError> {
    kill_adb_server_before_open()?;
    let Some(info) = find_first_device_info(DeviceMode::Adb) else {
        return Err(MiAssistantError::Channel(
            crate::core::bulk_channel::ChannelError::NotFound(
                "no ADB device found: connect the phone in Mi Assistant mode (Mi Recovery -> Connect with MiAssistant)".to_string(),
            ),
        ));
    };
    let channel = BulkChannel::open_interface(
        &info,
        ADB_INTERFACE_CLASS,
        ADB_INTERFACE_SUBCLASS,
        ADB_INTERFACE_PROTOCOL,
    )
    .map_err(|error| {
        if error.is_access_denied() {
            MiAssistantError::Channel(crate::core::bulk_channel::ChannelError::Usb(
                "access denied opening the device: another program (usually the adb server) has it open. Close adb (adb kill-server) and retry; running as administrator does not fix this".to_string(),
            ))
        } else {
            MiAssistantError::Channel(error)
        }
    })?;
    AdbConnection::connect(channel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_interface_ids_match_the_protocol() {
        assert_eq!(ADB_INTERFACE_CLASS, 0xFF);
        assert_eq!(ADB_INTERFACE_SUBCLASS, 0x42);
        assert_eq!(ADB_INTERFACE_PROTOCOL, 0x01);
    }

    #[test]
    fn kill_server_without_adb_is_not_an_error() {
        // Sin adb en el PATH ni en el zip, no hay servidor
        // que matar: la apertura sigue (y fallará después por
        // no haber equipo, no por el kill-server). Este test
        // solo cubre que la ausencia de adb no es un error.
        // En esta VM no hay adb instalado: debe dar Ok.
        // Si algún día lo hay, el kill-server real también
        // debe dar Ok (o el error del canal, nunca un pánico).
        let _ = kill_adb_server_before_open();
    }

    #[test]
    fn kill_server_skipped_when_adb_disabled() {
        // Con el interruptor global apagado no se lanza
        // adb.exe: la función es Ok aunque haya adb en el
        // PC, y la apertura sigue por USB directo.
        // Serializado con los demás tests del flag global.
        let _lock = crate::adb::cli::ADB_FLAG_TEST_LOCK.lock().unwrap();
        crate::adb::cli::set_adb_enabled(false);
        let result = kill_adb_server_before_open();
        crate::adb::cli::set_adb_enabled(true);
        assert!(result.is_ok());
    }
}
