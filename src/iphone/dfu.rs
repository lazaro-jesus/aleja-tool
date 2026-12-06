// dfu.rs — modo DFU y Recovery por `irecovery`
// (libirecovery).
//
// `irecovery` habla con el equipo en Recovery o DFU por
// USB (libusb, no por el servicio de Apple): consulta el
// estado (`-q`), reinicia a modo normal (`-n`, salida de
// Recovery), resetea el cliente USB (`-r`) y envía un
// comando iBoot (`-c "cmd"`) o un fichero (`-f`, p. ej.
// iBSS/iBEC de un IPSW firmado: es lo que hace un restore
// por dentro).
//
// LÍMITES (por diseño, no por falta de implementación):
// - Entrar a DFU es MANUAL (combinación de botones del
//   equipo): no hay comando por software que meta un iPhone
//   en DFU. El módulo muestra los pasos y espera a que el
//   equipo aparezca en DFU (ver dfu_entry_steps).
// - `irecovery -k` (payload del exploit limera1n/checkm8)
//   NO está en este módulo: es código de exploit y queda
//   fuera del alcance por decisión expresa. Tampoco hay
//   subida de payloads de exploit por `-f`: solo ficheros
//   de un IPSW firmado (iBSS/iBEC).
// - Salir de DFU es reiniciar (`-n` o botones): no hay
//   "salir de DFU a iOS" sin restaurar si el sistema está
//   roto.

/// Consulta de `irecovery -q`: líneas `CLAVE: valor`
/// (MODE, PRODUCT, ECID, CPID, BDID...). Las claves no
/// listadas se guardan en `other`, en orden.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DfuQuery {
    /// Modo que reporta irecovery ("Recovery", "DFU"...).
    pub mode: Option<String>,
    /// Modelo interno (p. ej. "iPhone16,1").
    pub product: Option<String>,
    /// ECID en hex ("0x…").
    pub ecid: Option<String>,
    /// CPID (chip) en hex.
    pub cpid: Option<String>,
    /// BDID (board) en hex.
    pub bdid: Option<String>,
    /// Claves no listadas arriba, en orden.
    pub other: Vec<(String, String)>,
}

impl DfuQuery {
    /// Líneas para mostrar (solo los campos presentes).
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut push = |label: &str, value: &Option<String>| {
            if let Some(value) = value {
                if !value.is_empty() {
                    lines.push(format!("{label}: {value}"));
                }
            }
        };
        push("Modo", &self.mode);
        push("Modelo", &self.product);
        push("ECID", &self.ecid);
        push("CPID", &self.cpid);
        push("BDID", &self.bdid);
        for (key, value) in &self.other {
            lines.push(format!("{key}: {value}"));
        }
        lines
    }
}

/// Parsea la salida de `irecovery -q` (líneas `CLAVE:
/// valor`). Igual que el parseo de ideviceinfo pero con
/// las claves de irecovery.
pub fn parse_irecovery_query_output(text: &str) -> DfuQuery {
    let mut query = DfuQuery::default();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().to_string();
        if value.is_empty() {
            continue;
        }
        match key {
            "MODE" => {
                if query.mode.is_none() {
                    query.mode = Some(value);
                }
            }
            "PRODUCT" => {
                if query.product.is_none() {
                    query.product = Some(value);
                }
            }
            "ECID" => {
                if query.ecid.is_none() {
                    query.ecid = Some(value);
                }
            }
            "CPID" => {
                if query.cpid.is_none() {
                    query.cpid = Some(value);
                }
            }
            "BDID" => {
                if query.bdid.is_none() {
                    query.bdid = Some(value);
                }
            }
            _ => {
                if !query.other.iter().any(|(other_key, _)| other_key == key) {
                    query.other.push((key.to_string(), value));
                }
            }
        }
    }
    query
}

/// Un comando de `irecovery` que el módulo puede ejecutar.
/// Sin `-k` (payload de exploit) ni `-s` (shell
/// interactiva): ver el encabezado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrecoveryCommand {
    /// `-q`: consultar el estado del equipo.
    Query,
    /// `-m`: imprimir el modo actual. Aún sin uso: la
    /// consulta es `-q` (que ya incluye el modo).
    #[allow(dead_code)]
    Mode,
    /// `-n`: reiniciar a modo normal (salir de Recovery).
    RebootToNormal,
    /// `-r`: reset del cliente USB. Aún sin uso: la salida
    /// de Recovery es `-n`.
    #[allow(dead_code)]
    Reset,
    /// `-c "cmd"`: un comando iBoot (p. ej. "reboot").
    SendCommand(String),
    /// `-f <fichero>`: enviar un fichero al equipo (solo
    /// iBSS/iBEC de un IPSW firmado).
    SendFile(std::path::PathBuf),
}

