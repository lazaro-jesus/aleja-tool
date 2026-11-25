// seccfg_chain.rs — Los flujos de seccfg MTK (leer, copiar,
// escribir, restaurar), UNA sola vez.
//
// Antes cada flujo vivía dos veces: en la consola
// (menu.rs, en español, con preguntas interactivas) y en la
// GUI (gui::panels_mtk_seccfg, en inglés, con jobs y
// ventanas de confirmación). La lógica es la misma en los
// dos lados (detectar el formato por los primeros 16 bytes,
// leer y verificar el seccfg actual, copiarlo a disco antes
// de escribir, escribir por write_seccfg / write_seccfg_v3
// con sus guardas, restaurar desde un backup); solo cambian
// el sumidero de salida y el idioma de los mensajes. Estas
// funciones compartidas hacen el trabajo y emiten cada línea
// por el `emit` que les pasa el llamador, en el idioma que
// le pide (`ChainLang`, el mismo de da_chain.rs): la consola
// pasa clog! en español y la GUI send_line en inglés.
//
// Lo que sigue siendo de cada lado (y NO está aquí): la
// parte delantera — la consola elige el estado con un Select
// y pregunta las confirmaciones con ask_yes_no; la GUI saca
// el objetivo de los campos del panel y confirma en
// ventanas. Los centinelas "SECCFG-BACKUP:" y
// "SECCFG-CURRENT:" (que lee note_seccfg_line para el estado
// del panel) los emite la GUI desde el resultado tipado que
// le devuelven estas funciones, no la cadena: son
// presentación del panel, no del flujo.
//
// Regla de backup: la escritura en vivo toma una copia
// exacta del seccfg actual ANTES de escribir; si la copia
// falla, la GUI cancela y la consola solo sigue con una
// segunda confirmación explícita (anulación del operador,
// que queda en el log). En dry-run no se copia ni se escribe
// nada: solo se valida y se anota el plan.

use crate::core::gpt::GptTable;
use crate::core::pmt::PmtTable;

use super::da::{
    default_backup_dir, detect_seccfg_format, read_seccfg, read_seccfg_v3, restore_seccfg,
    restore_seccfg_v3, save_seccfg_backup, seccfg_backup_filename, sha256_hex, timestamp_now,
    write_seccfg, write_seccfg_v3, DaSession, SecCfgFormat, SeccfgBackupMeta, SeccfgLockState,
};
use super::da_chain::{ChainLang, ChainMsg};
use super::procedures::partition_range;
use crate::core::partition_names::SECCFG_PARTITION_NAME;

/// Sumidero de salida de los flujos de seccfg: el `emit` del
/// llamador más el idioma. `say` emite un mensaje de seccfg;
/// `line` emite una línea que ya es igual en los dos lados
/// (display() del seccfg o del informe); `block` emite un
/// texto multilínea línea a línea (el plan de dry-run: la
/// consola lo imprimía con un solo clog! y la GUI con
/// send_block; por líneas queda igual en los dos lados).
/// `finish_session` termina la sesión DA con el mensaje de
/// finish (las marcas "DA finished" / "DA finish failed" son
/// las de la cadena DA: no se duplican aquí).
pub(crate) struct SeccfgOut<'a> {
    emit: &'a mut dyn FnMut(String),
    lang: ChainLang,
}

impl<'a> SeccfgOut<'a> {
    pub(crate) fn new(emit: &'a mut dyn FnMut(String), lang: ChainLang) -> Self {
        SeccfgOut { emit, lang }
    }

    pub(crate) fn say(&mut self, msg: SeccfgMsg) {
        let line = msg.render(self.lang);
        (self.emit)(line);
    }

    pub(crate) fn line(&mut self, text: String) {
        (self.emit)(text);
    }

    pub(crate) fn block(&mut self, text: &str) {
        for line in text.lines() {
            (self.emit)(line.to_string());
        }
    }

