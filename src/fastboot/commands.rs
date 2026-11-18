// commands.rs — Comandos Fastboot de alto nivel.
//
// Parte de fastboot/ (ver mod.rs): getvar, probe, erase y flash
// sobre FastbootConnection, más la validación del nombre de
// partición. El bucle de comandos vive en protocol.rs.

use crate::core::bulk_channel::ChannelError;

use super::protocol::{FASTBOOT_FLASH_TIMEOUT, FastbootConnection, FastbootInfo};

impl FastbootConnection {
    /// Lee una variable con `getvar:<name>`.
    pub fn get_var(&mut self, name: &str) -> Result<String, ChannelError> {
        self.command(&format!("getvar:{name}"))
    }

    /// Lee las variables habituales para identificar el equipo.
    /// Cada getvar que falla queda en None; el resto se sigue leyendo.
    pub fn probe(&mut self) -> FastbootInfo {
        FastbootInfo {
            version: self.get_var("version").ok(),
            product: self.get_var("product").ok(),
            serial_number: self.get_var("serialno").ok(),
            unlocked: self.get_var("unlocked").ok(),
            secure: self.get_var("secure").ok(),
        }
    }

    /// Borra una partición con `erase:<partition>`. En dry-run solo
    /// se valida el nombre y se anota la acción, sin mandar nada
    /// al equipo.
    pub fn erase(&mut self, partition: &str) -> Result<(), ChannelError> {
        check_partition_name(partition)?;
        // Dry-run (§13.6 punto 9): el nombre ya se validó; se anota
        // lo que se habría borrado y se vuelve sin mandar nada.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "fastboot erase",
                format!("partition \"{partition}\""),
                0,
            );
            return Ok(());
        }
        self.command(&format!("erase:{partition}"))?;
        Ok(())
    }

    /// Escribe `data` en una partición: primero `download:` con los
    /// datos y luego `flash:<partition>`. Valida el nombre, que los
    /// datos no estén vacíos, que quepan en el tamaño de 32 bits
    /// del comando `download:` y, si el bootloader anuncia
    /// `max-download-size`, que quepan en su búfer (si no lo
    /// anuncia, o si el valor no parsea, no hay límite que
    /// comprobar y se sigue sin esa validación). En dry-run solo
    /// se valida y se anota la acción, sin mandar nada al equipo
    /// (la consulta de max-download-size es solo lectura, para
    /// poder validar el límite).
    pub fn flash(&mut self, partition: &str, data: &[u8]) -> Result<(), ChannelError> {
        check_partition_name(partition)?;
        if data.is_empty() {
            return Err(ChannelError::Protocol(
                "fastboot flash: empty image".to_string(),
            ));
        }
        if data.len() > u32::MAX as usize {
            return Err(ChannelError::Protocol(format!(
                "image ({} bytes) is larger than the 32-bit download size",
                data.len()
            )));
        }
        if let Ok(limit_text) = self.get_var("max-download-size") {
            if let Ok(limit) = usize::from_str_radix(limit_text.trim(), 16) {
                if data.len() > limit {
                    return Err(ChannelError::Protocol(format!(
                        "image ({} bytes) is larger than max-download-size ({} bytes)",
                        data.len(),
                        limit
                    )));
                }
            }
            // Si el valor no parsea como hexadecimal, no se puede
            // validar el límite: se sigue sin esa comprobación.
        }
        // Si el bootloader no anuncia max-download-size, tampoco
        // hay límite que comprobar: se sigue igual.
        // Dry-run (§13.6 punto 9): todo ya se validó; se anota lo
        // que se habría escrito y se vuelve sin mandar nada.
        if self.dry_run.is_enabled() {
            self.dry_run.record(
                "fastboot flash",
                format!("partition \"{partition}\""),
                data.len() as u64,
            );
            return Ok(());
        }
        self.download(data)?;
        self.command_with_timeout(
            &format!("flash:{partition}"),
            FASTBOOT_FLASH_TIMEOUT,
        )?;
        Ok(())
    }
}

/// Valida un nombre de partición Fastboot: no vacío, ASCII y sin
/// ':', que es el separador del comando (`flash:<partición>`).
fn check_partition_name(partition: &str) -> Result<(), ChannelError> {
    if partition.is_empty() {
        return Err(ChannelError::Protocol(
            "fastboot partition name must not be empty".to_string(),
        ));
    }
    if !partition.is_ascii() || partition.contains(':') {
        return Err(ChannelError::Protocol(format!(
            "invalid fastboot partition name: {partition}"
        )));
    }
    Ok(())
}
