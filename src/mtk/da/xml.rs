// XmlSession: protocolo XML (V6, "chimaera"): misma cabecera,
// comandos en XML (<da><command>CMD:...), START/END, subida y
// bajada de ficheros, progress report.

use std::io::Write;
use std::time::Duration;

use crate::core::bulk_channel::ChannelError;
use crate::mtk::MtkChannel;
use crate::core::dry_run::DryRun;

use super::extensions::{DaExtError, XmlExtension};
use super::flash_info::{FlashInfo, FlashKind};
use super::sej_ext::{SejExtError, SejParams};
use super::xflash::{
    xflash_header, XF_HEADER_SIZE, XF_MAGIC, XF_MAX_PACKET, XF_MAX_PARTITION_NAME, XF_TYPE_MESSAGE,
    XF_TYPE_PROTOCOL_FLOW,
};
use super::{DA_CMD_TIMEOUT, DA_PACKET_TIMEOUT};

// ---------------------------------------------------------------------
// Protocolo XML (V6): nombres de comando verificados.
// ---------------------------------------------------------------------

/// Timeout corto del drenaje de logs XML (Penumbra
/// xml/protocol.rs flush_usb_logs: 10 ms).
pub const XF_FLUSH_TIMEOUT: Duration = Duration::from_millis(10);

/// La DA manda este comando cuando está lista para recibir órdenes.
pub const XML_CMD_START: &str = "CMD:START";
/// La DA manda este comando al terminar una orden.
pub const XML_CMD_END: &str = "CMD:END";
/// Leer una partición (ejemplo verificado en penumbra).
pub const XML_CMD_READ_PARTITION: &str = "CMD:READ-PARTITION";
/// Cargar la DA2 (véase boot_to_da2() para el flujo verificado).
pub const XML_CMD_BOOT_TO: &str = "CMD:BOOT-TO";
/// Parámetros de ejecución (XML verificado en mtkclient).
pub const XML_CMD_SET_RUNTIME_PARAMETER: &str = "CMD:SET-RUNTIME-PARAMETER";
/// La DA pide bajar un fichero (el host manda los datos).
pub const XML_CMD_DOWNLOAD_FILE: &str = "CMD:DOWNLOAD-FILE";
/// La DA pide subir un fichero (el equipo manda los datos).
pub const XML_CMD_UPLOAD_FILE: &str = "CMD:UPLOAD-FILE";
/// La DA entra en modo de informe de progreso.
pub const XML_CMD_PROGRESS_REPORT: &str = "CMD:PROGRESS-REPORT";
/// El host declara qué comandos sabe atender (setup de la DA1).
/// Verificado en mtkclient (xml_cmd.py) y Penumbra (xml/cmd.rs).
pub const XML_CMD_HOST_SUPPORTED_COMMANDS: &str = "CMD:HOST-SUPPORTED-COMMANDS";
/// El host se identifica ante la DA (setup de la DA1).
pub const XML_CMD_SET_HOST_INFO: &str = "CMD:SET-HOST-INFO";
/// Aviso a la DA de que inicialice el hardware (setup de la DA1).
pub const XML_CMD_NOTIFY_INIT_HW: &str = "CMD:NOTIFY-INIT-HW";
/// Comando XML: pide la información del hardware (storage,
/// tamaños). Verificado en mtkclient (xml_lib.py get_hw_info,
/// xml_cmd.py cmd_get_hw_info): CMD:GET-HW-INFO con
/// <target_file>MEM://0x7fe83c138700:0x200000</target_file>.
pub const XML_CMD_GET_HW_INFO: &str = "CMD:GET-HW-INFO";
/// Comando XML de acuse de las extensiones (Penumbra
/// `xml/exts.rs`, `ExtAck`): el nombre se deduce del derive
/// XmlCommand (CamelCase a UPPER-KEBAB-CASE con prefijo
/// CMD:), NO se ha visto en el cable: comprobar en la primera
/// prueba con hardware, como CMD:EXT-SEJ.
pub const XML_CMD_EXT_ACK: &str = "CMD:EXT-ACK";
/// Comando XML del contexto de la DA (Penumbra `xml/exts.rs`,
/// `ExtDaCtx`): mismo caveat que CMD:EXT-ACK (nombre deducido
/// del derive, no visto en el cable).
pub const XML_CMD_EXT_DA_CTX: &str = "CMD:EXT-DA-CTX";
/// Comando XML de la extensión SEJ AES (Penumbra
/// `xml/exts.rs`, `ExtSej`): el nombre CMD:EXT-SEJ se deduce
/// del patrón de nombres del derive (BOOT-TO, SET-RUNTIME-
/// PARAMETER, ...), NO se ha visto en el cable: es lo primero
/// que hay que comprobar en la primera prueba con hardware.
/// La extensión XML NO tiene campos `legacy` ni `xor`: por
/// XML solo llega el HwV4 (anti_clone + init no-legacy).
pub const XML_CMD_EXT_SEJ: &str = "CMD:EXT-SEJ";
/// Escribir una partición por nombre (Penumbra
/// `xml/flash.rs`, `write_partition`).
pub const XML_CMD_WRITE_PARTITION: &str = "CMD:WRITE-PARTITION";
/// La DA pide una operación del sistema de ficheros durante
/// una escritura (Penumbra `xml/flash.rs`,
/// `process_file_sys_op`).
pub const XML_CMD_FILE_SYSTEM_OP: &str = "CMD:FILE-SYS-OPERATION";

/// Capacidades que declara el host (mismo texto en mtkclient y
/// Penumbra, versión 1.0).
pub const XML_HOST_CAPABILITY: &str =
    "CMD:DOWNLOAD-FILE^1@CMD:FILE-SYS-OPERATION^1@CMD:PROGRESS-REPORT^1@CMD:UPLOAD-FILE^1@";

