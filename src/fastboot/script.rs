// script.rs — Scripts de flasheo por Fastboot.
//
// Dos formatos que los fabricantes publican junto a sus
// firmwares:
//   - .bat estilo Xiaomi (flash_all.bat): líneas
//     `fastboot %* flash <part> <file>` (y erase, reboot,
//     oem, set_active, getvar, update). `%*` es el hueco de
//     los argumentos de serie: el tool usa el equipo
//     seleccionado, no el del script.
//   - .xml estilo Motorola (flashfile.xml / servicefile.xml):
//     pasos `<step operation="flash" partition="..."
//     filename="..." />` (y erase, oem, getvar, reboot,
//     set_active, update).
//
// Los dos parsers son puros y testeables (sin USB, sin
// ficheros): el XML se parsea a mano con un escáner mínimo
// para el esquema estrecho de Motorola, sin añadir una
// dependencia XML para esto. El ejecutor corre los pasos en
// orden contra FastbootCli y ABORTA en el primer paso que
// falle, diciendo qué paso fue (fail-closed: nunca se salta
// un paso en silencio).
//
// Limitaciones documentadas:
//   - Los ficheros se resuelven relativos al directorio del
//     script; si un paso flash apunta a un fichero que no
//     existe, el ejecutor aborta en ese paso (no se comprueba
//     al parsear, para que el flashfile completo de un
//     firmware se pueda cargar y revisar aunque falten
//     ficheros en disco).
//   - El MD5 que trae el flashfile de Motorola NO se verifica:
//     fastboot no lo comprueba y el tool tampoco (mejora
//     pendiente, no inventada aquí).
//   - Las líneas .bat que llaman a fastboot por una variable
//     (`%FASTBOOT% flash ...`) no se pueden resolver sin el
//     entorno del .bat: dan error claro en vez de saltarse.
//   - Tras un paso reboot a bootloader/fastbootd el
//     ejecutor espera a que el equipo vuelva a enumerar
//     en fastboot con la misma serie
//     (FASTBOOT_RECONNECT_TIMEOUT, 120 s); a
//     system/recovery/edl el equipo sale de fastboot y no
//     se espera (los pasos siguientes no lo encontrarían).
//     Cada comando se lanza de nuevo por subprocess, así
//     que no hace falta reconectar el cliente.

use std::path::{Path, PathBuf};

use crate::adb::cli::FastbootRebootMode;
use crate::core::bulk_channel::ChannelError;

use super::{FastbootCli, FASTBOOT_RECONNECT_TIMEOUT};

/// Destino de un paso reboot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebootTarget {
    System,
    Bootloader,
    Recovery,
    Fastbootd,
    Edl,
}

impl RebootTarget {
    pub fn label(self) -> &'static str {
        match self {
            RebootTarget::System => "system",
            RebootTarget::Bootloader => "bootloader",
            RebootTarget::Recovery => "recovery",
            RebootTarget::Fastbootd => "fastboot",
            RebootTarget::Edl => "edl",
        }
    }

    /// True si tras este reboot el equipo vuelve a
    /// fastboot (bootloader o fastbootd): ahí el script
    /// espera a que reaparezca antes del paso siguiente.
    /// A system, recovery o EDL el equipo sale de
    /// fastboot y no hay nada que esperar.
    pub fn returns_to_fastboot(self) -> bool {
        matches!(self, RebootTarget::Bootloader | RebootTarget::Fastbootd)
    }

    fn from_token(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "system" => Some(RebootTarget::System),
            "bootloader" => Some(RebootTarget::Bootloader),
            "recovery" => Some(RebootTarget::Recovery),
            "fastboot" => Some(RebootTarget::Fastbootd),
            "edl" => Some(RebootTarget::Edl),
            _ => None,
        }
    }
}

