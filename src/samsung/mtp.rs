// MTP: superficie completa del protocolo (opcodes, datasets, sesión).
// Se conserva a propósito aunque el binario solo use la información del
// equipo (veto MTP: sin listado/copia de archivos); no borrar.
#![allow(dead_code)]
// MTP (Media Transfer Protocol, PTP ISO 15740 + extensiones MTP) de
// Samsung: acceso a archivos del teléfono en modo "Transferencia de
// archivos". Contenedores de 12 bytes, sesiones y transacciones.
// (Fuentes: ISO 15740 y PIMA 15740; libmtp; vdavid/mtp-rs; blog de
// Tethersnap.)

use std::fmt;

use nusb::DeviceInfo;

use crate::core::bulk_channel::{find_first_device_info, ChannelError, DEFAULT_TIMEOUT};
use crate::core::usb_monitor::{find_device_info, list_devices, DeviceMode, UsbDevice};

use super::transport::{BulkTransport, TransportKind, ODIN_EMPTY_PACKET_TIMEOUT};

// =====================================================================
// MTP (Media Transfer Protocol, PTP ISO 15740 + extensiones MTP)
// =====================================================================
//
// Contenedor: cabecera de 12 bytes, todo little-endian:
//   offset 0: length u32 (tamaño total del contenedor, cabecera incluida)
//   offset 4: type u16 (1 = command, 2 = data, 3 = response, 4 = event)
//   offset 6: code u16 (operación, respuesta o evento)
//   offset 8: transaction id u32
//   offset 12: parámetros (u32 cada uno, hasta 5) o datos.
// Una transacción es: comando -> fase de datos opcional (en un solo
// sentido) -> respuesta. Solo una transacción a la vez por sesión.
// Transaction id: GetDeviceInfo y OpenSession usan 0; el resto cuenta
// desde 1. Las cadenas MTP son UTF-16LE con un byte de longitud que
// cuenta los caracteres INCLUIDO el NUL final (0 = cadena vacía).

/// Tipo de contenedor MTP.
const MTP_CONTAINER_COMMAND: u16 = 1;
const MTP_CONTAINER_DATA: u16 = 2;
const MTP_CONTAINER_RESPONSE: u16 = 3;

/// Operaciones PTP/MTP que usa este módulo.
const MTP_OP_GET_DEVICE_INFO: u16 = 0x1001;
const MTP_OP_OPEN_SESSION: u16 = 0x1002;
const MTP_OP_CLOSE_SESSION: u16 = 0x1003;
const MTP_OP_GET_STORAGE_IDS: u16 = 0x1004;
const MTP_OP_GET_STORAGE_INFO: u16 = 0x1005;
const MTP_OP_GET_OBJECT_HANDLES: u16 = 0x1007;
const MTP_OP_GET_OBJECT_INFO: u16 = 0x1008;
const MTP_OP_GET_OBJECT: u16 = 0x1009;
const MTP_OP_DELETE_OBJECT: u16 = 0x100b;
const MTP_OP_SEND_OBJECT_INFO: u16 = 0x100c;
const MTP_OP_SEND_OBJECT: u16 = 0x100d;

/// Respuesta OK.
const MTP_RC_OK: u16 = 0x2001;

/// Formatos de objeto habituales.
pub const MTP_FORMAT_UNDEFINED: u16 = 0x3000;
/// Asociación: una carpeta.
pub const MTP_FORMAT_ASSOCIATION: u16 = 0x3001;

/// Parent especial de GetObjectHandles: todos los objetos del almacén,
/// sin importar el padre (recursivo).
pub const MTP_PARENT_ALL: u32 = 0xffff_ffff;
/// Parent especial de GetObjectHandles: solo objetos de la raíz.
pub const MTP_PARENT_ROOT: u32 = 0;

