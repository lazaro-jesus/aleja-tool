// Apertura de sesiones Odin (Download Mode): el builder/opener
// libre `OdinOpener`.
//
// Antes, las 8 variantes `begin*` vivían en `OdinSession`
// (odin/mod.rs) y la sesión mezclaba apertura, protocolo, PIT,
// flasheo y cierre en el mismo `impl`. Ahora la apertura vive
// aquí y la sesión se queda con protocolo + PIT + flash +
// cierre. Cero cambio de comportamiento: mismos transportes,
// mismos reintentos y timeouts, mismos mensajes de error.
//
// Las 8 variantes antiguas se colapsan en 3 opciones del
// builder (id, puerto, reintentos):
//   begin(info)                          -> open_by_info (interno)
//   begin_serial(puerto)                 -> open_serial (interno)
//   begin_first() / begin_first_on_port  -> open() sin id
//   begin_by_id(id) / _on_port           -> open() con id
//   begin_by_id_with_retries[_on_port]   -> open() con id + reintentos
// El núcleo compartido, `OdinSession::begin_with_transport`
// (ya `pub(crate)` desde antes, P0-8), sigue en la sesión:
// abre el transporte ya elegido y hace el handshake.

use nusb::DeviceInfo;

use crate::core::bulk_channel::{find_first_device_info, ChannelError};
use crate::core::usb_monitor::{find_device_info, DeviceMode};

use super::super::transport::{
    find_unique_samsung_serial_port, BulkTransport, SerialTransport, TransportKind,
};
use super::{OdinSession, ODIN_OPEN_RETRY_DELAY};

/// Apertura de una sesión Odin, con opciones.
///
///   - `by_id(id)`: el equipo en Download Mode de ese DeviceId
///     (el del evento del watcher).
///   - `on_port(puerto)`: puerto serie concreto (p. ej. el
///     elegido en la barra superior de la GUI); con None se
///     autodetecta el único COM Samsung y, si no lo hay, se va
///     por USB bulk.
///   - `with_retries(n)`: reintentos de la apertura (handshake
///     inestable en hardware real); 1 (o 0) = un solo intento,
///     sin el envoltorio de error "after N attempts".
///
/// Sin id, `open()` abre el primer equipo en Download Mode
/// (los reintentos solo se aplican con id: la API antigua no
/// tenía apertura con reintentos por primer equipo).
///
/// La apertura intenta PRIMERO el puerto serie (si hay un
/// puerto dado o un único candidato Samsung) y, si falla, cae
/// al USB bulk. Si ambos fallan, el error menciona los dos
/// motivos.
#[derive(Debug, Clone)]
pub struct OdinOpener {
    id: Option<nusb::DeviceId>,
    port: Option<String>,
    attempts: u32,
}

impl OdinOpener {
    /// Opener sin opciones: primer equipo en Download Mode,
    /// un solo intento.
    pub fn new() -> Self {
        Self {
            id: None,
            port: None,
            attempts: 1,
        }
    }

    /// El equipo en Download Mode de este DeviceId.
    pub fn by_id(mut self, id: nusb::DeviceId) -> Self {
        self.id = Some(id);
        self
    }

    /// Puerto serie concreto (None = autodetección del único
    /// COM Samsung, o USB bulk si no lo hay).
    pub fn on_port(mut self, port: Option<&str>) -> Self {
        if let Some(port) = port {
            self.port = Some(port.to_string());
        }
        self
    }

    /// Reintentos de la apertura (mínimo 1 en la práctica:
    /// 0 se trata como 1, igual que antes).
    pub fn with_retries(mut self, attempts: u32) -> Self {
        self.attempts = attempts;
        self
    }

