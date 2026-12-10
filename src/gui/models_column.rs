// models_column.rs — Columna 2 de la pantalla principal:
// modelos del destino seleccionado (fila superior).
//
// Los modelos salen SOLO de los datos que ya existen en el
// tool, sin inventar ninguno:
// - tested-devices.json (core::tested_devices): 5 Samsung
//   probados en laboratorio, con método y resultado.
// - mtk-devices.json (mtk::devices): 40 equipos MTK
//   (Samsung 28, Xiaomi 7, Oppo 5), con chipset y DA
//   catalogado cuando lo hay.
// - Portada: equipos USB conectados ahora mismo (en vivo).
// Qualcomm (EDL), Spreadtrum y ADB/Fastboot NO tienen
// catálogo de modelos en el tool: la columna lo dice tal
// cual, sin rellenar con modelos supuestos.
//
// Elegir un modelo solo fija el contexto (se muestra su
// detalle en la cabecera de la columna 3): las operaciones
// son las del destino, no dependen del modelo. Al cambiar
// de destino la selección se limpia (ver GuiApp::go_to_panel).

use eframe::egui;

use crate::core::tested_devices::TestedDevice;
use crate::gui::app::{GuiApp, NavDestination};
use crate::mtk::devices::MtkDevice;

/// Modelo seleccionado en la columna 2 (solo el código;
/// el detalle se busca en el catálogo al mostrarlo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectedModel {
    /// De tested-devices.json (probado en laboratorio).
    Tested(String),
    /// De mtk-devices.json (catálogo MTK).
    Mtk(String),
}

impl SelectedModel {
    /// Código de modelo ("SM-A125F").
    pub fn code(&self) -> &str {
        match self {
            SelectedModel::Tested(code) | SelectedModel::Mtk(code) => code,
        }
    }
}

/// De qué catálogo sale una fila de la columna 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelKind {
    Tested,
    Mtk,
}

/// Una fila de la columna 2: título corto + detalle para
/// el hover y el bloque del modelo seleccionado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRow {
    /// Código de modelo ("SM-A125F").
    pub code: String,
    /// Título de la fila ("SM-A125F — Galaxy A12").
    pub title: String,
    /// Detalle ("MTK6765 · DA: da/MTK_DA_V5.bin").
    pub detail: String,
    /// Catálogo de origen.
    pub kind: ModelKind,
}

/// Filas de la columna 2 para un destino. Pura, para
/// poder probarla sin GUI ni hardware.
///
/// - TestedDevices: los probados (tested-devices.json).
/// - Samsung: probados primero y luego los Samsung del
///   catálogo MTK que no estén ya entre los probados
///   (por código de modelo, sin distinguir mayúsculas).
/// - Mtk: todo el catálogo MTK, en su orden.
/// - Xiaomi: solo los Xiaomi del catálogo MTK.
/// - Portada, Qualcomm, Spreadtrum, ADB/Fastboot, iPhone: vacío
///   (Portada muestra los equipos conectados en vivo, no
///   modelos de catálogo; los demás no tienen catálogo).
pub fn models_for_destination(
    destination: NavDestination,
    tested: &[TestedDevice],
    mtk: &[MtkDevice],
) -> Vec<ModelRow> {
    match destination {
        NavDestination::TestedDevices => tested
            .iter()
            .map(|device| ModelRow {
                code: device.model_code.clone(),
                title: format!("{} — {}", device.model_code, device.model),
                detail: format!(
                    "{} · {} · {}",
                    device.chipset,
                    device.method.label(),
                    device.outcome.label()
                ),
                kind: ModelKind::Tested,
            })
            .collect(),
        NavDestination::Samsung => {
            let mut rows: Vec<ModelRow> =
                models_for_destination(NavDestination::TestedDevices, tested, mtk);
            for device in mtk.iter().filter(|device| device.brand == "Samsung") {
                if tested
                    .iter()
                    .any(|tested| tested.model_code.eq_ignore_ascii_case(&device.model_code))
                {
                    continue;
                }
                rows.push(mtk_row(device));
            }
            rows
        }
        NavDestination::Mtk => mtk.iter().map(mtk_row).collect(),
        NavDestination::Xiaomi => mtk
            .iter()
            .filter(|device| device.brand == "Xiaomi")
            .map(mtk_row)
            .collect(),
        NavDestination::Portada
        | NavDestination::QualcommEdl
        | NavDestination::Spreadtrum
        | NavDestination::AdbFastboot
        | NavDestination::Huawei
        | NavDestination::Iphone => Vec::new(),
    }
}

/// Fila de un equipo del catálogo MTK.
fn mtk_row(device: &MtkDevice) -> ModelRow {
    let da = match &device.da {
        Some(da) => format!("DA: {da}"),
        None => "sin DA catalogado".to_string(),
    };
    ModelRow {
        code: device.model_code.clone(),
        title: format!("{} — {}", device.model_code, device.model),
        detail: format!("{} · {}", device.chipset, da),
        kind: ModelKind::Mtk,
    }
}

