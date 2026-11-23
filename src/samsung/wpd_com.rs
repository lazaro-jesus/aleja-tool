// wpd_com — interfaces COM de Windows Portable Devices (WPD),
// definidas a mano.
//
// windows-sys 0.61 NO expone estas interfaces: su módulo
// Win32_Devices_PortableDevices solo trae las constantes WPD_*
// (claves de propiedad y GUID_DEVINTERFACE_WPD). Las interfaces
// sí existen como tipos opacos en windows-sys 0.52.0
// (IPortableDeviceManager = *mut c_void), sin métodos, así que
// aquí se define la vtable completa de cada interfaz que se usa,
// en el orden del IDL del SDK de Windows (PortableDeviceApi.h).
//
// Verificación hecha en esta máquina (2026-11-22):
// - IPortableDeviceValues e IPortableDeviceKeyCollection: vtable
//   y GUIDs copiados de portabledevicetypes.h de MinGW-w64
//   (~/workspace/tools/mingw-ubuntu/.../include/).
// - CLSID_PortableDeviceManager, CLSID_PortableDevice,
//   CLSID_PortableDeviceValues y CLSID_PortableDeviceKeyCollection:
//   windows-sys 0.52.0 y 0.59.0 coinciden, y
//   CLSID_PortableDeviceValues coincide además con MinGW.
// - IID_IPortableDeviceManager e IID_IPortableDevice:
//   verificados 2026-11-23 contra los crates `windows` 0.62.2
//   (define_interface!, generado desde los metadatos del SDK)
//   y `winapi` 0.3.9 (RIDL uuid, transcrito de
//   PortableDeviceApi.h): ambos coinciden. El valor anterior
//   estaba mal y causó E_NOINTERFACE en hardware el
//   2026-11-22 (el error nombra el IID, así se detectó).
// - IPortableDevice, IPortableDeviceContent e
//   IPortableDeviceProperties: sus punteros llegan por llamadas
//   (Open/Content/Properties), no por CoCreateInstance, así que
//   no necesitan IID; su vtable sigue el orden del IDL del SDK.
//   Solo se llaman los métodos que usa este módulo; el resto de
//   entradas existe para mantener cada slot en su sitio.
//
// Solo Windows: este módulo va detrás de #[cfg(windows)].

#![cfg(windows)]
// COM usa sus propios nombres (lpVtbl, QueryInterface, AddRef,
// Release, mayúsculas en los métodos): no se renombran a
// snake_case para que cada vtable se coteje línea a línea con
// el IDL del SDK.
#![allow(non_snake_case)]

use std::ffi::c_void;

use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::PROPERTYKEY;

// ---------------------------------------------------------------------
// GUIDs
// ---------------------------------------------------------------------

/// CLSID_PortableDeviceManager (windows-sys 0.52.0 y 0.59.0).
pub const CLSID_PORTABLE_DEVICE_MANAGER: GUID =
    GUID::from_u128(0x0af10cec_2ecd_4b92_9581_34f6ae0637f3);
/// CLSID_PortableDevice (windows-sys 0.52.0 y 0.59.0).
pub const CLSID_PORTABLE_DEVICE: GUID =
    GUID::from_u128(0x728a21c5_3d9e_48d7_9810_864848f0f404);
/// CLSID_PortableDeviceValues (windows-sys 0.52.0; coincide con
/// MinGW portabledevicetypes.h).
pub const CLSID_PORTABLE_DEVICE_VALUES: GUID =
    GUID::from_u128(0x0c15d503_d017_47ce_9016_7b3f978721cc);
/// CLSID_PortableDeviceKeyCollection (windows-sys 0.52.0).
pub const CLSID_PORTABLE_DEVICE_KEY_COLLECTION: GUID =
    GUID::from_u128(0xde2d022d_2480_43be_97f0_d1fa2cf98f4f);

/// IID_IPortableDeviceManager (PortableDeviceApi.h). Verificado
/// 2026-11-23 contra `windows` 0.62.2 (define_interface!) y
/// `winapi` 0.3.9 (RIDL uuid): termina en 9a40, no en 9b78
/// como estaba antes — ese IID incorrecto causaba E_NOINTERFACE
/// en hardware el 2026-11-22.
pub const IID_PORTABLE_DEVICE_MANAGER: GUID =
    GUID::from_u128(0xa1567595_4c2f_4574_a6fa_ecef917b9a40);
/// IID_IPortableDevice (PortableDeviceApi.h). Verificado
/// 2026-11-23 igual que el anterior: termina en 5f17775c, no
/// en 2457621c; con el valor viejo, el open del equipo también
/// habría fallado con E_NOINTERFACE.
pub const IID_PORTABLE_DEVICE: GUID =
    GUID::from_u128(0x625e2df8_6392_4cf0_9ad1_3cfa5f17775c);
