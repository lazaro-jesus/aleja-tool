// mtk/brom_serial.rs — MediaTek BROM / Preloader por puerto
// serie COM, con serialport 4.10.1.
//
// Por qué existe: en Windows, si el driver VCOM de MediaTek tiene
// el equipo, el camino USB (BromSession, bulk directo) no puede
// reclamar la interfaz: hace falta WinUSB (Zadig) o el filtro
// UsbDk. El puerto COM ("MediaTek USB Port (COMn)") es la
// alternativa que no toca el driver USB: el mismo protocolo BROM
// por el puerto serie, como el SerialClass de mtkclient.
//
// Referencia (leída, no copiada: implementación propia):
// mtkclient/Library/Connection/seriallib.py (SerialClass) y
// mtkclient/Library/Port.py (run_serial_handshake,
// serial_handshake). Lo que se tomó de ahí, hecho del protocolo:
// - Apertura a 115200 baudios, 8 bits, sin paridad, 1 bit de stop,
//   sin control de flujo (xonxoff/dsrdtr/rtscts a False) y sin
//   tocar RTS/DTR. El SET_LINE_CODING a 921600 + RTS de
//   run_handshake es solo del camino USB; por serie mtkclient no
//   lo hace: la velocidad se queda en 115200.
// - Handshake: los mismos 4 bytes A0 0A 50 05, de uno en uno, con
//   su eco invertido 5F F5 AF FA. Pero el timeout por byte es de
//   20 ms (no 500 ms como en USB) y, si un eco no coincide, el
//   intento vuelve al primer byte (i = 0) en vez de fallar; el
//   bucle exterior reintenta con 0,1 s de pausa (init() lo llama
//   con maxtries=100).
// - Escritura en trozos de 512 bytes (pktsize y
//   get_write_packetsize = 0x200), con flush y 5 ms de pausa tras
//   cada escritura.
// - Detección de puertos: cualquier ttyUSB/ttyACM, o VID en la
//   configuración y PID en la lista de ese VID (detectdevices).
//   Aquí la puntuación sigue el estilo de find_samsung_ports
//   (samsung/frp/mod.rs): VID MediaTek y/o descripción.
// - El resto del protocolo es idéntico al USB: mtkclient usa la
//   misma abstracción (usbread/usbwrite, echo, mtk_cmd) para los
//   dos transportes, así que GET_HW_CODE, SEND_DA, JUMP_DA y demás
//   no cambian. Por eso el protocolo vive una sola vez en
//   BromProto (mtk/mod.rs) sobre el trait BromTransport, y
//   este fichero solo aporta el transporte serie (SerialChannel)
//   y la sesión (BromSerialSession).
//
// Diferencias honestas frente a mtkclient:
// - Tope de seguridad: un intento de handshake serie se corta a
//   los 64 bytes de sync (16 reinicios). mtkclient no tiene tope:
//   si el equipo emitiese basura sin parar, su bucle no saldría
//   del intento hasta que una lectura agotase los 20 ms. Aquí el
//   intento falla y pasa al siguiente.
// - La escritura no reintenta 3 veces como SerialClass.write:
//   write_all ya escribe hasta completar o fallar, y un error de
//   E/S se devuelve tal cual.
// - El cambio de velocidad del DA (SerialClass.change_baud:
//   0xD2 0x02 0x01 y luego 460800) SÍ está implementado
//   (SerialChannel::change_baud): es un paso del protocolo del
//   DA, no del BROM, y solo se intenta tras el arranque de la
//   DA1 (la cadena DA lo llama tras DaSession::start). Es
//   opt-in explícito (BromSerialSession::set_da_high_baud):
//   por defecto todo sigue a 115200, y si el cambio falla el
//   puerto vuelve a 115200 con un mensaje claro y la cadena
//   sigue. Por serie el DA se sube a 115200: unos 11,5 KB/s,
//   o sea ~18 s por cada 200 KB de DA (más 5 ms por trozo de
//   512 bytes, ~10 s por MB). Lento, pero es lo que hay a 115200
//   si no se pide el cambio.
//
// Límites:
// - Sin SLA/DAA: cero código de eso, como siempre. Si el target
//   config dice SLA o DAA, send_da() devuelve el error de siempre.
// - El modo (BROM/Preloader) sale del PID del puerto. Si el
//   puerto se identificó solo por la descripción, el modo es
//   BROM por defecto y se puede corregir con set_command_echo().
// - Eco de comandos, VERIFICADO en hardware (MT6765 por COM23,
//   2026-11-23): por serie el equipo ecoa cada opcode en BROM y
//   en Preloader, como esperan mtkclient (Port.mtk_cmd / Port.echo)
//   y Penumbra (PlProtocol::echo) sin distinguir modo ni
//   transporte. Por eso la sesión serie lleva command_echo = true
//   siempre. La regla vieja ("BROM no ecoa", verificada en MT6789
//   y en da-boot) vale SOLO para USB. Sin consumir el eco, el
//   primer byte leído es el opcode y todo sale desplazado: el log
//   real leyó hw code 0xFD07 en vez de 0x0766 y ME ID con longitud
//   15007744. Excepción: GET_BROM_VER (0xFF) y GET_PRELOADER_VER
//   (0xFE) no ecoan en ningún transporte ni modo (su único byte de
//   respuesta es la versión); BromProto los lee sin consumir eco.
//
// Flujo (el llamador lo encadena):
// 1. BromSerialSession::open() (o open_named) con el equipo ya en
//    modo BROM/Preloader y su puerto COM visible. Si hay varios
//    puertos MediaTek, se devuelve un error y hay que elegir por
//    nombre: nunca se toma el primero de la lista.
// 2. handshake() (100 intentos por defecto, 20 ms por byte).
// 3. chip_info(), target_config(), me_id(), read32(), send_da(),
//    jump_da(), como en BromSession.
// 4. Tras jump_da(), into_channel() entrega el canal como
//    MtkChannel::Serial, para seguir con la DA por serie.

use std::io::{Read, Write};
use std::time::Duration;

use crate::core::bulk_channel::{io_err, serial_err, ChannelError, DEFAULT_TIMEOUT};
use crate::core::cancel::cancel_requested;
use crate::core::usb_monitor::{is_phone_serial_port, DeviceMode};

use super::{
    BromMode, BromProto, BromTransport, ChipInfo, HandshakeConfig, MtkChannel, MtkInfoSession,
    TargetConfig, RSP_ACK, MTK_BROM_PIDS, MTK_PRELOADER_PIDS, MTK_VENDOR_ID,
};
use super::da::DA_SYNC_CHAR;

