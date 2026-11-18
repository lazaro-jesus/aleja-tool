// fastboot/protocol.rs — Protocolo Fastboot en Windows, con Rust y nusb 0.2.9
//
// Parte de fastboot/ (ver mod.rs): la conexión, el bucle de
// comandos/respuestas (OKAY/FAIL/DATA/INFO) y la subida `download:`.
// Los comandos de alto nivel (getvar, flash, erase) viven en
// commands.rs; el descubrimiento y el watcher, en mod.rs.
//
// Solo Fastboot. ADB vive en adb.rs; el transporte bulk compartido
// vive en core/bulk_channel.rs. Este archivo no menciona ADB salvo en
// esta cabecera.
//
// Qué hace:
// - Detectar dispositivos Fastboot (modo DeviceMode::Fastboot:
//   interfaz 0xFF, subclase 0x42, protocolo 0x03, o VID/PID conocido).
// - Vigilar solo Fastboot con spawn_fastboot_watcher().
// - Enviar comandos ASCII con FastbootConnection::command() y leer
//   variables con get_var() / probe().
//
// Protocolo (Fastboot 0.4, verificado):
// - El host envía un comando ASCII en un solo paquete de 64 bytes
//   como máximo, sin NUL final.
// - La respuesta es un paquete de 64 bytes como máximo que empieza
//   por OKAY, FAIL, DATA o INFO. INFO se repite y se ignora aquí.
// - DATA tiene la forma DATA + 8 dígitos hexadecimales con el tamaño
//   de la fase de datos; después de la fase de datos llega un OKAY
//   o FAIL final.
//
// Cargo.toml:
//   [dependencies]
//   nusb = "0.2.9"
//   futures-lite = "2.6.1"
//
// Uso mínimo en main.rs:
//   mod bulk_channel;
//   mod fastboot;
//   mod usb_monitor;
//   let (tx, rx) = std::sync::mpsc::channel();
//   let _handle = fastboot::spawn_fastboot_watcher(tx);
//   for event in rx {
//       match event {
//           fastboot::FastbootEvent::Connected(d) => {
//               println!("[+] {}", d.display());
//               match fastboot::probe_fastboot_device(&d) {
//                   Ok(report) => println!("    {}", report),
//                   Err(e) => println!("    probe failed: {e}"),
//               }
//           }
//           fastboot::FastbootEvent::Disconnected(id) => {
//               println!("[-] {:?}", id);
//           }
//       }
//   }


use std::time::Duration;

use nusb::{DeviceId, DeviceInfo};

use crate::core::bulk_channel::{
    BulkChannel, ChannelError, DEFAULT_TIMEOUT, find_first_device_info,
};
use crate::core::dry_run::DryRun;
use crate::core::usb_monitor::{DeviceMode, UsbDevice, find_device_info};

/// Variables leídas de un bootloader Fastboot con getvar.
#[derive(Debug, Clone, Default)]
pub struct FastbootInfo {
    pub version: Option<String>,
    pub product: Option<String>,
    pub serial_number: Option<String>,
    pub unlocked: Option<String>,
    pub secure: Option<String>,
}

impl FastbootInfo {
    pub fn display(&self) -> String {
        let show = |label: &str, value: &Option<String>| {
            format!("{}={}", label, value.clone().unwrap_or_else(|| "-".to_string()))
        };
        format!(
            "Fastboot: {} {} {} {} {}",
            show("version", &self.version),
            show("product", &self.product),
            show("serialno", &self.serial_number),
            show("unlocked", &self.unlocked),
            show("secure", &self.secure),
        )
    }
}

/// Tamaño máximo de un trozo al subir datos con `download:`
/// (64 KiB): el canal bulk es un flujo, así que partir la subida
/// no cambia el protocolo y evita una única transferencia gigante.
const FASTBOOT_DOWNLOAD_CHUNK_SIZE: usize = 64 * 1024;

/// Tiempo máximo de espera de la respuesta final de un `flash:`:
/// el bootloader tarda en escribir la partición, más que los 5 s
/// del comando genérico.
pub(crate) const FASTBOOT_FLASH_TIMEOUT: Duration = Duration::from_secs(120);