/// IID_IPortableDeviceValues (MinGW portabledevicetypes.h).
pub const IID_PORTABLE_DEVICE_VALUES: GUID =
    GUID::from_u128(0x6848f6f2_3155_4f86_b6f5_263eeeab3143);
/// IID_IPortableDeviceKeyCollection (MinGW portabledevicetypes.h).
pub const IID_PORTABLE_DEVICE_KEY_COLLECTION: GUID =
    GUID::from_u128(0xdada2357_e0ad_492e_98db_dd61c53ba353);

// ---------------------------------------------------------------------
// IUnknown: las tres primeras entradas de TODA vtable COM.
// ---------------------------------------------------------------------

#[repr(C)]
pub struct IUnknownVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub release: unsafe extern "system" fn(this: *mut c_void) -> u32,
}

/// Libera un puntero COM por su slot Release (posición 2 de la
/// vtable, igual en todas las interfaces). No hace nada con null.
pub unsafe fn release_unknown(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let vtbl = *(ptr as *const *const IUnknownVtbl);
    if vtbl.is_null() {
        return;
    }
    ((*vtbl).release)(ptr);
}

/// Puntero COM con Release automático al salir de ámbito.
/// El puntero nunca cruza de hilo: se crea, se usa y se libera
/// dentro de la misma llamada (por eso no implementa Send).
pub struct ComPtr<T> {
    ptr: *mut T,
}

impl<T> ComPtr<T> {
    pub fn new(ptr: *mut T) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self { ptr })
        }
    }

    pub fn as_ptr(&self) -> *mut T {
        self.ptr
    }
}

impl<T> Drop for ComPtr<T> {
    fn drop(&mut self) {
        unsafe { release_unknown(self.ptr as *mut c_void) };
    }
}

// ---------------------------------------------------------------------
// IPortableDeviceManager
// ---------------------------------------------------------------------

#[repr(C)]
pub struct PortableDeviceManager {
    pub lpVtbl: *const PortableDeviceManagerVtbl,
}

#[repr(C)]
pub struct PortableDeviceManagerVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut PortableDeviceManager,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut PortableDeviceManager) -> u32,
    pub release: unsafe extern "system" fn(this: *mut PortableDeviceManager) -> u32,
    pub get_devices: unsafe extern "system" fn(
        this: *mut PortableDeviceManager,
        pnp_device_ids: *mut PWSTR,
        count: *mut u32,
    ) -> HRESULT,
    pub get_device_friendly_name: unsafe extern "system" fn(
        this: *mut PortableDeviceManager,
        pnp_device_id: PCWSTR,
        friendly_name: PWSTR,
        count: *mut u32,
    ) -> HRESULT,
    pub get_device_description: unsafe extern "system" fn(
        this: *mut PortableDeviceManager,
        pnp_device_id: PCWSTR,
        description: PWSTR,
        count: *mut u32,
    ) -> HRESULT,
    pub get_device_manufacturer: unsafe extern "system" fn(
        this: *mut PortableDeviceManager,
        pnp_device_id: PCWSTR,
        manufacturer: PWSTR,
        count: *mut u32,
    ) -> HRESULT,
    pub refresh_device_list: unsafe extern "system" fn(
        this: *mut PortableDeviceManager,
    ) -> HRESULT,
}

// ---------------------------------------------------------------------
// IPortableDevice
// ---------------------------------------------------------------------

#[repr(C)]
pub struct PortableDevice {
    pub lpVtbl: *const PortableDeviceVtbl,
}

#[repr(C)]
pub struct PortableDeviceVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut PortableDevice,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut PortableDevice) -> u32,
    pub release: unsafe extern "system" fn(this: *mut PortableDevice) -> u32,
    pub open: unsafe extern "system" fn(
        this: *mut PortableDevice,
        pnp_device_id: PCWSTR,
        client_info: *mut PortableDeviceValues,
    ) -> HRESULT,
    pub send_command: unsafe extern "system" fn(
        this: *mut PortableDevice,
        flags: u32,
        params: *mut PortableDeviceValues,
        results: *mut *mut PortableDeviceValues,
    ) -> HRESULT,
    pub content: unsafe extern "system" fn(
        this: *mut PortableDevice,
        content: *mut *mut PortableDeviceContent,
    ) -> HRESULT,
    pub capabilities: unsafe extern "system" fn(
        this: *mut PortableDevice,
        capabilities: *mut *mut c_void,
    ) -> HRESULT,
    pub cancel: unsafe extern "system" fn(this: *mut PortableDevice) -> HRESULT,
    pub close: unsafe extern "system" fn(this: *mut PortableDevice) -> HRESULT,
}

