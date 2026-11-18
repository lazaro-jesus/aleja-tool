// fastboot/ — Módulo Fastboot en Windows, con Rust y nusb 0.2.9.
//
// Repartido en tres ficheros (reorganización 2026-11-18, sin cambios
// de comportamiento): protocol.rs (conexión y bucle de comandos),
// commands.rs (getvar, flash, erase) y mod.rs (descubrimiento,
// watcher y re-exports). Las rutas `crate::fastboot::...` siguen
// funcionando sin cambios.

mod commands;
mod protocol;

pub use self::protocol::{FastbootConnection, FastbootInfo};

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};

use nusb::DeviceId;

use crate::core::bulk_channel::ChannelError;
use crate::core::usb_monitor::{
    DeviceMode, UsbDevice, UsbEvent, list_devices, spawn_usb_watcher,
};

/// Dispositivos Fastboot conectados ahora mismo.
pub fn find_fastboot_devices() -> Vec<UsbDevice> {
    list_devices()
        .into_iter()
        .filter(|device| device.mode == DeviceMode::Fastboot)
        .collect()
}

/// Evento del watcher Fastboot: solo dispositivos Fastboot.
#[derive(Debug, Clone)]
pub enum FastbootEvent {
    Connected(UsbDevice),
    Disconnected(DeviceId),
}

/// Lanza el watcher Fastboot en su propio hilo.
/// Reutiliza spawn_usb_watcher y solo reenvía Fastboot; para las
/// desconexiones recuerda qué ids eran Fastboot.
pub fn spawn_fastboot_watcher(tx: Sender<FastbootEvent>) -> JoinHandle<()> {
    thread::spawn(move || {
        let (internal_tx, internal_rx) = std::sync::mpsc::channel();
        let _watcher = spawn_usb_watcher(internal_tx);
        let mut fastboot_ids: HashMap<DeviceId, ()> = HashMap::new();
        for event in internal_rx {
            match event {
                UsbEvent::Connected(device) => {
                    if device.is_fastboot() {
                        fastboot_ids.insert(device.id, ());
                        if tx.send(FastbootEvent::Connected(device)).is_err() {
                            break;
                        }
                    }
                }
                UsbEvent::Disconnected(id) => {
                    if fastboot_ids.remove(&id).is_some() {
                        if tx.send(FastbootEvent::Disconnected(id)).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    })
}

/// Prueba un dispositivo Fastboot del evento: getvar de identificación.
/// Devuelve una línea lista para imprimir.
pub fn probe_fastboot_device(device: &UsbDevice) -> Result<String, ChannelError> {
    if !device.is_fastboot() {
        return Err(ChannelError::WrongMode(format!(
            "expected Fastboot, got {}",
            device.mode
        )));
    }
    let mut connection = FastbootConnection::open_by_id(device.id)?;
    Ok(connection.probe().display())
}
