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
// - El modo se detecta en cuatro pasos, en este orden:
//   0. Interfaz ADB/Fastboot (0xFF, 0x42, 0x01/0x03): esa terna no
//      la usa ningún otro modo, así que si está en el resumen de
//      interfaces es evidencia positiva y gana al PID. Esto cubre
//      los compuestos (p. ej. un Samsung AT+MTP+ADB con PID
//      0x6860): antes el paso del PID MTP se lo quedaba y el ADB
//      no se veía nunca (2026-11-18, A505G). Si no hay interfaces
//      listadas, este paso no dispara y manda el PID.
//   1. PID ambiguo: Samsung 0x6860 es MTP si alguna interfaz
//      es clase 0x06 (el PID solo no desambigua de Download).
//   2. VID/PID exacto conocido (EDL, Preloader, BROM, Download, Spreadtrum).
//      Esto cubre los modos que en Windows no exponen interfaces, porque
//      todo el dispositivo queda ligado a un driver específico.
//   3. Resto de interfaces (DeviceInfo::interfaces()): MTP es clase
//      0x06, Mass Storage 0x08, CDC 0x02/0x0A. ADB/Fastboot ya se
//      resolvieron en el paso 0, así que aquí el orden de la lista
//      ya no puede esconderlos detrás del MTP o del CDC.
//   En Windows, interfaces() solo está disponible para dispositivos
//   compuestos ligados a usbccgp; si está vacío, la detección cae al
//   paso 2 y a la clase del dispositivo.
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

/// Modo del dispositivo, según VID/PID e interfaces.
/// La interfaz ADB/Fastboot (terna 0xFF/0x42/0x01/0x03) tiene
/// prioridad cuando está presente en el resumen, porque ningún
/// otro modo usa esa terna; la detección por VID/PID exacto
/// manda cuando en Windows las interfaces no están disponibles.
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

    /// True si el modo es uno de teléfono: ADB, Fastboot, EDL,
    /// Preloader, BROM, Download, Spreadtrum o MTP. Serial, HID,
    /// Mass Storage y Unknown NO son modos de teléfono por sí
    /// solos: un adaptador serie genérico, un ratón o un
    /// pendrive caen ahí.
    pub fn is_phone_mode(&self) -> bool {
        matches!(
            self,
            DeviceMode::Adb
                | DeviceMode::Fastboot
                | DeviceMode::Edl
                | DeviceMode::Preloader
                | DeviceMode::Brom
                | DeviceMode::DownloadMode
                | DeviceMode::Spreadtrum
                | DeviceMode::Mtp
        )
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

    /// Filtro rápido para los modos que te interesan en desbloqueo:
    /// VID de fabricante de móvil o chipset de móvil (ver
    /// is_mobile_vid, la lista única).
    pub fn is_known_android(&self) -> bool {
        is_mobile_vid(self.vendor_id)
    }

    pub fn is_adb(&self) -> bool {
        self.mode == DeviceMode::Adb
    }

    /// True si el resumen trae alguna interfaz MTP (clase 0x06).
    /// Un compuesto AT+MTP+ADB la trae aunque su modo sea Adb:
    /// el listado MTP filtra por esto, no solo por el modo.
    pub fn has_mtp_interface(&self) -> bool {
        self.interfaces.iter().any(|iface| iface.class == 0x06)
    }

    pub fn is_fastboot(&self) -> bool {
        self.mode == DeviceMode::Fastboot
    }
}