/// Un paso de un script de flasheo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastbootStep {
    Flash {
        partition: String,
        file: PathBuf,
        raw: bool,
    },
    Erase {
        partition: String,
    },
    Reboot {
        target: RebootTarget,
    },
    Oem {
        args: Vec<String>,
    },
    Getvar {
        name: String,
    },
    SetActive {
        slot: String,
    },
    Update {
        zip: PathBuf,
    },
}

impl FastbootStep {
    /// Una línea legible del paso, para la vista previa antes
    /// de ejecutar y para el log durante la ejecución.
    pub fn describe(&self) -> String {
        match self {
            FastbootStep::Flash {
                partition,
                file,
                raw,
            } => format!(
                "flash{} {partition} <- {}",
                if *raw { ":raw" } else { "" },
                file.display()
            ),
            FastbootStep::Erase { partition } => format!("erase {partition}"),
            FastbootStep::Reboot { target } => format!("reboot {}", target.label()),
            FastbootStep::Oem { args } => format!("oem {}", args.join(" ")),
            FastbootStep::Getvar { name } => format!("getvar {name}"),
            FastbootStep::SetActive { slot } => format!("set_active {slot}"),
            FastbootStep::Update { zip } => format!("update <- {}", zip.display()),
        }
    }
}

/// Un script de flasheo parseado: pasos en orden + nombre de
/// origen (para mostrarlo en la GUI/consola).
#[derive(Clone, Debug)]
pub struct FastbootScript {
    pub steps: Vec<FastbootStep>,
    pub source_name: String,
}

