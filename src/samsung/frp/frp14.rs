//! Samsung FRP bypass, familia TalkBack -> Chrome (Android 14/15).
//!
//! Guía paso a paso (casi todo manual, en el teléfono) más la mitad
//! por ADB una vez que hay acceso. Este módulo NO escribe en flash
//! en ningún punto: solo guía al usuario y manda comandos `settings`
//! y `am start` por ADB. No descarga APKs ni guarda URLs de
//! descarga de terceros: el usuario elige la fuente del APK.
//!
//! # Fuentes (solo documentos, nunca código de terceros)
//!
//! - frp-freedom (youngrichu), README y `FRP Bypass Methods
//!   research.md`, leídos el 2026-11-17:
//!   <https://github.com/youngrichu/frp-freedom>
//!   Su documento de investigación dice que en Samsung Android
//!   14/15 se activa TalkBack, se llega a Chrome con comandos de
//!   voz y se instalan APKs que quitan los flags de FRP, con
//!   vídeos de mediados de 2025 en Galaxy A04 y S24 y tasas de
//!   éxito del 90%+ "en dispositivos compatibles". Esas cifras
//!   son afirmaciones del proyecto, sin metodología publicada:
//!   aquí se tratan como no verificadas (ver `FRP14_NOTES`).
//!   Su PRD no se pudo abrir directamente esta vez (no se
//!   localizó su URL); se usan las prácticas que la §14.4 de
//!   docs/learning-resources.md ya resume de él: copia de seguridad
//!   antes de escribir, límite de 3 intentos por equipo y día,
//!   registro de auditoría, verificación de propiedad y
//!   procesado local.
//! - androidsolve.com, "Bypass FRP Using TalkBack: 2025 Guide
//!   (Does It Work?)", David Lee, actualizado 2026-11-17:
//!   <https://www.androidsolve.com/methods/frp-bypass-with-talkback.htm>
//!   Pruebas propias del autor: el camino clásico de TalkBack
//!   (gesto en L -> TalkBack Settings -> Help & Feedback ->
//!   YouTube -> Chrome) está parcheado en Android 12+; en
//!   Samsung One UI 5.0 (Android 13)+ lo marca como no viable
//!   (sin gesto en L, sin Help & Feedback, enlaces restantes
//!   en visor interno restringido). Por eso el paso 2 de la
//!   guía es un diagnóstico go/no-go: si no hay salida a un
//!   navegador completo, el método está parcheado en ese equipo
//!   y no se pierde tiempo.
//! - Vídeos de la comunidad de septiembre de 2026 (resúmenes
//!   públicos): una variante del flujo sigue mostrándose en
//!   Samsung — tutorial de TalkBack, menú de accesibilidad,
//!   Chrome, descarga de un APK de bypass, instalador Nova
//!   Launcher, opciones de desarrollador y marcador `*#0*#`
//!   (SysDump) — pero solo se conocen por resúmenes de vídeo,
//!   no por un paso a paso verificado. Aquí va como paso
//!   opcional marcado con su incertidumbre.
//!
//! # Qué parte es manual y qué parte hace la herramienta
//!
//! Manual en el teléfono (la herramienta solo muestra la guía y
//! anota el estado de cada paso): activar TalkBack, abrir su
//! menú, llegar a Chrome, descargar e instalar el APK, y el
//! restablecimiento de fábrica final. La herramienta NO puede
//! pulsar la pantalla ni hablar por voz: no hay forma de
//! automatizar esos pasos por USB sin ADB previo, y ADB previo
//! es justo lo que el bloqueo impide.
//!
//! Código real de la herramienta: la guía con estado por paso
//! (`Frp14Guide`), el diagnóstico go/no-go, la sonda de versión
//! por ADB (`probe_android_version`), la mitad por ADB
//! (`run_frp14_adb_bypass`, que reutiliza
//! `run_manual_frp_bypass` de `frp.rs`), la verificación de
//! lectura de los flags (`verify_setup_flags`, solo tras
//! reconectar después del reinicio), la apertura de Chrome por
//! ADB (`open_chrome_url`, solo con ADB ya activo) y el límite
//! de intentos por equipo y día (`Frp14AttemptLog`, práctica
//! del PRD de frp-freedom).
//!
//! # Advertencias honestas
//!
//! - Las tasas de éxito del 90%+ (research doc) y del 85-95%
//!   en Samsung (tabla del README) son afirmaciones del
//!   proyecto fuente, no medidas nuestras. Otras fuentes
//!   (androidsolve, noviembre de 2025) dicen que el método
//!   clásico no funciona en Android 12+. El resultado real
//!   depende del modelo y del parche de seguridad mensual:
//!   por eso la guía empieza por el diagnóstico y registra
//!   cada intento.
//! - Los APKs de bypass de terceros son riesgo de malware (lo
//!   advierte el propio documento de investigación). La
//!   herramienta no recomienda ningún sitio ni APK concreto:
//!   el usuario aporta la fuente y asume el riesgo.
//! - Solo para equipos propios o con autorización del dueño
//!   (verificación de propiedad, práctica del PRD): el paso 1
//!   de la guía lo recuerda antes de tocar nada.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::adb::transport::AdbShell;
use crate::core::bulk_channel::ChannelError;
use crate::samsung::frp::{
    run_manual_frp_bypass, ManualFrpReport, MANUAL_FRP_OPEN_SETTINGS_COMMAND,
};