/// Baud del puerto serie BROM/Preloader, como mtkclient
/// (SerialClass.connect: baudrate=115200).
pub const SERIAL_BAUD_RATE: u32 = 115_200;
/// Timeout del puerto al abrirlo. mtkclient abre pyserial con
/// timeout=500 (segundos) pero cada lectura fija su propio
/// timeout; aquí el timeout por defecto es el del proyecto
/// (5 s) y cada read_exact_timeout fija el suyo.
pub const SERIAL_PORT_TIMEOUT: Duration = DEFAULT_TIMEOUT;
/// Timeout por byte del handshake serie, como mtkclient
/// (run_serial_handshake: ep_in(1, timeout=20)).
pub const SERIAL_HANDSHAKE_BYTE_TIMEOUT: Duration = Duration::from_millis(20);
/// Intentos del handshake serie por defecto, como mtkclient
/// (MtkPreloader.init llama a serial_handshake(maxtries=100)).
/// Cada intento fallido es rápido (~0,1-0,5 s), así que 100
/// intentos son del orden de 15-50 s: hay que lanzar el handshake
/// justo al conectar o encender el equipo, como en USB.
pub const SERIAL_HANDSHAKE_ATTEMPTS: u32 = 100;
/// Tope de bytes de sync por intento de handshake (ver cabecera).
pub const SERIAL_HANDSHAKE_MAX_BYTES_PER_ATTEMPT: usize = 64;
/// Pausa entre intentos del handshake, como mtkclient
/// (serial_handshake: time.sleep(0.1)).
pub const SERIAL_RETRY_DELAY: Duration = Duration::from_millis(100);
/// Plazo máximo total del handshake serie, desde el primer byte
/// hasta el último intento (lote 2026-11-30, Redmi 12C). Un
/// equipo en silencio agota los 100 intentos en ~20 s (4 bytes x
/// 20 ms de lectura por intento + 0,1 s entre intentos); 30 s
/// deja margen y corta los casos patológicos: un equipo que
/// conteste basura sin parar puede alargar cada intento hasta
/// ~2,6 s (64 bytes x 40 ms), o sea ~260 s sin este plazo.
/// El plazo se mira entre intentos y entre bytes, así que el
/// handshake serie termina siempre en ~30 s como mucho.
pub const SERIAL_HANDSHAKE_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Trozo de escritura serie, como mtkclient (pktsize = 512 y
/// get_write_packetsize = 0x200).
pub const SERIAL_WRITE_CHUNK: usize = 512;
/// Pausa tras cada escritura, como mtkclient (write: flush y
/// time.sleep(0.005)). Da aire al receptor UART del equipo entre
/// trozos; a 115200 un trozo de 512 bytes ya tarda ~44 ms en
/// salir, así que el coste es pequeño.
pub const SERIAL_WRITE_SETTLE_DELAY: Duration = Duration::from_millis(5);

/// Velocidad serie a la que pasa el DA tras el cambio
/// (SerialClass.change_baud en mtkclient: baudrate = 460800).
pub const DA_BAUD_RATE: u32 = 460_800;
/// Comando SPEED del DA para el cambio de velocidad serie
/// (mtkclient, seriallib.py `change_baud`: escribe
/// `b'\xD2' + b'\x02' + b'\x01'`). El 0xD2 es el SPEED_CMD
/// del DA legacy (dalegacy_param.py); el 0x02 es el selector
/// de velocidad UART_BAUD_460800 (dalegacy_param.py,
/// PortValues: 0x01 = 921600, 0x02 = 460800, 0x03 = 230400,
/// 0x04 = 115200); el tercer byte es 0x01, como en
/// change_baud y en set_speed_iot (D2 01 01 para 921600).
pub const DA_CHANGE_BAUD_COMMAND: [u8; 3] = [0xD2, 0x02, 0x01];
/// Timeout para leer la respuesta de 1 byte al comando SPEED.
/// mtkclient la lee sin comprobarla y sin timeout útil (su
/// pyserial abre con timeout=500); aquí 500 ms acotan la
/// espera: la verificación real del cambio es el eco 0xC0
/// del bucle de sync, no esta respuesta (su valor no está
/// documentado y no se exige).
pub const DA_CHANGE_BAUD_REPLY_TIMEOUT: Duration = Duration::from_millis(500);
/// Pausa tras cambiar la velocidad del host, como mtkclient
/// (change_baud: time.sleep(0.2) tras baudrate = 460800).
pub const DA_CHANGE_BAUD_SETTLE_DELAY: Duration = Duration::from_millis(200);
/// Intentos del bucle de sync 0xC0 tras el cambio, como
/// mtkclient (change_baud: range(10)).
pub const DA_CHANGE_BAUD_SYNC_ATTEMPTS: usize = 10;
/// Timeout por lectura del bucle de sync: a 460800 un byte
/// tarda ~22 us; 100 ms deja margen de sobra al DA para
/// contestar y acota el bucle a ~1 s si no contesta.
pub const DA_CHANGE_BAUD_SYNC_READ_TIMEOUT: Duration = Duration::from_millis(100);
/// Pausa entre intentos del bucle de sync, como mtkclient
/// (change_baud: time.sleep(0.02)).
pub const DA_CHANGE_BAUD_SYNC_RETRY_DELAY: Duration = Duration::from_millis(20);
/// Intentos del re-sync a 115200 tras un cambio fallido: el
/// host ya volvió a 115200 y se comprueba si la DA sigue ahí.
pub const DA_CHANGE_BAUD_RESYNC_ATTEMPTS: usize = 3;
/// Pausa tras volver a 115200 antes de reintentar el sync.
pub const DA_CHANGE_BAUD_REVERT_SETTLE_DELAY: Duration = Duration::from_millis(50);

/// True si alguno de los bytes que devolvió la DA al bucle de
/// sync es el carácter de sync (0xC0): la DA contesta a la
/// nueva velocidad. Como el break de set_speed() en mtkclient
/// (dalegacy_lib.py): basta un eco 0xC0 para dar el cambio por
/// bueno. change_baud() no comprueba los ecos; aquí la
/// comprobación es la que decide si se sigue a 460800 o se
/// vuelve a 115200.
pub(crate) fn da_sync_echo_found(replies: &[u8]) -> bool {
    replies.iter().any(|byte| *byte == DA_SYNC_CHAR)
}

/// Error tras un cambio de velocidad fallido, con el estado
/// del fallback: `cause` dice qué falló, y el resto dice
/// dónde quedó el puerto (siempre se intenta volver a 115200).
/// `reverted` dice si el puerto del host volvió a 115200;
/// `resynced`, si la DA volvió a contestar al sync 0xC0 a
/// 115200. Si no re-sincronizó, la DA puede seguir a 460800
/// (el cambio le llegó pero el eco no) y el setup lo dirá con
/// su propio error: la cadena sigue a 115200 en cualquier caso.
/// Sin prefijo "DA baud change failed: ": la línea de fallback
/// de la cadena (DaBaudFallback) ya dice que el cambio falló
/// y repetirlo tartamudea en el log.
pub(crate) fn da_baud_failed_error(
    cause: &str,
    reverted: bool,
    resynced: bool,
) -> ChannelError {
    let revert = if reverted {
        "host reverted to 115200"
    } else {
        "the host port could not be set back to 115200"
    };
    let da = if resynced {
        "the DA answered the sync again at 115200"
    } else {
        "the DA did not answer the sync again at 115200 (it may still be at 460800)"
    };
    ChannelError::Protocol(format!("{cause}; {revert}, {da}"))
}

/// Un puerto serie candidato a puerto BROM/Preloader de MediaTek.
#[derive(Debug, Clone)]
pub struct BromSerialCandidate {
    /// Nombre del puerto (COM3, /dev/ttyUSB0, ...).
    pub port_name: String,
    /// VID USB, si el sistema lo informa.
    pub vid: Option<u16>,
    /// PID USB, si el sistema lo informa.
    pub pid: Option<u16>,
    /// Fabricante, si el sistema lo informa.
    pub manufacturer: Option<String>,
    /// Producto, si el sistema lo informa.
    pub product: Option<String>,
    /// Puntuación de la identificación (ver `score_mtk_port`).
    pub score: u8,
    /// Modo según el PID, si es uno conocido de MediaTek.
    pub mode: Option<BromMode>,
}

impl BromSerialCandidate {
    /// Una línea legible para elegir el puerto a mano.
    pub fn display(&self) -> String {
        let mut out = self.port_name.clone();
        if let (Some(vid), Some(pid)) = (self.vid, self.pid) {
            out.push_str(&format!(" ({vid:04x}:{pid:04x})"));
        }
        let mut description = String::new();
        if let Some(manufacturer) = &self.manufacturer {
            description.push_str(manufacturer);
        }
        if let Some(product) = &self.product {
            if !description.is_empty() {
                description.push(' ');
            }
            description.push_str(product);
        }
        if !description.is_empty() {
            out.push_str(&format!(" {description}"));
        }
        if let Some(mode) = self.mode {
            out.push_str(&format!(" [{mode}]"));
        }
        out
    }
}

/// Puntuación de un puerto como BROM/Preloader de MediaTek, con
/// el estilo de find_samsung_ports: +2 por VID MediaTek (0x0e8d),
/// +2 si el PID es de BROM o +1 si es de Preloader (solo con el
/// VID: un PID 0x0003 de otro fabricante no puntúa), +1 si la
/// descripción dice "mediatek" y +1 si dice "usb port", "vcom",
/// "preloader" o "brom". Solo los puertos con 2 o más puntos son
/// candidatos: el VID solo ya basta, y un puerto sin VID también
/// vale si su descripción dice "MediaTek" y "USB Port".
fn score_mtk_port(info: &serialport::SerialPortInfo) -> u8 {
    let mut score = 0u8;
    if let serialport::SerialPortType::UsbPort(usb) = &info.port_type {
        if usb.vid == MTK_VENDOR_ID {
            score += 2;
            if MTK_BROM_PIDS.contains(&usb.pid) {
                score += 2;
            } else if MTK_PRELOADER_PIDS.contains(&usb.pid) {
                score += 1;
            }
        }
        let mut description = String::new();
        if let Some(manufacturer) = &usb.manufacturer {
            description.push_str(manufacturer);
            description.push(' ');
        }
        if let Some(product) = &usb.product {
            description.push_str(product);
        }
        let description = description.to_lowercase();
        if description.contains("mediatek") {
            score += 1;
        }
        if description.contains("usb port")
            || description.contains("vcom")
            || description.contains("preloader")
            || description.contains("brom")
        {
            score += 1;
        }
    }
    score
}

fn candidate_from(info: &serialport::SerialPortInfo, score: u8) -> BromSerialCandidate {
    let (vid, pid, manufacturer, product, mode) =
        if let serialport::SerialPortType::UsbPort(usb) = &info.port_type {
            (
                Some(usb.vid),
                Some(usb.pid),
                usb.manufacturer.clone(),
                usb.product.clone(),
                BromMode::from_pid(usb.pid),
            )
        } else {
            (None, None, None, None, None)
        };
    BromSerialCandidate {
        port_name: info.port_name.clone(),
        vid,
        pid,
        manufacturer,
        product,
        score,
        mode,
    }
}

/// Lista los puertos serie que parecen el puerto BROM/Preloader
/// de un MediaTek, ordenados por puntuación. Vacío si no hay
/// ninguno: el equipo tiene que estar ya en modo BROM o
/// Preloader y su puerto COM visible en el sistema.
pub fn find_mediatek_serial_ports() -> Result<Vec<BromSerialCandidate>, ChannelError> {
    let ports = serialport::available_ports().map_err(serial_err)?;
    let mut candidates: Vec<BromSerialCandidate> = ports
        .iter()
        .filter(|info| is_phone_serial_port(info))
        .filter_map(|info| {
            let score = score_mtk_port(info);
            if score >= 2 {
                Some(candidate_from(info, score))
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.port_name.cmp(&b.port_name))
    });
    Ok(candidates)
}

/// Canal serie para BROM/Preloader: un puerto COM abierto a
/// 115200 8N1, sin control de flujo.
///
/// Implementa BromTransport para que el protocolo (BromProto)
/// sea el mismo que por USB:
/// - La lectura es un flujo de bytes, no paquetes: read_exact
///   acumula lecturas parciales hasta completar lo pedido o
///   agotar el timeout, y un timeout con datos a medias es un
///   "short read", como en BulkChannel.
/// - write_zlp no hace nada: en serie no hay paquetes que
///   delimitar (mtkclient escribe un búfer vacío y sigue).
/// - El timeout de escritura SÍ se aplica por operación: antes
///   de escribir se fija con set_timeout, que en Windows pone
///   el mismo valor en WriteTotalTimeoutConstant (verificado en
///   serialport 4.10.1, windows/com.rs: set_timeout), así que
///   cada WriteFile queda acotado por el timeout pedido. El
///   flush() posterior se quitó en el lote 2026-11-30:
///   FlushFileBuffers no tiene timeout ninguno (espera a que se
///   transmita todo) y era la llamada sin acotar del cuelgue del
///   Redmi 12C; write_all ya entrega los bytes al driver y la
///   lectura siguiente (con su propio timeout, >= 20 ms) deja
///   margen de sobra para transmitir a 115200. El timeout
///   anterior se restaura tras escribir, como en la lectura.
// Canal serie del BROM: el nombre del puerto se conserva como parte del estado del canal.
#[allow(dead_code)]
pub struct SerialChannel {
    port: Box<dyn serialport::SerialPort>,
    port_name: String,
    /// Timeout de lectura vigente en el puerto.
    timeout: Duration,
    /// Cambio de velocidad del DA pedido por el llamador
    /// (opt-in, ver `set_da_high_baud`): por defecto false,
    /// todo sigue a 115200.
    da_high_baud_requested: bool,
}

impl SerialChannel {
    /// Abre el puerto a 115200 8N1 sin control de flujo, con el
    /// timeout por defecto, y limpia el buffer de entrada (el
    /// equipo puede tener bytes viejos de una sesión anterior).
    /// No toca RTS/DTR: mtkclient abre el puerto serie sin
    /// control de flujo ni líneas de control.
    pub fn open(name: &str) -> Result<Self, ChannelError> {
        let port = serialport::new(name, SERIAL_BAUD_RATE)
            .timeout(SERIAL_PORT_TIMEOUT)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .open()
            .map_err(serial_err)?;
        // Limpieza best-effort: si falla no se aborta, el primer
        // comando dirá si el canal está sano.
        let _ = port.clear(serialport::ClearBuffer::Input);
        Ok(Self {
            port,
            port_name: name.to_string(),
            timeout: SERIAL_PORT_TIMEOUT,
            da_high_baud_requested: false,
        })
    }

    /// Nombre del puerto abierto.
// Nombre del puerto abierto: se conserva para diagnóstico.
#[allow(dead_code)]
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// Escribe los datos en trozos de 512 bytes con 5 ms de
    /// pausa tras cada trozo, como mtkclient (SerialClass.write).
    /// Sin flush(): FlushFileBuffers no tiene timeout y era la
    /// llamada sin acotar del cuelgue del Redmi 12C (ver la doc
    /// del struct); write_all ya entrega los bytes al driver.
    fn write_chunks(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        for chunk in data.chunks(SERIAL_WRITE_CHUNK) {
            self.port.write_all(chunk).map_err(io_err)?;
            std::thread::sleep(SERIAL_WRITE_SETTLE_DELAY);
        }
        Ok(())
    }

    /// Lee hasta completar `needed` bytes con el timeout ya
    /// fijado en el puerto. Una lectura parcial seguida de
    /// silencio (timeout) o de fin de flujo corta la espera y
    /// se informa como lectura corta, como en BulkChannel.
    fn read_loop(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::with_capacity(needed);
        let mut chunk = [0u8; SERIAL_WRITE_CHUNK];
        while out.len() < needed {
            let want = (needed - out.len()).min(chunk.len());
            match self.port.read(&mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => break,
                Err(error) => return Err(io_err(error)),
            }
        }
        if out.len() < needed {
            return Err(ChannelError::Protocol(format!(
                "short read: got {} of {} bytes",
                out.len(),
                needed
            )));
        }
        Ok(out)
    }

    /// Pide el cambio de velocidad del DA a 460800 tras su
    /// arranque (opt-in explícito, por defecto apagado: sin
    /// esta llamada todo sigue a 115200). Lo lee
    /// `apply_requested_da_baud`, que la cadena DA llama tras
    /// DaSession::start(). Nadie lo llama aún: la casilla de
    /// la GUI / el flag de consola que lo active es trabajo
    /// pendiente; el mecanismo ya está y por defecto no cambia
    /// nada.
    pub(crate) fn set_da_high_baud(&mut self, enabled: bool) {
        self.da_high_baud_requested = enabled;
    }

    /// Si se pidió el cambio de velocidad del DA (ver
    /// `set_da_high_baud`). La cadena DA lo lee antes de
    /// pasar el canal a DaSession::start() para registrar
    /// el intento en el log: DaSession no expone el flag y
    /// `apply_requested_da_baud` lo consume al intentarlo,
    /// así que después ya no se puede preguntar.
    pub(crate) fn da_high_baud_requested(&self) -> bool {
        self.da_high_baud_requested
    }

    /// Si se pidió el cambio de velocidad del DA (ver
    /// `set_da_high_baud`), lo intenta una sola vez y devuelve
    /// Some(460800) si la DA contestó al sync a esa velocidad.
    /// Sin pedirlo devuelve Ok(None) sin mandar nada: por
    /// defecto no cambia nada. Si el intento falla, el puerto
    /// ya volvió a 115200 (ver `change_baud`) y se devuelve el
    /// error: quien llama lo informa y sigue a 115200. Quien
    /// llama registra el intento antes (DaBaudTrying, con el
    /// flag que lee `da_high_baud_requested`) y el resultado
    /// después (DaBaudChanged / DaBaudFallback).
    pub(crate) fn apply_requested_da_baud(&mut self) -> Result<Option<u32>, ChannelError> {
        if !self.da_high_baud_requested {
            return Ok(None);
        }
        // Un solo intento por canal: un segundo intento
        // mandaría el D2 a una DA que ya está en pleno setup.
        self.da_high_baud_requested = false;
        self.change_baud()?;
        Ok(Some(DA_BAUD_RATE))
    }

    /// Cambia la velocidad serie del DA a 460800, como
    /// SerialClass.change_baud() de mtkclient (main f591dcf,
    /// mtkclient/Library/Connection/seriallib.py:77-90):
    /// escribe 0xD2 0x02 0x01, lee 1 byte, escribe 0x5A, pone
    /// el puerto a 460800, espera 200 ms y re-sincroniza con
    /// el bucle 0xC0 (10 intentos), cerrando con 0x5A.
    ///
    /// Diferencias frente a mtkclient (defensivas, sin
    /// hardware que las verifique):
    /// - El bucle de sync se verifica: basta un eco 0xC0 para
    ///   dar el cambio por bueno (como el break de set_speed()
    ///   en dalegacy_lib.py); change_baud() no comprueba los
    ///   ecos, y aquí la comprobación es la que decide si se
    ///   sigue a 460800 o se vuelve a 115200.
    /// - Si la DA no contesta al sync a 460800, el puerto
    ///   vuelve a 115200 y se reintenta el sync ahí
    ///   (revert_to_default_baud): el host nunca queda a una
    ///   velocidad que la DA no contestó, y el error dice si
    ///   el re-sync funcionó.
    /// - La lectura tras el D2 se consume con timeout acotado
    ///   (500 ms) y sin exigir un valor: mtkclient la ignora
    ///   y su valor no está documentado; la verificación real
    ///   es el eco 0xC0. Que agote el timeout no aborta el
    ///   cambio: el bucle de sync lo dirá.
    /// - El bucle de sync sale al primer eco 0xC0 (como
    ///   set_speed()), en vez de mandar los 10 0xC0 siempre.
    /// - Tras cada cambio de velocidad del host se limpia el
    ///   buffer de entrada (best-effort): los bytes que la DA
    ///   mandó a la velocidad vieja y aún no se leyeron no
    ///   deben leerse como si fueran de la nueva.
    ///
    /// Solo tiene sentido con la DA1 ya arrancada (tras
    /// DaSession::start): el D2 es un comando del DA, no del
    /// BROM. Antes del arranque corrompería la fase de info
    /// que la DA manda sin que se le pida (sync 0xC0 + info).
    /// Sin verificar en hardware: mtkclient no llama a
    /// change_baud en ningún sitio (código muerto en main),
    /// así que el punto de llamada (tras el arranque de la
    /// DA1) es el que pide el diseño, no uno copiado de un
    /// uso real de mtkclient.
    pub(crate) fn change_baud(&mut self) -> Result<(), ChannelError> {
        // 1. Comando SPEED a 115200 (la DA aún va a 115200).
        self.write(&DA_CHANGE_BAUD_COMMAND).map_err(|error| {
            ChannelError::Protocol(format!(
                "DA baud change: could not send the speed command: {error}"
            ))
        })?;
        // 2. Respuesta de 1 byte al D2: se consume para no
        // dejar el flujo desalineado; su valor no se exige
        // (ver la doc del método).
        let _ = self.read_exact_timeout(1, DA_CHANGE_BAUD_REPLY_TIMEOUT);
        // 3. ACK 0x5A: confirma el cambio a la DA. Si no sale,
        // no se toca la velocidad del host: la DA no recibió
        // la confirmación y (si sigue el protocolo de
        // mtkclient) no cambió la suya.
        self.write(&[RSP_ACK]).map_err(|error| {
            ChannelError::Protocol(format!(
                "DA baud change: could not send the ACK: {error}"
            ))
        })?;
        // 4. Velocidad del host a 460800. Si falla, la DA
        // puede haber cambiado ya la suya: se reintenta el
        // sync a 115200 para saber dónde está y se informa.
        if let Err(error) = self.port.set_baud_rate(DA_BAUD_RATE) {
            let (reverted, resynced) = self.revert_to_default_baud();
            return Err(da_baud_failed_error(
                &format!("could not set the host port to 460800 ({error})"),
                reverted,
                resynced,
            ));
        }
        // Limpieza best-effort tras el cambio (ver la doc).
        let _ = self.port.clear(serialport::ClearBuffer::Input);
        // 5. Pausa de mtkclient antes del re-sync.
        std::thread::sleep(DA_CHANGE_BAUD_SETTLE_DELAY);
        // 6. Bucle de sync a 460800: la DA ecoa 0xC0.
        let mut replies: Vec<u8> = Vec::new();
        for _ in 0..DA_CHANGE_BAUD_SYNC_ATTEMPTS {
            if self.write(&[DA_SYNC_CHAR]).is_err() {
                break;
            }
            match self.read_exact_timeout(1, DA_CHANGE_BAUD_SYNC_READ_TIMEOUT) {
                Ok(reply) => {
                    replies.push(reply[0]);
                    if da_sync_echo_found(&replies) {
                        break;
                    }
                }
                Err(_) => {}
            }
            std::thread::sleep(DA_CHANGE_BAUD_SYNC_RETRY_DELAY);
        }
        if !da_sync_echo_found(&replies) {
            let (reverted, resynced) = self.revert_to_default_baud();
            return Err(da_baud_failed_error(
                "the DA did not answer the sync at 460800",
                reverted,
                resynced,
            ));
        }
        // 7. Cierre del sync, como mtkclient: ACK 0x5A y
        // lectura best-effort de su respuesta (el sync ya
        // verificó la velocidad; que esta lectura falle no
        // invalida el cambio, pero que la escritura falle sí
        // es un error del canal y se vuelve a 115200).
        if let Err(error) = self.write(&[RSP_ACK]) {
            let (reverted, resynced) = self.revert_to_default_baud();
            return Err(da_baud_failed_error(
                &format!(
                    "sync at 460800 worked but the closing ACK could not be sent ({error})"
                ),
                reverted,
                resynced,
            ));
        }
        let _ = self.read_exact_timeout(1, DA_CHANGE_BAUD_SYNC_READ_TIMEOUT);
        Ok(())
    }

    /// Vuelve el puerto a 115200 y reintenta el sync 0xC0 a
    /// esa velocidad: la DA contesta con eco 0xC0 si sigue
    /// ahí. Devuelve (reverted, resynced). Best-effort: nunca
    /// devuelve Err, el llamador decide con los dos booleanos.
    /// Si el re-sync funciona, se cierra el sync con ACK 0x5A
    /// (como al final de change_baud) para dejar a la DA en el
    /// mismo estado "sincronizada, esperando el siguiente
    /// comando" que tras un cambio con éxito; si no funciona,
    /// no se manda el ACK de un sync que no hubo.
    fn revert_to_default_baud(&mut self) -> (bool, bool) {
        let reverted = self.port.set_baud_rate(SERIAL_BAUD_RATE).is_ok();
        let _ = self.port.clear(serialport::ClearBuffer::Input);
        std::thread::sleep(DA_CHANGE_BAUD_REVERT_SETTLE_DELAY);
        let mut resynced = false;
        for _ in 0..DA_CHANGE_BAUD_RESYNC_ATTEMPTS {
            if self.write(&[DA_SYNC_CHAR]).is_err() {
                break;
            }
            match self.read_exact_timeout(1, DA_CHANGE_BAUD_SYNC_READ_TIMEOUT) {
                Ok(reply) if reply[0] == DA_SYNC_CHAR => {
                    resynced = true;
                    break;
                }
                _ => {}
            }
            std::thread::sleep(DA_CHANGE_BAUD_SYNC_RETRY_DELAY);
        }
        if resynced {
            let _ = self.write(&[RSP_ACK]);
            let _ = self.read_exact_timeout(1, DA_CHANGE_BAUD_SYNC_READ_TIMEOUT);
        }
        (reverted, resynced)
    }
}

impl BromTransport for SerialChannel {
    fn write(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        self.write_timeout(data, DEFAULT_TIMEOUT)
    }

    fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        // El timeout SÍ se aplica a la escritura: set_timeout
        // fija WriteTotalTimeoutConstant en el puerto (ver la
        // doc del struct), así que cada WriteFile queda acotado
        // por `timeout`. Antes no se llamaba a set_timeout aquí
        // y la escritura usaba el timeout vigente del puerto
        // (5 s al abrir): 100 intentos x 4 bytes x 5 s son ~33
        // minutos sin que el Stop pudiera pararlo (el bucle del
        // handshake tampoco miraba el flag). Si set_timeout
        // falla, se devuelve el error en vez de escribir con un
        // timeout viejo: sin timeout fijado no se escribe.
        // El timeout anterior se restaura tras escribir, como en
        // read_exact_timeout: el handshake pide 20 ms por byte y
        // los comandos que vienen detrás esperan el de 5 s.
        let previous = self.timeout;
        self.port.set_timeout(timeout).map_err(|error| {
            ChannelError::Usb(format!(
                "could not set the serial write timeout to {timeout:?} on {}: {error}",
                self.port_name
            ))
        })?;
        self.timeout = timeout;
        let outcome = self.write_chunks(data);
        match self.port.set_timeout(previous) {
            Ok(()) => self.timeout = previous,
            // El puerto quedó con `timeout` y self.timeout ya lo
            // dice: la siguiente operación lo fijará de nuevo.
            Err(_) => {}
        }
        outcome
    }

    fn write_zlp(&mut self) -> Result<(), ChannelError> {
        Ok(())
    }

    fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError> {
        self.read_exact_timeout(needed, self.timeout)
    }

    fn read_exact_timeout(
        &mut self,
        needed: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        if needed == 0 {
            return Ok(Vec::new());
        }
        let previous = self.timeout;
        // Antes el fallo de set_timeout se tragaba con `let _ =`:
        // si fallaba, la lectura quedaba con el timeout anterior
        // (5 s) en vez del pedido (20 ms en el handshake) y cada
        // intento tardaba 100 veces más sin que nada lo dijera.
        // Ahora falla claro: sin timeout fijado no se lee.
        self.port.set_timeout(timeout).map_err(|error| {
            ChannelError::Usb(format!(
                "could not set the serial read timeout to {timeout:?} on {}: {error}",
                self.port_name
            ))
        })?;
        self.timeout = timeout;
        let outcome = self.read_loop(needed);
        // Se restaura el timeout anterior best-effort: si falla,
        // el puerto quedó con `timeout` y self.timeout ya lo dice
        // (la siguiente operación fijará el suyo); antes se
        // restauraba el campo a ciegas y mentía sobre el puerto.
        if self.port.set_timeout(previous).is_ok() {
            self.timeout = previous;
        }
        outcome
    }

    fn max_packet_size(&self) -> usize {
        SERIAL_WRITE_CHUNK
    }
}