impl FastbootScript {
    /// Parsea un script por su ruta: .bat o .xml según la
    /// extensión. Cualquier otra extensión es error. Los
    /// ficheros se leen con from_utf8_lossy: los .bat de
    /// Windows suelen ser ANSI, no UTF-8.
    pub fn parse_file(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("no se pudo leer {}: {error}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let source_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let base_dir = path.parent().unwrap_or(Path::new("."));
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match extension.as_str() {
            "bat" => Self::parse_bat(&text, base_dir, &source_name),
            "xml" => Self::parse_xml(&text, base_dir, &source_name),
            other => Err(format!(
                "extensión de script no soportada: .{other} (solo .bat y .xml)"
            )),
        }
    }

    /// Vista previa: un paso por línea, numerados.
    pub fn describe(&self) -> Vec<String> {
        self.steps
            .iter()
            .enumerate()
            .map(|(index, step)| format!("{}. {}", index + 1, step.describe()))
            .collect()
    }

    /// Ejecuta los pasos en orden. ABORTA en el primer paso
    /// que falle, diciendo qué paso fue. `log` recibe cada
    /// línea de progreso y de salida (la GUI pasa send_line,
    /// la consola clog).
    pub fn run(
        &self,
        cli: &mut FastbootCli,
        log: &mut dyn FnMut(&str),
    ) -> Result<(), ChannelError> {
        let total = self.steps.len();
        for (index, step) in self.steps.iter().enumerate() {
            let label = format!("Paso {}/{}: {}", index + 1, total, step.describe());
            log(&label);
            if let Err(error) = self.run_step(cli, step, log) {
                return Err(ChannelError::Protocol(format!("{label}: {error}")));
            }
            // Tras un reboot a bootloader/fastbootd el equipo
            // se desconecta y tarda segundos en re-enumerar:
            // sin esperar, el paso siguiente falla con
            // "equipo no encontrado". A system/recovery/edl
            // el equipo sale de fastboot y no se espera.
            if let FastbootStep::Reboot { target } = step {
                if target.returns_to_fastboot() {
                    log("Esperando a que el equipo vuelva a fastboot…");
                    if let Err(error) = cli.wait_for_device(FASTBOOT_RECONNECT_TIMEOUT) {
                        return Err(ChannelError::Protocol(format!("{label}: {error}")));
                    }
                }
            }
        }
        log("Script completado.");
        Ok(())
    }

    fn run_step(
        &self,
        cli: &mut FastbootCli,
        step: &FastbootStep,
        log: &mut dyn FnMut(&str),
    ) -> Result<(), ChannelError> {
        match step {
            FastbootStep::Flash {
                partition,
                file,
                raw,
            } => {
                if !file.is_file() {
                    return Err(ChannelError::Protocol(format!(
                        "no existe el fichero: {}",
                        file.display()
                    )));
                }
                let output = cli.flash(partition, file, *raw)?;
                send_block(log, &output);
                Ok(())
            }
            FastbootStep::Erase { partition } => {
                let output = cli.erase(partition)?;
                send_block(log, &output);
                Ok(())
            }
            FastbootStep::Reboot { target } => match target {
                RebootTarget::System => cli.reboot(FastbootRebootMode::System),
                RebootTarget::Bootloader => cli.reboot(FastbootRebootMode::Bootloader),
                RebootTarget::Recovery => cli.reboot(FastbootRebootMode::Recovery),
                RebootTarget::Fastbootd => cli.reboot_fastbootd().map(|output| {
                    send_block(log, &output);
                }),
                RebootTarget::Edl => cli.reboot(FastbootRebootMode::Edl),
            },
            FastbootStep::Oem { args } => {
                let output = cli.oem(args)?;
                send_block(log, &output);
                Ok(())
            }
            FastbootStep::Getvar { name } => {
                let value = cli.get_var(name)?;
                log(&format!("{name}: {value}"));
                Ok(())
            }
            FastbootStep::SetActive { slot } => {
                let output = cli.set_active(slot)?;
                send_block(log, &output);
                Ok(())
            }
            FastbootStep::Update { zip } => {
                if !zip.is_file() {
                    return Err(ChannelError::Protocol(format!(
                        "no existe el fichero: {}",
                        zip.display()
                    )));
                }
                let output = cli.update(zip)?;
                send_block(log, &output);
                Ok(())
            }
        }
    }

    /// Parser del .bat estilo Xiaomi (flash_all.bat).
    pub fn parse_bat(text: &str, base_dir: &Path, source_name: &str) -> Result<Self, String> {
        let mut steps = Vec::new();
        for (index, raw_line) in text.lines().enumerate() {
            let line_no = index + 1;
            let line = bat_command_part(raw_line);
            let lower = line.to_ascii_lowercase();
            if is_bat_control(&lower) {
                continue;
            }
            // Una línea que menciona fastboot pero no es un
            // comando fastboot directo (p. ej. `%FASTBOOT%
            // flash ...`) no se puede resolver sin el entorno
            // del .bat: error claro, nunca salto silencioso.
            if !lower.contains("fastboot") {
                continue;
            }
            let line = line.strip_prefix('@').unwrap_or(line).trim_start();
            let step = parse_bat_fastboot_line(line, base_dir)
                .map_err(|error| format!("línea {line_no}: {error}"))?;
            if let Some(step) = step {
                steps.push(step);
            }
        }
        if steps.is_empty() {
            return Err("el .bat no tiene pasos fastboot".to_string());
        }
        Ok(Self {
            steps,
            source_name: source_name.to_string(),
        })
    }

    /// Parser del .xml estilo Motorola (flashfile.xml /
    /// servicefile.xml): escáner mínimo sobre las etiquetas
    /// `<step ... />`; todo lo demás (header, sparsing...)
    /// se ignora.
    pub fn parse_xml(text: &str, base_dir: &Path, source_name: &str) -> Result<Self, String> {
        let mut steps = Vec::new();
        let mut rest = text;
        let mut step_no = 0;
        loop {
            let Some(start) = rest.find("<step") else {
                break;
            };
            // `<step` debe ser una etiqueta: el carácter
            // siguiente es espacio, `>` o `/`. Si es `<steps>`,
            // se salta y se sigue buscando.
            let after = rest[start + 5..].chars().next();
            if !matches!(
                after,
                Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('>') | Some('/')
            ) {
                rest = &rest[start + 5..];
                continue;
            }
            let tag_start = start + 5;
            let Some(end) = rest[tag_start..].find('>') else {
                return Err("etiqueta <step sin cerrar".to_string());
            };
            let tag = &rest[tag_start..tag_start + end];
            step_no += 1;
            let attrs = parse_xml_attrs(tag).map_err(|error| format!("paso {step_no}: {error}"))?;
            let step = step_from_attrs(&attrs, base_dir)
                .map_err(|error| format!("paso {step_no}: {error}"))?;
            steps.push(step);
            rest = &rest[tag_start + end + 1..];
        }
        if steps.is_empty() {
            return Err("el XML no tiene pasos <step>".to_string());
        }
        Ok(Self {
            steps,
            source_name: source_name.to_string(),
        })
    }
}

/// Manda un bloque de texto línea a línea al log.
fn send_block(log: &mut dyn FnMut(&str), block: &str) {
    for line in block.lines() {
        if !line.trim().is_empty() {
            log(line);
        }
    }
}

/// Parte útil de una línea .bat: se corta en el primer pipe o
/// redirección (`2>&1 | findstr ...` es verificación del
/// script, no parte del comando).
fn bat_command_part(raw_line: &str) -> &str {
    raw_line.split('|').next().unwrap_or("").trim()
}

/// Flujo de control del .bat (echo, set, if, goto, etiquetas,
/// pause...): no es un comando y se ignora.
fn is_bat_control(lower: &str) -> bool {
    lower.is_empty()
        || lower == "rem"
        || lower.starts_with("rem ")
        || lower.starts_with("::")
        || lower.starts_with("@echo")
        || lower.starts_with("echo")
        || lower == "set"
        || lower.starts_with("set ")
        || lower.starts_with("if ")
        || lower.starts_with("goto")
        || lower.starts_with(':')
        || lower.starts_with("pause")
        || lower.starts_with("exit")
        || lower.starts_with("call ")
        || lower.starts_with("cd ")
        || lower.starts_with("title")
        || lower.starts_with("color")
        || lower == "cls"
        || lower.starts_with("pushd")
        || lower.starts_with("popd")
}

/// Parsea una línea `fastboot ...` de un .bat. Devuelve None
/// para `devices` (informativo, no cambia nada). Todo lo demás
/// que no se reconoce es error.
fn parse_bat_fastboot_line(line: &str, base_dir: &Path) -> Result<Option<FastbootStep>, String> {
    // Se quitan las redirecciones (`>nul`, `2>&1`) y se corta
    // en `&&` / `||` (lo que sigue es otro comando del .bat).
    let mut tokens: Vec<&str> = Vec::new();
    for token in line.split_whitespace() {
        if token == "&&" || token == "||" || token == "&" {
            break;
        }
        if token.starts_with('>')
            || token.contains(">&")
            || (token
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_digit())
                && token.contains('>'))
        {
            continue;
        }
        tokens.push(token);
    }
    let first = tokens.first().copied().unwrap_or("");
    let first_lower = first.to_ascii_lowercase();
    if first_lower != "fastboot" && first_lower != "fastboot.exe" {
        return Err(format!("no se puede resolver el comando fastboot: {line}"));
    }
    // `%*` es el hueco de los argumentos de serie del script;
    // `-s <serie>` escrita en el script se ignora: manda el
    // equipo seleccionado en el tool.
    let mut args: Vec<&str> = Vec::new();
    let mut index = 1;
    while index < tokens.len() {
        let token = tokens[index];
        if token == "%*" {
            index += 1;
            continue;
        }
        if token == "-s" {
            index += 2;
            continue;
        }
        args.push(token);
        index += 1;
    }
    let Some(sub) = args.first().copied() else {
        return Err("línea fastboot sin subcomando".to_string());
    };
    let sub_lower = sub.to_ascii_lowercase();
    if let Some(slot) = sub_lower.strip_prefix("--set-active=") {
        return Ok(Some(FastbootStep::SetActive {
            slot: slot.to_string(),
        }));
    }
    match sub_lower.as_str() {
        "flash" | "flash:raw" => {
            let (partition, file) = two_args(&args, sub)?;
            Ok(Some(FastbootStep::Flash {
                partition: partition.to_string(),
                file: base_dir.join(file),
                raw: sub_lower == "flash:raw",
            }))
        }
        "erase" => {
            let partition = one_arg(&args, sub)?;
            Ok(Some(FastbootStep::Erase {
                partition: partition.to_string(),
            }))
        }
        "reboot" => {
            let target = match args.get(1) {
                None => RebootTarget::System,
                Some(token) => RebootTarget::from_token(token)
                    .ok_or_else(|| format!("destino de reboot desconocido: {token}"))?,
            };
            Ok(Some(FastbootStep::Reboot { target }))
        }
        "reboot-bootloader" => Ok(Some(FastbootStep::Reboot {
            target: RebootTarget::Bootloader,
        })),
        "reboot-recovery" => Ok(Some(FastbootStep::Reboot {
            target: RebootTarget::Recovery,
        })),
        "oem" => {
            if args.len() < 2 {
                return Err("oem necesita al menos un argumento".to_string());
            }
            Ok(Some(FastbootStep::Oem {
                args: args[1..].iter().map(|arg| arg.to_string()).collect(),
            }))
        }
        "getvar" => {
            let name = one_arg(&args, sub)?;
            Ok(Some(FastbootStep::Getvar {
                name: name.to_string(),
            }))
        }
        "set_active" => {
            let slot = one_arg(&args, sub)?;
            Ok(Some(FastbootStep::SetActive {
                slot: slot.to_string(),
            }))
        }
        "update" => {
            let zip = one_arg(&args, sub)?;
            Ok(Some(FastbootStep::Update {
                zip: base_dir.join(zip),
            }))
        }
        "devices" => Ok(None),
        other => Err(format!(
            "comando fastboot no soportado en el script: {other}"
        )),
    }
}

