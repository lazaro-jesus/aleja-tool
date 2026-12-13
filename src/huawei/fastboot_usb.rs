// huawei/fastboot_usb.rs — Cliente fastboot nativo por USB
// (BulkChannel, como Qualcomm EDL) para las operaciones que
// fastboot.exe NO puede hacer:
// - Escribir NVME con bytes crudos: `getvar:nve:<prop>@` +
//   valor binario (el SHA-256 de USRKEY son 32 bytes crudos;
//   la CLI solo pasa texto ASCII). Es el mismo mecanismo de
//   Potato.Fastboot (Command(byte[]) acepta bytes crudos).
// - Volcado de particiones: `oem dump-emmc` devuelve los
//   datos por la fase DATA del protocolo; el fastboot de
//   serie no guarda esos datos (ver docs/huawei.md).
// - Leer variables Huawei (`getvar:ptable`, `getvar:nve:*`).
//
// Protocolo fastboot (AOSP, el mismo que Potato.Fastboot):
// comando = bytes ASCII; respuesta por paquetes bulk: los
// 4 primeros bytes son la cabecera (INFO/OKAY/FAIL/DATA) y
// el resto el payload. INFO se acumula; OKAY/FAIL cierran;
// DATA<size-hex> anuncia que el equipo va a enviar `size`
// bytes por bulk IN (volcado).

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use nusb::DeviceInfo;

use crate::core::bulk_channel::{BulkChannel, ChannelError};
use crate::core::cancel::cancel_requested;
use crate::core::usb_monitor::DeviceMode;

use super::detect::wait_for_fastboot;

/// Timeout por paquete en comandos normales.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout por trozo al volcar (una partición grande tarda
/// minutos: el timeout es por trozo, no por la operación).
const DUMP_CHUNK_TIMEOUT: Duration = Duration::from_secs(60);
/// Tamaño de cada trozo leído del bulk IN al volcar.
const DUMP_CHUNK_SIZE: usize = 64 * 1024;

/// Respuesta de un comando fastboot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FastbootResponse {
    /// OKAY / FAIL / DATA (con tamaño) / INFO (sin cierre).
    pub status: FastbootStatus,
    /// Payload de la respuesta final (tras OKAY/FAIL/DATA),
    /// o vacío.
    pub payload: String,
    /// Líneas INFO acumuladas (el texto que el equipo
    /// imprimió antes de cerrar).
    pub info: Vec<String>,
}

/// Estado de una respuesta fastboot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastbootStatus {
    /// OKAY: comando aceptado.
    Okay,
    /// FAIL: el equipo lo rechazó (payload = motivo).
    Fail,
    /// DATA: el equipo va a enviar N bytes por bulk IN.
    Data(u64),
}

impl FastbootResponse {
    /// True si la respuesta es OKAY.
    pub fn is_okay(&self) -> bool {
        self.status == FastbootStatus::Okay
    }

    /// Todo el texto de la respuesta: INFO + payload final,
    /// unido con saltos de línea (el mismo "Payload" que
    /// acumula Potato.Fastboot). Sirve para buscar cadenas
    /// como "set nv ok" o "FBLOCK ... UNLOCKED".
    pub fn full_text(&self) -> String {
        let mut text = self.info.join("\n");
        if !self.payload.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&self.payload);
        }
        text
    }
}

/// Cliente fastboot nativo por USB (interfaz 0xFF/0x42/0x03,
/// endpoints bulk 0x01/0x81, como Potato.Fastboot).
pub struct HuaweiFastboot {
    channel: BulkChannel,
    serial: Option<String>,
}

impl HuaweiFastboot {
    /// Abre un fastboot por su DeviceInfo.
    pub fn open(info: &DeviceInfo) -> Result<Self, ChannelError> {
        let serial = info.serial_number().map(str::to_string);
        let channel = BulkChannel::open(info, DeviceMode::Fastboot)?;
        Ok(Self { channel, serial })
    }

    /// Espera a que aparezca un fastboot y lo abre.
    pub fn wait_and_open(timeout: Duration) -> Result<Self, ChannelError> {
        let info = wait_for_fastboot(timeout).ok_or_else(|| {
            ChannelError::Protocol("timed out waiting for a fastboot device".to_string())
        })?;
        Self::open(&info)
    }

    /// Número de serie USB del equipo (si lo expone).
    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// Envía un comando y lee la respuesta hasta OKAY/FAIL/
    /// DATA. `command` se envía tal cual (bytes crudos).
    pub fn command(&mut self, command: &[u8]) -> Result<FastbootResponse, ChannelError> {
        self.channel.write(command)?;
        self.read_response()
    }

    /// Envía un comando de texto (p. ej. "oem lock-state info").
    pub fn command_text(&mut self, command: &str) -> Result<FastbootResponse, ChannelError> {
        self.command(command.as_bytes())
    }

    /// Lee una variable: `getvar:<nombre>`; devuelve el
    /// texto INFO (o el payload OKAY si no hubo INFO).
    pub fn getvar(&mut self, name: &str) -> Result<String, ChannelError> {
        let response = self.command_text(&format!("getvar:{name}"))?;
        if !response.is_okay() {
            return Err(ChannelError::Protocol(format!(
                "getvar:{name} failed: {}",
                response.full_text()
            )));
        }
        if response.info.is_empty() {
            Ok(response.payload.clone())
        } else {
            Ok(response.info.join("\n"))
        }
    }