    /// Abre la sesión con las opciones acumuladas.
    pub fn open(self) -> Result<OdinSession, ChannelError> {
        match self.id {
            Some(id) => {
                if self.attempts == 1 {
                    Self::open_by_id_on_port(id, self.port.as_deref())
                } else {
                    Self::open_by_id_with_retries_on_port(
                        id,
                        self.attempts,
                        self.port.as_deref(),
                    )
                }
            }
            None => Self::open_first_on_port(self.port.as_deref()),
        }
    }

    /// Abre el transporte Odin por USB bulk, hace el handshake
    /// ODIN/LOKE e inicia la sesión (0x64/0x00). Negocia la
    /// versión y, si es >= 2, el tamaño de trozo de 1 MiB. El
    /// equipo debe estar en Download Mode. NO hace reset USB del
    /// equipo: nusb no lo soporta en Windows (samloader sí
    /// resetea el transporte antes del handshake).
    fn open_by_info(info: &DeviceInfo) -> Result<OdinSession, ChannelError> {
        let transport = BulkTransport::open(info, TransportKind::Odin)?;
        OdinSession::begin_with_transport(Box::new(transport))
    }

    /// Abre el transporte Odin por el puerto serie indicado
    /// (COM de Download Mode) y hace el mismo inicio de sesión
    /// que open_by_info(). En Windows, el driver Samsung liga esa
    /// interfaz CDC ACM y el bulk USB no puede reclamarla: este
    /// es el camino que funciona ahí (brokkr-flash corre todo
    /// Odin por ese COM).
    fn open_serial(port_name: &str) -> Result<OdinSession, ChannelError> {
        let transport = SerialTransport::open(port_name)?;
        OdinSession::begin_with_transport(Box::new(transport))
    }

    /// Inicia una sesión con el primer equipo en Download Mode.
    /// Intenta PRIMERO el puerto serie (si hay exactamente un
    /// candidato Samsung) y, si falla, cae al USB bulk. Si ambos
    /// fallan, el error menciona los dos motivos. Sin llamadores
    /// hoy (la consola y la GUI abren por id/puerto): se conserva
    /// como apertura por primer equipo disponible.
    #[allow(dead_code)]
    pub fn open_first() -> Result<OdinSession, ChannelError> {
        Self::open_first_on_port(None)
    }

    /// Como open_first(), pero con un puerto serie concreto
    /// (p. ej. el elegido en la barra superior de la GUI):
    /// primero ese COM y, si falla, el USB bulk. Con None es
    /// open_first() (candidato único, luego USB).
    #[allow(dead_code)]
    pub fn open_first_on_port(port: Option<&str>) -> Result<OdinSession, ChannelError> {
        match port {
            Some(port) => Self::open_first_try_serial(port),
            None => {
                if let Some(port) = find_unique_samsung_serial_port() {
                    return Self::open_first_try_serial(&port);
                }
                Self::open_first_usb()
            }
        }
    }

    /// Intento serie de open_first(): el COM dado y, si falla,
    /// el USB bulk, con el error combinado si ambos fallan.
    #[allow(dead_code)]
    fn open_first_try_serial(port: &str) -> Result<OdinSession, ChannelError> {
        match Self::open_serial(port) {
            Ok(session) => Ok(session),
            Err(serial_error) => match Self::open_first_usb() {
                Ok(session) => Ok(session),
                Err(usb_error) => Err(ChannelError::Protocol(format!(
                    "Odin serial {port} failed: {serial_error}; USB failed: {usb_error}"
                ))),
            },
        }
    }

    /// El camino USB de open_first(), sin intento serie previo.
    #[allow(dead_code)]
    fn open_first_usb() -> Result<OdinSession, ChannelError> {
        let info = find_first_device_info(DeviceMode::DownloadMode)
            .ok_or_else(|| ChannelError::NotFound("no Download Mode device found".to_string()))?;
        Self::open_by_info(&info)
    }