/// Nivel de API de Android 14.
pub const ANDROID_14_SDK: u32 = 34;
/// Nivel de API de Android 15.
pub const ANDROID_15_SDK: u32 = 35;
/// Máximo de intentos por equipo y día (práctica del PRD de
/// frp-freedom, §14.4): en un laboratorio con equipos escasos,
/// insistir sobre un equipo que ya falló solo aumenta el riesgo.
pub const FRP14_MAX_ATTEMPTS_PER_DAY: u32 = 3;
/// Segundos de un día, para el cálculo del día actual en
/// `Frp14AttemptLog`.
pub const SECONDS_PER_DAY: u64 = 86_400;
/// Actividad principal de Chrome, para abrirlo por ADB.
/// Sintaxis `am start -n <componente> -a VIEW -d <url>`
/// verificada en varias fuentes públicas (repeato.app,
/// copyprogramming.com y guías de deep links de Android).
// Actividad principal de Chrome (método FRP 2025): se conserva para abrir URLs por ADB.
#[allow(dead_code)]
pub const CHROME_MAIN_ACTIVITY: &str = "com.android.chrome/com.google.android.apps.chrome.Main";
/// Acción VIEW de Android, para abrir una URL en el navegador.
// Acción VIEW de Android (método FRP 2025): se conserva para abrir URLs por ADB.
#[allow(dead_code)]
pub const INTENT_ACTION_VIEW: &str = "android.intent.action.VIEW";

/// Notas de honestidad que la guía muestra antes de empezar:
/// qué tasas son afirmaciones sin verificar y qué contradicción
/// hay entre las fuentes.
pub const FRP14_NOTES: &str = "Las tasas de exito del 90%+ (frp-freedom, videos de \
    mediados de 2025 en Galaxy A04 y S24) son afirmaciones del proyecto fuente, sin \
    metodologia publicada. Otras fuentes (androidsolve, nov. 2025) dicen que el \
    camino clasico de TalkBack esta parcheado en Android 12+. El resultado depende \
    del modelo y del parche de seguridad mensual: primero el diagnostico (paso 2); \
    si no hay salida a un navegador completo, el metodo esta parcheado en este equipo.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frp14StepKind {
    /// Paso manual en el teléfono (la herramienta solo guía).
    Manual,
    /// Comprobación go/no-go: decide si merece la pena seguir.
    Diagnostic,
    /// Paso que ejecuta la herramienta por ADB.
    Adb,
}

impl Frp14StepKind {
    /// Etiqueta corta para la guía.
    pub fn label(&self) -> &'static str {
        match self {
            Frp14StepKind::Manual => "manual",
            Frp14StepKind::Diagnostic => "diagnostico",
            Frp14StepKind::Adb => "ADB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frp14StepStatus {
    Pending,
    Done,
    Failed,
    Skipped,
}

impl Frp14StepStatus {
    /// Marca de una letra para la guía.
    pub fn marker(&self) -> &'static str {
        match self {
            Frp14StepStatus::Pending => "[ ]",
            Frp14StepStatus::Done => "[x]",
            Frp14StepStatus::Failed => "[!]",
            Frp14StepStatus::Skipped => "[-]",
        }
    }
}

