//! Fastboot mediante `fastboot.exe` de platform-tools.
//!
//! Además de info/reboot/oem, este módulo flashea: `flash`,
//! `erase`, `set_active`, `update` y los scripts de flasheo
//! (.bat estilo Xiaomi y .xml estilo Motorola, ver script.rs).
//! Fastboot NO puede leer particiones: no hay respaldo previo
//! posible por esta vía — el punto de restauración son los
//! propios ficheros del firmware.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::adb::cli;
use crate::core::bulk_channel::ChannelError;
use crate::core::cancel::{cancel_requested, sleep_or_cancel};

pub mod post_flash;
pub mod script;

pub use crate::adb::cli::FastbootRebootMode;
pub use post_flash::diagnose_after_flash;
pub use script::FastbootScript;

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

    /// Flashea una imagen en una partición (`flash`, o
    /// `flash:raw` con `raw`). Sin respaldo previo posible por
    /// fastboot (ver el encabezado del módulo): la GUI y la
    /// consola avisan y piden confirmación antes de llamar.
    /// Devuelve la salida de fastboot para el log.
    pub fn flash(
        &mut self,
        partition: &str,
        file: &Path,
        raw: bool,
    ) -> Result<String, ChannelError> {
        cli::fastboot_flash(&self.executable, &self.serial, partition, file, raw)
    }

    /// Borra una partición (`erase`). Destructivo y sin
    /// respaldo posible por fastboot: confirmar antes de llamar.
    pub fn erase(&mut self, partition: &str) -> Result<String, ChannelError> {
        cli::fastboot_erase(&self.executable, &self.serial, partition)
    }

    /// Cambia el slot activo (`set_active a|b`).
    pub fn set_active(&mut self, slot: &str) -> Result<String, ChannelError> {
        cli::fastboot_set_active(&self.executable, &self.serial, slot)
    }

    /// Flashea un zip de actualización (`update`).
    pub fn update(&mut self, zip: &Path) -> Result<String, ChannelError> {
        cli::fastboot_update(&self.executable, &self.serial, zip)
    }

    /// Comando OEM genérico (`oem <args...>`).
    pub fn oem(&mut self, args: &[String]) -> Result<String, ChannelError> {
        cli::fastboot_oem(&self.executable, &self.serial, args)
    }

    /// Reinicia al fastbootd (`reboot fastboot`).
    pub fn reboot_fastbootd(&mut self) -> Result<String, ChannelError> {
        cli::fastboot_reboot_to_fastbootd(&self.executable, &self.serial)
    }

    /// Espera a que esta serie vuelva a aparecer en
    /// `fastboot devices` (tras un reboot a bootloader o
    /// a fastbootd). Sondea cada 2 s hasta el plazo, como
    /// wait_for_adb_device en post_flash.rs; los errores
    /// de `fastboot devices` durante la espera no abortan
    /// (el servidor puede estar arrancando). Si el usuario
    /// pulsa Stop, ChannelError::Cancelled.
    pub fn wait_for_device(&mut self, timeout: Duration) -> Result<(), ChannelError> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            if let Ok(devices) = cli::fastboot_devices(&self.executable) {
                if devices.iter().any(|device| device == &self.serial) {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                return Err(ChannelError::Protocol(format!(
                    "el equipo {} no volvió a fastboot en {} s",
                    self.serial,
                    timeout.as_secs()
                )));
            }
            if sleep_or_cancel(Duration::from_secs(2)) {
                return Err(ChannelError::Cancelled);
            }
        }
    }
}

/// Plazo para que el equipo vuelva a fastboot tras un
/// reboot (un reinicio a bootloader tarda segundos; 120 s
/// es el mismo plazo que wait_for_adb_device).
pub const FASTBOOT_RECONNECT_TIMEOUT: Duration = Duration::from_secs(120);