    pub(crate) fn finish_session(&mut self, session: &mut DaSession) {
        match session.finish() {
            Ok(()) => (self.emit)(ChainMsg::DaFinished.render(self.lang)),
            Err(error) => {
                (self.emit)(ChainMsg::DaFinishFailed(error.to_string()).render(self.lang))
            }
        }
    }
}

/// Un mensaje de los flujos de seccfg, con sus datos.
/// `render` da la línea exacta en el idioma pedido (copiada
/// tal cual de la versión que tenía ese lado antes de la
/// unificación). Las excepciones — líneas que un lado emitía
/// en el idioma del otro, o mensajes que solo existían en un
/// lado — se documentan en su sitio.
#[derive(Debug)]
pub(crate) enum SeccfgMsg {
    /// No se pudo leer la partición seccfg por la tabla
    /// (antes de reintentar por la dirección explícita).
    PartitionReadFailed { error: String },
    /// No se pudo leer por la dirección explícita.
    ReadAtFailed { address: u32, error: String },
    /// La dirección explícita no cabe en u32.
    AddressTooBig { address: u64 },
    /// Sin tabla GPT/PMT ni dirección explícita.
    NoTableNoAddress,
    /// Formato detectado (solo lo anuncia la GUI).
    FormatDetected { format: SecCfgFormat },
    /// El formato no es ni V3 ni V4.
    UnknownFormat,
    /// No se pudo leer el seccfg V3 (lectura).
    ReadV3Failed { error: String },
    /// No se pudo leer el seccfg V4 (lectura).
    ReadV4Failed { error: String },
    /// No se pudo leer el seccfg V3 (copia).
    BackupReadV3Failed { error: String },
    /// No se pudo leer el seccfg V4 (copia).
    BackupReadV4Failed { error: String },
    /// Formato desconocido al copiar.
    BackupUnknownFormat,
    /// No se pudo localizar el seccfg para la copia.
    BackupAddressNotFound,
    /// Falló la marca temporal, el directorio o el guardado.
    BackupFailed { error: String },
    /// Copia guardada en disco.
    BackupSaved { path: String, sha256: String },
    /// El job de copia se cancela: no se detectó el formato.
    BackupAbortedFormatNotDetected,
    /// Dry-run activado: no se escribe nada.
    DryRunEnabled,
    /// Cabecera del plan de dry-run.
    DryRunPlanHeader,
    /// En dry-run no se toma copia (job de escritura).
    DryRunNoBackup,
    /// La escritura se cancela: la copia falló.
    WriteAbortedBackupFailed,
    /// Se escribe SIN copia (anulación del operador).
    WriteWithoutBackupWarning,
    /// No se pudo escribir el seccfg V3.
    WriteV3Failed { error: String },
    /// No se pudo escribir el seccfg V4.
    WriteV4Failed { error: String },
    /// Formato desconocido al escribir.
    WriteUnknownFormat,
    /// No se pudo restaurar el seccfg V3.
    RestoreV3Failed { error: String },
    /// No se pudo restaurar el seccfg V4.
    RestoreV4Failed { error: String },
    /// Formato de backup desconocido al restaurar.
    RestoreUnknownFormat,
}