/// VIDs de fabricantes de móviles y de chipsets de móviles.
/// Samsung 0x04e8, Xiaomi 0x2717, MediaTek 0x0e8d, Qualcomm
/// 0x05c6, Spreadtrum/Unisoc 0x1782, Google 0x18d1, Huawei
/// 0x12d1, Sony 0x0fce, LG 0x1004, Motorola 0x22b8, HTC
/// 0x0bb4, OnePlus 0x2a70, ZTE 0x19d2, Lenovo 0x17ef,
/// TCL/Alcatel 0x1bbb, Asus 0x0b05, Vivo 0x2b0e, Oppo 0x22d9,
/// HMD/Nokia 0x2e85, Meizu 0x2a45. Si falta un fabricante, se
/// añade aquí: es la lista única para USB y para COM.
pub fn is_mobile_vid(vendor_id: u16) -> bool {
    matches!(
        vendor_id,
        0x04e8
            | 0x2717
            | 0x0e8d
            | 0x05c6
            | 0x1782
            | 0x18d1
            | 0x12d1
            | 0x0fce
            | 0x1004
            | 0x22b8
            | 0x0bb4
            | 0x2a70
            | 0x19d2
            | 0x17ef
            | 0x1bbb
            | 0x0b05
            | 0x2b0e
            | 0x22d9
            | 0x2e85
            | 0x2a45
    )
}

/// Filtro solo-teléfonos (2026-11-18): la herramienta solo se
/// ocupa de celulares. Un equipo pasa si su VID es de móvil
/// (aunque su modo salga Unknown: un teléfono en un modo no
/// reconocido sigue siendo un teléfono) o si su modo es uno de
/// teléfono (cubre el caso Windows sin interfaces listadas y el
/// de un VID no listado que expone ADB, Fastboot o MTP). Un
/// HID, un almacenamiento masivo o un serie genérico con VID
/// cualquiera NO pasan.
pub fn is_phone_device(device: &UsbDevice) -> bool {
    is_mobile_vid(device.vendor_id) || device.mode.is_phone_mode()
}

/// Filtro solo-teléfonos para puertos COM: solo pasa un puerto
/// serie USB con VID de móvil. Un puerto virtual (com0com),
/// Bluetooth, Arduino o un adaptador serie genérico (CH340,
/// FTDI) NO pasa: no hay VID de móvil que lo respalde. La
/// descripción no basta: un puerto que diga "MediaTek" con un
/// VID cualquiera no es un teléfono.
pub fn is_phone_serial_port(info: &serialport::SerialPortInfo) -> bool {
    match &info.port_type {
        serialport::SerialPortType::UsbPort(usb) => is_mobile_vid(usb.vid),
        _ => false,
    }
}

/// True si alguna interfaz del resumen tiene esa
/// clase/subclase/protocolo. Función pura: no toca USB, solo el
/// resumen ya enumerado.
pub fn has_interface(
    interfaces: &[InterfaceSummary],
    class: u8,
    subclass: u8,
    protocol: u8,
) -> bool {
    interfaces.iter().any(|iface| {
        iface.class == class && iface.subclass == subclass && iface.protocol == protocol
    })
}