/// Sesión con un equipo MediaTek en BROM o Preloader por puerto
/// serie. El puerto se cierra solo al soltar la sesión (RAII de
/// serialport). El protocolo es el mismo que BromSession (USB):
/// los comandos delegan en BromProto con los parámetros serie
/// (handshake de 20 ms por byte, con reinicio al fallar un eco).
pub struct BromSerialSession {
    channel: SerialChannel,
    port_name: String,
    mode: BromMode,
    /// Por serie el equipo ecoa cada opcode, en BROM y en
    /// Preloader (verificado en hardware; ver la nota del eco en
    /// la cabecera). Se puede cambiar con set_command_echo().
    command_echo: bool,
}

// Sesión BROM por serie: métodos de la superficie del protocolo.
#[allow(dead_code)]
impl BromSerialSession {
    /// Abre el puerto serie con el modo indicado.
    fn open_with_mode(name: &str, mode: BromMode) -> Result<Self, ChannelError> {
        let channel = SerialChannel::open(name)?;
        // Por serie el equipo ecoa cada opcode, en BROM y en
        // Preloader (verificado en MT6765 por COM23, 2026-11-23;
        // ver la nota del eco en la cabecera). Distinto de USB,
        // donde el BROM no ecoa. Se puede cambiar a mano con
        // set_command_echo() si un chip se comporta distinto.
        let command_echo = true;
        Ok(Self {
            channel,
            port_name: name.to_string(),
            mode,
            command_echo,
        })
    }