// ---------------------------------------------------------------------
// IPortableDeviceContent
// ---------------------------------------------------------------------

#[repr(C)]
pub struct PortableDeviceContent {
    pub lpVtbl: *const PortableDeviceContentVtbl,
}

#[repr(C)]
pub struct PortableDeviceContentVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut PortableDeviceContent) -> u32,
    pub release: unsafe extern "system" fn(this: *mut PortableDeviceContent) -> u32,
    pub enum_objects: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        flags: u32,
        parent_object_id: PCWSTR,
        filter: *mut PortableDeviceValues,
        enum_out: *mut *mut c_void,
    ) -> HRESULT,
    pub properties: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        properties: *mut *mut PortableDeviceProperties,
    ) -> HRESULT,
    pub transfer: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        resources: *mut *mut c_void,
    ) -> HRESULT,
    pub create_object_with_properties_only: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        values: *mut PortableDeviceValues,
        new_object_id: *mut PWSTR,
    ) -> HRESULT,
    pub create_object_with_properties_and_data: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        values: *mut PortableDeviceValues,
        data: *mut *mut c_void,
        optimal_transfer_size: *mut u32,
        new_object_id: *mut PWSTR,
    ) -> HRESULT,
    pub delete: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        options: u32,
        object_ids: *mut c_void,
    ) -> HRESULT,
    pub get_object_ids_from_persistent_unique_ids: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        persistent_ids: *mut c_void,
        object_ids: *mut *mut c_void,
    ) -> HRESULT,
    pub move_objects: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        object_ids: *mut c_void,
        destination: PCWSTR,
    ) -> HRESULT,
    pub copy: unsafe extern "system" fn(
        this: *mut PortableDeviceContent,
        object_ids: *mut c_void,
        destination: PCWSTR,
    ) -> HRESULT,
}

// ---------------------------------------------------------------------
// IPortableDeviceProperties
// ---------------------------------------------------------------------

#[repr(C)]
pub struct PortableDeviceProperties {
    pub lpVtbl: *const PortableDevicePropertiesVtbl,
}

#[repr(C)]
pub struct PortableDevicePropertiesVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut PortableDeviceProperties,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut PortableDeviceProperties) -> u32,
    pub release: unsafe extern "system" fn(this: *mut PortableDeviceProperties) -> u32,
    pub get_supported_properties: unsafe extern "system" fn(
        this: *mut PortableDeviceProperties,
        object_id: PCWSTR,
        keys: *mut *mut PortableDeviceKeyCollection,
    ) -> HRESULT,
    pub get_property_attributes: unsafe extern "system" fn(
        this: *mut PortableDeviceProperties,
        object_id: PCWSTR,
        key: *const PROPERTYKEY,
        attributes: *mut *mut PortableDeviceValues,
    ) -> HRESULT,
    pub get_values: unsafe extern "system" fn(
        this: *mut PortableDeviceProperties,
        object_id: PCWSTR,
        keys: *mut PortableDeviceKeyCollection,
        values: *mut *mut PortableDeviceValues,
    ) -> HRESULT,
    pub set_values: unsafe extern "system" fn(
        this: *mut PortableDeviceProperties,
        object_id: PCWSTR,
        values: *mut PortableDeviceValues,
        results: *mut *mut PortableDeviceValues,
    ) -> HRESULT,
    pub delete: unsafe extern "system" fn(
        this: *mut PortableDeviceProperties,
        object_id: PCWSTR,
        keys: *mut PortableDeviceKeyCollection,
    ) -> HRESULT,
    pub cancel: unsafe extern "system" fn(this: *mut PortableDeviceProperties) -> HRESULT,
}

// ---------------------------------------------------------------------
// IPortableDeviceValues (vtable verificada en
// portabledevicetypes.h de MinGW-w64)
// ---------------------------------------------------------------------

#[repr(C)]
pub struct PortableDeviceValues {
    pub lpVtbl: *const PortableDeviceValuesVtbl,
}

