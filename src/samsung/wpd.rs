// wpd — MTP por WPD (Windows Portable Devices).
//
// Transporte alternativo al MTP bulk propio (mtp.rs) para la misma
// información del equipo: la API COM de Windows (IPortableDevice*)
// en vez de USB directo con WinUSB. Ventaja: funciona con el driver
// MTP que Windows ya tiene (el que usa el Explorador), sin pelear
// por la interfaz con el driver de Samsung.
//
// Alcance exacto:
// - Enumerar dispositivos MTP por WPD (IPortableDeviceManager).
// - Leer la información del equipo por WPD (propiedades del objeto
//   DEVICE: fabricante, modelo, serie, versión de firmware y nombre
//   amistoso; el equivalente al GetDeviceInfo 0x1001 de MTP) y
//   mostrarla en la herramienta. La información se representa con
//   el mismo MtpDeviceInfo de mtp.rs: WPD es otro transporte para
//   la misma información, no un módulo duplicado.
// - NO lista, explora ni lee archivos del teléfono (veto expreso
//   del usuario): este módulo no tiene ninguna llamada a
//   EnumObjects, Transfer, GetObject ni CreateObject.
// - NO incluye el exploit de abrir el navegador por MTP: el
//   mecanismo no quedó confirmado en ninguna fuente consultada
//   (frp-freedom no tiene ningún método MTP; los docs del repo no
//   lo describen; la búsqueda web no respondió). No se inventa.
//
// Las llamadas COM viven detrás de #[cfg(windows)] en este archivo
// y las vtables a mano en wpd_com.rs (windows-sys 0.61 no expone
// las interfaces WPD). La lógica pura (parseo de PnP IDs, tabla
// de claves, formato de HRESULT, conversión UTF-16) compila en
// todas las plataformas y tiene tests nativos en Linux. En
// Linux, list/read devuelven error "solo Windows".

use crate::core::bulk_channel::ChannelError;
use crate::samsung::mtp::MtpDeviceInfo;

// ---------------------------------------------------------------------
// Información del equipo por WPD
// ---------------------------------------------------------------------

/// Información del equipo leída por WPD (equivalente a GetDeviceInfo
/// 0x1001 de MTP). Solo campos de texto; un campo vacío significa
/// "el equipo no lo devolvió" y no se muestra.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WpdDeviceInfo {
    pub pnp_id: String,
    pub manufacturer: String,
    pub model: String,
    pub serial_number: String,
    pub firmware_version: String,
    pub friendly_name: String,
}

impl WpdDeviceInfo {
    /// La misma información como MtpDeviceInfo: WPD es otro
    /// transporte para la misma información. Los campos propios
    /// del protocolo MTP (versión del estándar, operaciones
    /// soportadas, etc.) quedan vacíos porque WPD no los expone;
    /// la versión del equipo va en device_version (firmware).
    pub fn to_mtp_device_info(&self) -> MtpDeviceInfo {
        MtpDeviceInfo {
            standard_version: 0,
            vendor_extension_id: 0,
            vendor_extension_version: 0,
            vendor_extension_desc: "WPD".to_string(),
            functional_mode: 0,
            operations_supported: Vec::new(),
            events_supported: Vec::new(),
            device_properties_supported: Vec::new(),
            capture_formats: Vec::new(),
            image_formats: Vec::new(),
            manufacturer: self.manufacturer.clone(),
            model: self.model.clone(),
            device_version: self.firmware_version.clone(),
            serial_number: self.serial_number.clone(),
        }
    }
}

/// Campo de WpdDeviceInfo que llena cada clave de propiedad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WpdInfoField {
    Manufacturer,
    Model,
    SerialNumber,
    FirmwareVersion,
    FriendlyName,
}

/// Claves de propiedad WPD que se leen del objeto DEVICE, como
/// (fmtid u128, pid, campo). Valores copiados de windows-sys 0.61.2
/// (Win32_Devices_PortableDevices/mod.rs): el fmtid
/// 26d4979a-e643-4626-9e2b-736dc0c92fdc es el mismo para las cinco;
/// pids: fabricante 7, modelo 8, serie 9, firmware 3, nombre 12.
/// La tabla es pura (sin tipos de windows-sys) para poder
/// testearla en Linux; el código Windows construye el PROPERTYKEY
/// a partir de ella.
pub const WPD_INFO_KEYS: [(u128, u32, WpdInfoField); 5] = [
    (
        0x26d4979a_e643_4626_9e2b_736dc0c92fdc,
        7,
        WpdInfoField::Manufacturer,
    ),
    (
        0x26d4979a_e643_4626_9e2b_736dc0c92fdc,
        8,
        WpdInfoField::Model,
    ),
    (
        0x26d4979a_e643_4626_9e2b_736dc0c92fdc,
        9,
        WpdInfoField::SerialNumber,
    ),
    (
        0x26d4979a_e643_4626_9e2b_736dc0c92fdc,
        3,
        WpdInfoField::FirmwareVersion,
    ),
    (
        0x26d4979a_e643_4626_9e2b_736dc0c92fdc,
        12,
        WpdInfoField::FriendlyName,
    ),
];

