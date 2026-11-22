//! Fastboot mediante `fastboot.exe` de platform-tools.

use std::path::PathBuf;

use crate::adb::cli;
use crate::core::bulk_channel::ChannelError;

pub use crate::adb::cli::FastbootRebootMode;

/// Cliente Fastboot ligado a una serie, ejecutado por subprocess.
pub struct FastbootCli {
    executable: PathBuf,
    serial: String,
}

impl FastbootCli {
    /// Localiza el binario externo y valida que el serial esté conectado.
    pub fn connect(serial: &str) -> Result<Self, ChannelError> {
        let executable = cli::find_fastboot().ok_or_else(|| {
            ChannelError::NotFound("no hay fastboot.exe incluido ni instalado".to_string())
        })?;
        let devices = cli::fastboot_devices(&executable)?;
        let serial = if serial.is_empty() {
            match devices.as_slice() {
                [only] => only.as_str(),
                [] => {
                    return Err(ChannelError::NotFound(
                        "fastboot devices no lista equipos".to_string(),
                    ));
                }
                _ => {
                    return Err(ChannelError::Protocol(
                        "Fastboot serial is missing and multiple devices are connected".to_string(),
                    ));
                }
            }
        } else if devices.iter().any(|connected| connected == serial) {
            serial
        } else {
            return Err(ChannelError::NotFound(format!(
                "fastboot devices no lista el equipo {serial}"
            )));
        };
        Ok(Self {
            executable,
            serial: serial.to_string(),
        })
    }

    /// Lee una variable Fastboot.
    pub fn get_var(&mut self, name: &str) -> Result<String, ChannelError> {
        cli::fastboot_getvar(&self.executable, &self.serial, name)
    }

    /// Reinicia el dispositivo al sistema mediante `fastboot reboot`.
    pub fn reboot(&mut self, mode: FastbootRebootMode) -> Result<(), ChannelError> {
        cli::fastboot_reboot(&self.executable, &self.serial, mode)
    }

    /// Ejecuta la consulta Xiaomi ya expuesta `oem device-info`.
    pub fn oem_device_info(&mut self) -> Result<Vec<String>, ChannelError> {
        cli::fastboot_oem_device_info(&self.executable, &self.serial)
    }

    /// Ejecuta la orden Xiaomi ya expuesta `oem edl`.
    pub fn enter_edl(&mut self) -> Result<(), ChannelError> {
        cli::fastboot_oem_edl(&self.executable, &self.serial)
    }
}