/// Nombre legible de un código de respuesta MTP.
fn mtp_response_name(code: u16) -> &'static str {
    match code {
        0x2001 => "OK",
        0x2002 => "General Error",
        0x2003 => "Session Not Open",
        0x2004 => "Invalid Transaction ID",
        0x2005 => "Operation Not Supported",
        0x2006 => "Parameter Not Supported",
        0x2007 => "Incomplete Transfer",
        0x2008 => "Invalid Storage ID",
        0x2009 => "Invalid Object Handle",
        0x200a => "Device Prop Not Supported",
        0x200b => "Invalid Object Format Code",
        0x200c => "Store Full",
        0x200d => "Object Write Protected",
        0x200e => "Store Read Only",
        0x200f => "Access Denied",
        0x2010 => "No Thumbnail Present",
        0x2011 => "Self Test Failed",
        0x2012 => "Partial Deletion",
        0x2013 => "Store Not Available",
        0x2014 => "Specification By Format Unsupported",
        0x2015 => "No Valid Object Info",
        0x2016 => "Invalid Code Format",
        0x2017 => "Unknown Vendor Code",
        0x2018 => "Capture Already Terminated",
        0x2019 => "Device Busy",
        0x201a => "Invalid Parent Object",
        0x201b => "Invalid Device Prop Format",
        0x201c => "Invalid Device Prop Value",
        0x201d => "Invalid Parameter",
        0x201e => "Session Already Open",
        0x201f => "Transaction Cancelled",
        0x2020 => "Specification Of Destination Unsupported",
        _ => "unknown response code",
    }
}

/// Convierte un slice en un array de N bytes. El llamador ya comprobó
/// la longitud (read_bytes/read_exact), así que un fallo aquí es un
/// error interno del llamador, nunca del equipo: se devuelve como
/// error de protocolo en vez de entrar en pánico.
fn exact_array<const N: usize>(bytes: &[u8], what: &str) -> Result<[u8; N], ChannelError> {
    bytes.try_into().map_err(|_| {
        ChannelError::Protocol(format!(
            "short MTP field {what}: need {N} bytes, got {}",
            bytes.len()
        ))
    })
}

/// Lector de datasets MTP: lee enteros little-endian, cadenas UTF-16LE
/// y arrays de un buffer, con comprobación de límites.
struct MtpReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> MtpReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn read_bytes(&mut self, count: usize) -> Result<&'a [u8], ChannelError> {
        if self.remaining() < count {
            return Err(ChannelError::Protocol(format!(
                "short MTP dataset: need {} bytes, {} left",
                count,
                self.remaining()
            )));
        }
        let out = &self.data[self.pos..self.pos + count];
        self.pos += count;
        Ok(out)
    }

    fn read_u16(&mut self) -> Result<u16, ChannelError> {
        Ok(u16::from_le_bytes(exact_array(self.read_bytes(2)?, "u16")?))
    }

    fn read_u32(&mut self) -> Result<u32, ChannelError> {
        Ok(u32::from_le_bytes(exact_array(self.read_bytes(4)?, "u32")?))
    }

    fn read_u64(&mut self) -> Result<u64, ChannelError> {
        Ok(u64::from_le_bytes(exact_array(self.read_bytes(8)?, "u64")?))
    }

    /// Cadena MTP: byte de longitud (nº de unidades UTF-16 INCLUIDO
    /// el NUL final; 0 = vacía) y luego las unidades en UTF-16LE.
    fn read_string(&mut self) -> Result<String, ChannelError> {
        let len = u8::from_le_bytes(exact_array(self.read_bytes(1)?, "string length")?) as usize;
        if len == 0 {
            return Ok(String::new());
        }
        let raw = self.read_bytes(len * 2)?;
        let mut units = Vec::with_capacity(len);
        for i in 0..len {
            units.push(u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]));
        }
        // Quita el NUL final.
        if units.last() == Some(&0) {
            units.pop();
        }
        Ok(String::from_utf16_lossy(&units))
    }

    fn read_u16_array(&mut self) -> Result<Vec<u16>, ChannelError> {
        let count = self.read_u32()? as usize;
        let mut out = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            out.push(self.read_u16()?);
        }
        Ok(out)
    }

    fn read_u32_array(&mut self) -> Result<Vec<u32>, ChannelError> {
        let count = self.read_u32()? as usize;
        let mut out = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            out.push(self.read_u32()?);
        }
        Ok(out)
    }
}

/// Escritor de datasets MTP.
struct MtpWriter {
    data: Vec<u8>,
}

impl MtpWriter {
    fn new() -> Self {
        Self { data: Vec::new() }
    }

    fn put_u16(&mut self, value: u16) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn put_u32(&mut self, value: u32) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    fn put_u64(&mut self, value: u64) {
        self.data.extend_from_slice(&value.to_le_bytes());
    }