/// Detecta el modo sin abrir el dispositivo.
/// Función pura y testeable: no toca nusb, solo VID/PID, clase e interfaces.
pub fn detect_mode(
    vendor_id: u16,
    product_id: u16,
    device_class: u8,
    interfaces: &[InterfaceSummary],
) -> DeviceMode {
    // Paso 0: interfaz ADB/Fastboot, antes que cualquier PID.
    // Decisión de diseño (2026-11-18, A505G en AT+MTP+ADB):
    // la terna (0xFF, 0x42, 0x01/0x03) no la usa ningún otro
    // modo — ni EDL (subclase 0xFF), ni BROM/Preloader, ni
    // Download (clase 0x0A), ni MTP/CDC — así que su presencia
    // en el resumen es evidencia positiva y gana al PID. El
    // problema que arregla: el paso del PID 0x6860 devolvía Mtp
    // en cuanto veía una clase 0x06, y el bucle de interfaces
    // devolvía la primera que casaba (MTP o CDC antes que el
    // ADB), así que el paso ADB nunca se alcanzaba en un
    // compuesto y find_adb_devices() / connect() lo rechazaban
    // con WrongMode. Si el resumen viene vacío (Windows con
    // driver específico, sin usbccgp), este paso no dispara y
    // manda el PID como antes.
    if has_interface(interfaces, 0xff, 0x42, 0x01) {
        return DeviceMode::Adb;
    }
    if has_interface(interfaces, 0xff, 0x42, 0x03) {
        return DeviceMode::Fastboot;
    }

    // Paso 1: PID ambiguo. Samsung 0x6860 es el PID de MTP del
    // teléfono encendido, pero el doc de odin4 también lo lista
    // como Download: el PID solo no desambigua. Las interfaces
    // sí: clase 0x06 = MTP. Comprobado con hardware real
    // (2026-11-17): un Samsung en MTP, PID 0x6860, interfaces
    // 06:01:01 + 02:02:01, se clasificaba como Download y
    // "Información del equipo" intentaba abrirlo como Odin.
    // Sin interfaz MTP, el PID sigue cayendo a Download en el
    // paso 2 (un Download real no expone clase 0x06). Un
    // compuesto con ADB ya salió por el paso 0, así que este
    // paso solo ve MTP sin ADB.
    if vendor_id == 0x04e8
        && product_id == 0x6860
        && interfaces.iter().any(|iface| iface.class == 0x06)
    {
        return DeviceMode::Mtp;
    }

    // Paso 2: VID/PID exacto conocido. Prioridad máxima cuando
    // no hay interfaces: cubre los modos que en Windows no
    // exponen interfaces (driver específico).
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
        // MTP: con clase 0x06 el paso 1 ya devolvió Mtp.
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

    // Paso 3: resto de interfaces. ADB y Fastboot ya se
    // resolvieron en el paso 0, así que aquí el orden en que
    // Windows enumera las interfaces ya no puede esconderlos
    // detrás del MTP o del CDC en un compuesto.
    for iface in interfaces {
        match (iface.class, iface.subclass, iface.protocol) {
            (0x06, _, _) => return DeviceMode::Mtp,
            (0x08, _, _) => return DeviceMode::MassStorage,
            (0x02, _, _) | (0x0a, _, _) => return DeviceMode::Serial,
            (0x03, _, _) => return DeviceMode::Hid,
            _ => {}
        }
    }

    // Paso 4: clase del dispositivo, cuando no hay interfaces listadas.
    match device_class {
        0x06 => DeviceMode::Mtp,
        0x08 => DeviceMode::MassStorage,
        0x02 | 0x0a => DeviceMode::Serial,
        0x03 => DeviceMode::Hid,
        _ => DeviceMode::Unknown,
    }
}