    /// Apertura por id con un puerto serie concreto (p. ej. el
    /// elegido en la barra superior de la GUI): primero ese COM
    /// y, si falla, el USB de este equipo. Con None es la
    /// apertura por id sin puerto (candidato único, luego USB).
    fn open_by_id_on_port(
        id: nusb::DeviceId,
        port: Option<&str>,
    ) -> Result<OdinSession, ChannelError> {
        match port {
            Some(port) => Self::open_by_id_try_serial(id, port),
            None => {
                if let Some(port) = find_unique_samsung_serial_port() {
                    return Self::open_by_id_try_serial(id, &port);
                }
                Self::open_by_id_usb(id)
            }
        }
    }

    /// Intento serie de la apertura por id: el COM dado y, si
    /// falla, el USB de este equipo, con el error combinado si
    /// ambos fallan.
    fn open_by_id_try_serial(id: nusb::DeviceId, port: &str) -> Result<OdinSession, ChannelError> {
        match Self::open_serial(port) {
            Ok(session) => Ok(session),
            Err(serial_error) => match Self::open_by_id_usb(id) {
                Ok(session) => Ok(session),
                Err(usb_error) => Err(ChannelError::Protocol(format!(
                    "Odin serial {port} failed: {serial_error}; USB failed: {usb_error}"
                ))),
            },
        }
    }

    /// El camino USB de la apertura por id, sin intento serie previo.
    fn open_by_id_usb(id: nusb::DeviceId) -> Result<OdinSession, ChannelError> {
        let info = find_device_info(id)
            .ok_or_else(|| ChannelError::NotFound("device not found".to_string()))?;
        Self::open_by_info(&info)
    }

    /// Apertura con reintentos: llama a `open` hasta
    /// `attempts` veces (mínimo 1), con una pausa corta entre
    /// intentos. El handshake serie es inestable en hardware
    /// real (A505G 2026-11-20: LOKE vacío en intentos sueltos
    /// y éxito en el siguiente): rendirse al primer fallo
    /// pierde sesiones que el segundo intento abre. Si todos
    /// fallan, el error dice cuántos intentos se hicieron y
    /// trae el último motivo.
    pub(crate) fn open_with_retries<F>(mut open: F, attempts: u32) -> Result<OdinSession, ChannelError>
    where
        F: FnMut() -> Result<OdinSession, ChannelError>,
    {
        let attempts = attempts.max(1);
        let mut last_error: Option<ChannelError> = None;
        for attempt in 1..=attempts {
            match open() {
                Ok(session) => return Ok(session),
                Err(error) => {
                    last_error = Some(error);
                    if attempt < attempts {
                        // Stop entre intentos: no seguir abriendo
                        // sesiones que el usuario ya no quiere.
                        if crate::core::cancel::sleep_or_cancel(ODIN_OPEN_RETRY_DELAY) {
                            return Err(ChannelError::Cancelled);
                        }
                    }
                }
            }
        }
        match last_error {
            Some(error) => Err(ChannelError::Protocol(format!(
                "Odin open failed after {attempts} attempts: {error}"
            ))),
            None => Err(ChannelError::Protocol(
                "Odin open failed: no attempt ran".to_string(),
            )),
        }
    }

    /// Como la apertura por id con reintentos
    /// (ODIN_OPEN_MAX_ATTEMPTS), pero con un puerto serie
    /// concreto (p. ej. el elegido en la barra superior de la
    /// GUI). Úsala en los flujos que no pueden permitirse
    /// perder la sesión por un LOKE vacío transitorio: lectura
    /// del PIT, reapertura tras el reinicio a Download, y la
    /// apertura del flasheo de firmware (cada intento reabre el
    /// puerto desde cero, con su probe DVIF y su handshake con
    /// reintentos).
    fn open_by_id_with_retries_on_port(
        id: nusb::DeviceId,
        attempts: u32,
        port: Option<&str>,
    ) -> Result<OdinSession, ChannelError> {
        Self::open_with_retries(|| Self::open_by_id_on_port(id, port), attempts)
    }
}