    /// Cadena MTP: byte de longitud (unidades UTF-16 + 1 por el NUL),
    /// unidades en UTF-16LE y NUL final. Trunca a 254 unidades.
    fn put_string(&mut self, value: &str) {
        let mut units: Vec<u16> = value.encode_utf16().collect();
        units.truncate(254);
        self.data.push((units.len() + 1) as u8);
        for unit in units {
            self.put_u16(unit);
        }
        self.put_u16(0);
    }

    fn into_bytes(self) -> Vec<u8> {
        self.data
    }
}

/// Información del equipo (dataset de GetDeviceInfo).
#[derive(Debug, Clone)]
pub struct MtpDeviceInfo {
    pub standard_version: u16,
    pub vendor_extension_id: u32,
    pub vendor_extension_version: u16,
    pub vendor_extension_desc: String,
    pub functional_mode: u16,
    pub operations_supported: Vec<u16>,
    pub events_supported: Vec<u16>,
    pub device_properties_supported: Vec<u16>,
    pub capture_formats: Vec<u16>,
    pub image_formats: Vec<u16>,
    pub manufacturer: String,
    pub model: String,
    pub device_version: String,
    pub serial_number: String,
}

impl MtpDeviceInfo {
    fn parse(data: &[u8]) -> Result<Self, ChannelError> {
        let mut r = MtpReader::new(data);
        Ok(Self {
            standard_version: r.read_u16()?,
            vendor_extension_id: r.read_u32()?,
            vendor_extension_version: r.read_u16()?,
            vendor_extension_desc: r.read_string()?,
            functional_mode: r.read_u16()?,
            operations_supported: r.read_u16_array()?,
            events_supported: r.read_u16_array()?,
            device_properties_supported: r.read_u16_array()?,
            capture_formats: r.read_u16_array()?,
            image_formats: r.read_u16_array()?,
            manufacturer: r.read_string()?,
            model: r.read_string()?,
            device_version: r.read_string()?,
            serial_number: r.read_string()?,
        })
    }

    pub fn display(&self) -> String {
        format!(
            "MTP {} {} (serial={}, version={}.{:02})",
            self.manufacturer,
            self.model,
            self.serial_number,
            self.standard_version / 100,
            self.standard_version % 100
        )
    }
}

/// Un almacén del equipo (dataset de GetStorageInfo).
#[derive(Debug, Clone)]
pub struct MtpStorage {
    pub id: u32,
    pub storage_type: u16,
    pub filesystem_type: u16,
    pub access_capability: u16,
    pub max_capacity: u64,
    pub free_space_bytes: u64,
    pub free_space_objects: u32,
    pub description: String,
    pub volume_label: String,
}

impl MtpStorage {
    fn parse(id: u32, data: &[u8]) -> Result<Self, ChannelError> {
        let mut r = MtpReader::new(data);
        Ok(Self {
            id,
            storage_type: r.read_u16()?,
            filesystem_type: r.read_u16()?,
            access_capability: r.read_u16()?,
            max_capacity: r.read_u64()?,
            free_space_bytes: r.read_u64()?,
            free_space_objects: r.read_u32()?,
            description: r.read_string()?,
            volume_label: r.read_string()?,
        })
    }

    pub fn display(&self) -> String {
        format!(
            "storage 0x{:08x}: {} ({} free of {} bytes)",
            self.id, self.description, self.free_space_bytes, self.max_capacity
        )
    }
}

/// Una entrada de listado: handle, nombre, formato, tamaño y si es
/// carpeta. Los detalles completos están en MtpObjectInfo.
#[derive(Debug, Clone)]
pub struct MtpObject {
    pub handle: u32,
    pub storage_id: u32,
    pub parent_handle: u32,
    pub format: u16,
    pub size: u32,
    pub filename: String,
    pub is_folder: bool,
}

/// Información completa de un objeto (dataset de GetObjectInfo).
#[derive(Debug, Clone)]
pub struct MtpObjectInfo {
    pub storage_id: u32,
    pub format: u16,
    pub protection_status: u16,
    pub size: u32,
    pub thumb_format: u16,
    pub thumb_size: u32,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub image_bit_depth: u32,
    pub parent_handle: u32,
    pub association_type: u16,
    pub association_desc: u32,
    pub sequence_number: u32,
    pub filename: String,
    pub date_created: String,
    pub date_modified: String,
    pub keywords: String,
}