/// Escapa un texto para meterlo en un XML (argumento de comando).
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// ACK de la DA XML: el string "OK\0\0" (4 bytes) como payload
/// de un paquete con cabecera. mtkclient (xml_lib.py ack y
/// xsend) manda "OK" + NUL del string + NUL del length: 4 bytes
/// en el cable. Penumbra (xml/protocol.rs ack) manda solo
/// "OK\0" (3 bytes); aquí se sigue a mtkclient.
const XML_ACK: &str = "OK\0\0";

/// Construye un documento de comando XML con prólogo y NUL
/// final (Penumbra create_cmd y mtkclient create_cmd): el NUL
/// cuenta en la longitud de la cabecera. `arg` es el contenido
/// de <arg>...</arg>; None no pone sección <arg>. `extra` es
/// una sección más tras </arg> (p. ej. <adv>...</adv> de
/// SET-RUNTIME-PARAMETER).
fn xml_document(version: &str, command: &str, arg: Option<&str>, extra: Option<&str>) -> String {
    let mut doc = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><da><version>{version}</version><command>{command}</command>"
    );
    if let Some(body) = arg {
        doc.push_str(&format!("<arg>{body}</arg>"));
    }
    if let Some(section) = extra {
        doc.push_str(section);
    }
    doc.push_str("</da>\0");
    doc
}

/// Extrae el tamaño de un "OK@0x<size>" (hex con prefijo 0x).
/// La DA lo manda así tras CMD:UPLOAD-FILE (mtkclient
/// download_raw y Penumbra process_upload_data).
fn parse_ok_size(packet: &str) -> Result<u64, ChannelError> {
    let trimmed = packet.trim_end_matches('\0').trim();
    let hex = trimmed
        .strip_prefix("OK@0x")
        .ok_or_else(|| ChannelError::Protocol(format!("expected OK@0x<size>, got: {packet}")))?;
    u64::from_str_radix(hex, 16)
        .map_err(|_| ChannelError::Protocol(format!("bad OK@0x<size> value: {packet}")))
}

/// Extrae <packet_length>0x...</packet_length> (hex) de un
/// CMD:DOWNLOAD-FILE. None si no viene o no se entiende: el
/// que llama usa un valor por defecto.
fn parse_packet_length(packet: &str) -> Option<usize> {
    let start = packet.find("<packet_length>")? + "<packet_length>".len();
    let end = packet[start..].find("</packet_length>")? + start;
    let text = packet[start..end].trim();
    let hex = text.strip_prefix("0x").unwrap_or(text);
    usize::from_str_radix(hex, 16).ok()
}

/// Extrae el texto de <tag>...</tag> de un XML. None si el
/// tag no está. No es un parser XML completo: vale para las
/// respuestas planas de la DA (da_hw_info), no para XML
/// anidado con el mismo tag repetido.
fn xml_tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim())
}

/// Parsea un número hex con o sin prefijo "0x". None si está
/// vacío o no es hex: los campos que faltan en la respuesta
/// de la DA se dejan como None, no tumban la consulta entera.
fn parse_hex_u64(text: &str) -> Option<u64> {
    let text = text.trim();
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if text.is_empty() {
        return None;
    }
    u64::from_str_radix(text, 16).ok()
}

/// Parsea el XML de <da_hw_info> que devuelve GET-HW-INFO
/// (mtkclient xml_lib.py get_hw_info y su docstring de ejemplo).
/// <storage> manda (UFS, EMMC o NAND); los campos numéricos son
/// hex y se escriben "lua" en UFS (lua0_size, lua1_size,
/// lua2_size), no "lu". Un campo que falte o no sea hex se deja
/// en None; solo un <storage> ausente o desconocido es error.
fn parse_hw_info_xml(xml: &str) -> Result<FlashInfo, ChannelError> {
    let storage = xml_tag_text(xml, "storage").ok_or_else(|| {
        ChannelError::Protocol("GET-HW-INFO reply has no <storage> field".to_string())
    })?;
    let mut info = FlashInfo::unknown();
    match storage {
        "UFS" => {
            info.kind = FlashKind::Ufs;
            info.block_size_bytes = xml_tag_text(xml, "block_size").and_then(parse_hex_u64);
            info.total_size_bytes = xml_tag_text(xml, "lua2_size").and_then(parse_hex_u64);
            info.boot1_size_bytes = xml_tag_text(xml, "lua0_size").and_then(parse_hex_u64);
            info.boot2_size_bytes = xml_tag_text(xml, "lua1_size").and_then(parse_hex_u64);
        }
        "EMMC" => {
            info.kind = FlashKind::Emmc;
            info.block_size_bytes = xml_tag_text(xml, "block_size").and_then(parse_hex_u64);
            info.total_size_bytes = xml_tag_text(xml, "user_size").and_then(parse_hex_u64);
            info.boot1_size_bytes = xml_tag_text(xml, "boot1_size").and_then(parse_hex_u64);
            info.boot2_size_bytes = xml_tag_text(xml, "boot2_size").and_then(parse_hex_u64);
            info.rpmb_size_bytes = xml_tag_text(xml, "rpmb_size").and_then(parse_hex_u64);
        }
        "NAND" => {
            info.kind = FlashKind::Nand;
            info.block_size_bytes = xml_tag_text(xml, "block_size").and_then(parse_hex_u64);
            info.total_size_bytes = xml_tag_text(xml, "total_size").and_then(parse_hex_u64);
        }
        other => {
            return Err(ChannelError::Protocol(format!(
                "unknown storage type in GET-HW-INFO reply: {other}"
            )))
        }
    }
    Ok(info)
}

