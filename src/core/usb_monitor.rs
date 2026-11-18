// core/usb_monitor.rs — Detección de conexión y desconexión USB en Windows, con Rust
//
// Recomendado: nusb 0.2.9, no rusb, para este caso.
// - rusb hotplug en Windows no es fiable: la propia comunidad Rust recomienda
//   hacer polling periódico en Windows en lugar de depender del callback hotplug.
// - nusb::watch_devices() sí da eventos reales de conexión / desconexión en
//   Windows, macOS y Linux.
// - Nota de nusb en Windows: en un dispositivo compuesto, las interfaces
//   pueden no estar listas cuando llega el evento Connected. Si vas a abrir
//   el dispositivo justo al recibirlo, reintenta tras una pausa corta.
//   Por eso este módulo incluye open_with_retry().
//
// Listado VID/PID y modo:
// - list_devices() enumera lo conectado ahora mismo, ordenado por VID/PID.
// - El modo se detecta en tres pasos, en este orden:
//   0. PID ambiguo: Samsung 0x6860 es MTP si alguna interfaz
//      es clase 0x06 (el PID solo no desambigua de Download).
//   1. VID/PID exacto conocido (EDL, Preloader, BROM, Download, Spreadtrum).
//      Esto cubre los modos que en Windows no exponen interfaces, porque
//      todo el dispositivo queda ligado a un driver específico.
//   2. Interfaces (DeviceInfo::interfaces()): ADB es clase 0xFF,
//      subclase 0x42, protocolo 0x01; Fastboot es el mismo par con
//      protocolo 0x03. MTP es clase 0x06, Mass Storage 0x08, CDC 0x02/0x0A.
//   En Windows, interfaces() solo está disponible para dispositivos
//   compuestos ligados a usbccgp; si está vacío, la detección cae al
//   paso 1 y a la clase del dispositivo.
// - En Windows, manufacturer_string() siempre devuelve None: Windows no
//   guarda en caché esa cadena. El nombre visible sale de product_string().
//
// Cargo.toml:
//   [dependencies]
//   nusb = "0.2.9"
//   futures-lite = "2.6.1"
//
// Uso mínimo en main.rs:
//   let devices = usb_monitor::list_devices();
//   println!("{}", usb_monitor::format_table(&devices));
//   let (tx, rx) = std::sync::mpsc::channel();
//   let _handle = usb_monitor::spawn_usb_watcher(tx);
//   for event in rx {
//       match event {
//           usb_monitor::UsbEvent::Connected(d) => println!("CONNECTED {:04x}:{:04x} {}", d.vendor_id, d.product_id, d.display()),
//           usb_monitor::UsbEvent::Disconnected(id) => println!("DISCONNECTED {:?}", id),
//       }
//   }

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use nusb::hotplug::HotplugEvent;
use nusb::{DeviceId, DeviceInfo, InterfaceInfo, MaybeFuture};

use crate::xiaomi::XIAOMI_VENDOR_ID;

/// Modo del dispositivo, según VID/PID e interfaces.
/// La detección por VID/PID exacto tiene prioridad sobre las interfaces,
/// porque en Windows las interfaces pueden no estar disponibles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceMode {
    Adb,
    Fastboot,
    Edl,
    Preloader,
    Brom,
    DownloadMode,
    Spreadtrum,
    Mtp,
    MassStorage,
    Serial,
    Hid,
    Unknown,
}

impl DeviceMode {
    pub fn label(&self) -> &'static str {
        match self {
            DeviceMode::Adb => "ADB",
            DeviceMode::Fastboot => "Fastboot",
            DeviceMode::Edl => "EDL (9008)",
            DeviceMode::Preloader => "Preloader",
            DeviceMode::Brom => "BROM",
            DeviceMode::DownloadMode => "Download",
            DeviceMode::Spreadtrum => "Spreadtrum",
            DeviceMode::Mtp => "MTP",
            DeviceMode::MassStorage => "Mass Storage",
            DeviceMode::Serial => "Serial (CDC)",
            DeviceMode::Hid => "HID",
            DeviceMode::Unknown => "Unknown",
        }
    }

    /// True para los modos que te interesan en desbloqueo.
    pub fn is_unlock_mode(&self) -> bool {
        matches!(
            self,
            DeviceMode::Adb
                | DeviceMode::Fastboot
                | DeviceMode::Edl
                | DeviceMode::Preloader
                | DeviceMode::Brom
                | DeviceMode::DownloadMode
                | DeviceMode::Spreadtrum
        )
    }
}