/// Un paso de la guía TalkBack -> Chrome.
#[derive(Debug, Clone)]
pub struct Frp14Step {
    /// Identificador estable (para `Frp14Guide::mark`).
    pub id: &'static str,
    /// Título corto que muestra el menú.
    pub title: &'static str,
    /// Qué tipo de paso es (manual, diagnóstico o ADB).
    pub kind: Frp14StepKind,
    /// Estado actual del paso.
    pub status: Frp14StepStatus,
    /// Instrucciones que el usuario sigue en el teléfono (o lo
    /// que hace la herramienta, en los pasos ADB). Texto de
    /// interfaz en español, como el resto del menú.
    pub instructions: &'static str,
    /// Incertidumbre conocida del paso, si la hay: qué parte no
    /// está verificada y de qué depende. None si el paso es
    /// mecánico (pulsar botones) o código propio verificado.
    pub uncertainty: Option<&'static str>,
}

// Paso de la guía FRP 2025: consultas de estado que se conservan para la consola/GUI.
#[allow(dead_code)]
impl Frp14Step {
    fn new(
        id: &'static str,
        title: &'static str,
        kind: Frp14StepKind,
        instructions: &'static str,
        uncertainty: Option<&'static str>,
    ) -> Self {
        Self {
            id,
            title,
            kind,
            status: Frp14StepStatus::Pending,
            instructions,
            uncertainty,
        }
    }

    /// True si el paso está marcado como hecho.
    pub fn is_done(&self) -> bool {
        self.status == Frp14StepStatus::Done
    }

    /// Una línea para la lista de pasos: número, marca, título
    /// y tipo.
    pub fn summary(&self) -> String {
        format!(
            "{} {} ({})",
            self.status.marker(),
            self.title,
            self.kind.label()
        )
    }

    /// Texto completo del paso: título, instrucciones y, si la
    /// hay, la incertidumbre marcada como tal.
    pub fn display(&self) -> String {
        let mut out = format!(
            "{} ({})\n{}",
            self.title,
            self.kind.label(),
            self.instructions
        );
        if let Some(uncertainty) = self.uncertainty {
            out.push_str(&format!("\nSin verificar: {uncertainty}"));
        }
        out
    }
}

