// syslog.rs — log en vivo del iPhone por `idevicesyslog`.
//
// Este módulo solo PARSEA líneas y construye argumentos: no
// toca USB ni lanza procesos (eso es cli.rs, mismo patrón que
// diagnostics.rs). El log en vivo está en cli.rs
// (stream_syslog): el proceso corre hasta que el usuario lo
// para (Stop en la GUI, Ctrl-C en consola) o se desconecta
// el equipo.
//
// Fuentes verificadas contra el código de libimobiledevice
// (rama 1.4.0, tools/idevicesyslog.c), no contra el estudio
// web:
// - Uso: `idevicesyslog [OPTIONS]`; vuelca el syslog del
//   equipo a stdout, línea a línea, hasta que se mata el
//   proceso. `-u UDID` elige el equipo; `-p PROCESO` solo
//   mensajes de ese proceso (varios separados por `|`,
//   un número se trata como PID); `-e PROCESO` lo mismo
//   excluyendo; `-q` excluye la lista de procesos ruidosos
//   habituales (SpringBoard, CommCenter, kernel, ...).
// - Formato de cada línea: `Mmm dd HH:MM:SS <equipo>
//   <proceso>[<pid>] <Nivel>: <mensaje>` (la marca de
//   tiempo ocupa 16 caracteres: los espacios están en las
//   posiciones 3, 6 y 15). Niveles: `<Notice>:`,
//   `<Error>:`, `<Warning>:`, `<Debug>:`; lo demás no
//   lleva nivel. Las líneas de menos de 16 caracteres se
//   imprimen tal cual.
// - El CLI colorea la salida (cprintf): por el pipe
//   pueden llegar secuencias ANSI, así que el parseo las
//   quita antes de mirar la línea.
// - El filtro `-p` compara por prefijo del nombre de
//   proceso (strncmp con la longitud del nombre): en la
//   práctica se pasa el nombre exacto del proceso.

/// Nivel de una línea de syslog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyslogLevel {
    /// `<Notice>:`.
    Notice,
    /// `<Error>:`.
    Error,
    /// `<Warning>:`.
    Warning,
    /// `<Debug>:`.
    Debug,
    /// Sin nivel reconocido (o línea sin el formato
    /// completo).
    #[default]
    Other,
}

impl SyslogLevel {
    /// Etiqueta corta para mostrar.
    pub fn label(self) -> &'static str {
        match self {
            SyslogLevel::Notice => "Notice",
            SyslogLevel::Error => "Error",
            SyslogLevel::Warning => "Warning",
            SyslogLevel::Debug => "Debug",
            SyslogLevel::Other => "otro",
        }
    }
}

/// Una línea del log en vivo, ya parseada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyslogLine {
    /// Línea original (sin códigos ANSI).
    pub raw: String,
    /// Marca de tiempo (`Dec 10 10:40:00`), si la línea
    /// trae el formato completo.
    pub timestamp: Option<String>,
    /// Nombre del equipo, si la línea trae el formato
    /// completo.
    pub device: Option<String>,
    /// Nombre del proceso, si la línea trae el formato
    /// completo.
    pub process: Option<String>,
    /// PID del proceso, si la línea trae el formato
    /// completo.
    pub pid: Option<u32>,
    /// Nivel del mensaje.
    pub level: SyslogLevel,
    /// Mensaje (sin la cabecera de fecha, equipo, proceso
    /// ni nivel).
    pub message: String,
}

/// Filtro del log en vivo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyslogFilter {
    /// Solo mensajes de estos procesos (`-p`): un nombre
    /// o varios separados por `|` (un número se trata como
    /// PID). None = todos los procesos.
    pub process: Option<String>,
    /// Excluir mensajes de estos procesos (`-e`): mismo
    /// formato que `process`. None = no excluir nada.
    /// No se puede usar junto con `process`.
    pub exclude: Option<String>,
    /// Excluir los procesos ruidosos habituales (`-q`:
    /// SpringBoard, CommCenter, kernel, ...).
    pub quiet: bool,
    /// Filtro de texto en el cliente: solo se muestran las
    /// líneas que contienen este texto (subcadena, sin
    /// distinguir mayúsculas). None = sin filtro de texto.
    /// No es una opción del CLI: lo aplica el tool al
    /// recibir cada línea.
    pub text: Option<String>,
}

impl SyslogFilter {
    /// Comprueba que el filtro es válido: proceso y
    /// exclusión no se pueden usar a la vez, y los
    /// textos no pueden ser vacíos.
    pub fn validate(&self) -> Result<(), String> {
        if self.process.is_some() && self.exclude.is_some() {
            return Err(
                "el filtro por proceso (-p) y la exclusión (-e) no se pueden usar a la vez"
                    .to_string(),
            );
        }
        if let Some(process) = &self.process {
            if process.trim().is_empty() {
                return Err("el filtro por proceso no puede ser vacío".to_string());
            }
        }
        if let Some(exclude) = &self.exclude {
            if exclude.trim().is_empty() {
                return Err("la exclusión de proceso no puede ser vacía".to_string());
            }
        }
        if let Some(text) = &self.text {
            if text.trim().is_empty() {
                return Err("el filtro de texto no puede ser vacío".to_string());
            }
        }
        Ok(())
    }
}