impl SeccfgMsg {
    /// La línea exacta del mensaje en el idioma pedido.
    pub(crate) fn render(self, lang: ChainLang) -> String {
        use SeccfgMsg::*;
        match lang {
            ChainLang::English => match self {
                PartitionReadFailed { error } => {
                    format!("Could not read the seccfg partition: {error}")
                }
                ReadAtFailed { address, error } => {
                    format!("Could not read seccfg at 0x{address:08x}: {error}")
                }
                AddressTooBig { address } => {
                    format!("Seccfg address 0x{address:x} does not fit in u32.")
                }
                NoTableNoAddress => "No GPT/PMT table and no explicit seccfg address: cannot locate seccfg."
                    .to_string(),
                FormatDetected { format } => format!("Seccfg format: {}", format.display()),
                UnknownFormat => "Unknown seccfg format: neither V3 nor V4.".to_string(),
                ReadV3Failed { error } => format!("Could not read seccfg V3: {error}"),
                ReadV4Failed { error } => format!("Could not read seccfg: {error}"),
                BackupReadV3Failed { error } => {
                    format!("Cannot back up seccfg V3: {error}")
                }
                BackupReadV4Failed { error } => format!("Cannot back up seccfg: {error}"),
                BackupUnknownFormat => "Cannot back up seccfg: unknown format.".to_string(),
                BackupAddressNotFound => {
                    "Cannot back up seccfg: no GPT/PMT entry and no explicit address."
                        .to_string()
                }
                BackupFailed { error } => format!("Cannot back up seccfg: {error}"),
                BackupSaved { path, sha256 } => {
                    format!("Seccfg backup saved: {path} (SHA-256 {sha256})")
                }
                BackupAbortedFormatNotDetected => {
                    "Seccfg backup aborted: format not detected.".to_string()
                }
                DryRunEnabled => "DRY-RUN enabled: nothing is written to the device.".to_string(),
                DryRunPlanHeader => "Dry-run plan:".to_string(),
                DryRunNoBackup => "Dry-run: no backup is taken (dry-run writes nothing); the live write takes a fresh backup first.".to_string(),
                WriteAbortedBackupFailed => {
                    "Seccfg write aborted: the backup failed (see above). Nothing was written."
                        .to_string()
                }
                WriteWithoutBackupWarning => {
                    "WARNING: writing seccfg WITHOUT a backup (operator override).".to_string()
                }
                WriteV3Failed { error } => format!("Could not write seccfg V3: {error}"),
                WriteV4Failed { error } => format!("Could not write seccfg: {error}"),
                WriteUnknownFormat => "Seccfg write aborted: unknown format.".to_string(),
                RestoreV3Failed { error } => {
                    format!("Could not restore seccfg V3: {error}")
                }
                RestoreV4Failed { error } => format!("Could not restore seccfg: {error}"),
                RestoreUnknownFormat => {
                    "Cannot restore seccfg: unknown backup format.".to_string()
                }
            },
            ChainLang::Spanish => match self {
                PartitionReadFailed { error } => {
                    format!("No se pudo leer el seccfg: {error}")
                }
                // Solo existía en la GUI: traducción al español de ese
                // mensaje, sin uso en la consola hoy.
                ReadAtFailed { address, error } => {
                    format!("No se pudo leer el seccfg en 0x{address:08x}: {error}")
                }
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                AddressTooBig { address } => {
                    format!("La dirección del seccfg 0x{address:x} no cabe en u32.")
                }
                // Excepción documentada: la consola vieja
                // llamaba a read_partition_any sin más, así
                // que su mensaje era el error de lectura (con
                // el texto del protocolo en inglés, incluido
                // el prefijo "protocol error: " del Display de
                // ChannelError); la GUI tenía su propio
                // mensaje. Se conservan los dos tal cual.
                NoTableNoAddress => "No se pudo leer el seccfg: protocol error: read_partition_any needs a GPT table, a PMT table, or both"
                    .to_string(),
                // Solo lo anuncia la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                FormatDetected { format } => {
                    format!("Formato de seccfg: {}", format.display())
                }
                UnknownFormat => "Formato de seccfg desconocido (ni V3 ni V4).".to_string(),
                ReadV3Failed { error } => {
                    format!("No se pudo leer el seccfg V3: {error}")
                }
                ReadV4Failed { error } => format!("No se pudo leer el seccfg: {error}"),
                BackupReadV3Failed { error } => {
                    format!("Copia falló: no se pudo leer el seccfg V3: {error}")
                }
                BackupReadV4Failed { error } => {
                    format!("Copia falló: no se pudo leer el seccfg: {error}")
                }
                BackupUnknownFormat => "Copia falló: formato de seccfg desconocido.".to_string(),
                BackupAddressNotFound => {
                    "Copia falló: partición seccfg no encontrada en las tablas.".to_string()
                }
                BackupFailed { error } => format!("Copia falló: {error}"),
                BackupSaved { path, sha256 } => {
                    format!("Copia de seccfg guardada: {path} (SHA-256 {sha256})")
                }
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                BackupAbortedFormatNotDetected => {
                    "Copia de seccfg cancelada: formato no detectado.".to_string()
                }
                DryRunEnabled => {
                    "DRY-RUN activado: no se escribe nada en el equipo ni se copia nada a disco."
                        .to_string()
                }
                // Igual en los dos lados.
                DryRunPlanHeader => "Dry-run plan:".to_string(),
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                DryRunNoBackup => "Dry-run: no se toma copia (el dry-run no escribe nada); la escritura en vivo toma una copia fresca primero.".to_string(),
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                WriteAbortedBackupFailed => {
                    "Escritura de seccfg cancelada: la copia falló (ver arriba). No se escribió nada."
                        .to_string()
                }
                WriteWithoutBackupWarning => {
                    "AVISO: se escribe el seccfg SIN copia de seguridad (anulación del operador)."
                        .to_string()
                }
                WriteV3Failed { error } => {
                    format!("No se pudo escribir el seccfg V3: {error}")
                }
                WriteV4Failed { error } => format!("No se pudo escribir el seccfg: {error}"),
                // Las dos ramas muertas, cada una con su texto
                // viejo: la consola decía el formato y la GUI
                // que se cancelaba.
                WriteUnknownFormat => "Formato de seccfg desconocido (ni V3 ni V4).".to_string(),
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                RestoreV3Failed { error } => {
                    format!("No se pudo restaurar el seccfg V3: {error}")
                }
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                RestoreV4Failed { error } => {
                    format!("No se pudo restaurar el seccfg: {error}")
                }
                // Solo existía en la GUI: traducción al español de ese mensaje; en la consola es línea nueva.
                RestoreUnknownFormat => {
                    "No se puede restaurar el seccfg: formato de backup desconocido.".to_string()
                }
            },
        }
    }
}