/// Los pasos del flujo TalkBack -> Chrome en Samsung Android
/// 14/15, en orden. El llamador los mete en un `Frp14Guide`
/// y va marcando el estado de cada uno a medida que el usuario
/// confirma en el menú. Los textos son de interfaz (español,
/// como el resto del menú); los identificadores y comentarios,
/// en inglés.
pub fn talkback_chrome_steps() -> Vec<Frp14Step> {
    vec![
        Frp14Step::new(
            "ownership",
            "Confirmar propiedad y anotar el equipo",
            Frp14StepKind::Manual,
            "Antes de tocar nada: confirma que el equipo es tuyo o que tienes \
             autorizacion del dueno. Anota modelo, IMEI/serie, version de Android \
             y parche de seguridad (Ajustes > Acerca del telefono, si se puede ver, \
             o `Informacion del equipo` de esta herramienta en modo MTP/ADB). Sin \
             esos datos no se puede saber despues que se probo en cada equipo.",
            None,
        ),
        Frp14Step::new(
            "diagnostic",
            "Diagnostico go/no-go: hay salida a un navegador?",
            Frp14StepKind::Diagnostic,
            "En la primera pantalla del asistente, manten pulsados Subir + Bajar \
             volumen 3 segundos para activar TalkBack. Abre su menu con un toque \
             de tres dedos (en Android 11+ ya no vale el gesto en L). Busca \
             'Help & Feedback' en TalkBack Settings o cualquier enlace saliente \
             ('Privacy Policy', 'Use Morse Code'): tocalo dos veces. SI abre una \
             ventana completa de Chrome desde la que se puede navegar, el metodo \
             puede funcionar: marca este paso como hecho y sigue. SI el menu no \
             existe o el enlace no hace nada / abre un visor interno restringido, \
             marca este paso como FALLO y para aqui: el metodo esta parcheado en \
             este equipo y seguir es perder el tiempo. Con TalkBack activo se \
             selecciona con un toque y se confirma con doble toque; para desplazar, \
             dos dedos.",
            Some(
                "androidsolve (nov. 2025) marca este camino como parcheado en \
                 Android 12+ y no viable en Samsung One UI 5.0 (Android 13)+, \
                 mientras frp-freedom cita videos de mediados de 2025 en A04/S24 \
                 con 90%+ de exito. El diagnostico es lo que resuelve la \
                 contradiccion en este equipo concreto.",
            ),
        ),
        Frp14Step::new(
            "talkback-menu",
            "Recorrer el menu de TalkBack hasta su ajuste",
            Frp14StepKind::Manual,
            "Desde el menu de TalkBack, entra en 'TalkBack Settings'. Completa el \
             tutorial de TalkBack si lo pide: en las variantes de 2025/2026 el \
             acceso a Chrome sale del menu de accesibilidad tras el tutorial, no \
             del gesto en L clasico. Si el menu que ves no se parece a esto, \
             vuelve al paso 2 y revisa el diagnostico antes de seguir.",
            Some(
                "la ruta exacta del menu cambia con la version de One UI y el \
                 parche mensual; el gesto en L clasico ya no existe en Android \
                 11+. La variante del tutorial + menu de accesibilidad solo se \
                 conoce por resumenes de videos de la comunidad (sept. 2026), \
                 no por un paso a paso verificado.",
            ),
        ),
        Frp14Step::new(
            "open-chrome",
            "Abrir Chrome desde TalkBack",
            Frp14StepKind::Manual,
            "Segun el documento de investigacion de frp-freedom, con TalkBack \
             activo se usa el comando de voz 'Open Chrome'. En el camino clasico, \
             la salida es: Help & Feedback -> articulo con video de YouTube -> \
             tocar el video -> tocar su titulo (abre YouTube) -> icono de usuario \
             -> Settings -> About -> 'Google Privacy Policy' o 'YouTube Terms of \
             Service' (abre Chrome). Usa el camino que el diagnostico haya \
             confirmado que existe en este equipo.",
            Some(
                "el comando de voz es lo que afirma el documento de frp-freedom; \
                 no lo hemos verificado en hardware. El camino clasico por YouTube \
                 solo existe si el diagnostico encontro Help & Feedback, que en \
                 Android 12+ esta eliminado por diseno.",
            ),
        ),
        Frp14Step::new(
            "download-apk",
            "Descargar el APK de bypass en Chrome",
            Frp14StepKind::Manual,
            "En Chrome, descarga un APK de bypass FRP que corresponda a la \
             version de Android del equipo (el documento de frp-freedom nombra \
             como ejemplos Easy Flashing FRP Bypass 8.0, RootJunky FRP Bypass o \
             FRP Hijacker). Esta herramienta NO descarga nada ni guarda ninguna \
             direccion de descarga: la fuente la eliges tu. OJO: los APKs de \
             bypass de terceros son riesgo de malware; descarga solo de una \
             fuente en la que confies y revisa el archivo antes de instalarlo.",
            Some(
                "los nombres de APK y sus sitios cambian con frecuencia y ninguno \
                 esta verificado por nosotros; el propio documento de investigacion \
                 advierte del riesgo de malware.",
            ),
        ),
        Frp14Step::new(
            "install-apk",
            "Instalar el APK y abrirlo",
            Frp14StepKind::Manual,
            "Cuando Chrome pida permiso, permite 'Instalar apps desconocidas' \
             solo para Chrome e instala el APK. Abrelo: segun el APK, anade una \
             cuenta de Google o te deja fijar un nuevo PIN/patron, o simplemente \
             abre Ajustes. Si el APK solo abre Ajustes, sigue desde ahi: el \
             objetivo es salir del asistente bloqueado, no el APK en si.",
            Some(
                "lo que hace cada APK varia y ninguno esta verificado por \
                 nosotros; algunos solo abren Ajustes y el bypass real es el \
                 de los pasos siguientes.",
            ),
        ),
        Frp14Step::new(
            "sysdump-variant",
            "Variante Samsung (opcional): marcador *#0*#",
            Frp14StepKind::Manual,
            "OPCIONAL, solo si el flujo que sigues lo pide: abre el marcador de \
             llamadas y marca *#0*# para entrar en el menu SysDump (diagnostico \
             de hardware de Samsung). Desde ahi, segun la variante, se abre \
             Chrome por un acceso oculto. Si *#0*# no hace nada en este equipo, \
             salta este paso: no es parte del camino principal.",
            Some(
                "esta variante solo se conoce por resumenes de videos de la \
                 comunidad de sept. 2026 (con Nova Launcher y opciones de \
                 desarrollador de por medio); no hay un paso a paso verificado \
                 ni sabemos en que modelos/parches funciona.",
            ),
        ),
        Frp14Step::new(
            "enable-adb",
            "Activar la depuracion USB (si el bypass lo permite)",
            Frp14StepKind::Manual,
            "Si el APK o Ajustes te dejan entrar: Ajustes -> Acerca del telefono \
             -> toca 7 veces 'Numero de compilacion' para activar las opciones de \
             desarrollador, y en Opciones de desarrollador activa 'Depuracion USB'. \
             Conecta el equipo al PC y acepta la huella RSA en pantalla. Solo \
             entonces la herramienta puede hacer la mitad por ADB (paso 9). Si no \
             se puede activar la depuracion, el flujo termina aqui en lo manual.",
            Some(
                "en un asistente bloqueado por FRP, llegar a las opciones de \
                 desarrollador depende por completo de que el APK haya abierto \
                 Ajustes; no hay un camino garantizado.",
            ),
        ),
        Frp14Step::new(
            "adb-half",
            "Mitad por ADB: settings + reinicio",
            Frp14StepKind::Adb,
            "Lo hace la herramienta con ADB ya activo: marca el asistente como \
             completado y el equipo como aprovisionado (los mismos comandos \
             `settings` del bypass manual de frp.rs), abre Ajustes, lee toda la \
             informacion del equipo por ADB y la deja en el informe, y reinicia. \
             Al reiniciar se corta la conexion ADB: despues hay que reconectar y \
             verificar los flags con la lectura de `verify_setup_flags`.",
            None,
        ),
        Frp14Step::new(
            "factory-reset",
            "Restablecimiento de fabrica final (manual)",
            Frp14StepKind::Manual,
            "Tras el reinicio, si el equipo entra ya sin pedir la cuenta anterior: \
             Ajustes -> Copia de seguridad y restablecimiento -> Restablecer datos \
             de fabrica. Es el ultimo paso y es manual, en el equipo: deja el \
             telefono limpio para configurarlo con la cuenta del dueno. Si tras el \
             reinicio sigue pidiendo la cuenta anterior, el bypass no cuajo: anota \
             el intento (limite de 3 por dia) y no lo reintentes en caliente.",
            None,
        ),
    ]
}