pub fn set_info_field(info: &mut WpdDeviceInfo, field: WpdInfoField, value: String) {
    match field {
        WpdInfoField::Manufacturer => info.manufacturer = value,
        WpdInfoField::Model => info.model = value,
        WpdInfoField::SerialNumber => info.serial_number = value,
        WpdInfoField::FirmwareVersion => info.firmware_version = value,
        WpdInfoField::FriendlyName => info.friendly_name = value,
    }
}

// ---------------------------------------------------------------------
// PnP device ID
// ---------------------------------------------------------------------

/// VID/PID/instancia extraídos de un PnP device ID de WPD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnpId {
    pub vendor_id: u16,
    pub product_id: u16,
    pub instance: String,
}

/// Extrae VID/PID/instancia de un PnP device ID de WPD, p. ej.
/// `\\?\USB#VID_04E8&PID_6860#R58M...#{6AC27878-...}`.
/// Devuelve None si no trae VID_/PID_ con 4 dígitos hex válidos.
/// La instancia es el tercer segmento entre '#'; si no hay, "".
pub fn parse_pnp_device_id(id: &str) -> Option<PnpId> {
    let upper = id.to_ascii_uppercase();
    let vendor_id = parse_hex_after(&upper, "VID_")?;
    let product_id = parse_hex_after(&upper, "PID_")?;
    let instance = id
        .split('#')
        .nth(2)
        .unwrap_or("")
        .to_string();
    Some(PnpId {
        vendor_id,
        product_id,
        instance,
    })
}

fn parse_hex_after(text: &str, marker: &str) -> Option<u16> {
    let at = text.find(marker)?;
    let hex = text.get(at + marker.len()..at + marker.len() + 4)?;
    u16::from_str_radix(hex, 16).ok()
}

// ---------------------------------------------------------------------
// Utilidades puras
// ---------------------------------------------------------------------

/// Nombre legible de un HRESULT (los códigos habituales de COM/WPD).
/// Un código desconocido se devuelve como hex.
pub fn format_hresult(hr: i32) -> String {
    let name = match hr as u32 {
        0x0000_0000 => "S_OK",
        0x0000_0001 => "S_FALSE",
        0x8000_4002 => "E_NOINTERFACE (interfaz no soportada: revisa el IID)",
        0x8000_4005 => "E_FAIL",
        0x8007_0057 => "E_INVALIDARG",
        0x8007_0005 => "E_ACCESSDENIED",
        0x8007_000E => "E_OUTOFMEMORY",
        0x8004_0154 => "REGDB_E_CLASSNOTREG (clase COM no registrada)",
        0x8001_0106 => "RPC_E_CHANGED_MODE (COM ya inicializado en otro modelo)",
        _ => return format!("HRESULT 0x{hr:08X}"),
    };
    format!("{name} (0x{hr:08X})")
}