/// Sesión del DA XML (V6, "chimaera").
///
/// Misma cabecera de 12 bytes que XFlash; los comandos son XML
/// (mtkclient xmlflash/xml_lib.py y Penumbra xml/protocol.rs).
/// Flujo:
///   1. La DA manda CMD:START cuando está lista; el host lo
///      confirma con OK (wait_start()).
///   2. El host manda el XML del comando; la DA contesta OK\0
///      o ERR\0 (send_command()).
///   3. Intercambio de datos (CMD:DOWNLOAD-FILE / UPLOAD-FILE)
///      con el bucle por tamaño verificado (véase
///      read_partition_to_writer y boot_to_da2).
///   4. La DA manda CMD:END, el host lo confirma con OK y la DA
///      manda otro CMD:START (finish_command()).
///
/// Los comandos XML llevan prólogo `<?xml ...?>` y NUL final
/// (Penumbra create_cmd y mtkclient create_cmd + docstrings).
/// Los paquetes de tipo mensaje (logs de la DA) se descartan al
/// leer, como en XFlash.
pub struct XmlSession {
    channel: MtkChannel,
    /// Cabecera de flujo (12 bytes) que quedó aparcada por
    /// flush_usb_logs(): la siguiente lectura la usa en vez de
    /// leer una cabecera nueva del canal (Penumbra pierde ese
    /// header: su único call site lo ignora; aquí se guarda).
    pending_header: Option<[u8; XF_HEADER_SIZE]>,
    /// Información del storage, si get_hw_info() ya se llamó
    /// con éxito. write_partition la usa como límite cuando
    /// se conoce: ninguna escritura puede pasar del tamaño
    /// total conocido.
    pub storage_info: Option<FlashInfo>,
    /// Guardia de dry-run (§13.6 punto 9): write_partition
    /// valida todo y anota la acción en el plan, sin mandar
    /// nada al equipo.
    dry_run: DryRun,
    /// La DA2 con extensiones está arrancada (una DA2
    /// parcheada con los payloads de extensión, p. ej.
    /// `da_xml.bin`). Sin ella no existe ninguna extensión:
    /// `sej_aes` devuelve un error claro en vez de mandar
    /// un comando que ninguna DA va a entender. Se pone a
    /// true con `boot_extensions` (que sube el binario y
    /// manda el contexto); ponerlo a mano solo vale si el
    /// que llama arrancó la DA con extensiones por su
    /// cuenta.
    extensions_booted: bool,
}

/// Rechaza una escritura mayor que el total conocido del
/// disco. `total` es None cuando get_hw_info() no se llamó
/// o no devolvió tamaño: entonces no se comprueba nada (la
/// DA resuelve el nombre y decide).
fn check_within_known_total(
    total: Option<u64>,
    name: &str,
    len: u64,
) -> Result<(), ChannelError> {
    if let Some(total) = total {
        if len > total {
            return Err(ChannelError::Protocol(format!(
                "XML write partition {name}: {len} bytes exceed known total {total} bytes"
            )));
        }
    }
    Ok(())
}

impl XmlSession {
    /// Envuelve el canal: la DA1 XML ya está escuchando.
    pub fn start(channel: MtkChannel) -> Self {
        Self {
            channel,
            pending_header: None,
            storage_info: None,
            dry_run: DryRun::new(),
            extensions_booted: false,
        }
    }

    /// Devuelve el canal bulk, para seguir con otra sesión.
    pub fn into_channel(self) -> MtkChannel {
        self.channel
    }

    /// Activa o desactiva el dry-run (§13.6 punto 9), listo
    /// para el primer camino de escritura XML: con el dry-run
    /// activo, ese método validará todo y anotará la acción
    /// en el plan, sin mandar nada al equipo. Desactivarlo es
    /// la confirmación explícita del que llama (§13.4).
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

    /// Manda un paquete XML: cabecera de 12 bytes + el XML.
    pub fn send_packet(&mut self, xml: &str) -> Result<(), ChannelError> {
        self.send_packet_bytes(xml.as_bytes())
    }

    /// Manda un paquete de bytes crudos (datos binarios, no XML).
    pub fn send_packet_bytes(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        let header = xflash_header(XF_TYPE_PROTOCOL_FLOW, data.len() as u32);
        let mut packet = Vec::with_capacity(XF_HEADER_SIZE + data.len());
        packet.extend_from_slice(&header);
        packet.extend_from_slice(data);
        self.channel.write(&packet)
    }

    /// Lee un paquete XML y devuelve su payload como bytes
    /// crudos. Los paquetes de tipo mensaje (logs de la DA) se
    /// descartan y se sigue leyendo hasta uno de flujo
    /// (mtkclient xread y Penumbra read_next_flow_header).
    pub fn read_packet_bytes_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Vec<u8>, ChannelError> {
        for _ in 0..100 {
            // Cabecera aparcada por flush_usb_logs(), si la hay:
            // se usa en vez de leer una nueva del canal.
            let header = match self.pending_header.take() {
                Some(header) => header,
                None => {
                    let header = self.channel.read_exact_timeout(XF_HEADER_SIZE, timeout)?;
                    match header.try_into() {
                        Ok(header) => header,
                        Err(_) => {
                            return Err(ChannelError::Protocol(
                                "XML DA header read returned wrong length".to_string(),
                            ))
                        }
                    }
                }
            };
            let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            if magic != XF_MAGIC {
                return Err(ChannelError::Protocol(format!(
                    "bad XML DA magic 0x{magic:08x} (expected 0x{XF_MAGIC:08x})"
                )));
            }
            let data_type = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            let length =
                u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
            if length > XF_MAX_PACKET {
                return Err(ChannelError::Protocol(format!(
                    "XML DA packet too large: {length} bytes"
                )));
            }
            if data_type == XF_TYPE_MESSAGE {
                // Log de la DA: cabecera de 16 bytes (4 de
                // prioridad) y el campo de longitud los incluye.
                if length < 4 {
                    return Err(ChannelError::Protocol(
                        "XML DA log message too short".to_string(),
                    ));
                }
                let _priority = self.channel.read_exact_timeout(4, timeout)?;
                let _message = self.channel.read_exact_timeout(length - 4, timeout)?;
                continue;
            }
            if data_type != XF_TYPE_PROTOCOL_FLOW {
                return Err(ChannelError::Protocol(format!(
                    "unknown XML DA data type: {data_type}"
                )));
            }
            return self.channel.read_exact_timeout(length, timeout);
        }
        Err(ChannelError::Protocol(
            "XML DA read: too many log messages without a flow packet".to_string(),
        ))
    }