/// Guía con estado del flujo TalkBack -> Chrome. El menú la
/// crea, muestra los pasos y marca cada uno según lo que el
/// usuario confirma en el teléfono.
#[derive(Debug)]
pub struct Frp14Guide {
    steps: Vec<Frp14Step>,
}

// Guía FRP 2025: recorrido de pasos que se conserva para la consola/GUI.
#[allow(dead_code)]
impl Frp14Guide {
    /// Guía nueva con todos los pasos en pendiente.
    pub fn new() -> Self {
        Self {
            steps: talkback_chrome_steps(),
        }
    }

    /// Los pasos, en orden.
    pub fn steps(&self) -> &[Frp14Step] {
        &self.steps
    }

    /// El primer paso pendiente, si queda alguno.
    pub fn next_pending(&self) -> Option<&Frp14Step> {
        self.steps
            .iter()
            .find(|step| step.status == Frp14StepStatus::Pending)
    }

    /// Marca un paso por su id. Devuelve false si el id no
    /// existe (no se marca nada).
    pub fn mark(&mut self, id: &str, status: Frp14StepStatus) -> bool {
        for step in self.steps.iter_mut() {
            if step.id == id {
                step.status = status;
                return true;
            }
        }
        false
    }

    /// Atajo para marcar un paso como hecho.
    pub fn mark_done(&mut self, id: &str) -> bool {
        self.mark(id, Frp14StepStatus::Done)
    }

    /// Atajo para marcar un paso como fallido.
    pub fn mark_failed(&mut self, id: &str) -> bool {
        self.mark(id, Frp14StepStatus::Failed)
    }

    /// Atajo para marcar un paso como saltado.
    pub fn mark_skipped(&mut self, id: &str) -> bool {
        self.mark(id, Frp14StepStatus::Skipped)
    }

    /// True si el diagnóstico go/no-go falló: el método está
    /// parcheado en este equipo y hay que parar, no seguir
    /// probando pasos a ciegas.
    pub fn diagnostic_failed(&self) -> bool {
        self.steps
            .iter()
            .find(|step| step.id == "diagnostic")
            .map(|step| step.status == Frp14StepStatus::Failed)
            .unwrap_or(false)
    }