/// Contexto de la lectura del seccfg actual: el prefijo del
/// error cambia (la copia dice "Copia falló: ..." en la
/// consola y "Cannot back up seccfg: ..." en la GUI; la
/// lectura dice "No se pudo leer..." / "Could not read...").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeccfgReadContext {
    Read,
    Backup,
}

/// Resultado de detectar el formato del seccfg: encontrado,
/// desconocido, o no se pudo leer (el motivo ya quedó en el
/// log). La consola distingue el fallo de lectura (termina
/// en silencio) del formato desconocido (termina con el
/// mensaje de finish); la GUI termina con mensaje en los dos
/// casos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeccfgDetect {
    Found(SecCfgFormat),
    Unknown,
    ReadFailed,
}

/// El seccfg actual leído y verificado: lo que necesita la
/// copia (bytes tal cual + algoritmo + estado de bloqueo) y
/// la presentación (display() del seccfg leído, igual en los
/// dos idiomas).
pub(crate) struct CurrentSeccfg {
    pub(crate) raw: Vec<u8>,
    pub(crate) algo: String,
    pub(crate) lock: String,
    pub(crate) display: String,
}

/// Una copia de seccfg guardada en disco: lo que necesita la
/// GUI para el centinela SECCFG-BACKUP (y el estado del
/// panel) y la línea de confirmación.
pub(crate) struct SeccfgBackup {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) format: SecCfgFormat,
    pub(crate) lock: String,
    pub(crate) address: u64,
}

/// Dirección del seccfg para la copia y el centinela de
/// estado actual: explícita si se dio, si no por GPT y si no
/// por PMT. None si no se puede localizar.
pub(crate) fn seccfg_address(
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    explicit_address: Option<u64>,
) -> Option<u64> {
    if let Some(address) = explicit_address {
        return Some(address);
    }
    partition_range(gpt, pmt, SECCFG_PARTITION_NAME).map(|(offset, _size)| offset)
}

