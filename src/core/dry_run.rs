// dry_run — Modo dry-run compartido por todos los caminos de
// escritura/borrado/formato (§13.6 punto 9, §13.4).
//
// Idea: cada operación destructiva parsea y valida todo como si
// fuera a escribir (límites de tamaño, partición resuelta,
// parámetros), pero en modo dry-run NO toca el equipo: no manda
// nada por USB, no escribe flash, no borra nada. En su lugar
// anota la acción en el plan, para que el que llama lo revise
// antes de decidir.
//
// La confirmación explícita es el propio cambio de modo: una
// sesión nace con dry-run DESACTIVADO, y solo escribe cuando el
// que llama pone set_dry_run(false) a conciencia. No hay ningún
// camino que escriba "por accidente" desde el plan: el plan es
// solo lectura, y activarlo no ejecuta nada.
//
// Uso:
//   let mut da = DaSession::start(channel)?;
//   da.set_dry_run(true);
//   da.write_partition("boot", &table, &data)?; // valida y anota
//   println!("{}", da.dry_run_plan());           // lo que HARÍA
//   // Nada se escribió: para escribir de verdad, hay que
//   // desactivar el dry-run explícitamente y volver a llamar.

/// Una acción destructiva que se habría ejecutado si el dry-run
/// estuviera desactivado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAction {
    /// Qué operación (p. ej. "legacy write_flash", "xflash format").
    pub operation: String,
    /// Dónde (dirección, partición o registro, en texto).
    pub target: String,
    /// Cuántos bytes habría escrito o borrado.
    pub size_bytes: u64,
}

impl PlannedAction {
    pub fn new(operation: &str, target: String, size_bytes: u64) -> Self {
        Self {
            operation: operation.to_string(),
            target,
            size_bytes,
        }
    }

    pub fn display(&self) -> String {
        format!(
            "{}: {} ({} bytes)",
            self.operation, self.target, self.size_bytes
        )
    }
}

/// Guardia de dry-run de una sesión: si está activado, las
/// operaciones destructivas validan y anotan, sin escribir.
#[derive(Debug, Clone, Default)]
pub struct DryRun {
    enabled: bool,
    plan: Vec<PlannedAction>,
}

// Guardia de dry-run: constructores y plan que se conservan para los flujos que los usen.
#[allow(dead_code)]
impl DryRun {
    /// Guardia nueva, con dry-run desactivado: por defecto las
    /// sesiones escriben de verdad (el que llama lo activa).
    pub fn new() -> Self {
        Self {
            enabled: false,
            plan: Vec::new(),
        }
    }

    /// Guardia nueva con el estado que se pase.
    pub fn with_enabled(enabled: bool) -> Self {
        Self {
            enabled,
            plan: Vec::new(),
        }
    }

    /// True si el dry-run está activado (validar y anotar, sin
    /// escribir).
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Activa o desactiva el dry-run. Desactivarlo es la
    /// confirmación explícita del que llama para escribir de
    /// verdad (§13.4).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Anota una acción en el plan. Solo la llaman las
    /// operaciones destructivas cuando el dry-run está activo,
    /// después de validar todo (límites, partición, parámetros).
    pub fn record(&mut self, operation: &str, target: String, size_bytes: u64) {
        self.plan
            .push(PlannedAction::new(operation, target, size_bytes));
    }

    /// El plan acumulado: lo que se habría escrito/borrado, en
    /// orden, sin haber tocado el equipo.
    pub fn plan(&self) -> &[PlannedAction] {
        &self.plan
    }

    /// Cuántas acciones se anotaron.
    pub fn len(&self) -> usize {
        self.plan.len()
    }

    /// True si no se anotó ninguna acción todavía.
    pub fn is_empty(&self) -> bool {
        self.plan.is_empty()
    }

    /// Vacía el plan (sin tocar el modo).
    pub fn clear(&mut self) {
        self.plan.clear();
    }

    /// El plan en texto, una acción por línea; si no hay ninguna,
    /// lo dice (nada se habría escrito).
    pub fn display(&self) -> String {
        if self.plan.is_empty() {
            return "dry-run: no actions planned (nothing would be written)".to_string();
        }
        let mut out = String::from("dry-run plan (nothing was written):");
        for action in &self.plan {
            out.push('\n');
            out.push_str("  - ");
            out.push_str(&action.display());
        }
        out
    }
}