    /// True si no queda ningún paso pendiente (todos hechos,
    /// fallidos o saltados).
    pub fn is_finished(&self) -> bool {
        self.steps
            .iter()
            .all(|step| step.status != Frp14StepStatus::Pending)
    }

    /// True si todos los pasos obligatorios están hechos. Los
    /// opcionales (la variante SysDump) pueden estar saltados.
    pub fn all_required_done(&self) -> bool {
        self.steps.iter().all(|step| {
            step.status == Frp14StepStatus::Done
                || (step.id == "sysdump-variant" && step.status == Frp14StepStatus::Skipped)
        })
    }

    /// La guía completa, una línea por paso, más las notas de
    /// honestidad al principio.
    pub fn display(&self) -> String {
        let mut lines: Vec<String> = vec![FRP14_NOTES.to_string(), String::new()];
        for (index, step) in self.steps.iter().enumerate() {
            lines.push(format!("{}. {}", index + 1, step.summary()));
        }
        lines.join("\n")
    }
}

impl Default for Frp14Guide {
    fn default() -> Self {
        Self::new()
    }
}

/// Versión de Android leída por ADB (solo lectura).
#[derive(Debug, Clone)]
pub struct Frp14Version {
    /// `ro.build.version.release`, por ejemplo "14".
    pub release: String,
    /// `ro.build.version.sdk`, por ejemplo 34 (Android 14) o 35
    /// (Android 15). None si no se pudo leer o no es un número.
    pub sdk: Option<u32>,
    /// `ro.build.version.security_patch`, por ejemplo
    /// "2025-06-01". Vacío si no se pudo leer.
    pub security_patch: String,
}

impl Frp14Version {
    /// True si el equipo dice ser Android 14 (SDK 34) o 15
    /// (SDK 35), el objetivo de esta guía.
    pub fn is_14_or_15(&self) -> bool {
        matches!(self.sdk, Some(ANDROID_14_SDK) | Some(ANDROID_15_SDK))
    }

    /// Una línea legible con versión, SDK y parche.
    pub fn display(&self) -> String {
        let sdk = match self.sdk {
            Some(sdk) => sdk.to_string(),
            None => "unknown".to_string(),
        };
        let patch = if self.security_patch.is_empty() {
            "unknown"
        } else {
            &self.security_patch
        };
        format!(
            "Android {} (SDK {}, security patch {})",
            if self.release.is_empty() {
                "unknown"
            } else {
                &self.release
            },
            sdk,
            patch
        )
    }
}

/// Sonda de versión por ADB: lee `ro.build.version.release`,
/// `ro.build.version.sdk` y `ro.build.version.security_patch`
/// con `getprop` (mismo patrón que `read_adb_info` en
/// adb/device_info.rs). Solo lectura. Una propiedad vacía no es un
/// error: queda vacía/None y el llamador decide.
pub fn probe_android_version<S: AdbShell>(shell: &mut S) -> Result<Frp14Version, ChannelError> {
    let release = shell.shell("getprop ro.build.version.release")?;
    let sdk_text = shell.shell("getprop ro.build.version.sdk")?;
    let security_patch = shell.shell("getprop ro.build.version.security_patch")?;
    let sdk = sdk_text.trim().parse::<u32>().ok();
    Ok(Frp14Version {
        release: release.trim().to_string(),
        sdk,
        security_patch: security_patch.trim().to_string(),
    })
}

/// Lectura de un flag de setup por ADB (solo lectura).
#[derive(Debug, Clone)]
pub struct Frp14FlagCheck {
    /// Nombre del ajuste, por ejemplo "global setup_wizard_has_run".
    pub name: &'static str,
    /// Valor leído (`settings get`), típicamente "1", "0" o "null".
    pub value: String,
    /// True si el valor es "1", el esperado tras el bypass.
    pub ok: bool,
}

impl Frp14FlagCheck {
    /// Una línea legible con el ajuste y su valor.
    pub fn display(&self) -> String {
        format!(
            "{} = {} ({})",
            self.name,
            self.value,
            if self.ok { "OK" } else { "not set" }
        )
    }
}