impl MtpObjectInfo {
    fn parse(data: &[u8]) -> Result<Self, ChannelError> {
        let mut r = MtpReader::new(data);
        Ok(Self {
            storage_id: r.read_u32()?,
            format: r.read_u16()?,
            protection_status: r.read_u16()?,
            size: r.read_u32()?,
            thumb_format: r.read_u16()?,
            thumb_size: r.read_u32()?,
            thumb_width: r.read_u32()?,
            thumb_height: r.read_u32()?,
            image_width: r.read_u32()?,
            image_height: r.read_u32()?,
            image_bit_depth: r.read_u32()?,
            parent_handle: r.read_u32()?,
            association_type: r.read_u16()?,
            association_desc: r.read_u32()?,
            sequence_number: r.read_u32()?,
            filename: r.read_string()?,
            date_created: r.read_string()?,
            date_modified: r.read_string()?,
            keywords: r.read_string()?,
        })
    }

    /// Dataset listo para SendObjectInfo. Las fechas y keywords van
    /// vacías: el equipo las rellena.
    fn to_dataset(&self) -> Vec<u8> {
        let mut w = MtpWriter::new();
        w.put_u32(self.storage_id);
        w.put_u16(self.format);
        w.put_u16(self.protection_status);
        w.put_u32(self.size);
        w.put_u16(self.thumb_format);
        w.put_u32(self.thumb_size);
        w.put_u32(self.thumb_width);
        w.put_u32(self.thumb_height);
        w.put_u32(self.image_width);
        w.put_u32(self.image_height);
        w.put_u32(self.image_bit_depth);
        w.put_u32(self.parent_handle);
        w.put_u16(self.association_type);
        w.put_u32(self.association_desc);
        w.put_u32(self.sequence_number);
        w.put_string(&self.filename);
        w.put_string(&self.date_created);
        w.put_string(&self.date_modified);
        w.put_string(&self.keywords);
        w.into_bytes()
    }

    pub fn display(&self) -> String {
        format!(
            "{} (format=0x{:04x}, size={} bytes, parent=0x{:08x})",
            self.filename, self.format, self.size, self.parent_handle
        )
    }
}

/// Resultado de una transacción MTP: código de respuesta, parámetros
/// de la respuesta y datos recibidos (si los hubo).
struct MtpTransaction {
    code: u16,
    params: Vec<u32>,
    data: Vec<u8>,
}

/// Sesión MTP con un equipo Samsung (o cualquier equipo MTP).
/// Una sola transacción a la vez; los métodos toman &mut self.
pub struct MtpSession {
    transport: BulkTransport,
    pub session_id: u32,
    next_tid: u32,
    pub device_info: MtpDeviceInfo,
    closed: bool,
}

impl MtpSession {
    /// Abre el transporte MTP, pide GetDeviceInfo (fuera de sesión,
    /// transaction id 0) y abre la sesión con OpenSession (también
    /// transaction id 0). A partir de ahí el contador empieza en 1.
    pub fn open(info: &DeviceInfo, session_id: u32) -> Result<Self, ChannelError> {
        let mut transport = BulkTransport::open(info, TransportKind::Mtp)?;
        let device_info = Self::get_device_info(&mut transport)?;
        Self::open_session_raw(&mut transport, session_id)?;
        Ok(Self {
            transport,
            session_id,
            next_tid: 1,
            device_info,
            closed: false,
        })
    }

    /// Abre una sesión con el primer equipo MTP conectado.
    pub fn open_first(session_id: u32) -> Result<Self, ChannelError> {
        let info = find_first_device_info(DeviceMode::Mtp)
            .ok_or_else(|| ChannelError::NotFound("no MTP device found".to_string()))?;
        Self::open(&info, session_id)
    }