/// Tiempo máximo de espera de las respuestas del `download:`
/// (DATA y OKAY final).
const FASTBOOT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Conexión Fastboot lista para enviar comandos ASCII.
pub struct FastbootConnection {
    pub device: UsbDevice,
    channel: BulkChannel,
    /// Guardia de dry-run (§13.6 punto 9): con el dry-run activo,
    /// flash()/erase() validan todo y anotan la acción en el plan,
    /// sin mandar nada que escriba al equipo. Nace desactivada:
    /// solo escribe de verdad cuando el que llama pone
    /// set_dry_run(false) a conciencia.
    pub(crate) dry_run: DryRun,
}

impl FastbootConnection {
    /// Abre el canal bulk Fastboot del dispositivo.
    pub fn open(info: &DeviceInfo) -> Result<Self, ChannelError> {
        let device = UsbDevice::from_info(info);
        if device.mode != DeviceMode::Fastboot {
            return Err(ChannelError::WrongMode(format!(
                "expected Fastboot, got {}",
                device.mode
            )));
        }
        let channel = BulkChannel::open(info, DeviceMode::Fastboot)?;
        Ok(Self {
            device,
            channel,
            dry_run: DryRun::new(),
        })
    }

    /// Abre el primer dispositivo Fastboot de la lista actual.
    pub fn open_first() -> Result<Self, ChannelError> {
        let info = find_first_device_info(DeviceMode::Fastboot).ok_or_else(|| {
            ChannelError::NotFound("no Fastboot device connected".to_string())
        })?;
        Self::open(&info)
    }