/// Un argumento tras el subcomando (p. ej. `erase <part>`).
fn one_arg<'a>(args: &[&'a str], sub: &str) -> Result<&'a str, String> {
    if args.len() == 2 {
        Ok(args[1])
    } else {
        Err(format!(
            "{sub} necesita exactamente un argumento (lleva {})",
            args.len() - 1
        ))
    }
}

/// Dos argumentos tras el subcomando (p. ej. `flash <part> <file>`).
fn two_args<'a>(args: &[&'a str], sub: &str) -> Result<(&'a str, &'a str), String> {
    if args.len() == 3 {
        Ok((args[1], args[2]))
    } else {
        Err(format!(
            "{sub} necesita partición y fichero (lleva {})",
            args.len() - 1
        ))
    }
}

/// Parsea los atributos `nombre="valor"` de una etiqueta XML.
/// Acepta comillas simples o dobles y decodifica las
/// entidades básicas (&amp; &lt; &gt; &quot; &apos;).
fn parse_xml_attrs(tag: &str) -> Result<Vec<(String, String)>, String> {
    let chars: Vec<char> = tag.chars().collect();
    let mut attrs = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        // Saltar espacios y la `/` de cierre (`<step ... />`).
        while index < chars.len() && (chars[index].is_whitespace() || chars[index] == '/') {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        let name_start = index;
        while index < chars.len()
            && (chars[index].is_ascii_alphanumeric()
                || chars[index] == '_'
                || chars[index] == '-'
                || chars[index] == '.')
        {
            index += 1;
        }
        if index == name_start {
            return Err(format!("atributo no válido en la etiqueta: {tag}"));
        }
        let name: String = chars[name_start..index].iter().collect();
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= chars.len() || chars[index] != '=' {
            return Err(format!("el atributo {name} no tiene valor"));
        }
        index += 1;
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= chars.len() || (chars[index] != '"' && chars[index] != '\'') {
            return Err(format!("el atributo {name} no tiene valor entre comillas"));
        }
        let quote = chars[index];
        index += 1;
        let value_start = index;
        while index < chars.len() && chars[index] != quote {
            index += 1;
        }
        if index >= chars.len() {
            return Err(format!("el atributo {name} no cierra las comillas"));
        }
        let raw: String = chars[value_start..index].iter().collect();
        index += 1;
        attrs.push((name, decode_xml_entities(&raw)));
    }
    Ok(attrs)
}