    /// Abre una sesión con el equipo MTP de este DeviceId
    /// (el del evento del watcher).
    pub fn open_by_id(id: nusb::DeviceId, session_id: u32) -> Result<Self, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound("device not found".to_string()))?;
        Self::open(&info, session_id)
    }

    /// Equipos MTP conectados ahora mismo.
    pub fn find_devices() -> Vec<UsbDevice> {
        list_devices()
            .into_iter()
            .filter(|d| d.mode == DeviceMode::Mtp)
            .collect()
    }

    fn get_device_info(transport: &mut BulkTransport) -> Result<MtpDeviceInfo, ChannelError> {
        let tx = Self::transact_with_tid(transport, MTP_OP_GET_DEVICE_INFO, &[], None, true, 0)?;
        MtpDeviceInfo::parse(&tx.data)
    }

    fn open_session_raw(
        transport: &mut BulkTransport,
        session_id: u32,
    ) -> Result<(), ChannelError> {
        Self::transact_with_tid(
            transport,
            MTP_OP_OPEN_SESSION,
            &[session_id],
            None,
            false,
            0,
        )?;
        Ok(())
    }

    /// Cierra la sesión (CloseSession). Llamarlo dos veces no hace nada.
    /// Si el equipo ya no responde, devuelve el error: el llamador
    /// puede ignorarlo al salir.
    pub fn close(&mut self) -> Result<(), ChannelError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        self.transact(MTP_OP_CLOSE_SESSION, &[], None, false)?;
        Ok(())
    }

    /// Almacenes del equipo (GetStorageIDs + GetStorageInfo por cada uno).
    pub fn storages(&mut self) -> Result<Vec<MtpStorage>, ChannelError> {
        let tx = self.transact(MTP_OP_GET_STORAGE_IDS, &[], None, true)?;
        let mut reader = MtpReader::new(&tx.data);
        let ids = reader.read_u32_array()?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let info = self.transact(MTP_OP_GET_STORAGE_INFO, &[id], None, true)?;
            out.push(MtpStorage::parse(id, &info.data)?);
        }
        Ok(out)
    }

    /// Objetos de un almacén bajo un padre. parent_handle:
    /// MTP_PARENT_ROOT (0) solo la raíz, MTP_PARENT_ALL (0xFFFFFFFF)
    /// todos los objetos del almacén. Hace un GetObjectInfo por objeto
    /// para traer nombre, formato y tamaño (GetObjectPropList 0x9805
    /// lo haría en una sola vuelta, pero es una extensión MTP opcional).
    pub fn list_objects(
        &mut self,
        storage_id: u32,
        parent_handle: u32,
    ) -> Result<Vec<MtpObject>, ChannelError> {
        let tx = self.transact(
            MTP_OP_GET_OBJECT_HANDLES,
            &[storage_id, 0, parent_handle],
            None,
            true,
        )?;
        let mut reader = MtpReader::new(&tx.data);
        let handles = reader.read_u32_array()?;
        let mut out = Vec::with_capacity(handles.len());
        for handle in handles {
            let info = self.object_info(handle)?;
            out.push(MtpObject {
                handle,
                storage_id,
                parent_handle: info.parent_handle,
                format: info.format,
                size: info.size,
                filename: info.filename,
                is_folder: info.format == MTP_FORMAT_ASSOCIATION,
            });
        }
        Ok(out)
    }

    /// Información completa de un objeto.
    pub fn object_info(&mut self, handle: u32) -> Result<MtpObjectInfo, ChannelError> {
        let tx = self.transact(MTP_OP_GET_OBJECT_INFO, &[handle], None, true)?;
        MtpObjectInfo::parse(&tx.data)
    }

    /// Descarga un objeto entero (GetObject). Ojo: se guarda entero en
    /// memoria; para archivos muy grandes, partir por GetPartialObject
    /// (0x101B), que este módulo no implementa todavía.
    pub fn get_object(&mut self, handle: u32) -> Result<Vec<u8>, ChannelError> {
        let tx = self.transact(MTP_OP_GET_OBJECT, &[handle], None, true)?;
        Ok(tx.data)
    }

    /// Sube un archivo: SendObjectInfo con el dataset y luego
    /// SendObject con los bytes. Devuelve el handle nuevo que asigna
    /// el equipo (tercer parámetro de la respuesta a SendObjectInfo).
    pub fn send_object(
        &mut self,
        storage_id: u32,
        parent_handle: u32,
        filename: &str,
        format: u16,
        data: &[u8],
    ) -> Result<u32, ChannelError> {
        let info = MtpObjectInfo {
            storage_id,
            format,
            protection_status: 0,
            size: data.len() as u32,
            thumb_format: 0,
            thumb_size: 0,
            thumb_width: 0,
            thumb_height: 0,
            image_width: 0,
            image_height: 0,
            image_bit_depth: 0,
            parent_handle,
            association_type: 0,
            association_desc: 0,
            sequence_number: 0,
            filename: filename.to_string(),
            date_created: String::new(),
            date_modified: String::new(),
            keywords: String::new(),
        };
        let dataset = info.to_dataset();
        let tx = self.transact(
            MTP_OP_SEND_OBJECT_INFO,
            &[storage_id, parent_handle],
            Some(&dataset),
            false,
        )?;
        let new_handle = *tx.params.get(2).ok_or_else(|| {
            ChannelError::Protocol("SendObjectInfo response without new object handle".to_string())
        })?;
        self.transact(MTP_OP_SEND_OBJECT, &[], Some(data), false)?;
        Ok(new_handle)
    }

    /// Borra un objeto (DeleteObject, formato 0 = cualquiera).
    pub fn delete_object(&mut self, handle: u32) -> Result<(), ChannelError> {
        self.transact(MTP_OP_DELETE_OBJECT, &[handle, 0], None, false)?;
        Ok(())
    }

    /// Una transacción con transaction id automático (contador desde 1).
    fn transact(
        &mut self,
        op: u16,
        params: &[u32],
        data_out: Option<&[u8]>,
        expect_data: bool,
    ) -> Result<MtpTransaction, ChannelError> {
        let tid = self.next_tid;
        self.next_tid = self.next_tid.wrapping_add(1);
        if self.next_tid == 0 {
            self.next_tid = 1;
        }
        Self::transact_with_tid(&mut self.transport, op, params, data_out, expect_data, tid)
    }

    /// Una transacción completa: comando -> fase de datos opcional ->
    /// respuesta. data_out = datos hacia el equipo (SendObject*),
    /// expect_data = el equipo devuelve datos (Get*). Si la respuesta
    /// no es OK, devuelve Protocol con el nombre del código.
    fn transact_with_tid(
        transport: &mut BulkTransport,
        op: u16,
        params: &[u32],
        data_out: Option<&[u8]>,
        expect_data: bool,
        tid: u32,
    ) -> Result<MtpTransaction, ChannelError> {
        // Fase de comando.
        let mut command = Vec::with_capacity(12 + 4 * params.len());
        command.extend_from_slice(&((12 + 4 * params.len()) as u32).to_le_bytes());
        command.extend_from_slice(&MTP_CONTAINER_COMMAND.to_le_bytes());
        command.extend_from_slice(&op.to_le_bytes());
        command.extend_from_slice(&tid.to_le_bytes());
        for param in params {
            command.extend_from_slice(&param.to_le_bytes());
        }
        transport.write(&command, DEFAULT_TIMEOUT)?;

        // Fase de datos.
        let mut data = Vec::new();
        if let Some(payload) = data_out {
            let mut header = Vec::with_capacity(12);
            header.extend_from_slice(&((12 + payload.len()) as u32).to_le_bytes());
            header.extend_from_slice(&MTP_CONTAINER_DATA.to_le_bytes());
            header.extend_from_slice(&op.to_le_bytes());
            header.extend_from_slice(&tid.to_le_bytes());
            transport.write(&header, DEFAULT_TIMEOUT)?;
            // El contenedor de datos va como una sola transferencia
            // lógica; si su longitud TOTAL (cabecera + datos) es
            // múltiplo del paquete, se cierra con ZLP (libmtp hace lo
            // mismo). Si el ZLP falla, se desactiva y se sigue: los
            // datos ya están enviados.
            transport.write(payload, DEFAULT_TIMEOUT)?;
            let total = 12 + payload.len();
            if transport.zlp_enabled && total % transport.max_packet_size == 0 {
                if transport.write_empty(ODIN_EMPTY_PACKET_TIMEOUT).is_err() {
                    transport.zlp_enabled = false;
                }
            }
        } else if expect_data {
            data = Self::read_data_container(transport, op, tid)?;
        }

        // Fase de respuesta.
        let header = transport.read_exact(12, DEFAULT_TIMEOUT)?;
        if header.len() < 12 {
            return Err(ChannelError::Protocol(format!(
                "short MTP response header: {} bytes",
                header.len()
            )));
        }
        let length = u32::from_le_bytes(exact_array(&header[0..4], "response length")?) as usize;
        let container_type = u16::from_le_bytes(exact_array(&header[4..6], "response type")?);
        let code = u16::from_le_bytes(exact_array(&header[6..8], "response code")?);
        let response_tid = u32::from_le_bytes(exact_array(&header[8..12], "response tid")?);
        if container_type != MTP_CONTAINER_RESPONSE {
            return Err(ChannelError::Protocol(format!(
                "expected MTP response container, got type {container_type}"
            )));
        }
        if response_tid != tid {
            return Err(ChannelError::Protocol(format!(
                "MTP transaction id mismatch: expected {tid}, got {response_tid}"
            )));
        }
        if length < 12 || length % 4 != 0 {
            return Err(ChannelError::Protocol(format!(
                "bad MTP response length {length}"
            )));
        }
        let mut response_params = Vec::new();
        if length > 12 {
            let rest = transport.read_exact(length - 12, DEFAULT_TIMEOUT)?;
            for chunk in rest.chunks_exact(4) {
                response_params.push(u32::from_le_bytes(exact_array(
                    chunk,
                    "response parameter",
                )?));
            }
        }
        if code != MTP_RC_OK {
            return Err(ChannelError::Protocol(format!(
                "MTP operation 0x{op:04x} failed: 0x{code:04x} ({})",
                mtp_response_name(code)
            )));
        }
        Ok(MtpTransaction {
            code,
            params: response_params,
            data,
        })
    }

    /// Lee un contenedor de datos: cabecera de 12 bytes y luego el
    /// payload. Comprueba tipo, código y transaction id.
    fn read_data_container(
        transport: &mut BulkTransport,
        op: u16,
        tid: u32,
    ) -> Result<Vec<u8>, ChannelError> {
        let header = transport.read_exact(12, DEFAULT_TIMEOUT)?;
        if header.len() < 12 {
            return Err(ChannelError::Protocol(format!(
                "short MTP data header: {} bytes",
                header.len()
            )));
        }
        let length = u32::from_le_bytes(exact_array(&header[0..4], "data length")?) as usize;
        let container_type = u16::from_le_bytes(exact_array(&header[4..6], "data type")?);
        let code = u16::from_le_bytes(exact_array(&header[6..8], "data code")?);
        let data_tid = u32::from_le_bytes(exact_array(&header[8..12], "data tid")?);
        if container_type != MTP_CONTAINER_DATA {
            return Err(ChannelError::Protocol(format!(
                "expected MTP data container, got type {container_type}"
            )));
        }
        if code != op || data_tid != tid {
            return Err(ChannelError::Protocol(format!(
                "MTP data container mismatch: code 0x{code:04x} (expected 0x{op:04x}), tid {data_tid} (expected {tid})"
            )));
        }
        if length < 12 {
            return Err(ChannelError::Protocol(format!(
                "bad MTP data length {length}"
            )));
        }
        transport.read_exact(length - 12, DEFAULT_TIMEOUT)
    }
}