/// Lee los primeros bytes de la partición seccfg para
/// detectar su formato (V3 o V4) antes de leerla o
/// escribirla: por GPT o PMT si hay tabla, o por la dirección
/// explícita si no (reintento si la tabla no resuelve). Con
/// `announce_format` anuncia además el formato detectado
/// (solo lo hacía la GUI; la consola no gana líneas nuevas).
/// Devuelve si se encontró, si el formato es desconocido o si
/// no se pudo leer (el motivo ya quedó en el log).
pub(crate) fn detect_seccfg(
    out: &mut SeccfgOut,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    explicit_address: Option<u64>,
    announce_format: bool,
) -> SeccfgDetect {
    // 16 bytes bastan: el prefijo V3 mide 12 y la magia V4 son
    // los 4 primeros bytes.
    let bytes = if gpt.is_some() || pmt.is_some() {
        match session.read_partition_any(SECCFG_PARTITION_NAME, gpt, pmt, 16) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                out.say(SeccfgMsg::PartitionReadFailed {
                    error: error.to_string(),
                });
                match explicit_address {
                    Some(address) => read_at_explicit(out, session, address),
                    None => None,
                }
            }
        }
    } else {
        match explicit_address {
            Some(address) => read_at_explicit(out, session, address),
            None => {
                out.say(SeccfgMsg::NoTableNoAddress);
                None
            }
        }
    };
    let Some(bytes) = bytes else {
        return SeccfgDetect::ReadFailed;
    };
    let format = detect_seccfg_format(&bytes);
    match format {
        SecCfgFormat::V3 | SecCfgFormat::V4 => {
            if announce_format {
                out.say(SeccfgMsg::FormatDetected { format });
            }
            SeccfgDetect::Found(format)
        }
        SecCfgFormat::Unknown => {
            out.say(SeccfgMsg::UnknownFormat);
            SeccfgDetect::Unknown
        }
    }
}

/// Lee los 16 primeros bytes por la dirección explícita
/// (reintento cuando la tabla no resuelve, o único camino
/// sin tabla): None tras mandar el motivo.
fn read_at_explicit(
    out: &mut SeccfgOut,
    session: &mut DaSession,
    address: u64,
) -> Option<Vec<u8>> {
    match u32::try_from(address) {
        Ok(address) => match session.read_flash(address, 16) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                out.say(SeccfgMsg::ReadAtFailed {
                    address,
                    error: error.to_string(),
                });
                None
            }
        },
        Err(_) => {
            out.say(SeccfgMsg::AddressTooBig { address });
            None
        }
    }
}

/// Lee y verifica el seccfg actual (V3 o V4): la lectura
/// verifica el hash (con el motor SEJ si es HW). Devuelve
/// los bytes tal cual, el algoritmo, el estado de bloqueo y
/// el display, o None tras mandar el motivo. El contexto
/// decide el prefijo del error (lectura o copia).
pub(crate) fn read_current_seccfg(
    out: &mut SeccfgOut,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    explicit_address: Option<u64>,
    format: SecCfgFormat,
    context: SeccfgReadContext,
) -> Option<CurrentSeccfg> {
    match format {
        SecCfgFormat::V3 => match read_seccfg_v3(session, gpt, explicit_address) {
            Ok(current) => {
                let display = current.display();
                Some(CurrentSeccfg {
                    raw: current.raw,
                    algo: current.algo.display().to_string(),
                    lock: current.attr.display().to_string(),
                    display,
                })
            }
            Err(error) => {
                out.say(match context {
                    SeccfgReadContext::Read => SeccfgMsg::ReadV3Failed {
                        error: error.to_string(),
                    },
                    SeccfgReadContext::Backup => SeccfgMsg::BackupReadV3Failed {
                        error: error.to_string(),
                    },
                });
                None
            }
        },
        SecCfgFormat::V4 => match read_seccfg(session, gpt, explicit_address) {
            Ok(current) => {
                let display = current.display();
                Some(CurrentSeccfg {
                    raw: current.raw,
                    algo: current.algo.display().to_string(),
                    lock: current.lock.display().to_string(),
                    display,
                })
            }
            Err(error) => {
                out.say(match context {
                    SeccfgReadContext::Read => SeccfgMsg::ReadV4Failed {
                        error: error.to_string(),
                    },
                    SeccfgReadContext::Backup => SeccfgMsg::BackupReadV4Failed {
                        error: error.to_string(),
                    },
                });
                None
            }
        },
        SecCfgFormat::Unknown => {
            out.say(match context {
                SeccfgReadContext::Read => SeccfgMsg::UnknownFormat,
                SeccfgReadContext::Backup => SeccfgMsg::BackupUnknownFormat,
            });
            None
        }
    }
}