    /// Lee un paquete XML y devuelve su payload como texto
    /// (con los NULs finales quitados).
    pub fn read_packet_timeout(&mut self, timeout: Duration) -> Result<String, ChannelError> {
        let payload = self.read_packet_bytes_timeout(timeout)?;
        let text = String::from_utf8_lossy(&payload).into_owned();
        Ok(text.trim_end_matches('\0').to_string())
    }

    /// Lee un paquete XML con el timeout de comando.
    pub fn read_packet(&mut self) -> Result<String, ChannelError> {
        self.read_packet_timeout(DA_CMD_TIMEOUT)
    }

    /// Drena los logs (paquetes Message) que la DA tenga
    /// pendientes, estilo Penumbra xml/protocol.rs
    /// flush_usb_logs: lee cabeceras con un timeout corto
    /// (10 ms) y descarta los paquetes de mensaje; si llega una
    /// cabecera de flujo, se aparca en pending_header para que
    /// la siguiente lectura la use (Penumbra pierde ese header:
    /// su único call site lo ignora). Devuelve cuántos mensajes
    /// se drenaron. No hay timeout que restaurar: MtkChannel
    /// recibe el timeout por llamada, no guarda ninguno
    /// persistente, así que no hay estado que devolver.
    pub fn flush_usb_logs(&mut self) -> usize {
        let mut drained = 0usize;
        for _ in 0..100 {
            if self.pending_header.is_some() {
                break;
            }
            let header = match self
                .channel
                .read_exact_timeout(XF_HEADER_SIZE, XF_FLUSH_TIMEOUT)
            {
                Ok(header) => header,
                Err(_) => break,
            };
            let header: [u8; XF_HEADER_SIZE] = match header.try_into() {
                Ok(header) => header,
                Err(_) => break,
            };
            let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            if magic != XF_MAGIC {
                // Cabecera corrupta: se aparca y que la lectura
                // siguiente la rechace con su error habitual.
                self.pending_header = Some(header);
                break;
            }
            let data_type = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            let length =
                u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
            if length > XF_MAX_PACKET {
                self.pending_header = Some(header);
                break;
            }
            if data_type == XF_TYPE_MESSAGE {
                if length < 4 {
                    break;
                }
                let _priority = match self.channel.read_exact_timeout(4, XF_FLUSH_TIMEOUT) {
                    Ok(priority) => priority,
                    Err(_) => break,
                };
                let _message = match self
                    .channel
                    .read_exact_timeout(length - 4, XF_FLUSH_TIMEOUT)
                {
                    Ok(message) => message,
                    Err(_) => break,
                };
                drained += 1;
                continue;
            }
            // Cabecera de flujo: se aparca para la siguiente
            // lectura y se para el drenaje.
            self.pending_header = Some(header);
            break;
        }
        drained
    }

    /// Espera a que la DA mande CMD:START (está lista para
    /// recibir órdenes) y lo confirma con OK. Se traga paquetes
    /// sueltos que lleguen antes (hasta 30). El ACK del START
    /// lo hacen mtkclient (get_command_result) y Penumbra
    /// (lifetime_ack).
    pub fn wait_start(&mut self) -> Result<(), ChannelError> {
        for _ in 0..30 {
            let packet = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
            if packet.contains(XML_CMD_START) {
                return self.send_packet(XML_ACK);
            }
        }
        Err(ChannelError::Protocol(
            "XML DA did not send CMD:START".to_string(),
        ))
    }

    /// Lee un ACK: el payload tiene que empezar por "OK".
    /// Un "ERR" es un error claro de la DA.
    pub fn read_ack(&mut self) -> Result<(), ChannelError> {
        let packet = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        if packet.starts_with("OK") {
            Ok(())
        } else if packet.starts_with("ERR") {
            Err(ChannelError::Protocol(format!("XML DA error: {packet}")))
        } else {
            Err(ChannelError::Protocol(format!(
                "expected XML DA ACK (OK), got: {packet}"
            )))
        }
    }

    /// Manda un comando XML y espera su ACK (OK\0). No espera
    /// el CMD:START antes de mandar: mtkclient (send_command)
    /// manda directo y el START ya lo consumió el wait_start()
    /// previo o el finish_command() del comando anterior.
    /// Penumbra sí hace un lifetime_ack(CMD:START) previo;
    /// aquí se sigue a mtkclient.
    pub fn send_command(&mut self, xml: &str) -> Result<(), ChannelError> {
        self.send_packet(xml)?;
        self.read_ack()
    }

    /// Espera el fin de un comando: CMD:END (se confirma con
    /// OK, como mtkclient y Penumbra) y luego otro CMD:START.
    /// Los informes de progreso (CMD:PROGRESS-REPORT,
    /// OK!PROGRESS@%, OK!EOT) y los ACKs sueltos se confirman
    /// con OK y se tragan (mtkclient get_command_result y
    /// Penumbra process_progress_report confirman cada paquete).
    pub fn finish_command(&mut self) -> Result<(), ChannelError> {
        for _ in 0..100 {
            let packet = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
            if packet.contains(XML_CMD_END) {
                self.send_packet(XML_ACK)?;
                return self.wait_start();
            }
            if packet.contains(XML_CMD_PROGRESS_REPORT) || packet.starts_with("OK") {
                self.send_packet(XML_ACK)?;
                continue;
            }
            return Err(ChannelError::Protocol(format!(
                "unexpected packet during XML command: {packet}"
            )));
        }
        Err(ChannelError::Protocol(
            "XML command did not finish (no CMD:END)".to_string(),
        ))
    }