/// Decodifica las cinco entidades XML básicas. El orden
/// importa: &amp; va el último, para no romper `&amp;lt;`.
fn decode_xml_entities(raw: &str) -> String {
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Valor de un atributo por nombre, si existe.
fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(attr_name, _)| attr_name == name)
        .map(|(_, value)| value.as_str())
}

/// Convierte los atributos de un `<step>` en un paso. Falla
/// con error claro si falta un atributo obligatorio o la
/// operación es desconocida (fail-closed).
fn step_from_attrs(attrs: &[(String, String)], base_dir: &Path) -> Result<FastbootStep, String> {
    let operation = attr(attrs, "operation").ok_or("falta el atributo operation")?;
    match operation {
        "flash" => {
            let partition = attr(attrs, "partition").ok_or("flash sin partition")?;
            let filename = attr(attrs, "filename").ok_or("flash sin filename")?;
            Ok(FastbootStep::Flash {
                partition: partition.to_string(),
                file: base_dir.join(filename),
                raw: false,
            })
        }
        "erase" => {
            let partition = attr(attrs, "partition").ok_or("erase sin partition")?;
            Ok(FastbootStep::Erase {
                partition: partition.to_string(),
            })
        }
        "oem" => {
            let var = attr(attrs, "var").ok_or("oem sin var")?;
            let args: Vec<String> = var.split_whitespace().map(str::to_string).collect();
            if args.is_empty() {
                return Err("oem sin var".to_string());
            }
            Ok(FastbootStep::Oem { args })
        }
        "getvar" => {
            let name = attr(attrs, "var").ok_or("getvar sin var")?;
            Ok(FastbootStep::Getvar {
                name: name.to_string(),
            })
        }
        "reboot" => {
            let target = match attr(attrs, "var").or_else(|| attr(attrs, "target")) {
                None => RebootTarget::System,
                Some(token) => RebootTarget::from_token(token)
                    .ok_or_else(|| format!("destino de reboot desconocido: {token}"))?,
            };
            Ok(FastbootStep::Reboot { target })
        }
        "set_active" => {
            let slot = attr(attrs, "var")
                .or_else(|| attr(attrs, "slot"))
                .ok_or("set_active sin var")?;
            Ok(FastbootStep::SetActive {
                slot: slot.to_string(),
            })
        }
        "update" => {
            let filename = attr(attrs, "filename").ok_or("update sin filename")?;
            Ok(FastbootStep::Update {
                zip: base_dir.join(filename),
            })
        }
        other => Err(format!("operación desconocida: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KANSAS_XML: &str = include_str!("fixtures/motorola-kansas-flashfile.xml");
    const XIAOMI_BAT: &str = include_str!("fixtures/xiaomi-flash_all-example.bat");

    fn base() -> PathBuf {
        PathBuf::from("/firmware")
    }

    #[test]
    fn xml_parses_the_real_kansas_flashfile() {
        let script = FastbootScript::parse_xml(KANSAS_XML, &base(), "flashfile.xml")
            .expect("el flashfile de Kansas debe parsear");
        // 56 pasos: 47 flash, 4 erase, 4 oem, 1 getvar.
        assert_eq!(script.steps.len(), 56);
        assert_eq!(
            script
                .steps
                .iter()
                .filter(|step| matches!(step, FastbootStep::Flash { .. }))
                .count(),
            47
        );
        assert_eq!(
            script
                .steps
                .iter()
                .filter(|step| matches!(step, FastbootStep::Erase { .. }))
                .count(),
            4
        );
        // Primer paso: flashear la GPT.
        assert_eq!(
            script.steps[0],
            FastbootStep::Flash {
                partition: "gpt".to_string(),
                file: base().join("PGPT"),
                raw: false,
            }
        );
        // getvar max-sparse-size, oem fb_mode_set y erase userdata.
        assert!(script.steps.contains(&FastbootStep::Getvar {
            name: "max-sparse-size".to_string()
        }));
        assert!(script.steps.contains(&FastbootStep::Oem {
            args: vec!["fb_mode_set".to_string()]
        }));
        assert!(script.steps.contains(&FastbootStep::Erase {
            partition: "userdata".to_string()
        }));
        // El oem con espacios se parte en argumentos.
        assert!(script.steps.contains(&FastbootStep::Oem {
            args: vec![
                "config".to_string(),
                "unset".to_string(),
                "console".to_string()
            ]
        }));
        // Último paso: oem config unset cmdl.
        assert_eq!(
            script.steps[55],
            FastbootStep::Oem {
                args: vec![
                    "config".to_string(),
                    "unset".to_string(),
                    "cmdl".to_string()
                ]
            }
        );
        // Los 24 chunks de super van a la misma partición.
        assert_eq!(
            script
                .steps
                .iter()
                .filter(|step| matches!(step, FastbootStep::Flash { partition, .. } if partition == "super"))
                .count(),
            24
        );
        // init_boot_a con el fichero que Lachi usa para rootear.
        assert!(script.steps.contains(&FastbootStep::Flash {
            partition: "init_boot_a".to_string(),
            file: base().join("init_boot.img"),
            raw: false,
        }));
    }

    #[test]
    fn xml_rejects_unknown_operations_and_empty_files() {
        let bad = r#"<flashing><steps>
            <step operation="frp_bypass" partition="frp"/>
        </steps></flashing>"#;
        assert!(FastbootScript::parse_xml(bad, &base(), "bad.xml").is_err());
        let no_steps = "<flashing><header></header><steps></steps></flashing>";
        assert!(FastbootScript::parse_xml(no_steps, &base(), "empty.xml").is_err());
        let no_operation = r#"<flashing><steps><step partition="boot"/></steps></flashing>"#;
        assert!(FastbootScript::parse_xml(no_operation, &base(), "noop.xml").is_err());
    }

    #[test]
    fn xml_attr_parser_handles_quotes_and_entities() {
        let attrs =
            parse_xml_attrs(r#"operation="flash" partition='boot_a' filename="a&amp;b.img""#)
                .expect("atributos válidos");
        assert_eq!(attr(&attrs, "operation"), Some("flash"));
        assert_eq!(attr(&attrs, "partition"), Some("boot_a"));
        assert_eq!(attr(&attrs, "filename"), Some("a&b.img"));
        assert!(parse_xml_attrs(r#"operation="flash"#).is_err());
        assert!(parse_xml_attrs(r#"operation=flash"#).is_err());
    }

    #[test]
    fn bat_parses_the_xiaomi_example() {
        let script = FastbootScript::parse_bat(XIAOMI_BAT, &base(), "flash_all.bat")
            .expect("el .bat de ejemplo debe parsear");
        assert_eq!(
            script.steps,
            vec![
                FastbootStep::Flash {
                    partition: "boot_a".to_string(),
                    file: base().join("boot.img"),
                    raw: false,
                },
                FastbootStep::Flash {
                    partition: "boot_b".to_string(),
                    file: base().join("boot.img"),
                    raw: false,
                },
                FastbootStep::Flash {
                    partition: "vendor_boot_a".to_string(),
                    file: base().join("vendor_boot.img"),
                    raw: false,
                },
                FastbootStep::Flash {
                    partition: "super".to_string(),
                    file: base().join("super.img"),
                    raw: true,
                },
                FastbootStep::Erase {
                    partition: "metadata".to_string(),
                },
                FastbootStep::SetActive {
                    slot: "a".to_string(),
                },
                FastbootStep::Getvar {
                    name: "product".to_string(),
                },
                FastbootStep::Oem {
                    args: vec!["device-info".to_string()],
                },
                FastbootStep::Reboot {
                    target: RebootTarget::Bootloader,
                },
                FastbootStep::Reboot {
                    target: RebootTarget::System,
                },
            ]
        );
    }

    #[test]
    fn bat_rejects_unknown_commands_and_variable_fastboot() {
        let bad = "fastboot %* unlock_bootloader\n";
        assert!(FastbootScript::parse_bat(bad, &base(), "bad.bat").is_err());
        let variable = "%FASTBOOT% flash boot boot.img\n";
        assert!(FastbootScript::parse_bat(variable, &base(), "var.bat").is_err());
        let empty = "@echo off\nrem nada\n";
        assert!(FastbootScript::parse_bat(empty, &base(), "empty.bat").is_err());
        let bad_flash = "fastboot %* flash boot\n";
        assert!(FastbootScript::parse_bat(bad_flash, &base(), "bad2.bat").is_err());
    }

    #[test]
    fn bat_skips_serial_args_and_hardcoded_serials() {
        let script = FastbootScript::parse_bat(
            "fastboot -s 123456 flash boot boot.img\nfastboot %* erase cache\n",
            &base(),
            "serial.bat",
        )
        .expect("la serie del script se ignora");
        assert_eq!(script.steps.len(), 2);
        assert_eq!(
            script.steps[0],
            FastbootStep::Flash {
                partition: "boot".to_string(),
                file: base().join("boot.img"),
                raw: false,
            }
        );
    }

    #[test]
    fn describe_lists_steps_numbered() {
        let script = FastbootScript::parse_bat(
            "fastboot %* flash boot_a boot.img\nfastboot %* erase userdata\n",
            &base(),
            "mini.bat",
        )
        .expect("mini .bat");
        let lines = script.describe();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("1. flash boot_a <-"));
        assert_eq!(lines[1], "2. erase userdata");
    }

    #[test]
    fn parse_file_dispatches_by_extension() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fastboot/fixtures");
        let xml = FastbootScript::parse_file(&dir.join("motorola-kansas-flashfile.xml"))
            .expect("el fixture XML debe parsear por fichero");
        assert_eq!(xml.steps.len(), 56);
        assert_eq!(xml.source_name, "motorola-kansas-flashfile.xml");
        let bat = FastbootScript::parse_file(&dir.join("xiaomi-flash_all-example.bat"))
            .expect("el fixture BAT debe parsear por fichero");
        assert_eq!(bat.steps.len(), 10);
        assert!(FastbootScript::parse_file(&dir.join("no-existe.bat")).is_err());
        // Extensión no soportada: fichero que sí existe.
        let tmp = std::env::temp_dir().join("aleja-fastboot-script-test.txt");
        std::fs::write(&tmp, "fastboot %* flash boot boot.img\n").expect("escribir .txt temporal");
        assert!(FastbootScript::parse_file(&tmp).is_err());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn only_bootloader_and_fastbootd_return_to_fastboot() {
        // Tras estos reboots el script espera a que el
        // equipo reaparezca; a system/recovery/edl el
        // equipo sale de fastboot y no se espera.
        assert!(RebootTarget::Bootloader.returns_to_fastboot());
        assert!(RebootTarget::Fastbootd.returns_to_fastboot());
        assert!(!RebootTarget::System.returns_to_fastboot());
        assert!(!RebootTarget::Recovery.returns_to_fastboot());
        assert!(!RebootTarget::Edl.returns_to_fastboot());
    }
}