    /// Abre el puerto serie MediaTek si hay exactamente uno. Con
    /// cero candidatos devuelve NotFound (con los puertos
    /// disponibles listados); con varios devuelve un error que
    /// los lista para elegir por nombre. Nunca toma el primero
    /// de la lista a ciegas.
    pub fn open() -> Result<Self, ChannelError> {
        let candidates = find_mediatek_serial_ports()?;
        match candidates.len() {
            0 => {
                let all = serialport::available_ports().map_err(serial_err)?;
                let names: Vec<String> = all
                    .iter()
                    .filter(|info| is_phone_serial_port(info))
                    .map(|info| info.port_name.clone())
                    .collect();
                let available = if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                };
                Err(ChannelError::NotFound(format!(
                    "no MediaTek BROM/Preloader serial port found (available: {available}); \
                     the device must already expose its MediaTek USB Port (COM) in BROM or Preloader mode"
                )))
            }
            1 => {
                let mode = candidates[0].mode.unwrap_or(BromMode::Brom);
                let port_name = candidates[0].port_name.clone();
                Self::open_with_mode(&port_name, mode)
            }
            _ => {
                let names: Vec<String> = candidates
                    .iter()
                    .map(BromSerialCandidate::display)
                    .collect();
                Err(ChannelError::Protocol(format!(
                    "several MediaTek serial ports found, choose one by name: {}",
                    names.join("; ")
                )))
            }
        }
    }

    /// Abre el puerto por nombre, pero solo si está entre los
    /// candidatos a puerto BROM/Preloader de MediaTek. Si el
    /// nombre no existe, NotFound; si existe pero no parece un
    /// puerto MediaTek, WrongMode (usa `open_named_unchecked`
    /// solo si sabes lo que haces).
    pub fn open_named(name: &str) -> Result<Self, ChannelError> {
        let candidates = find_mediatek_serial_ports()?;
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| candidate.port_name.eq_ignore_ascii_case(name))
        {
            let mode = candidate.mode.unwrap_or(BromMode::Brom);
            let port_name = candidate.port_name.clone();
            return Self::open_with_mode(&port_name, mode);
        }
        let all = serialport::available_ports().map_err(serial_err)?;
        if all
            .iter()
            .any(|info| info.port_name.eq_ignore_ascii_case(name))
        {
            Err(ChannelError::WrongMode(format!(
                "serial port {name} exists but does not look like a MediaTek BROM/Preloader port; \
                 use open_named_unchecked only if you are sure"
            )))
        } else {
            Err(ChannelError::NotFound(format!(
                "serial port {name} not found"
            )))
        }
    }

    /// Abre el puerto por nombre sin comprobar que sea un puerto
    /// MediaTek. Solo para drivers que no informan VID ni
    /// descripción, y para probar con un puerto virtual (par
    /// COM de com0com con un respondedor falso): el llamador
    /// asume la responsabilidad de no mandar comandos BROM a un
    /// puerto que no sea el del equipo. El modo es BROM por
    /// defecto; el eco de comandos va siempre activado en serie.
    pub fn open_named_unchecked(name: &str) -> Result<Self, ChannelError> {
        Self::open_with_mode(name, BromMode::Brom)
    }

    /// Nombre del puerto abierto.
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    pub fn mode(&self) -> BromMode {
        self.mode
    }

    /// Cambia el comportamiento del eco de comandos. Es una
    /// válvula de escape para un chip que ecoe (o no ecoe)
    /// distinto de lo esperado: el primer comando fallaría con
    /// echo mismatch y aquí se corrige. Por serie el eco va
    /// activado por defecto (verificado en hardware).
    pub fn set_command_echo(&mut self, echo: bool) {
        self.command_echo = echo;
    }

    /// Pide el cambio de velocidad del DA a 460800 tras su
    /// arranque (opt-in explícito; por defecto todo sigue a
    /// 115200). La cadena DA lo aplica tras DaSession::start()
    /// y, si falla, vuelve a 115200 con un mensaje y sigue.
    /// Decisión (ver SerialChannel::change_baud): automático
    /// no, porque mtkclient no llama a change_baud en ningún
    /// sitio — no hay un punto de llamada probado que copiar
    /// — y el flujo a 115200 es el verificado en hardware
    /// (MT6765); el cambio solo se intenta cuando se pide
    /// aquí de forma explícita. Nadie lo pide aún: la casilla
    /// de la GUI / el flag de consola que lo active es trabajo
    /// pendiente.
    pub fn set_da_high_baud(&mut self, enabled: bool) {
        self.channel.set_da_high_baud(enabled);
    }

    pub fn display(&self) -> String {
        format!(
            "MediaTek {} on {} (serial, {} baud 8N1)",
            self.mode, self.port_name, SERIAL_BAUD_RATE
        )
    }

    /// El protocolo sobre este canal, con el eco de comandos de
    /// esta sesión. Todos los comandos de abajo delegan aquí.
    fn proto(&mut self) -> BromProto<'_> {
        BromProto::new(&mut self.channel, self.command_echo)
    }

    /// Entrega el canal serie de esta sesión, para seguir hablando
    /// con el equipo tras jump_da(): el DA corre en el equipo y
    /// habla por el mismo puerto. Consume la sesión. El canal sale
    /// como MtkChannel::Serial, así que alimenta a DaSession igual
    /// que los de USB.
    pub fn into_channel(self) -> MtkChannel {
        MtkChannel::Serial(self.channel)
    }

    /// Handshake de sincronización con los reintentos habituales
    /// (100 intentos, 20 ms por byte, reinicio al fallar un eco,
    /// 0,1 s entre intentos), como mtkclient. Hay que lanzarlo
    /// justo al conectar o encender el equipo.
    pub fn handshake(&mut self) -> Result<(), ChannelError> {
        self.handshake_with_attempts(SERIAL_HANDSHAKE_ATTEMPTS)
    }

    /// El handshake, con el número de intentos que se pida.
    pub fn handshake_with_attempts(&mut self, attempts: u32) -> Result<(), ChannelError> {
        // La etiqueta se calcula antes de prestar el canal al
        // protocolo: display() y proto() no pueden pedir el
        // préstamo a la vez.
        let port_label = self.display();
        self.proto().handshake_with_attempts(HandshakeConfig {
            attempts,
            byte_timeout: SERIAL_HANDSHAKE_BYTE_TIMEOUT,
            restart_on_mismatch: true,
            retry_delay: SERIAL_RETRY_DELAY,
            max_bytes_per_attempt: SERIAL_HANDSHAKE_MAX_BYTES_PER_ATTEMPT,
            overall_timeout: SERIAL_HANDSHAKE_TOTAL_TIMEOUT,
            port_label,
        })?;
        // Drenaje tras el sync, como Penumbra (ba90a8c "core:
        // Drain port during pl handshake on echo"): si el equipo
        // ya estaba sincronizado puede quedar un byte viejo en el
        // buffer (p. ej. un 0xA0) que contaminaría el primer
        // comando. Best-effort y con tope: si el buffer está
        // limpio, la primera lectura agota el timeout (20 ms) y
        // se sale. Solo serie: el handshake USB no se toca.
        // Sale antes si el usuario pulsó Stop durante el
        // handshake: el sync ya está hecho, pero el trabajo se
        // para igual y el puerto se cierra al soltar la sesión.
        for _ in 0..16 {
            if cancel_requested() {
                return Err(ChannelError::Cancelled);
            }
            match self
                .channel
                .read_exact_timeout(1, Duration::from_millis(20))
            {
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        Ok(())
    }

    /// HW code del chip (GET_HW_CODE 0xFD). Respuesta: hwcode u16
    /// + segunda palabra u16, ambas big-endian.
    pub fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.proto().hw_code()
    }

    /// HW subcode, HW version y SW version (GET_HW_SW_VER 0xFC).
    pub fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.proto().hw_sw_ver()
    }

    /// Identificación completa: HW code, versiones y, si el equipo
    /// las da, target config y versiones del BROM/Preloader.
    pub fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.proto().chip_info()
    }

    /// Target config (GET_TARGET_CONFIG 0xD8): u32 big-endian con los
    /// bits SBC/SLA/DAA + status u16 que debe ser 0.
    pub fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.proto().target_config()
    }

    /// ME ID (GET_ME_ID 0xE1): longitud u32 big-endian, N bytes de
    /// identificador y status u16 que debe ser 0. Solo en equipos
    /// modernos; en legacy no existe.
    pub fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.proto().me_id()
    }

    /// SOC ID (GET_SOC_ID 0xE7): longitud u32 big-endian, 32 bytes
    /// de identificador y status u16 que debe ser 0.
    pub fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        self.proto().soc_id()
    }

    /// Versión del BROM (GET_BROM_VER 0xFF): 1 byte. Si devuelve
    /// 0xFF, el equipo está en modo Preloader, no BROM.
    pub fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().brom_version()
    }

    /// Versión del Preloader (GET_PRELOADER_VER 0xFE): 1 byte. Si
    /// devuelve 0xFE, el equipo está en modo BROM, no Preloader.
    pub fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().preloader_version()
    }

    /// Lee dwords de 32 bits de la memoria del equipo (READ32 0xD1):
    /// dirección y cantidad como u32 big-endian, y devuelve los
    /// valores como u32 big-endian.
    /// TODO: verificar en hardware que los parámetros no llevan eco
    /// y que no hay status final; las fuentes consultadas no lo
    /// dicen y aquí se asume el flujo mínimo (da-boot).
    pub fn read32(&mut self, address: u32, dwords: u32) -> Result<Vec<u32>, ChannelError> {
        self.proto().read32(address, dwords)
    }

    /// Sube un Download Agent (SEND_DA 0xD7). Mismo flujo que por
    /// USB (dirección/tamaño/sig_len con eco, status, datos en
    /// trozos de 512 bytes, checksum XOR y verificación de la
    /// respuesta del equipo), pero a 115200 baudios: lento
    /// (~11,5 KB/s). La subida de la DA1 va siempre a 115200:
    /// el cambio opt-in a 460800 (set_da_high_baud) se aplica
    /// tras el arranque de la DA1 y acelera lo que viene
    /// después (setup, DA2, lectura/escritura de flash), no
    /// esta subida. Si el equipo tiene SLA/DAA, la subida se
    /// rechaza con el status 0x1D0D; quien llama puede leer antes
    /// el target_config() para avisar sin subir nada.
    pub fn send_da(&mut self, address: u32, da: &[u8], sig_len: u32) -> Result<(), ChannelError> {
        self.proto().send_da(address, da, sig_len)
    }

    /// Envía el archivo de autenticación (SEND_AUTH 0xE2).
    /// Debe llamarse ANTES de send_da() si el target_config
    /// tiene DAA activo.
    pub fn send_auth(&mut self, auth_data: &[u8]) -> Result<(), ChannelError> {
        self.proto().send_auth(auth_data)
    }

    /// Salta a ejecutar el DA subido (JUMP_DA 0xD5): dirección BE
    /// u32 con eco + status u16. Tras esto el equipo ya no habla el
    /// protocolo BROM: habla el protocolo del DA. El canal serie se
    /// entrega con into_channel().
    pub fn jump_da(&mut self, address: u32) -> Result<(), ChannelError> {
        self.proto().jump_da(address)
    }
}