    /// Manda CMD:SET-RUNTIME-PARAMETER (versión 1.1) con los
    /// valores verificados en mtkclient (xml_cmd.py) y Penumbra
    /// (xml/cmd.rs): checksum NONE, batería AUTO-DETECT, log INFO
    /// por UART, initialize_dram YES y prólogo XML con NUL final.
    /// system_os es WINDOWS: Penumbra lo elige por plataforma y
    /// esta herramienta es solo para Windows (el LINUX de
    /// mtkclient es el valor del host Linux).
    pub fn set_runtime_parameter(&mut self) -> Result<(), ChannelError> {
        let xml = xml_document(
            "1.1",
            XML_CMD_SET_RUNTIME_PARAMETER,
            Some("<checksum_level>NONE</checksum_level><battery_exist>AUTO-DETECT</battery_exist><da_log_level>INFO</da_log_level><log_channel>UART</log_channel><system_os>WINDOWS</system_os>"),
            Some("<adv><initialize_dram>YES</initialize_dram></adv>"),
        );
        self.send_command(&xml)?;
        self.finish_command()
    }

    /// Manda CMD:HOST-SUPPORTED-COMMANDS (versión 1.0) con la
    /// lista de capacidades verificada en mtkclient (xml_cmd.py)
    /// y Penumbra (xml/cmd.rs). Un error ERR!UNSUPPORTED
    /// significa que la DA no lo soporta: el que llama puede
    /// ignorarlo (mtkclient ignora el resultado y Penumbra hace
    /// .ok()).
    pub fn host_supported_commands(&mut self) -> Result<(), ChannelError> {
        let xml = xml_document(
            "1.0",
            XML_CMD_HOST_SUPPORTED_COMMANDS,
            Some(&format!(
                "<host_capability>{XML_HOST_CAPABILITY}</host_capability>"
            )),
            None,
        );
        self.send_command(&xml)?;
        self.finish_command()
    }

    /// Manda CMD:SET-HOST-INFO (versión 1.0) con la cadena que
    /// se pase (mtkclient usa por defecto la fecha y hora
    /// "%Y%m%dT%H%M%S"; Penumbra manda "Penumbra v{versión}").
    pub fn set_host_info(&mut self, info: &str) -> Result<(), ChannelError> {
        let xml = xml_document(
            "1.0",
            XML_CMD_SET_HOST_INFO,
            Some(&format!("<info>{}</info>", xml_escape(info))),
            None,
        );
        self.send_command(&xml)?;
        self.finish_command()
    }

    /// Manda CMD:NOTIFY-INIT-HW (versión 1.0, sin argumentos),
    /// para que la DA inicialice el hardware (DRAM). Verificado
    /// en mtkclient (xml_cmd.py) y Penumbra (xml/cmd.rs).
    pub fn notify_init_hw(&mut self) -> Result<(), ChannelError> {
        let xml = xml_document("1.0", XML_CMD_NOTIFY_INIT_HW, None, None);
        self.send_command(&xml)?;
        self.finish_command()
    }

    /// Setup de la DA1 XML tras el jump_da, en el orden de
    /// mtkclient (upload_da1: setup_env, setup_hw_init,
    /// setup_host_info): SetRuntimeParameter, HostSupported-
    /// Commands (si la DA no lo soporta se sigue igual),
    /// NotifyInitHw y SetHostInfo. Penumbra hace SetHostInfo
    /// antes que NotifyInitHw; el orden no debería importar
    /// (son comandos independientes) y aquí manda mtkclient.
    /// Hay que llamarlo después de wait_start(). El SLA no se
    /// hace aquí (véase el TODO del módulo).
    pub fn setup_da1(&mut self, host_info: &str) -> Result<(), ChannelError> {
        self.set_runtime_parameter()?;
        // Las DA viejas no conocen este comando: se tolera.
        let _ = self.host_supported_commands();
        self.notify_init_hw()?;
        self.set_host_info(host_info)
    }

    /// Lee una partición entera (CMD:READ-PARTITION, formato
    /// verificado en penumbra). La DA responde con
    /// CMD:UPLOAD-FILE y luego sube los datos.
    pub fn read_partition(&mut self, partition: &str) -> Result<Vec<u8>, ChannelError> {
        let mut out = Vec::new();
        self.read_partition_to_writer(partition, &mut out)?;
        Ok(out)
    }

    /// Lee una partición volcando los datos en el writer.
    /// Flujo verificado en mtkclient (download_raw) y Penumbra
    /// (process_upload_data): tras el comando, la DA manda
    /// CMD:UPLOAD-FILE (se confirma con OK), luego "OK@0x<size>"
    /// en hex (se confirma con OK), luego "OK" (se confirma con
    /// OK), y después vienen los datos en paquetes binarios
    /// crudos hasta completar `size`. Por paquete: se vuelca,
    /// se confirma con OK, la DA contesta OK y se confirma con
    /// OK. Al final, CMD:END y vuelta a START (finish_command).
    /// Los datos se leen como bytes, no como texto: una
    /// partición binaria no es UTF-8 válido y el from_utf8_lossy
    /// anterior la corrompía.
    pub fn read_partition_to_writer(
        &mut self,
        partition: &str,
        writer: &mut dyn Write,
    ) -> Result<u64, ChannelError> {
        // Drenar los logs pendientes antes de la transferencia
        // (Penumbra flush_usb_logs): un log suelto no debe
        // leerse como respuesta del comando.
        let _drained = self.flush_usb_logs();
        let xml = xml_document(
            "1.0",
            XML_CMD_READ_PARTITION,
            Some(&format!(
                "<partition>{}</partition><target_file>{}.bin</target_file>",
                xml_escape(partition),
                xml_escape(partition),
            )),
            None,
        );
        self.send_command(&xml)?;
        self.download_file_to_writer(writer)
    }