/// Texto honesto cuando el destino no tiene modelos que
/// listar (ni de catálogo ni en vivo). Lo usa el hover del
/// interruptor «Modelos» de la cabecera de operaciones
/// cuando el destino no tiene catálogo (la columna 2 está
/// oculta ahí y no puede mostrarlo).
pub(crate) fn empty_models_note(destination: NavDestination) -> &'static str {
    match destination {
        NavDestination::QualcommEdl => {
            "Sin catálogo de modelos todavía. El loader Firehose (.mbn/.elf) se elige por fichero, no por modelo."
        }
        NavDestination::Spreadtrum => "Sin catálogo de modelos todavía.",
        NavDestination::AdbFastboot => {
            "Operaciones genéricas de ADB/Fastboot: no dependen del modelo."
        }
        _ => "Sin modelos en el catálogo.",
    }
}

/// Columna 2: modelos del destino activo, o equipos
/// conectados en vivo si es la Portada. Cada fila se
/// puede elegir (clic); el detalle del modelo elegido sale
/// solo en la cabecera de la columna 3 (no se repite bajo
/// la lista). Las filas probadas y las del catálogo MTK se
/// distinguen por grupo cuando el destino mezcla ambas
/// (Samsung).
pub fn show_models_column(app: &mut GuiApp, ui: &mut egui::Ui) {
    let destination = app.panel.destination();
    if destination == NavDestination::Portada {
        show_connected_devices(app, ui);
        return;
    }
    ui.heading("Modelos");
    ui.label(destination.label());
    ui.separator();
    // Filtro rápido de texto (MTK trae 40 equipos): filtra
    // por código, título o detalle, sin distinguir
    // mayúsculas. Las filas se calculan antes: al hacer
    // clic se escribe en app.selected_model sin pelear con
    // el préstamo de los catálogos.
    ui.text_edit_singleline(&mut app.models_filter)
        .on_hover_text("Filtrar modelos por código, nombre o chipset");
    let query = app.models_filter.trim().to_lowercase();
    let rows: Vec<ModelRow> =
        models_for_destination(destination, &app.tested_catalog, &app.mtk_catalog)
            .into_iter()
            .filter(|row| {
                query.is_empty()
                    || row.code.to_lowercase().contains(&query)
                    || row.title.to_lowercase().contains(&query)
                    || row.detail.to_lowercase().contains(&query)
            })
            .collect();
    if rows.is_empty() {
        ui.label(empty_models_note(destination));
        return;
    }
    // Probados y catálogo MTK en grupos separados cuando
    // el destino mezcla ambos (Samsung); si solo hay de un
    // tipo, la lista va sin encabezados.
    let (tested, mtk): (Vec<&ModelRow>, Vec<&ModelRow>) =
        rows.iter().partition(|row| row.kind == ModelKind::Tested);
    if !tested.is_empty() && !mtk.is_empty() {
        ui.label(egui::RichText::new("Probados").strong());
        show_model_rows(app, ui, &tested);
        ui.separator();
        ui.label(egui::RichText::new("Catálogo MTK").strong());
        show_model_rows(app, ui, &mtk);
    } else {
        let all: Vec<&ModelRow> = rows.iter().collect();
        show_model_rows(app, ui, &all);
    }
}

/// Filas de modelos de un grupo: cada una se puede elegir
/// (clic); el clic en la ya elegida la quita.
fn show_model_rows(app: &mut GuiApp, ui: &mut egui::Ui, rows: &[&ModelRow]) {
    for row in rows {
        let selected = app
            .selected_model
            .as_ref()
            .is_some_and(|selected| selected.code().eq_ignore_ascii_case(&row.code));
        let response = ui
            .selectable_label(selected, &row.title)
            .on_hover_text(&row.detail);
        if response.clicked() {
            app.selected_model = if selected {
                None
            } else {
                Some(match row.kind {
                    ModelKind::Tested => SelectedModel::Tested(row.code.clone()),
                    ModelKind::Mtk => SelectedModel::Mtk(row.code.clone()),
                })
            };
        }
    }
}