/// Toma una copia de seguridad del seccfg actual en disco
/// (directorio `seccfg-backups` bajo %LOCALAPPDATA%\ALEJA
/// Tool): localiza la dirección (explícita, GPT o PMT), lee
/// y verifica el seccfg actual y guarda los bytes tal cual,
/// con sidecar JSON. Devuelve el registro de la copia, o
/// None (tras mandar el motivo) si algo falló: quien llama
/// NO escribe nada sin copia. La línea de confirmación
/// ("Copia de seccfg guardada..." / "Seccfg backup saved...")
/// y el centinela SECCFG-BACKUP de la GUI los emite quien
/// llama desde el registro, en su orden.
pub(crate) fn backup_current_seccfg(
    out: &mut SeccfgOut,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    pmt: Option<&PmtTable>,
    explicit_address: Option<u64>,
    format: SecCfgFormat,
) -> Option<SeccfgBackup> {
    let Some(address) = seccfg_address(gpt, pmt, explicit_address) else {
        out.say(SeccfgMsg::BackupAddressNotFound);
        return None;
    };
    // Leer y verificar el seccfg actual (mismo camino que la
    // lectura): si no verifica, no hay copia.
    let Some(current) =
        read_current_seccfg(out, session, gpt, explicit_address, format, SeccfgReadContext::Backup)
    else {
        return None;
    };
    let timestamp = match timestamp_now() {
        Ok(timestamp) => timestamp,
        Err(error) => {
            out.say(SeccfgMsg::BackupFailed {
                error: error.to_string(),
            });
            return None;
        }
    };
    let dir = match default_backup_dir("seccfg-backups") {
        Ok(dir) => dir,
        Err(error) => {
            out.say(SeccfgMsg::BackupFailed {
                error: error.to_string(),
            });
            return None;
        }
    };
    let path = dir.join(seccfg_backup_filename(format, &timestamp));
    let meta = SeccfgBackupMeta {
        algo: current.algo.clone(),
        lock: current.lock.clone(),
        hw_code: session.hw_code,
    };
    match save_seccfg_backup(&path, format, address, &current.raw, &meta) {
        Ok(path) => {
            let sha256 = sha256_hex(&current.raw);
            Some(SeccfgBackup {
                path: path.display().to_string(),
                sha256,
                format,
                lock: current.lock,
                address,
            })
        }
        Err(error) => {
            out.say(SeccfgMsg::BackupFailed {
                error: error.to_string(),
            });
            None
        }
    }
}