#[repr(C)]
#[allow(clippy::too_many_arguments)]
pub struct PortableDeviceValuesVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut PortableDeviceValues) -> u32,
    pub release: unsafe extern "system" fn(this: *mut PortableDeviceValues) -> u32,
    pub get_count: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        count: *mut u32,
    ) -> HRESULT,
    pub get_at: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        index: u32,
        key: *mut PROPERTYKEY,
        // PROPVARIANT (nunca se llama: GetAt no lo usa este módulo).
        value: *mut c_void,
    ) -> HRESULT,
    pub set_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        // PROPVARIANT (nunca se llama).
        value: *const c_void,
    ) -> HRESULT,
    pub get_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        // PROPVARIANT (nunca se llama).
        value: *mut c_void,
    ) -> HRESULT,
    pub set_string_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: PCWSTR,
    ) -> HRESULT,
    pub get_string_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut PWSTR,
    ) -> HRESULT,
    pub set_unsigned_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: u32,
    ) -> HRESULT,
    pub get_unsigned_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut u32,
    ) -> HRESULT,
    pub set_signed_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: i32,
    ) -> HRESULT,
    pub get_signed_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut i32,
    ) -> HRESULT,
    pub set_unsigned_large_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: u64,
    ) -> HRESULT,
    pub get_unsigned_large_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut u64,
    ) -> HRESULT,
    pub set_signed_large_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: i64,
    ) -> HRESULT,
    pub get_signed_large_integer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut i64,
    ) -> HRESULT,
    pub set_float_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: f32,
    ) -> HRESULT,
    pub get_float_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut f32,
    ) -> HRESULT,
    pub set_error_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: HRESULT,
    ) -> HRESULT,
    pub get_error_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut HRESULT,
    ) -> HRESULT,
    pub set_key_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *const PROPERTYKEY,
    ) -> HRESULT,
    pub get_key_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut PROPERTYKEY,
    ) -> HRESULT,
    pub set_bool_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: i32,
    ) -> HRESULT,
    pub get_bool_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut i32,
    ) -> HRESULT,
    pub set_iunknown_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut c_void,
    ) -> HRESULT,
    pub get_iunknown_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut *mut c_void,
    ) -> HRESULT,
    pub set_guid_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *const GUID,
    ) -> HRESULT,
    pub get_guid_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut GUID,
    ) -> HRESULT,
    pub set_buffer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *const u8,
        cb_value: u32,
    ) -> HRESULT,
    pub get_buffer_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut *mut u8,
        cb_value: *mut u32,
    ) -> HRESULT,
    pub set_iportabledevicevalues_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut PortableDeviceValues,
    ) -> HRESULT,
    pub get_iportabledevicevalues_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut *mut PortableDeviceValues,
    ) -> HRESULT,
    pub set_iportabledevicepropvariantcollection_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut c_void,
    ) -> HRESULT,
    pub get_iportabledevicepropvariantcollection_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut *mut c_void,
    ) -> HRESULT,
    pub set_iportabledevicekeycollection_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut PortableDeviceKeyCollection,
    ) -> HRESULT,
    pub get_iportabledevicekeycollection_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut *mut PortableDeviceKeyCollection,
    ) -> HRESULT,
    pub set_iportabledevicevaluescollection_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut c_void,
    ) -> HRESULT,
    pub get_iportabledevicevaluescollection_value: unsafe extern "system" fn(
        this: *mut PortableDeviceValues,
        key: *const PROPERTYKEY,
        value: *mut *mut c_void,
    ) -> HRESULT,
}

// ---------------------------------------------------------------------
// IPortableDeviceKeyCollection (vtable verificada en
// portabledevicetypes.h de MinGW-w64)
// ---------------------------------------------------------------------

#[repr(C)]
pub struct PortableDeviceKeyCollection {
    pub lpVtbl: *const PortableDeviceKeyCollectionVtbl,
}

#[repr(C)]
pub struct PortableDeviceKeyCollectionVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut PortableDeviceKeyCollection,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(this: *mut PortableDeviceKeyCollection) -> u32,
    pub release: unsafe extern "system" fn(this: *mut PortableDeviceKeyCollection) -> u32,
    pub get_count: unsafe extern "system" fn(
        this: *mut PortableDeviceKeyCollection,
        count: *mut u32,
    ) -> HRESULT,
    pub get_at: unsafe extern "system" fn(
        this: *mut PortableDeviceKeyCollection,
        index: u32,
        key: *mut PROPERTYKEY,
    ) -> HRESULT,
    pub add: unsafe extern "system" fn(
        this: *mut PortableDeviceKeyCollection,
        key: *const PROPERTYKEY,
    ) -> HRESULT,
    pub clear: unsafe extern "system" fn(this: *mut PortableDeviceKeyCollection) -> HRESULT,
    pub remove_at: unsafe extern "system" fn(
        this: *mut PortableDeviceKeyCollection,
        index: u32,
    ) -> HRESULT,
}