/// UTF-16 a String, cortando en el primer NUL y con pérdida en
/// unidades no válidas (los textos WPD vienen NUL-terminados).
pub fn utf16_to_string_lossy(units: &[u16]) -> String {
    let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// Texto a UTF-16 NUL-terminado, para pasar un PnP ID a COM.
pub fn to_wide_null(text: &str) -> Vec<u16> {
    let mut out: Vec<u16> = text.encode_utf16().collect();
    out.push(0);
    out
}

/// Rescate WPD para la lectura de información del equipo
/// (menu.rs show_device_info / panels_devices.rs): cuando la
/// vía AT+MTP por USB ya falló (el caso típico es el driver
/// "incompatible" sin WinUSB), busca el equipo entre los
/// dispositivos WPD por VID/PID y devuelve su información como
/// MtpDeviceInfo, la misma representación que GetDeviceInfo.
/// Prefiere el equipo cuya serie coincide —por la instancia PnP
/// o por la serie que el propio equipo reporta (en dispositivos
/// compuestos la instancia es ruta de bus, no la serie)— y si
/// no hay coincidencia toma el primer VID/PID que se lea. Una
/// lectura que falla (equipo ocupado) no devuelve None: se
/// sigue con el resto de candidatos. None = no hay ningún WPD
/// que corresponda al equipo. No toca archivos.
pub fn read_wpd_info_for_usb_device(
    vendor_id: u16,
    product_id: u16,
    serial: Option<&str>,
) -> Option<MtpDeviceInfo> {
    let devices = list_wpd_devices().ok()?;
    rescue_wpd_info(&devices, vendor_id, product_id, serial, read_wpd_device_info)
}

/// Selección del rescate WPD con la lectura inyectada, para
/// poder testearla sin dispositivos reales: recorre los
/// candidatos con el mismo VID/PID y devuelve el primero cuya
/// serie coincide (instancia PnP o serie reportada por el
/// equipo); sin serie pedida, el primero que se lea; si
/// ninguno coincide, el primero que se lea.
fn rescue_wpd_info(
    devices: &[String],
    vendor_id: u16,
    product_id: u16,
    serial: Option<&str>,
    read: impl Fn(&str) -> Result<WpdDeviceInfo, ChannelError>,
) -> Option<MtpDeviceInfo> {
    let wanted = serial.filter(|s| !s.is_empty());
    let mut first_ok: Option<MtpDeviceInfo> = None;
    for pnp_id in devices {
        let Some(pnp) = parse_pnp_device_id(pnp_id) else {
            continue;
        };
        if pnp.vendor_id != vendor_id || pnp.product_id != product_id {
            continue;
        }
        let Ok(info) = read(pnp_id) else {
            continue;
        };
        let info = info.to_mtp_device_info();
        match wanted {
            Some(serial) => {
                if pnp.instance == serial || info.serial_number == serial {
                    return Some(info);
                }
            }
            None => return Some(info),
        }
        if first_ok.is_none() {
            first_ok = Some(info);
        }
    }
    first_ok
}

// ---------------------------------------------------------------------
// COM en Windows
// ---------------------------------------------------------------------

#[cfg(windows)]
use std::ffi::c_void;

#[cfg(windows)]
use windows_sys::core::{GUID, HRESULT, PWSTR};
#[cfg(windows)]
use windows_sys::Win32::Devices::PortableDevices::{
    WPD_CLIENT_MAJOR_VERSION, WPD_CLIENT_MINOR_VERSION, WPD_CLIENT_NAME, WPD_CLIENT_REVISION,
    WPD_DEVICE_OBJECT_ID,
};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{PROPERTYKEY, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
#[cfg(windows)]
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};

#[cfg(windows)]
use super::wpd_com::{
    ComPtr, PortableDevice, PortableDeviceContent, PortableDeviceKeyCollection,
    PortableDeviceManager, PortableDeviceProperties, PortableDeviceValues,
    CLSID_PORTABLE_DEVICE, CLSID_PORTABLE_DEVICE_KEY_COLLECTION,
    CLSID_PORTABLE_DEVICE_MANAGER, CLSID_PORTABLE_DEVICE_VALUES, IID_PORTABLE_DEVICE,
    IID_PORTABLE_DEVICE_KEY_COLLECTION, IID_PORTABLE_DEVICE_MANAGER, IID_PORTABLE_DEVICE_VALUES,
    IUnknownVtbl,
};

/// IID_IUnknown, universal en COM.
#[cfg(windows)]
const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);

/// COM inicializado en este hilo (CoUninitialize al salir, solo si
/// lo inicializó este guard: si el hilo ya tenía COM en otro modelo
/// —p. ej. STA de la UI—, se usa igual sin desinicializar).
#[cfg(windows)]
struct ComGuard {
    initialized: bool,
}

#[cfg(windows)]
impl ComGuard {
    fn new() -> Result<Self, ChannelError> {
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { initialized: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { initialized: false })
        } else {
            Err(ChannelError::Protocol(format!(
                "WPD CoInitializeEx: {}",
                format_hresult(hr)
            )))
        }
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(windows)]
fn check_hr(hr: HRESULT, what: &str) -> Result<(), ChannelError> {
    if hr == S_OK {
        Ok(())
    } else {
        Err(ChannelError::Protocol(format!(
            "WPD {what}: {}",
            format_hresult(hr)
        )))
    }
}

/// GUID a texto (windows-sys 0.61 no implementa Debug para GUID).
#[cfg(windows)]
fn format_guid(guid: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7]
    )
}