    /// Bucle de respuesta: lee paquetes hasta OKAY/FAIL/DATA,
    /// acumulando las líneas INFO.
    fn read_response(&mut self) -> Result<FastbootResponse, ChannelError> {
        let mut info = Vec::new();
        loop {
            let packet = self.channel.read_packet_timeout(COMMAND_TIMEOUT)?;
            if packet.len() < 4 {
                return Err(ChannelError::Protocol(format!(
                    "short fastboot response: {} bytes",
                    packet.len()
                )));
            }
            let header = &packet[0..4];
            let payload = String::from_utf8_lossy(&packet[4..]).to_string();
            match header {
                b"INFO" => info.push(payload),
                b"OKAY" => {
                    return Ok(FastbootResponse {
                        status: FastbootStatus::Okay,
                        payload,
                        info,
                    });
                }
                b"FAIL" => {
                    return Ok(FastbootResponse {
                        status: FastbootStatus::Fail,
                        payload,
                        info,
                    });
                }
                b"DATA" => {
                    let size = u64::from_str_radix(payload.trim(), 16).map_err(|_| {
                        ChannelError::Protocol(format!(
                            "invalid DATA size in fastboot response: {payload}"
                        ))
                    })?;
                    return Ok(FastbootResponse {
                        status: FastbootStatus::Data(size),
                        payload,
                        info,
                    });
                }
                _ => {
                    return Err(ChannelError::Protocol(format!(
                        "unknown fastboot response header: {:?}",
                        String::from_utf8_lossy(header)
                    )));
                }
            }
        }
    }

    /// Lee exactamente `size` bytes del bulk IN en trozos,
    /// escribiéndolos en `out`; `on_progress` recibe el
    /// porcentaje (0–100). Es la fase DATA de un volcado:
    /// el equipo envía los bytes tras responder DATA<size>.
    /// Tras los datos, se espera el OKAY final.
    pub fn read_data_to_file(
        &mut self,
        size: u64,
        out: &mut File,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<u64, ChannelError> {
        let mut remaining = size;
        let mut written: u64 = 0;
        while remaining > 0 {
            if cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            let want = remaining.min(DUMP_CHUNK_SIZE as u64) as usize;
            let bytes = self.channel.read_exact_timeout(want, DUMP_CHUNK_TIMEOUT)?;
            out.write_all(&bytes)
                .map_err(|error| ChannelError::Usb(error.to_string()))?;
            written += bytes.len() as u64;
            remaining -= bytes.len() as u64;
            on_progress(((written * 100) / size.max(1)) as u8);
        }
        on_progress(100);
        // Cierre: el equipo manda OKAY tras los datos.
        let response = self.read_response()?;
        if !response.is_okay() {
            return Err(ChannelError::Protocol(format!(
                "dump data transfer failed after {written} bytes: {}",
                response.full_text()
            )));
        }
        Ok(written)
    }

    /// Envía un comando y, si la respuesta es DATA<size>,
    /// vuelca los datos a `out_path` (borra antes un fichero
    /// viejo para no confundir un resto con un volcado real,
    /// como hace Kirin-Tool). Devuelve los bytes volcados.
    /// Si la respuesta es OKAY sin DATA, el equipo no envió
    /// datos: se devuelve un error explícito (es lo que pasa
    /// con el fastboot de serie, que no guarda el volcado).
    pub fn command_dump_to_file(
        &mut self,
        command: &str,
        out_path: &Path,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<u64, ChannelError> {
        if out_path.exists() {
            std::fs::remove_file(out_path).map_err(|error| ChannelError::Usb(error.to_string()))?;
        }
        let response = self.command_text(command)?;
        match response.status {
            FastbootStatus::Data(size) => {
                let mut file =
                    File::create(out_path).map_err(|error| ChannelError::Usb(error.to_string()))?;
                self.read_data_to_file(size, &mut file, on_progress)
            }
            FastbootStatus::Okay => Err(ChannelError::Protocol(format!(
                "device answered OKAY to '{command}' but sent no data; \
                 the host fastboot client must save the uploaded data (stock fastboot does not)"
            ))),
            FastbootStatus::Fail => Err(ChannelError::Protocol(format!(
                "'{command}' failed: {}",
                response.full_text()
            ))),
        }
    }

    /// Reboot al bootloader (fastboot de nuevo).
    pub fn reboot_bootloader(&mut self) -> Result<FastbootResponse, ChannelError> {
        self.command_text("reboot-bootloader")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_full_text_joins_info_and_payload() {
        let response = FastbootResponse {
            status: FastbootStatus::Okay,
            payload: "set nv ok".to_string(),
            info: vec!["line one".to_string()],
        };
        assert_eq!(response.full_text(), "line one\nset nv ok");
        assert!(response.is_okay());
    }

    #[test]
    fn response_data_status() {
        let response = FastbootResponse {
            status: FastbootStatus::Data(4096),
            payload: "1000".to_string(),
            info: Vec::new(),
        };
        assert!(!response.is_okay());
        assert_eq!(response.status, FastbootStatus::Data(4096));
    }
}