    /// Descarga el fichero que la DA sube tras un comando
    /// (CMD:UPLOAD-FILE) y lo vuelca en el writer. Es el flujo
    /// del doc de read_partition_to_writer (mtkclient
    /// download_raw, Penumbra process_upload_data), extraído
    /// para compartirlo con get_hw_info: la única diferencia
    /// es que GET-HW-INFO no espera ACK tras mandar el comando.
    fn download_file_to_writer(&mut self, writer: &mut dyn Write) -> Result<u64, ChannelError> {
        // La DA responde con CMD:UPLOAD-FILE (packet_length e
        // info): se confirma con OK.
        let upload = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        if !upload.contains(XML_CMD_UPLOAD_FILE) {
            return Err(ChannelError::Protocol(format!(
                "expected {XML_CMD_UPLOAD_FILE}, got: {upload}"
            )));
        }
        self.send_packet(XML_ACK)?;
        // Tamaño en hex ("OK@0x<size>"): se confirma con OK.
        let size_packet = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        let size = parse_ok_size(&size_packet)?;
        self.send_packet(XML_ACK)?;
        // La DA confirma con "OK": se confirma con OK.
        self.read_ack()?;
        self.send_packet(XML_ACK)?;
        let mut total: u64 = 0;
        while total < size {
            let chunk = self.read_packet_bytes_timeout(DA_PACKET_TIMEOUT)?;
            if chunk.is_empty() {
                return Err(ChannelError::Protocol(
                    "XML DA upload returned an empty data packet".to_string(),
                ));
            }
            let take = ((size - total) as usize).min(chunk.len());
            writer
                .write_all(&chunk[..take])
                .map_err(|e| ChannelError::Protocol(format!("write failed: {e}")))?;
            total += take as u64;
            self.send_packet(XML_ACK)?;
            self.read_ack()?;
            self.send_packet(XML_ACK)?;
        }
        self.finish_command()?;
        Ok(total)
    }

    /// Pide la información del hardware (CMD:GET-HW-INFO,
    /// punto 7 de la §13.6). Flujo verificado en mtkclient
    /// (xml_lib.py get_hw_info, xml_cmd.py cmd_get_hw_info):
    /// se manda el comando SIN esperar ACK (noack=True: la DA
    /// contesta directamente con CMD:UPLOAD-FILE), se descarga
    /// el XML de <da_hw_info> y se parsea a FlashInfo, que se
    /// guarda en storage_info. El target_file es el buffer de
    /// la DA (MEM://0x7fe83c138700:0x200000, los valores por
    /// defecto de mtkclient). Es una consulta de la DA2: hay
    /// que llamarla tras boot_to_da2 (y setup_da1).
    pub fn get_hw_info(&mut self) -> Result<FlashInfo, ChannelError> {
        let _drained = self.flush_usb_logs();
        let xml = xml_document(
            "1.0",
            XML_CMD_GET_HW_INFO,
            Some("<target_file>MEM://0x7fe83c138700:0x200000</target_file>"),
            None,
        );
        // Sin ACK tras el comando (noack de mtkclient).
        self.send_packet(&xml)?;
        let mut out = Vec::new();
        self.download_file_to_writer(&mut out)?;
        let text = String::from_utf8_lossy(&out).into_owned();
        let info = parse_hw_info_xml(&text)?;
        self.storage_info = Some(info);
        Ok(info)
    }

    /// Carga la DA2 (CMD:BOOT-TO). Los argumentos XML los pasa
    /// el que llama tal cual; para el flujo verificado véase
    /// boot_to_da2().
    pub fn boot_to(&mut self, args_xml: &str) -> Result<(), ChannelError> {
        let xml = xml_document("1.0", XML_CMD_BOOT_TO, Some(args_xml), None);
        self.send_command(&xml)?;
        self.finish_command()
    }

    /// Carga la DA2 desde la DA1 XML (CMD:BOOT-TO, versión 1.0).
    /// Flujo verificado en mtkclient (boot_to + upload) y
    /// Penumbra (boot_to + process_download_data):
    ///   1. BOOT-TO con at_address = jmp_address = address en
    ///      hex y source_file MEM://0x0:0x0 (Penumbra; mtkclient
    ///      usa su propio buffer del host como source_file).
    ///   2. La DA pide el fichero con CMD:DOWNLOAD-FILE (con
    ///      packet_length en hex): se confirma con OK.
    ///   3. Se anuncia el tamaño con OK@0x<size> en hex
    ///      (mtkclient ack_value; Penumbra usa decimal) y la DA
    ///      contesta OK.
    ///   4. Por chunk (tamaño packet_length, 0x1000 por
    ///      defecto): se manda OK@0x0, la DA contesta OK, se
    ///      mandan los datos y la DA contesta OK.
    ///   5. CMD:END y vuelta a START (finish_command).
    pub fn boot_to_da2(&mut self, da2: &[u8], address: u32) -> Result<(), ChannelError> {
        // Drenar los logs pendientes antes de la transferencia
        // (Penumbra flush_usb_logs).
        let _drained = self.flush_usb_logs();
        let args = format!(
            "<at_address>0x{address:x}</at_address><jmp_address>0x{address:x}</jmp_address><source_file>MEM://0x0:0x0</source_file>"
        );
        let xml = xml_document("1.0", XML_CMD_BOOT_TO, Some(&args), None);
        self.send_command(&xml)?;
        let download = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        if !download.contains(XML_CMD_DOWNLOAD_FILE) {
            return Err(ChannelError::Protocol(format!(
                "expected {XML_CMD_DOWNLOAD_FILE}, got: {download}"
            )));
        }
        let packet_length = parse_packet_length(&download).unwrap_or(0x1000);
        self.send_packet(XML_ACK)?;
        self.send_packet(&format!("OK@0x{:x}\0", da2.len()))?;
        self.read_ack()?;
        let mut offset = 0usize;
        while offset < da2.len() {
            let chunk_len = (da2.len() - offset).min(packet_length);
            self.send_packet("OK@0x0\0")?;
            self.read_ack()?;
            self.send_packet_bytes(&da2[offset..offset + chunk_len])?;
            self.read_ack()?;
            offset += chunk_len;
        }
        self.finish_command()
    }

    // -----------------------------------------------------------------
    // Extensiones de la DA2 (sej_aes) y escritura por nombre.
    // -----------------------------------------------------------------

    /// Marca que la DA2 con extensiones está arrancada (una
    /// DA2 parcheada con los payloads de extensión). Solo el
    /// que llama sabe si la DA que arrancó trae extensiones:
    /// ponerlo a true sin ellas haría que `sej_aes` mandara
    /// comandos que la DA no entiende.
    pub fn set_extensions_booted(&mut self, booted: bool) {
        self.extensions_booted = booted;
    }