/// Crea una instancia COM por su CLSID. Primero pide IUnknown
/// (distingue "clase no registrada" de "IID incorrecto") y luego
/// QueryInterface con el IID pedido: si el IID estuviera mal, el
/// error es E_NOINTERFACE y nombra el IID en el mensaje.
#[cfg(windows)]
fn create_instance(clsid: &GUID, iid: &GUID, what: &str) -> Result<*mut c_void, ChannelError> {
    unsafe {
        let mut unknown: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            clsid,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IUNKNOWN,
            &mut unknown,
        );
        check_hr(hr, &format!("WPD CoCreateInstance {what}"))?;
        if unknown.is_null() {
            return Err(ChannelError::Protocol(format!(
                "WPD CoCreateInstance {what}: puntero nulo"
            )));
        }
        let vtbl = *(unknown as *const *const IUnknownVtbl);
        if vtbl.is_null() {
            super::wpd_com::release_unknown(unknown);
            return Err(ChannelError::Protocol(format!(
                "WPD QueryInterface {what}: vtable nula"
            )));
        }
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = ((*vtbl).query_interface)(unknown, iid, &mut out);
        // El IUnknown ya no se necesita: el QueryInterface hizo
        // AddRef sobre el puntero nuevo si tuvo éxito.
        super::wpd_com::release_unknown(unknown);
        if hr != S_OK {
            return Err(ChannelError::Protocol(format!(
                "WPD QueryInterface {what} (IID {}): {}",
                format_guid(iid),
                format_hresult(hr)
            )));
        }
        if out.is_null() {
            return Err(ChannelError::Protocol(format!(
                "WPD QueryInterface {what}: puntero nulo"
            )));
        }
        Ok(out)
    }
}

/// PWSTR (CoTaskMemAlloc, NUL-terminado) a String. Lee como mucho
/// 4096 unidades: un equipo no debe devolver textos más largos y
/// un buffer sin NUL no debe leerse sin límite.
#[cfg(windows)]
unsafe fn pwstr_to_string(raw: PWSTR) -> String {
    if raw.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 4096 && *raw.add(len) != 0 {
        len += 1;
    }
    let units = std::slice::from_raw_parts(raw as *const u16, len);
    utf16_to_string_lossy(units)
}

#[cfg(windows)]
unsafe fn values_get_string(
    values: &ComPtr<PortableDeviceValues>,
    key: &PROPERTYKEY,
) -> Result<String, ChannelError> {
    let vtbl = (*values.as_ptr()).lpVtbl;
    if vtbl.is_null() {
        return Err(ChannelError::Protocol(
            "WPD IPortableDeviceValues: vtable nula".to_string(),
        ));
    }
    let mut raw: PWSTR = std::ptr::null_mut();
    let hr = ((*vtbl).get_string_value)(values.as_ptr(), key, &mut raw);
    check_hr(hr, "WPD GetStringValue")?;
    let out = pwstr_to_string(raw);
    if !raw.is_null() {
        CoTaskMemFree(raw as *const c_void);
    }
    Ok(out)
}

#[cfg(windows)]
unsafe fn values_set_string(
    values: &ComPtr<PortableDeviceValues>,
    key: &PROPERTYKEY,
    value: &str,
) -> Result<(), ChannelError> {
    let vtbl = (*values.as_ptr()).lpVtbl;
    if vtbl.is_null() {
        return Err(ChannelError::Protocol(
            "WPD IPortableDeviceValues: vtable nula".to_string(),
        ));
    }
    let wide = to_wide_null(value);
    let hr = ((*vtbl).set_string_value)(values.as_ptr(), key, wide.as_ptr());
    check_hr(hr, "WPD SetStringValue")
}

#[cfg(windows)]
unsafe fn values_set_u32(
    values: &ComPtr<PortableDeviceValues>,
    key: &PROPERTYKEY,
    value: u32,
) -> Result<(), ChannelError> {
    let vtbl = (*values.as_ptr()).lpVtbl;
    if vtbl.is_null() {
        return Err(ChannelError::Protocol(
            "WPD IPortableDeviceValues: vtable nula".to_string(),
        ));
    }
    let hr = ((*vtbl).set_unsigned_integer_value)(values.as_ptr(), key, value);
    check_hr(hr, "WPD SetUnsignedIntegerValue")
}

/// Información de cliente WPD ("ALEJA Tool 0.1.0") que Open exige:
/// nombre y versión del programa que abre el equipo.
#[cfg(windows)]
fn client_info() -> Result<ComPtr<PortableDeviceValues>, ChannelError> {
    let ptr = create_instance(
        &CLSID_PORTABLE_DEVICE_VALUES,
        &IID_PORTABLE_DEVICE_VALUES,
        "IPortableDeviceValues",
    )?;
    let values = ComPtr::<PortableDeviceValues>::new(ptr as *mut PortableDeviceValues)
        .ok_or_else(|| {
            ChannelError::Protocol("WPD: IPortableDeviceValues nulo".to_string())
        })?;
    unsafe {
        values_set_string(&values, &WPD_CLIENT_NAME, "ALEJA Tool")?;
        values_set_u32(&values, &WPD_CLIENT_MAJOR_VERSION, 0)?;
        values_set_u32(&values, &WPD_CLIENT_MINOR_VERSION, 1)?;
        values_set_u32(&values, &WPD_CLIENT_REVISION, 0)?;
    }
    Ok(values)
}