impl MtkInfoSession for BromSerialSession {
    fn device_mode(&self) -> DeviceMode {
        match self.mode() {
            BromMode::Brom => DeviceMode::Brom,
            BromMode::Preloader => DeviceMode::Preloader,
        }
    }

    fn chip_info(&mut self) -> Result<ChipInfo, ChannelError> {
        self.proto().chip_info()
    }

    fn hw_code(&mut self) -> Result<u16, ChannelError> {
        self.proto().hw_code()
    }

    fn hw_sw_ver(&mut self) -> Result<(u16, u16, u16), ChannelError> {
        self.proto().hw_sw_ver()
    }

    fn target_config(&mut self) -> Result<TargetConfig, ChannelError> {
        self.proto().target_config()
    }

    fn brom_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().brom_version()
    }

    fn preloader_version(&mut self) -> Result<u8, ChannelError> {
        self.proto().preloader_version()
    }

    fn me_id(&mut self) -> Result<Vec<u8>, ChannelError> {
        self.proto().me_id()
    }

    fn soc_id(&mut self) -> Result<[u8; 32], ChannelError> {
        self.proto().soc_id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Info de puerto USB sintética, para probar la puntuación
    /// sin hardware.
    fn usb_info(
        port_name: &str,
        vid: u16,
        pid: u16,
        manufacturer: Option<&str>,
        product: Option<&str>,
    ) -> serialport::SerialPortInfo {
        serialport::SerialPortInfo {
            port_name: port_name.to_string(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid,
                pid,
                serial_number: None,
                manufacturer: manufacturer.map(str::to_string),
                product: product.map(str::to_string),
            }),
        }
    }

    #[test]
    fn brom_pid_scores_highest_and_sets_brom_mode() {
        let info = usb_info(
            "COM3",
            MTK_VENDOR_ID,
            0x0003,
            Some("MediaTek"),
            Some("USB Port"),
        );
        assert_eq!(score_mtk_port(&info), 6);
        let candidate = candidate_from(&info, score_mtk_port(&info));
        assert_eq!(candidate.mode, Some(BromMode::Brom));
    }

    #[test]
    fn preloader_pid_scores_lower_than_brom() {
        let info = usb_info(
            "COM4",
            MTK_VENDOR_ID,
            0x2000,
            Some("MediaTek"),
            Some("USB Port"),
        );
        assert_eq!(score_mtk_port(&info), 5);
        let candidate = candidate_from(&info, score_mtk_port(&info));
        assert_eq!(candidate.mode, Some(BromMode::Preloader));
    }

    #[test]
    fn vid_alone_is_enough() {
        let info = usb_info("COM5", MTK_VENDOR_ID, 0x9999, None, None);
        assert_eq!(score_mtk_port(&info), 2);
        let candidate = candidate_from(&info, score_mtk_port(&info));
        assert_eq!(candidate.mode, None);
    }

    #[test]
    fn description_without_vid_is_enough() {
        let info = usb_info(
            "COM6",
            0x1234,
            0x5678,
            Some("MediaTek Inc."),
            Some("USB Port"),
        );
        assert_eq!(score_mtk_port(&info), 2);
    }

    #[test]
    fn other_vendors_pid_does_not_score() {
        // PID 0x0003 de otro fabricante: sin VID MediaTek y sin
        // descripción, no es candidato.
        let info = usb_info("COM7", 0x1234, 0x0003, None, None);
        assert_eq!(score_mtk_port(&info), 0);
    }

    #[test]
    fn unknown_port_type_scores_zero() {
        let info = serialport::SerialPortInfo {
            port_name: "COM8".to_string(),
            port_type: serialport::SerialPortType::Unknown,
        };
        assert_eq!(score_mtk_port(&info), 0);
    }

    #[test]
    fn da_change_baud_command_is_d2_02_01_at_460800() {
        // La secuencia exacta de mtkclient (seriallib.py
        // change_baud, main f591dcf): D2 02 01 y luego 460800.
        // El 0x02 es el selector UART_BAUD_460800 de
        // dalegacy_param.py (PortValues).
        assert_eq!(DA_CHANGE_BAUD_COMMAND, [0xD2, 0x02, 0x01]);
        assert_eq!(DA_BAUD_RATE, 460_800);
        assert_eq!(SERIAL_BAUD_RATE, 115_200);
        assert_ne!(DA_BAUD_RATE, SERIAL_BAUD_RATE);
    }

    #[test]
    fn da_sync_echo_found_needs_one_c0_reply() {
        // Un solo eco 0xC0 basta, como el break de set_speed()
        // en mtkclient: la DA contesta a la nueva velocidad.
        assert!(da_sync_echo_found(&[0x5A, DA_SYNC_CHAR]));
        assert!(da_sync_echo_found(&[DA_SYNC_CHAR]));
        // Sin ningún 0xC0 no hay sync: ni basura ni silencio
        // valen, y el cambio debe caer al fallback a 115200.
        assert!(!da_sync_echo_found(&[0x5A, 0x00, 0xFF]));
        assert!(!da_sync_echo_found(&[]));
    }

    #[test]
    fn da_baud_failed_error_reports_revert_and_resync() {
        // Revertido y re-sincronizado: el puerto quedó a 115200
        // y la DA contestó ahí; la cadena puede seguir.
        let error = da_baud_failed_error("the DA did not answer the sync at 460800", true, true);
        let text = error.to_string();
        assert!(text.contains("460800"), "{text}");
        assert!(text.contains("115200"), "{text}");
        assert!(text.contains("answered the sync again"), "{text}");
        // Revertido pero sin re-sync: la DA puede seguir a
        // 460800; el mensaje tiene que decirlo.
        let error =
            da_baud_failed_error("the DA did not answer the sync at 460800", true, false);
        let text = error.to_string();
        assert!(text.contains("may still be at 460800"), "{text}");
        // Ni siquiera se pudo volver a 115200: el estado del
        // puerto del host es desconocido y hay que decirlo.
        let error = da_baud_failed_error("could not set the host port", false, false);
        let text = error.to_string();
        assert!(
            text.contains("could not be set back to 115200"),
            "{text}"
        );
        // Sin prefijo "DA baud change failed: ": el mensaje
        // empieza por el motivo (tras el "protocol error: "
        // del Display de ChannelError), que es lo que la
        // línea de fallback de la cadena pone tras "failed, ...".
        let error =
            da_baud_failed_error("the DA did not answer the sync at 460800", true, true);
        let text = error.to_string();
        assert!(
            text.contains("the DA did not answer the sync at 460800; host reverted to 115200"),
            "{text}"
        );
        assert!(!text.contains("DA baud change failed"), "{text}");
    }
}