    /// ¿Está arrancada una DA2 con extensiones?
    pub fn extensions_booted(&self) -> bool {
        self.extensions_booted
    }

    /// Envía `data` a la DA tras un CMD:DOWNLOAD-FILE: el
    /// mismo bucle de `boot_to_da2` (ACK, anuncio
    /// `OK@0x<size>`, ACK, y por chunk `OK@0x0` + ACK +
    /// datos + ACK, con `packet_length` del paquete de la DA
    /// o 0x1000 por defecto).
    fn ext_download(&mut self, data: &[u8]) -> Result<(), ChannelError> {
        let download = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
        if !download.contains(XML_CMD_DOWNLOAD_FILE) {
            return Err(ChannelError::Protocol(format!(
                "expected {XML_CMD_DOWNLOAD_FILE}, got: {download}"
            )));
        }
        let packet_length = parse_packet_length(&download).unwrap_or(0x1000);
        self.send_packet(XML_ACK)?;
        self.send_packet(&format!("OK@0x{:x}\0", data.len()))?;
        self.read_ack()?;
        let mut offset = 0usize;
        while offset < data.len() {
            let chunk_len = (data.len() - offset).min(packet_length);
            self.send_packet("OK@0x0\0")?;
            self.read_ack()?;
            self.send_packet_bytes(&data[offset..offset + chunk_len])?;
            self.read_ack()?;
            offset += chunk_len;
        }
        Ok(())
    }

    /// Ejecuta la extensión SEJ AES de la DA2 (Penumbra
    /// `xml/exts.rs`, `ExtSej`): CMD:EXT-SEJ con los campos
    /// `encrypt`, `ac` (anti_clone), `length` (hex), `cbc`,
    /// `key_id` y `key_size`; descarga de los datos, subida
    /// del resultado y CMD:END. `params.length` se fija aquí
    /// a `data.len()`: el que llama no puede pedir otra
    /// longitud que la que manda.
    ///
    /// La extensión XML NO tiene campos `legacy` ni `xor`
    /// (Penumbra `xml/exts.rs`): solo el HwV4 (anti_clone +
    /// init no-legacy) es alcanzable por XML; pedir `legacy`
    /// o `xor` es error. Los datos deben ser múltiplo de 16
    /// (bloques AES) y no vacíos.
    ///
    /// La subida reutiliza `download_file_to_writer` (el flujo
    /// UPLOAD-FILE ya verificado de este módulo, variante
    /// mtkclient `download_raw`); si la DA sube un tamaño
    /// distinto al pedido, es error.
    ///
    /// Requiere una DA2 con extensiones arrancada
    /// (`boot_extensions`): sin ella devuelve
    /// `SejExtError::ExtensionsNotBooted`. El binario de la
    /// extensión lo aporta el que llama (véase
    /// `mtk::da::extensions`).
    pub fn sej_aes(&mut self, params: SejParams, data: &[u8]) -> Result<Vec<u8>, SejExtError> {
        if !self.extensions_booted {
            return Err(SejExtError::ExtensionsNotBooted);
        }
        if params.legacy || params.xor {
            return Err(SejExtError::UnsupportedAlgo(
                "XML ExtSej has no legacy/xor fields: only HwV4 is reachable via XML".to_string(),
            ));
        }
        if data.is_empty() || data.len() % 16 != 0 {
            return Err(SejExtError::BadLength(data.len()));
        }
        if data.len() > u32::MAX as usize {
            return Err(SejExtError::BadLength(data.len()));
        }
        let mut params = params;
        params.length = data.len() as u32;
        let yes_no = |flag: bool| if flag { "yes" } else { "no" };
        let args = format!(
            "<encrypt>{}</encrypt><ac>{}</ac><length>0x{:x}</length><cbc>{}</cbc><key_id>{}</key_id><key_size>{}</key_size>",
            yes_no(params.encrypt),
            yes_no(params.anti_clone),
            params.length,
            yes_no(params.cbc),
            params.key_id,
            params.key_size,
        );
        let xml = xml_document("1.0", XML_CMD_EXT_SEJ, Some(&args), None);
        self.send_command(&xml)?;
        self.ext_download(data)?;
        let mut out = Vec::new();
        let total = self.download_file_to_writer(&mut out)?;
        if total as usize != data.len() {
            return Err(SejExtError::Channel(ChannelError::Protocol(format!(
                "XML extension upload: expected {} bytes, got {total}",
                data.len()
            ))));
        }
        Ok(out)
    }

    /// Arranca las extensiones DA (Penumbra `boot_extensions`,
    /// `xml/exts.rs`): sube el binario de la extensión (la
    /// variante ARM o ARM64, ya parcheada con su tabla de
    /// punteros) a su dirección de carga con `boot_to_da2`,
    /// pide el ExtAck y manda el contexto con CMD:EXT-DA-CTX.
    /// Al terminar, marca `extensions_booted` y `sej_aes` (y
    /// los 8 conectores de seccfg) pueden correr de verdad.
    ///
    /// Flujo (véase `mtk::da::extensions` para el
    /// detalle y lo que falta):
    ///   1. `boot_to_da2(ext.binary(), ext.load_address())`:
    ///      la extensión se sube a 0x68000000 y registra sus
    ///      comandos en la DA2.
    ///   2. CMD:EXT-ACK y descarga del fichero de respuesta
    ///      (el flujo UPLOAD-FILE ya verificado de este
    ///      módulo): su <status> tiene que ser "OK".
    ///   3. CMD:EXT-DA-CTX con sej_base, tzcc_base, ssr_base,
    ///      da2_base, da2_size, storage y usb_log, y CMD:END
    ///      (equivalente a `xmlcmd_e` de Penumbra).
    ///
    /// Un error aquí NO marca `extensions_booted`: la sesión
    /// DA2 subyacente suele seguir sirviendo para las
    /// operaciones normales de flash (Penumbra trata todos
    /// estos fallos como no fatales, "continuing without
    /// extensions"), pero el que llama decide: si el boot_to
    /// de la extensión falló a mitad de la subida, reiniciar
    /// la sesión es lo prudente. El binario lo aporta el que
    /// llama (`XmlExtension`: `da_xml.bin` de Penumbra, no
    /// incluido en esta herramienta): sin él, el error es
    /// `DaExtError::BinaryMissing` y no se manda nada.
    pub fn boot_extensions(&mut self, ext: &XmlExtension) -> Result<(), DaExtError> {
        self.boot_to_da2(ext.binary(), ext.load_address())?;
        // ExtAck: comando + descarga del fichero de respuesta.
        let ack_xml = xml_document("1.0", XML_CMD_EXT_ACK, None, None);
        self.send_command(&ack_xml)?;
        let mut out = Vec::new();
        self.download_file_to_writer(&mut out)?;
        let text = String::from_utf8_lossy(&out).into_owned();
        match xml_tag_text(&text, "status") {
            Some("OK") => {}
            _ => {
                let short: String = text.chars().take(256).collect();
                return Err(DaExtError::AckFailed(short));
            }
        }
        // ExtDaCtx: comando + CMD:END.
        let ctx_xml = xml_document("1.0", XML_CMD_EXT_DA_CTX, Some(&ext.ctx().to_args()), None);
        self.send_command(&ctx_xml)?;
        self.finish_command()?;
        self.extensions_booted = true;
        Ok(())
    }