/// PnP device IDs de los dispositivos WPD conectados ahora mismo.
/// Vacío si no hay ninguno (no es error).
#[cfg(windows)]
pub fn list_wpd_devices() -> Result<Vec<String>, ChannelError> {
    let _com = ComGuard::new()?;
    let ptr = create_instance(
        &CLSID_PORTABLE_DEVICE_MANAGER,
        &IID_PORTABLE_DEVICE_MANAGER,
        "IPortableDeviceManager",
    )?;
    let manager = ComPtr::<PortableDeviceManager>::new(ptr as *mut PortableDeviceManager)
        .ok_or_else(|| {
            ChannelError::Protocol("WPD: IPortableDeviceManager nulo".to_string())
        })?;
    unsafe {
        let vtbl = (*manager.as_ptr()).lpVtbl;
        if vtbl.is_null() {
            return Err(ChannelError::Protocol(
                "WPD IPortableDeviceManager: vtable nula".to_string(),
            ));
        }
        // Primera llamada: número de equipos.
        let mut count: u32 = 0;
        let hr = ((*vtbl).get_devices)(
            manager.as_ptr(),
            std::ptr::null_mut(),
            &mut count,
        );
        check_hr(hr, "WPD GetDevices (contar)")?;
        if count == 0 {
            return Ok(Vec::new());
        }
        // Segunda llamada: los IDs (cada uno CoTaskMemAlloc).
        let mut ids: Vec<PWSTR> = vec![std::ptr::null_mut(); count as usize];
        let hr = ((*vtbl).get_devices)(
            manager.as_ptr(),
            ids.as_mut_ptr(),
            &mut count,
        );
        let mut out: Vec<String> = Vec::new();
        for raw in ids.iter() {
            if !raw.is_null() {
                out.push(pwstr_to_string(*raw));
                CoTaskMemFree(*raw as *const c_void);
            }
        }
        check_hr(hr, "WPD GetDevices")?;
        Ok(out)
    }
}