/// Argumentos de `idevicesyslog` con el UDID delante (si
/// lo hay): `-u UDID [-p PROCESO | -e PROCESO] [-q]`,
/// misma convención que device_info en cli.rs. El filtro
/// de texto no va en los argumentos: lo aplica el tool.
pub fn syslog_args(udid: Option<&str>, filter: &SyslogFilter) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if let Some(udid) = udid {
        if !udid.is_empty() {
            args.push("-u".to_string());
            args.push(udid.to_string());
        }
    }
    if let Some(process) = &filter.process {
        args.push("-p".to_string());
        args.push(process.clone());
    } else if let Some(exclude) = &filter.exclude {
        args.push("-e".to_string());
        args.push(exclude.clone());
    }
    if filter.quiet {
        args.push("-q".to_string());
    }
    args
}

/// Quita las secuencias de escape ANSI (`ESC[...m` y otras
/// CSI) de una línea: el CLI colorea la salida y por el
/// pipe pueden llegar los códigos. Sin códigos, la línea
/// sale igual.
pub fn strip_ansi(line: &str) -> String {
    if !line.contains('\x1b') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI: ESC [ ... letra final (0x40-0x7E).
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&next) {
                        break;
                    }
                }
            }
            // Otra secuencia de escape: se descarta el
            // carácter siguiente.
            else {
                let _ = chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// ¿La línea contiene el texto buscado (subcadena, sin
/// distinguir mayúsculas)? None = sin filtro (todo pasa).
pub fn line_matches_text(line: &str, text: Option<&str>) -> bool {
    match text {
        None => true,
        Some(wanted) => {
            let haystack = line.to_lowercase();
            haystack.contains(&wanted.to_lowercase())
        }
    }
}

/// Parsea una línea de `idevicesyslog` al formato
/// `Mmm dd HH:MM:SS <equipo> <proceso>[<pid>] <Nivel>:
/// <mensaje>`. Si la línea no trae ese formato (corta,
/// aviso del CLI), se devuelve tal cual con el mensaje
/// completo y el nivel Other.
pub fn parse_syslog_line(line: &str) -> SyslogLine {
    let raw = strip_ansi(line);
    let mut parsed = SyslogLine {
        raw: raw.clone(),
        message: raw.clone(),
        ..Default::default()
    };
    let bytes = raw.as_bytes();
    // La marca de tiempo ocupa 16 caracteres y los
    // espacios están en las posiciones 3, 6 y 15.
    if bytes.len() < 16 || bytes[3] != b' ' || bytes[6] != b' ' || bytes[15] != b' ' {
        return parsed;
    }
    parsed.timestamp = Some(raw[..15].to_string());
    let rest = &raw[16..];
    // Nombre del equipo: hasta el primer espacio.
    let Some(space) = rest.find(' ') else {
        return parsed;
    };
    parsed.device = Some(rest[..space].to_string());
    let rest = &rest[space + 1..];
    // Proceso: hasta '['; PID entre '[' y ']'.
    let Some(bracket) = rest.find('[') else {
        return parsed;
    };
    parsed.process = Some(rest[..bracket].to_string());
    let after_bracket = &rest[bracket + 1..];
    let Some(close) = after_bracket.find(']') else {
        return parsed;
    };
    parsed.pid = after_bracket[..close].parse::<u32>().ok();
    let mut rest = &after_bracket[close + 1..];
    // Después de ']' va un espacio y el nivel opcional.
    if let Some(stripped) = rest.strip_prefix(' ') {
        rest = stripped;
    } else {
        return parsed;
    }
    for (marker, level) in [
        ("<Notice>:", SyslogLevel::Notice),
        ("<Error>:", SyslogLevel::Error),
        ("<Warning>:", SyslogLevel::Warning),
        ("<Debug>:", SyslogLevel::Debug),
    ] {
        if let Some(after) = rest.strip_prefix(marker) {
            parsed.level = level;
            rest = after.strip_prefix(' ').unwrap_or(after);
            break;
        }
    }
    parsed.message = rest.to_string();
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE_LINE: &str = "Dec 10 10:40:00 iPhone-12 SpringBoard[123] <Notice>: App started";
    const ERROR_LINE: &str = "Dec 10 10:41:01 iPhone-12 kernel[0] <Error>: panic: something failed";
    const WARNING_LINE: &str = "Dec 10 10:42:02 iPhone-12 backboardd[45] <Warning>: slow frame";
    const DEBUG_LINE: &str = "Dec 10 10:43:03 iPhone-12 myapp[999] <Debug>: x=1";
    const NO_LEVEL_LINE: &str = "Dec 10 10:44:04 iPhone-12 myapp[999] plain message";
    const SHORT_LINE: &str = "Waiting for device...";

    #[test]
    fn parse_syslog_line_reads_notice() {
        let line = parse_syslog_line(NOTICE_LINE);
        assert_eq!(line.timestamp.as_deref(), Some("Dec 10 10:40:00"));
        assert_eq!(line.device.as_deref(), Some("iPhone-12"));
        assert_eq!(line.process.as_deref(), Some("SpringBoard"));
        assert_eq!(line.pid, Some(123));
        assert_eq!(line.level, SyslogLevel::Notice);
        assert_eq!(line.message, "App started");
        assert_eq!(line.raw, NOTICE_LINE);
    }

    #[test]
    fn parse_syslog_line_reads_levels() {
        assert_eq!(parse_syslog_line(ERROR_LINE).level, SyslogLevel::Error);
        assert_eq!(
            parse_syslog_line(ERROR_LINE).message,
            "panic: something failed"
        );
        assert_eq!(parse_syslog_line(ERROR_LINE).pid, Some(0));
        assert_eq!(parse_syslog_line(WARNING_LINE).level, SyslogLevel::Warning);
        assert_eq!(parse_syslog_line(DEBUG_LINE).level, SyslogLevel::Debug);
        assert_eq!(parse_syslog_line(DEBUG_LINE).message, "x=1");
    }

    #[test]
    fn parse_syslog_line_without_level_keeps_message() {
        let line = parse_syslog_line(NO_LEVEL_LINE);
        assert_eq!(line.level, SyslogLevel::Other);
        assert_eq!(line.message, "plain message");
        assert_eq!(line.process.as_deref(), Some("myapp"));
    }

    #[test]
    fn parse_syslog_line_short_lines_pass_through() {
        let line = parse_syslog_line(SHORT_LINE);
        assert_eq!(line.timestamp, None);
        assert_eq!(line.process, None);
        assert_eq!(line.level, SyslogLevel::Other);
        assert_eq!(line.message, SHORT_LINE);
    }

    #[test]
    fn parse_syslog_line_strips_ansi_colors() {
        // El CLI colorea proceso y nivel; por el pipe
        // llegan los códigos y no deben salir en el log.
        let colored =
            "\u{1b}[36mDec 10 10:40:00 iPhone-12 SpringBoard[123] <Notice>: App started\u{1b}[0m";
        let line = parse_syslog_line(colored);
        assert!(!line.raw.contains('\x1b'));
        assert_eq!(line.process.as_deref(), Some("SpringBoard"));
        assert_eq!(line.level, SyslogLevel::Notice);
    }

    #[test]
    fn strip_ansi_leaves_plain_lines_alone() {
        assert_eq!(strip_ansi("sin códigos"), "sin códigos");
        assert_eq!(
            strip_ansi("\u{1b}[32mverde\u{1b}[0m y normal"),
            "verde y normal"
        );
    }

    #[test]
    fn line_matches_text_is_case_insensitive_substring() {
        assert!(line_matches_text("SpringBoard[1] <Error>: boom", None));
        assert!(line_matches_text(
            "SpringBoard[1] <Error>: boom",
            Some("error")
        ));
        assert!(line_matches_text(
            "SpringBoard[1] <Error>: boom",
            Some("BOOM")
        ));
        assert!(!line_matches_text(
            "SpringBoard[1] <Error>: boom",
            Some("kernel")
        ));
    }

    #[test]
    fn syslog_args_put_udid_and_flags_first() {
        let filter = SyslogFilter {
            process: Some("SpringBoard".to_string()),
            exclude: None,
            quiet: false,
            text: Some("error".to_string()),
        };
        assert_eq!(
            syslog_args(Some("00008030-001A2B3C4D5E6F7"), &filter),
            vec![
                "-u".to_string(),
                "00008030-001A2B3C4D5E6F7".to_string(),
                "-p".to_string(),
                "SpringBoard".to_string(),
            ]
        );
        // El filtro de texto no va al CLI: lo aplica el tool.
        let filter = SyslogFilter {
            process: None,
            exclude: Some("kernel".to_string()),
            quiet: true,
            text: None,
        };
        assert_eq!(
            syslog_args(None, &filter),
            vec!["-e".to_string(), "kernel".to_string(), "-q".to_string(),]
        );
        assert!(syslog_args(None, &SyslogFilter::default()).is_empty());
    }

    #[test]
    fn syslog_filter_validation_rejects_process_and_exclude() {
        let filter = SyslogFilter {
            process: Some("a".to_string()),
            exclude: Some("b".to_string()),
            quiet: false,
            text: None,
        };
        assert!(filter.validate().is_err());
        let filter = SyslogFilter {
            process: Some("  ".to_string()),
            ..Default::default()
        };
        assert!(filter.validate().is_err());
        assert!(SyslogFilter::default().validate().is_ok());
    }

    #[test]
    fn syslog_level_labels() {
        assert_eq!(SyslogLevel::Notice.label(), "Notice");
        assert_eq!(SyslogLevel::Error.label(), "Error");
        assert_eq!(SyslogLevel::Warning.label(), "Warning");
        assert_eq!(SyslogLevel::Debug.label(), "Debug");
        assert_eq!(SyslogLevel::Other.label(), "otro");
    }
}