/// Comandos de lectura de los flags de setup: el reverso de
/// lectura de los `settings put` de `MANUAL_FRP_SHELL_COMMANDS`
/// (frp.rs). `settings get` no escribe nada.
pub const SETUP_FLAG_COMMANDS: &[(&str, &str)] = &[
    (
        "global setup_wizard_has_run",
        "settings get global setup_wizard_has_run",
    ),
    (
        "secure user_setup_complete",
        "settings get secure user_setup_complete",
    ),
];

/// Verifica por ADB (solo lectura) si los flags de setup
/// quedaron en "1" tras el bypass. Si el dispositivo se reinició,
/// hay que reconectarlo antes de leer: el comando de reinicio no
/// confirma que el equipo haya reiniciado. Un "0" o "null" significa
/// que el ajuste no quedó aplicado aunque el comando se
/// entregara (la shell v1 no da código de salida).
pub fn verify_setup_flags<S: AdbShell>(shell: &mut S) -> Result<Vec<Frp14FlagCheck>, ChannelError> {
    let mut checks = Vec::with_capacity(SETUP_FLAG_COMMANDS.len());
    for (name, command) in SETUP_FLAG_COMMANDS {
        let value = shell.shell(command)?;
        let value = value.trim().to_string();
        let ok = value == "1";
        checks.push(Frp14FlagCheck { name, value, ok });
    }
    Ok(checks)
}

/// Resultado de la mitad por ADB del bypass TalkBack -> Chrome.
#[derive(Debug, Clone)]
pub struct Frp14AdbReport {
    /// Versión leída antes de mandar nada.
    pub version: Frp14Version,
    /// El informe del bypass manual por ADB (comandos de
    /// settings, apertura de Ajustes y reinicio), reutilizado
    /// de frp.rs: los comandos son los mismos que en Android 13.
    pub manual: ManualFrpReport,
}

impl Frp14AdbReport {
    /// True si todos los pasos de settings se entregaron.
    /// Ojo: la shell v1 no da código de salida; esto confirma
    /// entrega, no aplicación. La confirmación real es
    /// `verify_setup_flags` tras reconectar.
    pub fn all_settings_delivered(&self) -> bool {
        self.manual.all_steps_ok()
    }

    /// Aviso si el equipo no dice ser Android 14/15: la guía
    /// TalkBack -> Chrome puede no aplicarle, aunque los
    /// comandos de settings se hayan mandado igual.
    pub fn version_warning(&self) -> Option<String> {
        if self.version.is_14_or_15() {
            None
        } else {
            Some(format!(
                "device reports {}, not Android 14/15: the TalkBack/Chrome guide may not apply",
                self.version.display()
            ))
        }
    }

    /// Resumen legible: versión, pasos de settings y el
    /// recordatorio de verificar tras reconectar.
    pub fn display(&self) -> String {
        let mut lines: Vec<String> = vec![format!("device: {}", self.version.display())];
        if let Some(warning) = self.version_warning() {
            lines.push(format!("warning: {warning}"));
        }
        lines.push(self.manual.display());
        lines.push(
            "if the device rebooted, reconnect over ADB and call verify_setup_flags to confirm the flags read back as 1"
                .to_string(),
        );
        lines.join("\n")
    }
}

/// Mitad por ADB del bypass TalkBack -> Chrome, una vez que hay
/// acceso ADB (normalmente porque el paso 8 de la guía activó
/// la depuración USB, o porque el método AT de frp.rs ya dejó
/// ADB activo en un equipo con parche anterior).
///
/// 1. Sonda la versión por ADB (solo lectura).
/// 2. Reutiliza `run_manual_frp_bypass` de frp.rs: los mismos
///    comandos de settings (`setup_wizard_has_run`,
///    `user_setup_complete`, `DEVICE_PROVISIONED`,
///    `INSTALL_NON_MARKET_APPS`, abrir HOME y Ajustes) e intenta
///    reiniciar. No se duplica esa secuencia aquí.
/// 3. El informe conserva el resultado del comando de reinicio;
///    la verificación de lectura (`verify_setup_flags`) la hace
///    el llamador tras reconectar si el equipo reinició.
///
/// No escribe en flash: solo comandos `settings` y `am start`.
pub fn run_frp14_adb_bypass<S: AdbShell>(shell: &mut S) -> Result<Frp14AdbReport, ChannelError> {
    let version = probe_android_version(shell)?;
    let manual = run_manual_frp_bypass(shell)?;
    Ok(Frp14AdbReport { version, manual })
}