/// Escribe el seccfg (bloquear/desbloquear) por
/// write_seccfg / write_seccfg_v3, con sus guardas (verificar
/// antes, no-op, dry-run, readback + restauración). Emite el
/// informe y, en dry-run, la cabecera del plan y el plan. La
/// copia de seguridad previa y la confirmación NO están aquí:
/// las hace quien llama (la consola con sus preguntas, la GUI
/// con su job y su ventana).
pub(crate) fn write_seccfg_op(
    out: &mut SeccfgOut,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    explicit_address: Option<u64>,
    format: SecCfgFormat,
    desired: SeccfgLockState,
    critical: bool,
    dry_run: bool,
) {
    match format {
        SecCfgFormat::V3 => match write_seccfg_v3(session, desired, gpt, explicit_address) {
            Ok(report) => {
                out.line(report.display());
                if dry_run {
                    out.say(SeccfgMsg::DryRunPlanHeader);
                    out.block(&session.dry_run_plan());
                }
            }
            Err(error) => out.say(SeccfgMsg::WriteV3Failed {
                error: error.to_string(),
            }),
        },
        SecCfgFormat::V4 => match write_seccfg(session, desired, critical, gpt, explicit_address)
        {
            Ok(report) => {
                out.line(report.display());
                if dry_run {
                    out.say(SeccfgMsg::DryRunPlanHeader);
                    out.block(&session.dry_run_plan());
                }
            }
            Err(error) => out.say(SeccfgMsg::WriteV4Failed {
                error: error.to_string(),
            }),
        },
        SecCfgFormat::Unknown => out.say(SeccfgMsg::WriteUnknownFormat),
    }
}