    /// Respuesta por defecto a una operación del sistema de
    /// ficheros durante una escritura (Penumbra
    /// `FileSystemOp::default`): MKDIR, NOT-EXISTS, REMOVE-ALL
    /// y REMOVE se contestan tal cual; cualquier otra clave
    /// se lee como tamaño en hex (FileSize) y si no es hex se
    /// contesta NOT-EXISTS (Exists).
    fn file_sys_op_default(key: &str) -> String {
        match key {
            "MKDIR" | "NOT-EXISTS" | "REMOVE-ALL" | "REMOVE" => key.to_string(),
            other => match u64::from_str_radix(other.trim_start_matches("0x"), 16) {
                Ok(size) => format!("0x{size:X}"),
                Err(_) => "NOT-EXISTS".to_string(),
            },
        }
    }

    /// Escribe una partición por nombre (Penumbra
    /// `xml/flash.rs`, `write_partition`): CMD:WRITE-PARTITION
    /// con `<partition>` y `<target_file>`, y un bucle de
    /// respuestas: CMD:END (con `<result>` OK, si no error
    /// con `<message>`), CMD:PROGRESS-REPORT y ACKs sueltos
    /// (se confirman), CMD:FILE-SYS-OPERATION (se contesta
    /// `OK@<default>`) y CMD:DOWNLOAD-FILE (se mandan los
    /// datos con `ext_download`). Dry-run: valida y anota,
    /// sin mandar nada al equipo.
    pub fn write_partition(&mut self, name: &str, data: &[u8]) -> Result<(), ChannelError> {
        if name.is_empty() || name.len() > XF_MAX_PARTITION_NAME || !name.is_ascii() {
            return Err(ChannelError::Protocol(format!(
                "invalid partition name: {name:?}"
            )));
        }
        if data.is_empty() {
            return Err(ChannelError::Protocol(
                "XML write partition: empty data".to_string(),
            ));
        }
        // Límite del storage conocido (ver el campo
        // storage_info): ninguna escritura puede pasar del
        // tamaño total del disco. Solo cuando get_hw_info()
        // ya se llamó con éxito; si el total no se conoce,
        // la DA resuelve el nombre y decide. Va antes del
        // dry-run para que el dry-run también lo valide.
        check_within_known_total(
            self.storage_info
                .as_ref()
                .and_then(|info| info.total_size_bytes),
            name,
            data.len() as u64,
        )?;
        if self.dry_run.is_enabled() {
            self.dry_run
                .record("xml write_partition", name.to_string(), data.len() as u64);
            return Ok(());
        }
        let xml = xml_document(
            "1.0",
            XML_CMD_WRITE_PARTITION,
            Some(&format!(
                "<partition>{}</partition><target_file>{}.bin</target_file>",
                xml_escape(name),
                xml_escape(name),
            )),
            None,
        );
        self.send_command(&xml)?;
        for _ in 0..100 {
            let packet = self.read_packet_timeout(DA_CMD_TIMEOUT)?;
            if packet.contains(XML_CMD_END) {
                match xml_tag_text(&packet, "result") {
                    Some("OK") => {
                        self.send_packet(XML_ACK)?;
                        return self.wait_start();
                    }
                    _ => {
                        let message = xml_tag_text(&packet, "message").unwrap_or("");
                        return Err(ChannelError::Protocol(format!(
                            "XML write partition {name} failed: {message}"
                        )));
                    }
                }
            }
            if packet.contains(XML_CMD_PROGRESS_REPORT) || packet.starts_with("OK") {
                self.send_packet(XML_ACK)?;
                continue;
            }
            if packet.contains(XML_CMD_FILE_SYSTEM_OP) {
                let key = xml_tag_text(&packet, "key").unwrap_or("");
                self.send_packet(XML_ACK)?;
                let reply = Self::file_sys_op_default(key);
                self.send_packet(&format!("OK@{reply}\0"))?;
                continue;
            }
            if packet.contains(XML_CMD_DOWNLOAD_FILE) {
                self.ext_download(data)?;
                continue;
            }
            return Err(ChannelError::Protocol(format!(
                "unexpected packet during XML write partition: {packet}"
            )));
        }
        Err(ChannelError::Protocol(
            "XML write partition did not finish (no CMD:END)".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_within_known_total() {
        assert!(check_within_known_total(None, "boot", 1).is_ok());
        assert!(check_within_known_total(Some(100), "boot", 100).is_ok());
        assert!(check_within_known_total(Some(100), "boot", 101).is_err());
        assert!(check_within_known_total(Some(0), "boot", 1).is_err());
    }
}