impl fmt::Display for MtpDeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.display())
    }
}

impl fmt::Display for MtpStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.display())
    }
}

impl fmt::Display for MtpObjectInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_returns_error_on_short_integers() {
        // Un buffer corto no basta para el entero: error, no pánico.
        assert!(MtpReader::new(&[0x01]).read_u16().is_err());
        assert!(MtpReader::new(&[0x01, 0x02, 0x03]).read_u32().is_err());
        assert!(MtpReader::new(&[0x01, 0x02, 0x03, 0x04])
            .read_u64()
            .is_err());
        // Y con la longitud exacta sí lee, little-endian.
        assert_eq!(MtpReader::new(&[0x34, 0x12]).read_u16().unwrap(), 0x1234);
        assert_eq!(
            MtpReader::new(&[0x78, 0x56, 0x34, 0x12])
                .read_u32()
                .unwrap(),
            0x1234_5678
        );
        assert_eq!(
            MtpReader::new(&[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01])
                .read_u64()
                .unwrap(),
            0x0102_0304_0506_0708
        );
    }

    #[test]
    fn reader_returns_error_on_empty_string() {
        // Sin ni un byte para la longitud: error, no pánico.
        assert!(MtpReader::new(&[]).read_string().is_err());
        // Longitud 0 = cadena vacía.
        assert_eq!(MtpReader::new(&[0x00]).read_string().unwrap(), "");
        // Cadena de un carácter ("A" + NUL).
        assert_eq!(
            MtpReader::new(&[0x02, 0x41, 0x00, 0x00, 0x00])
                .read_string()
                .unwrap(),
            "A"
        );
    }

    #[test]
    fn device_info_parse_rejects_truncated_data() {
        // El parse de GetDeviceInfo usa los mismos lectores: un
        // dataset truncado es error, no pánico.
        assert!(MtpDeviceInfo::parse(&[]).is_err());
        assert!(MtpDeviceInfo::parse(&[0x01]).is_err());
    }
}