/// Lee la información del equipo WPD de este PnP device ID:
/// abre el equipo, lee las propiedades del objeto DEVICE y cierra.
/// Solo lectura: no enumera ni toca ningún archivo del equipo.
/// Una propiedad que el equipo no devuelva queda vacía, sin
/// abortar la lectura de las demás.
#[cfg(windows)]
pub fn read_wpd_device_info(pnp_id: &str) -> Result<WpdDeviceInfo, ChannelError> {
    let _com = ComGuard::new()?;
    let client = client_info()?;
    let ptr = create_instance(
        &CLSID_PORTABLE_DEVICE,
        &IID_PORTABLE_DEVICE,
        "IPortableDevice",
    )?;
    let device = ComPtr::<PortableDevice>::new(ptr as *mut PortableDevice)
        .ok_or_else(|| ChannelError::Protocol("WPD: IPortableDevice nulo".to_string()))?;
    unsafe {
        let vtbl = (*device.as_ptr()).lpVtbl;
        if vtbl.is_null() {
            return Err(ChannelError::Protocol(
                "WPD IPortableDevice: vtable nula".to_string(),
            ));
        }
        let wide_id = to_wide_null(pnp_id);
        let hr = ((*vtbl).open)(
            device.as_ptr(),
            wide_id.as_ptr(),
            client.as_ptr(),
        );
        check_hr(hr, &format!("WPD Open({pnp_id})"))?;

        let mut content_ptr: *mut PortableDeviceContent = std::ptr::null_mut();
        let hr = ((*vtbl).content)(device.as_ptr(), &mut content_ptr);
        check_hr(hr, "WPD Content")?;
        let content = ComPtr::<PortableDeviceContent>::new(content_ptr).ok_or_else(|| {
            ChannelError::Protocol("WPD: IPortableDeviceContent nulo".to_string())
        })?;
        let content_vtbl = (*content.as_ptr()).lpVtbl;
        if content_vtbl.is_null() {
            return Err(ChannelError::Protocol(
                "WPD IPortableDeviceContent: vtable nula".to_string(),
            ));
        }
        let mut props_ptr: *mut PortableDeviceProperties = std::ptr::null_mut();
        let hr = ((*content_vtbl).properties)(content.as_ptr(), &mut props_ptr);
        check_hr(hr, "WPD Properties")?;
        let props = ComPtr::<PortableDeviceProperties>::new(props_ptr).ok_or_else(|| {
            ChannelError::Protocol("WPD: IPortableDeviceProperties nulo".to_string())
        })?;
        let props_vtbl = (*props.as_ptr()).lpVtbl;
        if props_vtbl.is_null() {
            return Err(ChannelError::Protocol(
                "WPD IPortableDeviceProperties: vtable nula".to_string(),
            ));
        }

        let keys_ptr = create_instance(
            &CLSID_PORTABLE_DEVICE_KEY_COLLECTION,
            &IID_PORTABLE_DEVICE_KEY_COLLECTION,
            "IPortableDeviceKeyCollection",
        )?;
        let keys = ComPtr::<PortableDeviceKeyCollection>::new(
            keys_ptr as *mut PortableDeviceKeyCollection,
        )
        .ok_or_else(|| {
            ChannelError::Protocol("WPD: IPortableDeviceKeyCollection nulo".to_string())
        })?;
        let keys_vtbl = (*keys.as_ptr()).lpVtbl;
        if keys_vtbl.is_null() {
            return Err(ChannelError::Protocol(
                "WPD IPortableDeviceKeyCollection: vtable nula".to_string(),
            ));
        }
        for (fmtid, pid, _) in WPD_INFO_KEYS {
            let key = PROPERTYKEY {
                fmtid: GUID::from_u128(fmtid),
                pid,
            };
            let hr = ((*keys_vtbl).add)(keys.as_ptr(), &key);
            check_hr(hr, "WPD KeyCollection Add")?;
        }

        let mut values_ptr: *mut PortableDeviceValues = std::ptr::null_mut();
        let hr = ((*props_vtbl).get_values)(
            props.as_ptr(),
            WPD_DEVICE_OBJECT_ID,
            keys.as_ptr(),
            &mut values_ptr,
        );
        check_hr(hr, "WPD GetValues (DEVICE)")?;
        let values = ComPtr::<PortableDeviceValues>::new(values_ptr).ok_or_else(|| {
            ChannelError::Protocol("WPD: IPortableDeviceValues nulo".to_string())
        })?;

        let mut info = WpdDeviceInfo {
            pnp_id: pnp_id.to_string(),
            ..Default::default()
        };
        for (fmtid, pid, field) in WPD_INFO_KEYS {
            let key = PROPERTYKEY {
                fmtid: GUID::from_u128(fmtid),
                pid,
            };
            if let Ok(value) = values_get_string(&values, &key) {
                if !value.is_empty() {
                    set_info_field(&mut info, field, value);
                }
            }
            // Una propiedad que falta o no es texto queda vacía
            // sin abortar la lectura de las demás.
        }

        // Cerrar es cortesía: el Drop libera igual. Si falla, la
        // información ya leída se devuelve igual.
        let _ = ((*vtbl).close)(device.as_ptr());
        Ok(info)
    }
}

// ---------------------------------------------------------------------
// Fuera de Windows: WPD no existe; la API devuelve error claro para
// que el mismo código compile y se testee en Linux.
// ---------------------------------------------------------------------

#[cfg(not(windows))]
fn wpd_not_available() -> ChannelError {
    ChannelError::Protocol("WPD solo está disponible en Windows".to_string())
}

#[cfg(not(windows))]
pub fn list_wpd_devices() -> Result<Vec<String>, ChannelError> {
    Err(wpd_not_available())
}