    /// Abre un dispositivo Fastboot por su DeviceId (el del evento).
    pub fn open_by_id(id: DeviceId) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound(format!("device {:?} not found", id)))?;
        Self::open(&info)
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9): con el
    /// dry-run activo, flash()/erase() validan todo y anotan la
    /// acción en el plan, sin mandar nada que escriba al equipo.
    /// Desactivarlo es la confirmación explícita del que llama
    /// para escribir de verdad (§13.4).
    pub fn set_dry_run(&mut self, enabled: bool) {
        self.dry_run.set_enabled(enabled);
    }

    /// La guardia de dry-run: su plan es lo que se habría
    /// escrito/borrado, en orden, sin haber tocado el equipo.
    pub fn dry_run(&self) -> &DryRun {
        &self.dry_run
    }

    /// El plan de dry-run en texto, una acción por línea.
    pub fn dry_run_plan(&self) -> String {
        self.dry_run.display()
    }

    /// Envía un comando ASCII (64 bytes como máximo, sin NUL final) y
    /// devuelve el texto tras OKAY. INFO se acumula y se ignora aquí;
    /// DATA lee la fase de datos y luego espera el OKAY final.
    ///
    /// Ojo: este es el canal genérico (también sirve para lecturas
    /// como getvar) y NO tiene guarda de dry-run: la guarda vive en
    /// las operaciones destructivas con nombre (flash()/erase()).
    /// Mandar `flash:...` o `erase:...` a mano con command() se
    /// salta la guarda.
    pub fn command(&mut self, command: &str) -> Result<String, ChannelError> {
        self.command_with_timeout(command, DEFAULT_TIMEOUT)
    }

    /// Como command(), con un tiempo máximo de espera propio por
    /// paquete de respuesta. El flasheo de una partición tarda más
    /// que los 5 s del comando genérico, así que flash() usa esto.
    pub(crate) fn command_with_timeout(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, ChannelError> {
        Ok(self.command_with_timeout_info(command, timeout)?.1)
    }

    /// Como command(), pero devuelve también las líneas INFO que el
    /// bootloader manda antes del OKAY final: algunos comandos (p. ej.
    /// `oem device-info` de Xiaomi) comunican su salida por INFO y
    /// dejan el OKAY vacío. Sin guarda de dry-run, como command().
    pub fn command_with_info(
        &mut self,
        command: &str,
    ) -> Result<(Vec<String>, String), ChannelError> {
        self.command_with_timeout_info(command, DEFAULT_TIMEOUT)
    }

    /// El bucle de respuesta compartido por command() y
    /// command_with_info(): envía el comando y recoge las líneas
    /// INFO hasta el OKAY o FAIL final (o la fase DATA + OKAY/FAIL).
    fn command_with_timeout_info(
        &mut self,
        command: &str,
        timeout: Duration,
    ) -> Result<(Vec<String>, String), ChannelError> {
        let mut infos = Vec::new();
        if command.len() > 64 {
            return Err(ChannelError::Protocol(format!(
                "fastboot command too long: {} bytes (max 64)",
                command.len()
            )));
        }
        if !command.is_ascii() {
            return Err(ChannelError::Protocol(
                "fastboot command must be ASCII".to_string(),
            ));
        }
        self.channel.write(command.as_bytes())?;
        loop {
            let packet = self.channel.read_packet_timeout(timeout)?;
            if packet.len() < 4 {
                return Err(ChannelError::Protocol(
                    "short fastboot response".to_string(),
                ));
            }
            let (tag, payload) = packet.split_at(4);
            match tag {
                b"INFO" => {
                    infos.push(String::from_utf8_lossy(payload).trim().to_string());
                    continue;
                },
                b"OKAY" => {
                    return Ok((infos, String::from_utf8_lossy(payload).trim().to_string()));
                }
                b"FAIL" => {
                    return Err(ChannelError::Protocol(format!(
                        "fastboot failed: {}",
                        String::from_utf8_lossy(payload).trim()
                    )));
                }
                b"DATA" => {
                    let size_text = String::from_utf8_lossy(payload).trim().to_string();
                    let size = usize::from_str_radix(&size_text, 16).map_err(|_| {
                        ChannelError::Protocol(format!("invalid DATA size: {size_text}"))
                    })?;
                    let data = if size > 0 {
                        self.channel.read_exact(size)?
                    } else {
                        Vec::new()
                    };
                    let final_packet = self.channel.read_packet_timeout(timeout)?;
                    if final_packet.len() >= 4 && &final_packet[..4] == b"OKAY" {
                        return Ok((infos, String::from_utf8_lossy(&data).trim().to_string()));
                    }
                    if final_packet.len() >= 4 && &final_packet[..4] == b"FAIL" {
                        return Err(ChannelError::Protocol(format!(
                            "fastboot failed: {}",
                            String::from_utf8_lossy(&final_packet[4..]).trim()
                        )));
                    }
                    return Err(ChannelError::Protocol(
                        "unexpected fastboot response after DATA".to_string(),
                    ));
                }
                _ => {
                    return Err(ChannelError::Protocol(format!(
                        "unknown fastboot response: {}",
                        String::from_utf8_lossy(&packet).trim()
                    )));
                }
            }
        }
    }

    /// Sube `data` al búfer del bootloader con `download:`: el
    /// bootloader responde DATA + el tamaño en hexadecimal, se
    /// mandan los datos en trozos de 64 KiB y el bootloader
    /// responde OKAY. La fase de datos no pasa por command():
    /// ese método lee datos DEL equipo tras un DATA; aquí los
    /// datos van HACIA el equipo. El tamaño aceptado tiene que
    /// ser exactamente el pedido: si el bootloader ofrece menos,
    /// no se manda un trozo parcial.
    pub(crate) fn download(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.channel
            .write(format!("download:{:08x}", data.len()).as_bytes())?;
        let packet = self
            .channel
            .read_packet_timeout(FASTBOOT_DOWNLOAD_TIMEOUT)?;
        if packet.len() < 4 || &packet[..4] != b"DATA" {
            return Err(ChannelError::Protocol(format!(
                "expected DATA after download, got {}",
                String::from_utf8_lossy(&packet).trim()
            )));
        }
        let size_text = String::from_utf8_lossy(&packet[4..]).trim().to_string();
        let accepted = usize::from_str_radix(&size_text, 16).map_err(|_| {
            ChannelError::Protocol(format!("invalid DATA size: {size_text}"))
        })?;
        if accepted != data.len() {
            return Err(ChannelError::Protocol(format!(
                "device accepts {accepted} bytes for download, expected {}",
                data.len()
            )));
        }
        for chunk in data.chunks(FASTBOOT_DOWNLOAD_CHUNK_SIZE) {
            self.channel.write(chunk)?;
        }
        let final_packet = self
            .channel
            .read_packet_timeout(FASTBOOT_DOWNLOAD_TIMEOUT)?;
        if final_packet.len() >= 4 && &final_packet[..4] == b"OKAY" {
            Ok(())
        } else if final_packet.len() >= 4 && &final_packet[..4] == b"FAIL" {
            Err(ChannelError::Protocol(format!(
                "fastboot download failed: {}",
                String::from_utf8_lossy(&final_packet[4..]).trim()
            )))
        } else {
            Err(ChannelError::Protocol(format!(
                "unexpected fastboot response after download: {}",
                String::from_utf8_lossy(&final_packet).trim()
            )))
        }
    }
}