/// Restaura el seccfg desde un backup por restore_seccfg /
/// restore_seccfg_v3, que verifican el backup con la sesión
/// (hash HW incluido), no hacen nada si el equipo ya está en
/// ese estado, y en dry-run solo validan y anotan el plan.
/// Emite el informe y, en dry-run, la cabecera del plan y el
/// plan. Solo la GUI tiene este flujo (la consola no
/// restaura); los mensajes en español son traducciones al
/// español de los de la GUI (en la consola, líneas nuevas).
pub(crate) fn restore_seccfg_op(
    out: &mut SeccfgOut,
    session: &mut DaSession,
    gpt: Option<&GptTable>,
    explicit_address: Option<u64>,
    format: SecCfgFormat,
    backup_bytes: &[u8],
    dry_run: bool,
) {
    match format {
        SecCfgFormat::V3 => match restore_seccfg_v3(session, gpt, explicit_address, backup_bytes)
        {
            Ok(report) => {
                out.line(report.display());
                if dry_run {
                    out.say(SeccfgMsg::DryRunPlanHeader);
                    out.block(&session.dry_run_plan());
                }
            }
            Err(error) => out.say(SeccfgMsg::RestoreV3Failed {
                error: error.to_string(),
            }),
        },
        SecCfgFormat::V4 => match restore_seccfg(session, gpt, explicit_address, backup_bytes) {
            Ok(report) => {
                out.line(report.display());
                if dry_run {
                    out.say(SeccfgMsg::DryRunPlanHeader);
                    out.block(&session.dry_run_plan());
                }
            }
            Err(error) => out.say(SeccfgMsg::RestoreV4Failed {
                error: error.to_string(),
            }),
        },
        SecCfgFormat::Unknown => out.say(SeccfgMsg::RestoreUnknownFormat),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los mensajes de los flujos de seccfg, en los dos
    /// idiomas, con las líneas exactas que emitían la consola
    /// y la GUI antes de la unificación.
    #[test]
    fn seccfg_messages_render_both_languages() {
        assert_eq!(
            SeccfgMsg::PartitionReadFailed {
                error: "boom".to_string()
            }
            .render(ChainLang::English),
            "Could not read the seccfg partition: boom"
        );
        assert_eq!(
            SeccfgMsg::PartitionReadFailed {
                error: "boom".to_string()
            }
            .render(ChainLang::Spanish),
            "No se pudo leer el seccfg: boom"
        );
        assert_eq!(
            SeccfgMsg::ReadV3Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::English),
            "Could not read seccfg V3: boom"
        );
        assert_eq!(
            SeccfgMsg::ReadV3Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::Spanish),
            "No se pudo leer el seccfg V3: boom"
        );
        assert_eq!(
            SeccfgMsg::ReadV4Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::English),
            "Could not read seccfg: boom"
        );
        assert_eq!(
            SeccfgMsg::ReadV4Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::Spanish),
            "No se pudo leer el seccfg: boom"
        );
        assert_eq!(
            SeccfgMsg::BackupReadV3Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::English),
            "Cannot back up seccfg V3: boom"
        );
        assert_eq!(
            SeccfgMsg::BackupReadV3Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::Spanish),
            "Copia falló: no se pudo leer el seccfg V3: boom"
        );
        assert_eq!(
            SeccfgMsg::BackupSaved {
                path: "C:\\backups\\seccfg-v4-x.bin".to_string(),
                sha256: "ab12".to_string(),
            }
            .render(ChainLang::English),
            "Seccfg backup saved: C:\\backups\\seccfg-v4-x.bin (SHA-256 ab12)"
        );
        assert_eq!(
            SeccfgMsg::BackupSaved {
                path: "C:\\backups\\seccfg-v4-x.bin".to_string(),
                sha256: "ab12".to_string(),
            }
            .render(ChainLang::Spanish),
            "Copia de seccfg guardada: C:\\backups\\seccfg-v4-x.bin (SHA-256 ab12)"
        );
        assert_eq!(
            SeccfgMsg::WriteV3Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::English),
            "Could not write seccfg V3: boom"
        );
        assert_eq!(
            SeccfgMsg::WriteV3Failed {
                error: "boom".to_string()
            }
            .render(ChainLang::Spanish),
            "No se pudo escribir el seccfg V3: boom"
        );
        assert_eq!(
            SeccfgMsg::UnknownFormat.render(ChainLang::English),
            "Unknown seccfg format: neither V3 nor V4."
        );
        assert_eq!(
            SeccfgMsg::UnknownFormat.render(ChainLang::Spanish),
            "Formato de seccfg desconocido (ni V3 ni V4)."
        );
        assert_eq!(
            SeccfgMsg::DryRunEnabled.render(ChainLang::English),
            "DRY-RUN enabled: nothing is written to the device."
        );
        assert_eq!(
            SeccfgMsg::DryRunEnabled.render(ChainLang::Spanish),
            "DRY-RUN activado: no se escribe nada en el equipo ni se copia nada a disco."
        );
    }

    /// Las marcas que lee el panel de seccfg de la GUI
    /// (`note_seccfg_line` en panels_mtk_seccfg.rs) no
    /// cambian: los centinelas van con el formato exacto que
    /// parsea, y la copia guardada sale en inglés en la rama
    /// que lee la GUI.
    #[test]
    fn seccfg_sentinel_lines_stay_stable() {
        // El centinela de copia lo emite la GUI desde el
        // registro tipado; el formato es el que parsea
        // note_seccfg_line: ruta | sha256= | formato |
        // lock= | at=0x.
        let backup = SeccfgBackup {
            path: "C:\\backups\\seccfg-v4-x.bin".to_string(),
            sha256: "ab12".to_string(),
            format: SecCfgFormat::V4,
            lock: "unlock".to_string(),
            address: 0x1234_0000,
        };
        let sentinel = format!(
            "SECCFG-BACKUP: {} | sha256={} | {} | lock={} | at=0x{:x}",
            backup.path,
            backup.sha256,
            backup.format.display(),
            backup.lock,
            backup.address
        );
        assert_eq!(
            sentinel,
            "SECCFG-BACKUP: C:\\backups\\seccfg-v4-x.bin | sha256=ab12 | SecCfg V4 | lock=unlock | at=0x12340000"
        );
        let current = format!(
            "SECCFG-CURRENT: {} | lock={} | algo={} | at=0x{:x}",
            SecCfgFormat::V4.display(),
            "unlock",
            "Hw",
            0x1234_0000u64
        );
        assert_eq!(
            current,
            "SECCFG-CURRENT: SecCfg V4 | lock=unlock | algo=Hw | at=0x12340000"
        );
    }
}