impl std::fmt::Display for DeviceMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label())
    }
}

/// Resumen de una interfaz, sin abrir el dispositivo.
/// class/subclass/protocol son los campos bInterfaceClass,
// bInterfaceSubClass y bInterfaceProtocol del descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceSummary {
    pub number: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

impl InterfaceSummary {
    pub fn from_info(info: &InterfaceInfo) -> Self {
        Self {
            number: info.interface_number(),
            class: info.class(),
            subclass: info.subclass(),
            protocol: info.protocol(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UsbDevice {
    pub id: DeviceId,
    pub vendor_id: u16,
    pub product_id: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial_number: Option<String>,
    pub device_class: u8,
    pub interfaces: Vec<InterfaceSummary>,
    pub mode: DeviceMode,
}

impl UsbDevice {
    pub fn from_info(info: &DeviceInfo) -> Self {
        let interfaces: Vec<InterfaceSummary> = info
            .interfaces()
            .map(InterfaceSummary::from_info)
            .collect();
        let vendor_id = info.vendor_id();
        let product_id = info.product_id();
        let mode = detect_mode(vendor_id, product_id, info.class(), &interfaces);
        Self {
            id: info.id(),
            vendor_id,
            product_id,
            manufacturer: info.manufacturer_string().map(|s| s.to_string()),
            product: info.product_string().map(|s| s.to_string()),
            serial_number: info.serial_number().map(|s| s.to_string()),
            device_class: info.class(),
            interfaces,
            mode,
        }
    }

    pub fn display_name(&self) -> String {
        self.product
            .clone()
            .or_else(|| self.manufacturer.clone())
            .unwrap_or_else(|| "USB".to_string())
    }

    pub fn display(&self) -> String {
        let serial = self
            .serial_number
            .clone()
            .map(|s| format!(" serial={}", s))
            .unwrap_or_default();
        format!(
            "{} [{:04x}:{:04x}] mode={}{}",
            self.display_name(),
            self.vendor_id,
            self.product_id,
            self.mode,
            serial
        )
    }

    /// Una línea con VID/PID, modo, nombre, serie e interfaces.
    pub fn display_detailed(&self) -> String {
        let interfaces = if self.interfaces.is_empty() {
            "interfaces: n/a".to_string()
        } else {
            let parts: Vec<String> = self
                .interfaces
                .iter()
                .map(|i| format!("if{} {:02x}:{:02x}:{:02x}", i.number, i.class, i.subclass, i.protocol))
                .collect();
            format!("interfaces: {}", parts.join(" "))
        };
        format!("{} | {}", self.display(), interfaces)
    }

    /// Filtro rápido para los modos que te interesan en desbloqueo.
    /// Google / ADB = 0x18d1, Samsung = 0x04e8, Qualcomm EDL = 0x05c6,
    /// MediaTek = 0x0e8d, Spreadtrum = 0x1782, Xiaomi = 0x2717
    /// (crate::xiaomi::XIAOMI_VENDOR_ID). Amplía la lista con tus
    /// VID/PID conocidos.
    pub fn is_known_android(&self) -> bool {
        matches!(
            self.vendor_id,
            0x18d1 | 0x04e8 | 0x05c6 | 0x0e8d | 0x1782 | XIAOMI_VENDOR_ID | 0x2a70
        )
    }

    pub fn is_adb(&self) -> bool {
        self.mode == DeviceMode::Adb
    }

    pub fn is_fastboot(&self) -> bool {
        self.mode == DeviceMode::Fastboot
    }
}

/// Detecta el modo sin abrir el dispositivo.
/// Función pura y testeable: no toca nusb, solo VID/PID, clase e interfaces.
pub fn detect_mode(
    vendor_id: u16,
    product_id: u16,
    device_class: u8,
    interfaces: &[InterfaceSummary],
) -> DeviceMode {
    // Paso 0: PID ambiguo. Samsung 0x6860 es el PID de MTP del
    // teléfono encendido, pero el doc de odin4 también lo lista
    // como Download: el PID solo no desambigua. Las interfaces
    // sí: clase 0x06 = MTP. Comprobado con hardware real
    // (2026-11-17): un Samsung en MTP, PID 0x6860, interfaces
    // 06:01:01 + 02:02:01, se clasificaba como Download y
    // "Información del equipo" intentaba abrirlo como Odin.
    // Sin interfaz MTP, el PID sigue cayendo a Download en el
    // paso 1 (un Download real no expone clase 0x06).
    if vendor_id == 0x04e8
        && product_id == 0x6860
        && interfaces.iter().any(|iface| iface.class == 0x06)
    {
        return DeviceMode::Mtp;
    }

    // Paso 1: VID/PID exacto conocido. Prioridad máxima: cubre los modos
    // que en Windows no exponen interfaces (driver específico).
    match (vendor_id, product_id) {
        // Qualcomm EDL (9008 y otros PIDs EDL; 0x900e es el modo
        // ramdump / Memory Debug, que también habla Sahara).
        (0x05c6, 0x9006)
        | (0x05c6, 0x9008)
        | (0x05c6, 0x900e)
        | (0x05c6, 0x901d)
        | (0x05c6, 0x90db) => return DeviceMode::Edl,
        // MediaTek Preloader / BROM (PIDs de mtkclient).
        (0x0e8d, 0x2000) | (0x0e8d, 0x2001) => return DeviceMode::Preloader,
        (0x0e8d, 0x0003)
        | (0x0e8d, 0xF200)
        | (0x0e8d, 0xD1E9)
        | (0x0e8d, 0xD1E2)
        | (0x0e8d, 0xD1EC)
        | (0x0e8d, 0xD1DD) => return DeviceMode::Brom,
        // Samsung Download / Odin (PIDs del doc de odin4). El
        // 0x6860 se queda aquí solo para equipos sin interfaz
        // MTP: con clase 0x06 el paso 0 ya devolvió Mtp.
        (0x04e8, 0x685d)
        | (0x04e8, 0x6860)
        | (0x04e8, 0x6601)
        | (0x04e8, 0x68C3)
        | (0x04e8, 0x68EF)
        | (0x04e8, 0x4EEE)
        | (0x04e8, 0x4EEF) => return DeviceMode::DownloadMode,
        // Spreadtrum / Unisoc Download (FDL).
        (0x1782, 0x4d00) => return DeviceMode::Spreadtrum,
        // Google Fastboot.
        (0x18d1, 0x4ee0) => return DeviceMode::Fastboot,
        _ => {}
    }

    // Paso 2: interfaces. ADB y Fastboot comparten clase 0xFF y
    // subclase 0x42; solo cambia el protocolo (0x01 ADB, 0x03 Fastboot).
    for iface in interfaces {
        match (iface.class, iface.subclass, iface.protocol) {
            (0xff, 0x42, 0x01) => return DeviceMode::Adb,
            (0xff, 0x42, 0x03) => return DeviceMode::Fastboot,
            (0x06, _, _) => return DeviceMode::Mtp,
            (0x08, _, _) => return DeviceMode::MassStorage,
            (0x02, _, _) | (0x0a, _, _) => return DeviceMode::Serial,
            (0x03, _, _) => return DeviceMode::Hid,
            _ => {}
        }
    }

    // Paso 3: clase del dispositivo, cuando no hay interfaces listadas.
    match device_class {
        0x06 => DeviceMode::Mtp,
        0x08 => DeviceMode::MassStorage,
        0x02 | 0x0a => DeviceMode::Serial,
        0x03 => DeviceMode::Hid,
        _ => DeviceMode::Unknown,
    }
}

/// Enumera los dispositivos conectados ahora mismo, ordenados por VID/PID.
/// No abre ningún dispositivo: solo usa DeviceInfo.
pub fn list_devices() -> Vec<UsbDevice> {
    match nusb::list_devices().wait() {
        Ok(list) => {
            let mut devices: Vec<UsbDevice> =
                list.map(|info| UsbDevice::from_info(&info)).collect();
            devices.sort_by(|a, b| {
                (a.vendor_id, a.product_id, a.serial_number.clone())
                    .cmp(&(b.vendor_id, b.product_id, b.serial_number.clone()))
            });
            devices
        }
        Err(e) => {
            eprintln!("list_devices failed: {e}");
            Vec::new()
        }
    }
}

/// Busca el DeviceInfo de un dispositivo por su DeviceId (el del evento).
/// Sirve para abrirlo después, sin guardar el DeviceInfo en el evento.
pub fn find_device_info(id: DeviceId) -> Option<DeviceInfo> {
    match nusb::list_devices().wait() {
        Ok(mut list) => list.find(|info| info.id() == id),
        Err(_) => None,
    }
}

/// Tabla de texto con VID, PID, modo y detalle de cada dispositivo.
/// Si la lista está vacía, devuelve una sola línea que lo dice.
pub fn format_table(devices: &[UsbDevice]) -> String {
    if devices.is_empty() {
        return "No USB devices found.".to_string();
    }
    let mut out = String::new();
    out.push_str(&format!(
        "{:<8} {:<8} {:<16} {}\n",
        "VID", "PID", "MODE", "DEVICE"
    ));
    for device in devices {
        out.push_str(&format!(
            "0x{:04x}   0x{:04x}   {:<16} {}\n",
            device.vendor_id,
            device.product_id,
            device.mode,
            device.display_detailed()
        ));
    }
    out
}

#[derive(Debug, Clone)]
pub enum UsbEvent {
    Connected(UsbDevice),
    Disconnected(DeviceId),
}

/// Lanza el watcher en su propio hilo.
/// Primero emite Connected para lo que ya está enchufado, luego los eventos
/// en vivo. Devuelve el JoinHandle para que puedas hacer join / detenerlo.
pub fn spawn_usb_watcher(tx: Sender<UsbEvent>) -> JoinHandle<()> {
    thread::spawn(move || {
        run_watcher(tx);
    })
}

fn run_watcher(tx: Sender<UsbEvent>) {
    let watch = match nusb::watch_devices() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("watch_devices failed: {e}");
            return;
        }
    };

    // Estado inicial: evita perder un equipo que se conectó justo al arrancar.
    let mut devices: HashMap<DeviceId, UsbDevice> = HashMap::new();
    if let Ok(list) = nusb::list_devices().wait() {
        for info in list {
            let dev = UsbDevice::from_info(&info);
            devices.insert(dev.id, dev.clone());
            let _ = tx.send(UsbEvent::Connected(dev));
        }
    }

    // Bucle de eventos. block_on convierte el Stream en iterador bloqueante.
    for event in futures_lite::stream::block_on(watch) {
        match event {
            HotplugEvent::Connected(info) => {
                // Pequeño debounce en Windows: da tiempo a que el sistema
                // termine de enumerar el dispositivo compuesto.
                thread::sleep(Duration::from_millis(200));
                let dev = UsbDevice::from_info(&info);
                devices.insert(dev.id, dev.clone());
                if tx.send(UsbEvent::Connected(dev)).is_err() {
                    break;
                }
            }
            HotplugEvent::Disconnected(id) => {
                devices.remove(&id);
                if tx.send(UsbEvent::Disconnected(id)).is_err() {
                    break;
                }
            }
        }
    }
}

/// Abre el dispositivo con reintentos, para el caso Windows descrito arriba.
/// Úsalo solo cuando vayas a reclamar una interfaz justo tras Connected.
pub fn open_with_retry(info: &DeviceInfo) -> Result<nusb::Device, nusb::Error> {
    let mut last_err: Option<nusb::Error> = None;
    for _ in 0..5 {
        match info.open().wait() {
            Ok(dev) => return Ok(dev),
            Err(e) => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Err(last_err.expect("open_with_retry with no saved error"))
}

/// Versión sin hilo: para probar rápido en un main() sin canal.
#[allow(dead_code)]
pub fn watch_blocking() {
    let (tx, rx): (Sender<UsbEvent>, Receiver<UsbEvent>) =
        std::sync::mpsc::channel();
    let _h = spawn_usb_watcher(tx);
    for event in rx {
        match event {
            UsbEvent::Connected(d) => println!("[+] {}", d.display()),
            UsbEvent::Disconnected(id) => println!("[-] {:?}", id),
        }
    }
}