/// Abre Ajustes por ADB (mismo comando que usa
/// `run_manual_frp_bypass`). Útil tras reconectar, para
/// comprobar a mano que el asistente ya no bloquea.
// Abrir Ajustes por ADB (método FRP 2025): se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn open_settings<S: AdbShell>(shell: &mut S) -> Result<String, ChannelError> {
    shell.shell(MANUAL_FRP_OPEN_SETTINGS_COMMAND)
}

/// Abre una URL en Chrome por ADB, con el equipo ya conectado
/// por ADB. Sirve, por ejemplo, para abrir en el teléfono la
/// página desde la que el usuario descarga el APK, sin tocar la
/// pantalla. La URL la aporta el llamador (típicamente la que
/// el usuario escribe en el menú): solo se aceptan http/https,
/// sin espacios ni metacaracteres del shell, para no inyectar
/// un segundo comando en la shell del equipo.
///
/// Esto NO abre Chrome durante el bloqueo FRP: sin ADB activo
/// no hay canal por el que mandar el comando. El camino
/// habitual a Chrome durante el bloqueo es el manual (paso 4
/// de la guía).
// Abrir una URL en Chrome por ADB (método FRP 2025): se conserva para la consola/GUI.
#[allow(dead_code)]
pub fn open_chrome_url<S: AdbShell>(shell: &mut S, url: &str) -> Result<String, ChannelError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(ChannelError::Protocol(format!(
            "refusing to open non-http(s) URL in Chrome: {url}"
        )));
    }
    if url.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                ';' | '&' | '|' | '$' | '`' | '"' | '\'' | '(' | ')' | '<' | '>'
            )
    }) {
        return Err(ChannelError::Protocol(
            "refusing URL with spaces or shell metacharacters".to_string(),
        ));
    }
    let command = format!("am start -n {CHROME_MAIN_ACTIVITY} -a {INTENT_ACTION_VIEW} -d {url}");
    shell.shell(&command)
}

/// Día actual como días desde la época Unix, para el límite de
/// intentos. Si el reloj del sistema está antes de la época
/// (imposible en la práctica), se devuelve 0.
fn current_day() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() / SECONDS_PER_DAY,
        Err(_) => 0,
    }
}

/// Registro de intentos por equipo y día (práctica del PRD de
/// frp-freedom, §14.4): máximo 3 intentos por equipo y día.
/// Es solo un contador en memoria con el día actual: el
/// llamador guarda uno por equipo (por ejemplo, en el menú, por
/// serial) y lo consulta antes de cada intento. Al cambiar el
/// día, el contador se reinicia solo.
#[derive(Debug, Clone)]
pub struct Frp14AttemptLog {
    /// Día (días desde la época Unix) al que pertenece el contador.
    pub day: u64,
    /// Intentos ya anotados en ese día.
    pub attempts: u32,
}

impl Frp14AttemptLog {
    /// Registro nuevo, vacío, para el día actual.
    pub fn new() -> Self {
        Self {
            day: current_day(),
            attempts: 0,
        }
    }

    /// Intentos que quedan hoy (0 si se llegó al límite).
    pub fn attempts_left(&self) -> u32 {
        if self.day != current_day() {
            FRP14_MAX_ATTEMPTS_PER_DAY
        } else {
            FRP14_MAX_ATTEMPTS_PER_DAY.saturating_sub(self.attempts)
        }
    }

    /// Anota un intento. Si el día cambió desde el último
    /// intento, el contador se reinicia. Si ya se llegó a los 3
    /// intentos del día, devuelve un error y no anota nada.
    pub fn record_attempt(&mut self) -> Result<(), String> {
        let today = current_day();
        if today != self.day {
            self.day = today;
            self.attempts = 0;
        }
        if self.attempts >= FRP14_MAX_ATTEMPTS_PER_DAY {
            return Err(format!(
                "attempt limit reached: {FRP14_MAX_ATTEMPTS_PER_DAY} attempts per device per day; try again tomorrow"
            ));
        }
        self.attempts += 1;
        Ok(())
    }

    /// Una línea legible con los intentos usados hoy.
    pub fn display(&self) -> String {
        format!(
            "FRP 14/15 attempts today: {}/{}",
            self.attempts, FRP14_MAX_ATTEMPTS_PER_DAY
        )
    }
}

impl Default for Frp14AttemptLog {
    fn default() -> Self {
        Self::new()
    }
}