#[cfg(not(windows))]
pub fn read_wpd_device_info(_pnp_id: &str) -> Result<WpdDeviceInfo, ChannelError> {
    Err(wpd_not_available())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pnp_device_id_samsung() {
        let id = parse_pnp_device_id(
            r"\\?\USB#VID_04E8&PID_6860#R58M1234567#{6AC27878-A6FA-4155-BA85-F98F491D4F33}",
        )
        .unwrap();
        assert_eq!(id.vendor_id, 0x04e8);
        assert_eq!(id.product_id, 0x6860);
        assert_eq!(id.instance, "R58M1234567");
    }

    #[test]
    fn parse_pnp_device_id_lowercase_and_composite() {
        // Minúsculas y MI_00 de compuesto: el parse no depende
        // de la caja ni del sufijo de interfaz.
        let id = parse_pnp_device_id(
            r"\\?\usb#vid_04e8&pid_6860&mi_00#6&12345678&0&0000#{6ac27878-a6fa-4155-ba85-f98f491d4f33}",
        )
        .unwrap();
        assert_eq!(id.vendor_id, 0x04e8);
        assert_eq!(id.product_id, 0x6860);
        assert_eq!(id.instance, "6&12345678&0&0000");
    }

    #[test]
    fn parse_pnp_device_id_rejects_invalid() {
        assert!(parse_pnp_device_id("no hay nada").is_none());
        assert!(parse_pnp_device_id(r"\\?\USB#VID_04E8#instancia").is_none());
        assert!(parse_pnp_device_id(r"\\?\USB#VID_04ZZ&PID_6860#x").is_none());
        assert!(parse_pnp_device_id(r"\\?\USB#VID_04E&PID_6860#x").is_none());
    }

    #[test]
    fn format_hresult_names_known_codes() {
        assert!(format_hresult(0).contains("S_OK"));
        assert!(format_hresult(0x80004002u32 as i32).contains("E_NOINTERFACE"));
        assert!(format_hresult(0x80040154u32 as i32).contains("REGDB_E_CLASSNOTREG"));
        assert_eq!(
            format_hresult(0x8000_1234u32 as i32),
            "HRESULT 0x80001234"
        );
    }

    #[test]
    fn utf16_lossy_stops_at_nul() {
        assert_eq!(
            utf16_to_string_lossy(&[0x53, 0x61, 0x6d, 0x73, 0x75, 0x6e, 0x67, 0]),
            "Samsung"
        );
        // Sin NUL: lee todo.
        assert_eq!(utf16_to_string_lossy(&[0x41, 0x42]), "AB");
        // Vacío.
        assert_eq!(utf16_to_string_lossy(&[]), "");
    }

    #[test]
    fn wide_null_round_trips() {
        let wide = to_wide_null("SM-A125U1");
        assert_eq!(wide.last(), Some(&0));
        assert_eq!(utf16_to_string_lossy(&wide), "SM-A125U1");
    }

    #[test]
    fn info_keys_cover_the_five_fields() {
        // Cinco claves, un fmtid, pids distintos y campos distintos.
        assert_eq!(WPD_INFO_KEYS.len(), 5);
        let fmtid = WPD_INFO_KEYS[0].0;
        let mut pids = Vec::new();
        let mut fields = Vec::new();
        for (f, pid, field) in WPD_INFO_KEYS {
            assert_eq!(f, fmtid);
            pids.push(pid);
            fields.push(field);
        }
        pids.sort_unstable();
        pids.dedup();
        assert_eq!(pids.len(), 5);
        assert!(pids.contains(&3)); // firmware
        assert!(pids.contains(&7)); // fabricante
        assert!(pids.contains(&8)); // modelo
        assert!(pids.contains(&9)); // serie
        assert!(pids.contains(&12)); // nombre
        fields.sort_by_key(|f| *f as u8);
        fields.dedup();
        assert_eq!(fields.len(), 5);
    }

    #[test]
    fn to_mtp_device_info_maps_text_fields() {
        let info = WpdDeviceInfo {
            pnp_id: String::new(),
            manufacturer: "Samsung".to_string(),
            model: "SM-A125U1".to_string(),
            serial_number: "R58M1234567".to_string(),
            firmware_version: "A125U1UES8CWL1".to_string(),
            friendly_name: String::new(),
        };
        let mtp = info.to_mtp_device_info();
        assert_eq!(mtp.manufacturer, "Samsung");
        assert_eq!(mtp.model, "SM-A125U1");
        assert_eq!(mtp.serial_number, "R58M1234567");
        assert_eq!(mtp.device_version, "A125U1UES8CWL1");
        assert_eq!(mtp.standard_version, 0);
        assert_eq!(mtp.vendor_extension_desc, "WPD");
        assert!(mtp.operations_supported.is_empty());
    }

    #[test]
    fn set_info_field_sets_each_field() {
        let mut info = WpdDeviceInfo::default();
        set_info_field(&mut info, WpdInfoField::Manufacturer, "Samsung".to_string());
        set_info_field(&mut info, WpdInfoField::Model, "SM-A125U1".to_string());
        set_info_field(
            &mut info,
            WpdInfoField::SerialNumber,
            "R58M1234567".to_string(),
        );
        set_info_field(
            &mut info,
            WpdInfoField::FirmwareVersion,
            "CWL1".to_string(),
        );
        set_info_field(
            &mut info,
            WpdInfoField::FriendlyName,
            "Galaxy A12".to_string(),
        );
        assert_eq!(info.manufacturer, "Samsung");
        assert_eq!(info.model, "SM-A125U1");
        assert_eq!(info.serial_number, "R58M1234567");
        assert_eq!(info.firmware_version, "CWL1");
        assert_eq!(info.friendly_name, "Galaxy A12");
    }

    #[test]
    fn rescue_returns_none_without_wpd() {
        // Sin WPD (Linux, o Windows sin dispositivos) el
        // rescate no encuentra nada y devuelve None.
        assert!(
            read_wpd_info_for_usb_device(0x04e8, 0x6860, Some("R58M1234567")).is_none()
        );
        assert!(read_wpd_info_for_usb_device(0x04e8, 0x6860, None).is_none());
    }

    fn wpd_info_with_serial(pnp_id: &str, serial: &str) -> WpdDeviceInfo {
        WpdDeviceInfo {
            pnp_id: pnp_id.to_string(),
            manufacturer: "Samsung".to_string(),
            model: "SM-A125U1".to_string(),
            serial_number: serial.to_string(),
            firmware_version: String::new(),
            friendly_name: String::new(),
        }
    }

    fn rescue_two_devices() -> Vec<String> {
        vec![
            r"\\?\USB#VID_04E8&PID_6860#R58M1111111#{6AC27878-A6FA-4155-BA85-F98F491D4F33}"
                .to_string(),
            r"\\?\USB#VID_04E8&PID_6860#R58M2222222#{6AC27878-A6FA-4155-BA85-F98F491D4F33}"
                .to_string(),
        ]
    }

    fn rescue_two_composites() -> Vec<String> {
        vec![
            r"\\?\usb#vid_04e8&pid_6860&mi_00#6&11111111&0&0000#{6ac27878-a6fa-4155-ba85-f98f491d4f33}"
                .to_string(),
            r"\\?\usb#vid_04e8&pid_6860&mi_00#6&22222222&0&0000#{6ac27878-a6fa-4155-ba85-f98f491d4f33}"
                .to_string(),
        ]
    }

    #[test]
    fn rescue_prefers_serial_match_over_first() {
        let devices = rescue_two_devices();
        let got = rescue_wpd_info(&devices, 0x04e8, 0x6860, Some("R58M2222222"), |id| {
            let serial = if id.contains("R58M2222222") {
                "R58M2222222"
            } else {
                "R58M1111111"
            };
            Ok(wpd_info_with_serial(id, serial))
        });
        assert_eq!(got.unwrap().serial_number, "R58M2222222");
    }

    #[test]
    fn rescue_falls_back_when_serial_match_read_fails() {
        // La lectura del equipo que coincide por serie falla
        // (ocupado): no devuelve None, cae al otro candidato.
        let devices = rescue_two_devices();
        let got = rescue_wpd_info(&devices, 0x04e8, 0x6860, Some("R58M2222222"), |id| {
            if id.contains("R58M2222222") {
                Err(ChannelError::Protocol("ocupado".to_string()))
            } else {
                Ok(wpd_info_with_serial(id, "R58M1111111"))
            }
        });
        assert_eq!(got.unwrap().serial_number, "R58M1111111");
    }

    #[test]
    fn rescue_matches_reported_serial_on_composite() {
        // En compuestos la instancia PnP es ruta de bus, no la
        // serie: el segundo equipo es el pedido aunque el
        // primero también se lea.
        let devices = rescue_two_composites();
        let got = rescue_wpd_info(&devices, 0x04e8, 0x6860, Some("R58M2222222"), |id| {
            let serial = if id.contains("22222222") {
                "R58M2222222"
            } else {
                "R58M1111111"
            };
            Ok(wpd_info_with_serial(id, serial))
        });
        assert_eq!(got.unwrap().serial_number, "R58M2222222");
    }

    #[test]
    fn rescue_without_serial_returns_first_readable() {
        let devices = rescue_two_devices();
        let got = rescue_wpd_info(&devices, 0x04e8, 0x6860, None, |id| {
            if id.contains("R58M1111111") {
                Err(ChannelError::Protocol("ocupado".to_string()))
            } else {
                Ok(wpd_info_with_serial(id, "R58M2222222"))
            }
        });
        assert_eq!(got.unwrap().serial_number, "R58M2222222");
    }

    #[test]
    fn rescue_serial_without_match_returns_first_readable() {
        let devices = rescue_two_devices();
        let got = rescue_wpd_info(&devices, 0x04e8, 0x6860, Some("R58M9999999"), |id| {
            let serial = if id.contains("R58M2222222") {
                "R58M2222222"
            } else {
                "R58M1111111"
            };
            Ok(wpd_info_with_serial(id, serial))
        });
        assert_eq!(got.unwrap().serial_number, "R58M1111111");
    }

    #[test]
    fn rescue_skips_wrong_vid_pid_and_failed_reads() {
        let mut devices = rescue_two_devices();
        devices.insert(
            0,
            r"\\?\USB#VID_04E8&PID_6861#R58M0000000#{6AC27878-A6FA-4155-BA85-F98F491D4F33}"
                .to_string(),
        );
        let got = rescue_wpd_info(&devices, 0x04e8, 0x6860, Some("R58M2222222"), |_| {
            Err(ChannelError::Protocol("ocupado".to_string()))
        });
        assert!(got.is_none());
    }
}