/// Argumentos de `irecovery` para el comando, sin el
/// binario. `ecid` limita el comando a un equipo concreto
/// (`-i ECID`) cuando hay más de uno conectado.
pub fn irecovery_args(command: &IrecoveryCommand, ecid: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if let Some(ecid) = ecid {
        if !ecid.is_empty() {
            args.push("-i".to_string());
            args.push(ecid.to_string());
        }
    }
    match command {
        IrecoveryCommand::Query => args.push("-q".to_string()),
        IrecoveryCommand::Mode => args.push("-m".to_string()),
        IrecoveryCommand::RebootToNormal => args.push("-n".to_string()),
        IrecoveryCommand::Reset => args.push("-r".to_string()),
        IrecoveryCommand::SendCommand(command) => {
            args.push("-c".to_string());
            args.push(command.clone());
        }
        IrecoveryCommand::SendFile(path) => {
            args.push("-f".to_string());
            args.push(path.to_string_lossy().into_owned());
        }
    }
    args
}

/// Pasos para meter un iPhone en DFU a mano. Dos
/// variantes: sin botón Home (iPhone 8 y posteriores) y
/// con botón Home (iPhone 7 y anteriores). La pantalla
/// queda en NEGRO (sin logo): si sale el logo de Apple o
/// la pantalla de Recovery, no es DFU y hay que repetir.
/// El equipo tiene que estar conectado por USB al PC.
pub fn dfu_entry_steps(home_button: bool) -> &'static [&'static str] {
    if home_button {
        &[
            "1. Conecta el iPhone al PC por USB.",
            "2. Mantén pulsados Power + Home 10 segundos.",
            "3. Suelta Power y sigue con Home 10 segundos más.",
            "4. La pantalla queda en negro: es DFU. Si sale el logo de Apple o la pantalla de Recovery, repite.",
        ]
    } else {
        &[
            "1. Conecta el iPhone al PC por USB.",
            "2. Pulsa Subir volumen y suelta; pulsa Bajar volumen y suelta.",
            "3. Mantén el botón lateral hasta que la pantalla se ponga en negro.",
            "4. Mantén lateral + Bajar volumen 5 segundos; suelta el lateral y sigue con Bajar volumen 10 segundos.",
            "5. La pantalla queda en negro: es DFU. Si sale el logo de Apple o la pantalla de Recovery, repite.",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
MODE: Recovery
PRODUCT: iPhone16,1
ECID: 0x1234567890ABCDEF
CPID: 0x8010
BDID: 0x02
";

    #[test]
    fn parse_query_reads_known_fields() {
        let query = parse_irecovery_query_output(SAMPLE);
        assert_eq!(query.mode.as_deref(), Some("Recovery"));
        assert_eq!(query.product.as_deref(), Some("iPhone16,1"));
        assert_eq!(query.ecid.as_deref(), Some("0x1234567890ABCDEF"));
        assert_eq!(query.cpid.as_deref(), Some("0x8010"));
        assert_eq!(query.bdid.as_deref(), Some("0x02"));
        assert!(query.other.is_empty());
    }

    #[test]
    fn parse_query_ignores_blank_lines_and_garbage() {
        let query = parse_irecovery_query_output("\nblah\nMODE: DFU\n");
        assert_eq!(query.mode.as_deref(), Some("DFU"));
        assert!(query.other.is_empty());
    }

    #[test]
    fn query_display_lines_only_show_present_fields() {
        let query = parse_irecovery_query_output("MODE: DFU\nPRODUCT: iPhone16,1\n");
        assert_eq!(
            query.display_lines(),
            vec!["Modo: DFU", "Modelo: iPhone16,1"]
        );
    }

    #[test]
    fn irecovery_args_for_each_command() {
        assert_eq!(
            irecovery_args(&IrecoveryCommand::Query, None),
            vec!["-q"]
        );
        assert_eq!(
            irecovery_args(&IrecoveryCommand::RebootToNormal, Some("0x1234")),
            vec!["-i", "0x1234", "-n"]
        );
        assert_eq!(
            irecovery_args(
                &IrecoveryCommand::SendCommand("reboot".to_string()),
                None
            ),
            vec!["-c", "reboot"]
        );
        assert_eq!(
            irecovery_args(
                &IrecoveryCommand::SendFile(std::path::PathBuf::from("iBSS.d83ap.RELEASE.im4p")),
                None
            ),
            vec!["-f", "iBSS.d83ap.RELEASE.im4p"]
        );
    }

    #[test]
    fn dfu_steps_differ_by_home_button_and_mention_black_screen() {
        let no_home = dfu_entry_steps(false);
        let home = dfu_entry_steps(true);
        assert_ne!(no_home, home);
        assert!(no_home.iter().any(|step| step.contains("negro")));
        assert!(home.iter().any(|step| step.contains("negro")));
    }
}