/// Portada: equipos USB conectados ahora mismo (en vivo).
/// Es un MONITOR: solo muestra cuál está seleccionado (en
/// negrita); el chip de la barra superior es el selector
/// y el clic aquí no cambia la selección.
fn show_connected_devices(app: &GuiApp, ui: &mut egui::Ui) {
    ui.heading("Equipos conectados");
    ui.label(format!("{} dispositivos", app.devices.len()));
    ui.separator();
    if app.devices.is_empty() {
        ui.label("No hay dispositivos conectados.");
        return;
    }
    // Las filas se preparan antes, para no pelear con el
    // préstamo de app.devices dentro del bucle.
    let rows: Vec<String> = app
        .devices
        .iter()
        .map(|device| {
            let serial = device
                .serial_number
                .clone()
                .map(|serial| format!(" serie={serial}"))
                .unwrap_or_default();
            format!(
                "{:04x}:{:04x}  {}  {}{}",
                device.vendor_id,
                device.product_id,
                device.mode.label(),
                device.display_name(),
                serial
            )
        })
        .collect();
    for (index, row) in rows.iter().enumerate() {
        if app.selected == Some(index) {
            ui.label(egui::RichText::new(row).strong());
        } else {
            ui.label(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tested_devices::{TestMethod, TestOutcome};

    fn tested(code: &str, model: &str) -> TestedDevice {
        TestedDevice {
            manufacturer: "Samsung".to_string(),
            model: model.to_string(),
            model_code: code.to_string(),
            variant: String::new(),
            chipset: "Exynos 9610".to_string(),
            android_version: "11".to_string(),
            build: String::new(),
            security_patch: "2022-05-01".to_string(),
            method: TestMethod::SamsungFrpEnableAdbMtpTestMode,
            outcome: TestOutcome::Passed,
            tested_at: String::new(),
            notes: String::new(),
            session_log: String::new(),
        }
    }

    fn mtk(brand: &str, code: &str, model: &str) -> MtkDevice {
        MtkDevice {
            brand: brand.to_string(),
            model: model.to_string(),
            model_code: code.to_string(),
            variant: String::new(),
            chipset: "MTK6765".to_string(),
            hw_code: "0x6765".to_string(),
            da: None,
            da_alternatives: Vec::new(),
            preloader: None,
            emi: None,
            wipe_data_partitions: None,
            wipe_data_source: None,
            notes: String::new(),
        }
    }

    #[test]
    fn samsung_lists_tested_first_then_mtk_without_duplicates() {
        let tested_devices = vec![
            tested("SM-A505G", "Galaxy A50"),
            tested("SM-A125F", "Galaxy A12"),
        ];
        let mtk_devices = vec![
            mtk("Samsung", "SM-A125F", "Galaxy A12"),
            mtk("Samsung", "SM-A125U1", "Galaxy A12"),
            mtk("Xiaomi", "TEST-X1", "Test Phone"),
        ];
        let rows = models_for_destination(NavDestination::Samsung, &tested_devices, &mtk_devices);
        assert_eq!(rows.len(), 3);
        // Probados primero, en orden.
        assert_eq!(rows[0].code, "SM-A505G");
        assert_eq!(rows[0].kind, ModelKind::Tested);
        assert_eq!(rows[1].code, "SM-A125F");
        assert_eq!(rows[1].kind, ModelKind::Tested);
        // El A125F del catálogo MTK no se duplica; el A125U1 sí entra.
        assert_eq!(rows[2].code, "SM-A125U1");
        assert_eq!(rows[2].kind, ModelKind::Mtk);
    }

    #[test]
    fn mtk_lists_the_whole_catalog_and_xiaomi_only_its_own() {
        let mtk_devices = vec![
            mtk("Samsung", "SM-A125U1", "Galaxy A12"),
            mtk("Xiaomi", "TEST-X1", "Test Phone"),
            mtk("Oppo", "TEST-O1", "Test Phone"),
        ];
        let all = models_for_destination(NavDestination::Mtk, &[], &mtk_devices);
        assert_eq!(all.len(), 3);
        let xiaomi = models_for_destination(NavDestination::Xiaomi, &[], &mtk_devices);
        assert_eq!(xiaomi.len(), 1);
        assert_eq!(xiaomi[0].code, "TEST-X1");
    }

    #[test]
    fn destinations_without_a_catalog_list_nothing() {
        let tested_devices = vec![tested("SM-A505G", "Galaxy A50")];
        let mtk_devices = vec![mtk("Samsung", "SM-A125U1", "Galaxy A12")];
        for destination in [
            NavDestination::Portada,
            NavDestination::QualcommEdl,
            NavDestination::Spreadtrum,
            NavDestination::AdbFastboot,
        ] {
            assert!(
                models_for_destination(destination, &tested_devices, &mtk_devices).is_empty(),
                "{destination:?} no debería listar modelos"
            );
        }
        // TestedDevices lista solo los probados.
        let rows =
            models_for_destination(NavDestination::TestedDevices, &tested_devices, &mtk_devices);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, ModelKind::Tested);
    }

    #[test]
    fn embedded_catalogs_parse_and_cover_samsung_and_xiaomi() {
        // Humo: los JSON embebidos parsean y Samsung/Xiaomi
        // tienen modelos reales que listar hoy.
        let tested =
            crate::core::tested_devices::load_embedded().expect("tested-devices.json debe parsear");
        assert!(!tested.is_empty());
        let mtk = crate::mtk::devices::embedded_devices();
        assert!(!mtk.is_empty());
        let samsung = models_for_destination(NavDestination::Samsung, &tested, &mtk);
        assert!(samsung.len() > tested.len());
        assert!(samsung.iter().any(|row| row.code == "SM-A125F"));
        let xiaomi = models_for_destination(NavDestination::Xiaomi, &tested, &mtk);
        assert!(!xiaomi.is_empty());
    }
}