/// Enumera los TELÉFONOS conectados ahora mismo, ordenados por
/// VID/PID. Solo teléfonos (ver is_phone_device): un HID, un
/// pendrive, una cámara sin MTP o un adaptador serie no
/// aparecen. No abre ningún dispositivo: solo usa DeviceInfo.
pub fn list_devices() -> Vec<UsbDevice> {
    match nusb::list_devices().wait() {
        Ok(list) => {
            let mut devices: Vec<UsbDevice> = list
                .map(|info| UsbDevice::from_info(&info))
                .filter(|device| is_phone_device(device))
                .collect();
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
        return "No phones found.".to_string();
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
            if !is_phone_device(&dev) {
                continue;
            }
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
                if !is_phone_device(&dev) {
                    continue;
                }
                devices.insert(dev.id, dev.clone());
                if tx.send(UsbEvent::Connected(dev)).is_err() {
                    break;
                }
            }
            HotplugEvent::Disconnected(id) => {
                // Solo se reenvía si ese id se anunció antes: un
                // equipo que nunca se listó no tiene desconexión
                // que anunciar.
                if devices.remove(&id).is_some()
                    && tx.send(UsbEvent::Disconnected(id)).is_err()
                {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(number: u8, class: u8, subclass: u8, protocol: u8) -> InterfaceSummary {
        InterfaceSummary {
            number,
            class,
            subclass,
            protocol,
        }
    }

    // El caso real (2026-11-18, A505G): Samsung 0x6860 con MTP,
    // CDC (módem AT) y ADB a la vez. El MTP va primero en la
    // lista, como lo enumera Windows: antes salía Mtp.
    #[test]
    fn samsung_composite_mtp_adb_is_adb() {
        let interfaces = [
            iface(0, 0x06, 0x01, 0x01),
            iface(1, 0x02, 0x02, 0x01),
            iface(2, 0xff, 0x42, 0x01),
        ];
        assert_eq!(
            detect_mode(0x04e8, 0x6860, 0x00, &interfaces),
            DeviceMode::Adb
        );
    }

    // Lo mismo con el ADB primero: el resultado no depende del
    // orden en que Windows enumera las interfaces.
    #[test]
    fn samsung_composite_adb_first_is_adb() {
        let interfaces = [
            iface(0, 0xff, 0x42, 0x01),
            iface(1, 0x06, 0x01, 0x01),
            iface(2, 0x02, 0x02, 0x01),
        ];
        assert_eq!(
            detect_mode(0x04e8, 0x6860, 0x00, &interfaces),
            DeviceMode::Adb
        );
    }

    // Samsung solo en MTP (sin interfaz ADB): sigue siendo Mtp,
    // como lo dejó la corrección del 2026-11-17.
    #[test]
    fn samsung_mtp_only_is_mtp() {
        let interfaces = [iface(0, 0x06, 0x01, 0x01), iface(1, 0x02, 0x02, 0x01)];
        assert_eq!(
            detect_mode(0x04e8, 0x6860, 0x00, &interfaces),
            DeviceMode::Mtp
        );
    }

    // Samsung en Download con el PID 0x6860 y sin interfaz MTP:
    // sigue cayendo a Download (un Download real no expone
    // clase 0x06). Con solo CDC también es Download, no Mtp.
    #[test]
    fn samsung_download_6860_without_mtp_interface_is_download() {
        assert_eq!(
            detect_mode(0x04e8, 0x6860, 0x00, &[]),
            DeviceMode::DownloadMode
        );
        let interfaces = [iface(0, 0x02, 0x02, 0x01)];
        assert_eq!(
            detect_mode(0x04e8, 0x6860, 0x00, &interfaces),
            DeviceMode::DownloadMode
        );
    }

    // Samsung en Download con otro PID de la tabla Odin.
    #[test]
    fn samsung_download_other_pid_is_download() {
        assert_eq!(
            detect_mode(0x04e8, 0x685d, 0x00, &[]),
            DeviceMode::DownloadMode
        );
    }

    // ADB normal (PID sin tabla) con la interfaz ADB.
    #[test]
    fn plain_adb_is_adb() {
        let interfaces = [iface(0, 0xff, 0x42, 0x01)];
        assert_eq!(
            detect_mode(0x18d1, 0x4ee1, 0x00, &interfaces),
            DeviceMode::Adb
        );
    }

    // Compuesto genérico (no Samsung): MTP listado antes que el
    // ADB. Antes el bucle devolvía la primera que casaba (MTP).
    #[test]
    fn generic_composite_mtp_adb_is_adb() {
        let interfaces = [iface(0, 0x06, 0x01, 0x01), iface(1, 0xff, 0x42, 0x01)];
        assert_eq!(
            detect_mode(0x18d1, 0x4ee1, 0x00, &interfaces),
            DeviceMode::Adb
        );
    }

    // Fastboot por PID conocido y por interfaz en un compuesto.
    #[test]
    fn fastboot_is_fastboot() {
        assert_eq!(
            detect_mode(0x18d1, 0x4ee0, 0x00, &[]),
            DeviceMode::Fastboot
        );
        let interfaces = [iface(0, 0x06, 0x01, 0x01), iface(1, 0xff, 0x42, 0x03)];
        assert_eq!(
            detect_mode(0x18d1, 0x4ee1, 0x00, &interfaces),
            DeviceMode::Fastboot
        );
    }

    // EDL por PID, sin interfaces: el paso 0 no lo toca.
    #[test]
    fn edl_by_pid_is_edl() {
        assert_eq!(
            detect_mode(0x05c6, 0x9008, 0x00, &[]),
            DeviceMode::Edl
        );
    }

    // MTP genérico sin ADB: sigue siendo Mtp.
    #[test]
    fn mtp_without_adb_is_mtp() {
        let interfaces = [iface(0, 0x06, 0x01, 0x01)];
        assert_eq!(
            detect_mode(0x18d1, 0x4ee1, 0x00, &interfaces),
            DeviceMode::Mtp
        );
    }

    // has_interface: la terna exacta casa; otra subclase o
    // protocolo no.
    #[test]
    fn has_interface_matches_exact_triple() {
        let interfaces = [iface(0, 0xff, 0x42, 0x01)];
        assert!(has_interface(&interfaces, 0xff, 0x42, 0x01));
        assert!(!has_interface(&interfaces, 0xff, 0x42, 0x03));
        assert!(!has_interface(&interfaces, 0xff, 0xff, 0x01));
        assert!(!has_interface(&[], 0xff, 0x42, 0x01));
    }

    // Filtro solo-teléfonos (2026-11-18): is_phone_device es
    // `is_mobile_vid(vid) || modo.is_phone_mode()` — una línea
    // sobre estos dos brazos, que son los que se prueban aquí
    // (UsbDevice no se puede fabricar en un test: su DeviceId
    // de nusb es opaco). Cada caso nombra lo que el usuario
    // pidió: HID fuera, Samsung en MTP dentro, COM virtual fuera.
    #[test]
    fn phone_filter_excludes_generic_hid() {
        // Ratón/teclado Logitech: VID no móvil, modo HID.
        assert!(!is_mobile_vid(0x046d));
        assert!(!DeviceMode::Hid.is_phone_mode());
    }

    #[test]
    fn phone_filter_includes_samsung_mtp() {
        // Samsung en MTP: VID de móvil y modo Mtp.
        assert!(is_mobile_vid(0x04e8));
        assert!(DeviceMode::Mtp.is_phone_mode());
    }

    #[test]
    fn phone_filter_includes_unknown_mode_mobile_vid() {
        // Teléfono en un modo no reconocido: el VID manda, no
        // se esconde aunque el modo salga Unknown.
        assert!(is_mobile_vid(0x0e8d));
        assert!(!DeviceMode::Unknown.is_phone_mode());
    }

    #[test]
    fn phone_filter_includes_adb_interface_unknown_vid() {
        // VID no listado pero con interfaz ADB (modo Adb): pasa
        // por el modo, no por el VID.
        assert!(!is_mobile_vid(0x1234));
        assert!(DeviceMode::Adb.is_phone_mode());
    }

    #[test]
    fn phone_filter_excludes_generic_mass_storage() {
        // Pendrive: VID no móvil, modo MassStorage.
        assert!(!is_mobile_vid(0x0781));
        assert!(!DeviceMode::MassStorage.is_phone_mode());
    }

    #[test]
    fn phone_filter_excludes_generic_serial_mode() {
        // Adaptador serie genérico: el modo Serial no es de
        // teléfono por sí solo (un módem de teléfono pasa por
        // su VID, no por el modo).
        assert!(!DeviceMode::Serial.is_phone_mode());
    }

    fn usb_port_info(vid: u16, pid: u16) -> serialport::SerialPortInfo {
        serialport::SerialPortInfo {
            port_name: "COM3".to_string(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid,
                pid,
                serial_number: None,
                manufacturer: None,
                product: None,
            }),
        }
    }

    #[test]
    fn phone_serial_filter_excludes_virtual_port() {
        // com0com: puerto sin USB (tipo Unknown), sin VID.
        let info = serialport::SerialPortInfo {
            port_name: "COM142".to_string(),
            port_type: serialport::SerialPortType::Unknown,
        };
        assert!(!is_phone_serial_port(&info));
    }

    #[test]
    fn phone_serial_filter_includes_samsung_modem() {
        assert!(is_phone_serial_port(&usb_port_info(0x04e8, 0x6860)));
    }

    #[test]
    fn phone_serial_filter_includes_mediatek_port() {
        assert!(is_phone_serial_port(&usb_port_info(0x0e8d, 0x0003)));
    }

    #[test]
    fn phone_serial_filter_excludes_arduino_and_generic_adapter() {
        // Arduino (0x2341) y CH340 (0x1a86): USB pero no de móvil.
        assert!(!is_phone_serial_port(&usb_port_info(0x2341, 0x0043)));
        assert!(!is_phone_serial_port(&usb_port_info(0x1a86, 0x7523)));
    }
}
