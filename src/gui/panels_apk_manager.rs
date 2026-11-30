// panels_apk_manager.rs — Panel APK manager para la GUI egui.
//
// Listados persistentes de APK/XAPK (apk-manager.json junto
// al .exe) e instalación por adb.exe en el equipo elegido.
// La instalación corre por GuiApp::spawn_job, nunca en el
// hilo de UI; los listados se guardan tras cada cambio.
//
// La gestión de listados funciona sin equipo conectado; la
// instalación exige un equipo en modo ADB (serie explícita,
// nunca el primero de la lista por defecto).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::SystemTime;

use eframe::egui;

use crate::adb::apk_icon;
use crate::adb::apk_manager::{self, ApkEntry, ApkManagerStore, DEFAULT_LIST_NAME};
use crate::adb::cli;
use crate::core::usb_monitor::DeviceMode;

use super::app::{GuiApp, JobOutput};
use super::panels_adb::send_line;
use super::panels_devices::{selected_device_in_mode, selected_device_line, show_output};
use super::pickers::{pick_file, pick_folder, APK_FILTERS};

/// Estado del panel. El almacén se carga perezoso al abrir
/// el panel por primera vez (y con el botón Recargar).
pub struct ApkManagerState {
    pub store: ApkManagerStore,
    pub store_loaded: bool,
    pub store_warning: Option<String>,
    pub save_error: Option<String>,
    pub selected_list: Option<String>,
    pub new_list_name: String,
    pub rename_name: String,
    /// Rutas marcadas con el check para instalar (por ruta,
    /// así sobreviven a mover o renombrar el listado).
    pub checked: HashSet<String>,
    /// Texto del buscador (filtra por nombre de fichero).
    pub search: String,
    pub status: String,
    pub output: Vec<String>,
    /// Texturas de iconos por ruta de entrada: la clave es
    /// la ruta tal como está en el listado; la entrada
    /// guarda el tamaño y la fecha del fichero para
    /// invalidar la textura si el fichero cambia en disco.
    /// La textura es None cuando el icono no se pudo extraer
    /// (entonces se pinta el marcador).
    pub icon_cache: HashMap<String, IconCacheEntry>,
}

/// Entrada de la caché de iconos.
pub struct IconCacheEntry {
    len: u64,
    mtime: Option<SystemTime>,
    texture: Option<egui::TextureHandle>,
}

impl Default for ApkManagerState {
    fn default() -> Self {
        Self {
            store: ApkManagerStore::new(),
            store_loaded: false,
            store_warning: None,
            save_error: None,
            selected_list: Some(DEFAULT_LIST_NAME.to_string()),
            new_list_name: String::new(),
            rename_name: String::new(),
            checked: HashSet::new(),
            search: String::new(),
            status: String::new(),
            output: Vec::new(),
            icon_cache: HashMap::new(),
        }
    }
}

/// Guarda el almacén y deja el error (si lo hay) en el
/// estado para mostrarlo.
fn save_store(state: &mut ApkManagerState) {
    match apk_manager::save(&state.store) {
        Ok(()) => state.save_error = None,
        Err(error) => state.save_error = Some(error),
    }
}

/// Textura del icono de una entrada, con caché por ruta +
/// tamaño + fecha del fichero. La extracción es perezosa:
/// solo se lee el APK/XAPK la primera vez que la fila va a
/// mostrarse (y de nuevo si el fichero cambia en disco).
/// Devuelve None cuando no hay icono: el llamador pinta el
/// marcador. Un icono que falla nunca rompe el listado.
fn icon_texture(
    state: &mut ApkManagerState,
    ctx: &egui::Context,
    entry: &ApkEntry,
) -> Option<egui::TextureHandle> {
    let (len, mtime) = match std::fs::metadata(Path::new(&entry.path)) {
        Ok(meta) => (meta.len(), meta.modified().ok()),
        Err(_) => (0, None),
    };
    if let Some(cached) = state.icon_cache.get(&entry.path) {
        if cached.len == len && cached.mtime == mtime {
            return cached.texture.clone();
        }
    }
    let texture = apk_icon::load_icon(Path::new(&entry.path)).map(|icon| {
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        );
        ctx.load_texture(
            format!("apk-icon:{}", entry.path),
            color,
            egui::TextureOptions::default(),
        )
    });
    state.icon_cache.insert(
        entry.path.clone(),
        IconCacheEntry {
            len,
            mtime,
            texture: texture.clone(),
        },
    );
    texture
}

/// Saca de la caché las texturas de rutas que ya no están
/// en ningún listado (p. ej. tras Recargar).
fn prune_icon_cache(state: &mut ApkManagerState) {
    state.icon_cache.retain(|path, _| {
        state
            .store
            .lists
            .iter()
            .flat_map(|list| list.entries.iter())
            .any(|entry| entry.path == *path)
    });
}

/// Saca del check las rutas que ya no están en ningún
/// listado (p. ej. tras Recargar o quitar una entrada).
fn prune_checked(state: &mut ApkManagerState) {
    state.checked.retain(|path| {
        state
            .store
            .lists
            .iter()
            .flat_map(|list| list.entries.iter())
            .any(|entry| entry.path == *path)
    });
}

/// Marcador de 32 px para entradas sin icono: mismo hueco
/// que el icono, cuadrado atenuado con "?".
fn draw_icon_placeholder(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        6.0,
        ui.visuals().weak_text_color().gamma_multiply(0.25),
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "?",
        egui::FontId::proportional(16.0),
        ui.visuals().weak_text_color(),
    );
}

/// Acción sobre una entrada, recogida durante el dibujo y
/// aplicada después (para no mutar el almacén mientras se
/// itera sobre él).
enum EntryAction {
    Remove(usize),
    MoveUp(usize),
    MoveDown(usize),
}

pub fn show_apk_manager(app: &mut GuiApp, ui: &mut egui::Ui) {
    ui.heading("APK manager");
    ui.label(selected_device_line(app));
    ui.separator();

    // Datos que se necesitan antes de pedir el estado en
    // préstamo mutable: equipo en modo ADB y dry-run.
    let device = selected_device_in_mode(app, DeviceMode::Adb);
    let dry_run = app.dry_run;
    let busy = app.is_busy();

    // Carga perezosa del almacén al abrir el panel.
    {
        let state = &mut app.apk_manager_state;
        if !state.store_loaded {
            let (store, warning) = apk_manager::load();
            state.store = store;
            state.store_warning = warning;
            state.store_loaded = true;
            if state
                .selected_list
                .as_ref()
                .is_none_or(|name| state.store.get_list(name).is_none())
            {
                state.selected_list = Some(DEFAULT_LIST_NAME.to_string());
            }
        }
    }

    if let Some(warning) = app.apk_manager_state.store_warning.clone() {
        ui.label(warning);
    }
    if let Some(error) = app.apk_manager_state.save_error.clone() {
        ui.label(error);
    }

    // Petición de instalación, si el usuario pulsa un botón
    // de instalar: se lanza fuera del préstamo del estado.
    let mut install_request: Option<(String, Vec<ApkEntry>)> = None;
    // Entrada cuya instalación individual pidió el usuario
    // con el botón "Instalar" de su fila: se convierte en
    // install_request (una sola entrada) en la sección de
    // instalación, con el mismo job, log y dry-run.
    let mut install_single: Option<ApkEntry> = None;

    {
        let state = &mut app.apk_manager_state;

        // --- Listados ---
        ui.horizontal(|ui| {
            ui.label("Listado:");
            let names = state.store.list_names();
            let selected_text = state
                .selected_list
                .clone()
                .unwrap_or_else(|| "— sin listado —".to_string());
            egui::ComboBox::from_id_salt("apk_manager_list")
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    for name in &names {
                        ui.selectable_value(&mut state.selected_list, Some(name.clone()), name);
                    }
                });
            if ui.button("Recargar").clicked() {
                let (store, warning) = apk_manager::load();
                state.store = store;
                state.store_warning = warning;
                if state
                    .selected_list
                    .as_ref()
                    .is_none_or(|name| state.store.get_list(name).is_none())
                {
                    state.selected_list = Some(DEFAULT_LIST_NAME.to_string());
                }
                state.status = "Listados recargados desde apk-manager.json.".to_string();
                prune_icon_cache(state);
                prune_checked(state);
            }
        });

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.new_list_name)
                    .hint_text("Nombre del listado nuevo")
                    .desired_width(180.0),
            );
            if ui.button("Crear listado").clicked() {
                let name = state.new_list_name.clone();
                match state.store.add_list(&name) {
                    Ok(()) => {
                        state.selected_list = Some(name.trim().to_string());
                        state.new_list_name.clear();
                        save_store(state);
                        state.status = "Listado creado.".to_string();
                    }
                    Err(error) => state.status = error,
                }
            }
        });

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.rename_name)
                    .hint_text("Nuevo nombre")
                    .desired_width(180.0),
            );
            if ui.button("Renombrar listado").clicked() {
                let new_name = state.rename_name.clone();
                match state.selected_list.clone() {
                    Some(old_name) => match state.store.rename_list(&old_name, &new_name) {
                        Ok(()) => {
                            state.selected_list = Some(new_name.trim().to_string());
                            state.rename_name.clear();
                            save_store(state);
                            state.status = "Listado renombrado.".to_string();
                        }
                        Err(error) => state.status = error,
                    },
                    None => state.status = "No hay ningún listado seleccionado.".to_string(),
                }
            }
            if ui.button("Borrar listado").clicked() {
                match state.selected_list.clone() {
                    Some(name) => {
                        if state.store.remove_list(&name) {
                            state.selected_list =
                                state.store.list_names().into_iter().next();
                            save_store(state);
                            state.status = format!("Listado {name} borrado.");
                        } else {
                            state.status =
                                format!("El listado {name} no se puede borrar.");
                        }
                    }
                    None => state.status = "No hay ningún listado seleccionado.".to_string(),
                }
            }
        });

        // --- Entradas del listado seleccionado ---
        ui.separator();
        // Buscador (filtra por nombre de fichero, sin
        // distinguir mayúsculas).
        ui.horizontal(|ui| {
            ui.label("Buscar:");
            ui.add(
                egui::TextEdit::singleline(&mut state.search)
                    .hint_text("nombre del APK…")
                    .desired_width(220.0),
            );
            if !state.search.is_empty() && ui.small_button("Limpiar").clicked() {
                state.search.clear();
            }
        });
        let mut action: Option<EntryAction> = None;
        if let Some(list_name) = state.selected_list.clone() {
            if let Some(list) = state.store.get_list(&list_name) {
                let entries: Vec<ApkEntry> = list.entries.clone();
                let query = state.search.trim().to_lowercase();
                let visible: Vec<(usize, &ApkEntry)> = entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| {
                        query.is_empty()
                            || entry.display_name().to_lowercase().contains(&query)
                    })
                    .collect();
                ui.horizontal(|ui| {
                    if query.is_empty() {
                        ui.label(format!("Entradas de {} ({}):", list_name, entries.len()));
                    } else {
                        ui.label(format!(
                            "Entradas de {} ({} de {}):",
                            list_name,
                            visible.len(),
                            entries.len()
                        ));
                    }
                    // Seleccionar / quitar la selección de lo
                    // que se ve (con buscador, solo lo filtrado).
                    let all_visible_checked = !visible.is_empty()
                        && visible
                            .iter()
                            .all(|(_, entry)| state.checked.contains(&entry.path));
                    if ui
                        .button(if all_visible_checked {
                            "Quitar selección"
                        } else {
                            "Seleccionar todas"
                        })
                        .clicked()
                    {
                        if all_visible_checked {
                            for (_, entry) in &visible {
                                state.checked.remove(&entry.path);
                            }
                        } else {
                            for (_, entry) in &visible {
                                state.checked.insert(entry.path.clone());
                            }
                        }
                    }
                });
                for (index, entry) in visible {
                    ui.horizontal(|ui| {
                        // El check marca lo que se quiere
                        // instalar (sustituye a la selección
                        // única de antes: pinchar el nombre ya
                        // no selecciona nada).
                        let mut checked = state.checked.contains(&entry.path);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                state.checked.insert(entry.path.clone());
                            } else {
                                state.checked.remove(&entry.path);
                            }
                        }
                        match icon_texture(state, ui.ctx(), entry) {
                            Some(texture) => {
                                ui.add(
                                    egui::Image::new(&texture)
                                        .fit_to_exact_size(egui::Vec2::splat(32.0)),
                                );
                            }
                            None => draw_icon_placeholder(ui),
                        }
                        ui.label(format!(
                            "{} [{}]",
                            entry.display_name(),
                            entry.kind.label()
                        ));
                        if ui.small_button("Quitar").clicked() {
                            action = Some(EntryAction::Remove(index));
                        }
                        // "↑"/"↓" no existen en la fuente de
                        // egui y se veían como cuadros vacíos.
                        if ui.small_button("Subir").clicked() {
                            action = Some(EntryAction::MoveUp(index));
                        }
                        if ui.small_button("Bajar").clicked() {
                            action = Some(EntryAction::MoveDown(index));
                        }
                        // Instalar solo esta entrada (mismo
                        // job, log y dry-run que "Instalar
                        // todas" / "Instalar seleccionadas"):
                        // deshabilitado sin equipo ADB o con
                        // un trabajo en curso.
                        let can_install_one = !busy && device.is_ok();
                        if ui
                            .add_enabled(
                                can_install_one,
                                egui::Button::new("Instalar").small(),
                            )
                            .clicked()
                        {
                            install_single = Some(entry.clone());
                        }
                    });
                }
            }
        }

        if let Some(action) = action {
            if let Some(list_name) = state.selected_list.clone() {
                match action {
                    EntryAction::Remove(index) => {
                        let removed_path = state
                            .selected_list
                            .as_ref()
                            .and_then(|name| state.store.get_list(name))
                            .and_then(|list| list.entries.get(index))
                            .map(|entry| entry.path.clone());
                        match state.store.remove_entry(&list_name, index) {
                            Ok(()) => {
                                if let Some(path) = removed_path {
                                    state.checked.remove(&path);
                                }
                                save_store(state);
                                state.status = "Entrada quitada del listado.".to_string();
                            }
                            Err(error) => state.status = error,
                        }
                    }
                    EntryAction::MoveUp(index) => {
                        match state.store.move_entry(&list_name, index, true) {
                            Ok(()) => {
                                save_store(state);
                            }
                            Err(error) => state.status = error,
                        }
                    }
                    EntryAction::MoveDown(index) => {
                        match state.store.move_entry(&list_name, index, false) {
                            Ok(()) => {
                                save_store(state);
                            }
                            Err(error) => state.status = error,
                        }
                    }
                }
            }
        }

        ui.horizontal(|ui| {
            if ui.button("Agregar APK/XAPK…").clicked() {
                match state.selected_list.clone() {
                    Some(list_name) => {
                        if let Some(picked) = pick_file(APK_FILTERS, None) {
                            let path = picked.to_string_lossy().into_owned();
                            match state.store.add_entry(&list_name, &path) {
                                Ok(()) => {
                                    save_store(state);
                                    state.status = format!("Agregado a {list_name}.");
                                }
                                Err(error) => state.status = error,
                            }
                        }
                    }
                    // Inalcanzable: "All" siempre existe y
                    // siempre hay un listado seleccionado.
                    None => state.status = "Crea primero un listado.".to_string(),
                }
            }
            if ui.button("Agregar carpeta…").clicked() {
                match state.selected_list.clone() {
                    Some(list_name) => {
                        if let Some(folder) = pick_folder(None) {
                            match state.store.add_folder(&list_name, &folder) {
                                Ok(summary) => {
                                    if summary.added > 0 {
                                        save_store(state);
                                    }
                                    state.status = if summary.added == 0
                                        && summary.already_present == 0
                                    {
                                        let mut message = format!(
                                            "La carpeta {} no trae ningún .apk ni .xapk.",
                                            folder.display()
                                        );
                                        if summary.ignored > 0 {
                                            message.push_str(&format!(
                                                " ({} archivos ignorados.)",
                                                summary.ignored
                                            ));
                                        }
                                        message
                                    } else {
                                        format!(
                                            "Carpeta agregada a {list_name}: {} agregados, {} ya estaban, {} ignorados.",
                                            summary.added,
                                            summary.already_present,
                                            summary.ignored
                                        )
                                    };
                                }
                                Err(error) => state.status = error,
                            }
                        }
                    }
                    // Inalcanzable, como arriba.
                    None => state.status = "Crea primero un listado.".to_string(),
                }
            }
        });

        if !state.status.is_empty() {
            ui.label(state.status.clone());
        }

        // --- Instalación ---
        ui.separator();
        match &device {
            Ok(device) => {
                let serial = device.serial_number.clone().unwrap_or_default();
                // Instalación individual pedida desde una
                // fila: solo esa entrada, mismo job que
                // "Instalar todas" / "Instalar seleccionadas".
                if let Some(entry) = install_single {
                    install_request = Some((serial.clone(), vec![entry]));
                }
                ui.horizontal(|ui| {
                    let list_entries: Vec<ApkEntry> = state
                        .selected_list
                        .as_ref()
                        .and_then(|name| state.store.get_list(name))
                        .map(|list| list.entries.clone())
                        .unwrap_or_default();
                    let can_install_list = !busy && !list_entries.is_empty();
                    // Las marcadas con el check (da igual el
                    // buscador: el check sobrevive al filtrado).
                    let checked_entries: Vec<ApkEntry> = list_entries
                        .iter()
                        .filter(|entry| state.checked.contains(&entry.path))
                        .cloned()
                        .collect();
                    let can_install_checked = !busy && !checked_entries.is_empty();
                    if ui
                        .add_enabled(can_install_list, egui::Button::new("Instalar todas"))
                        .clicked()
                    {
                        install_request = Some((serial.clone(), list_entries));
                    }
                    if ui
                        .add_enabled(
                            can_install_checked,
                            egui::Button::new(format!(
                                "Instalar seleccionadas ({})",
                                checked_entries.len()
                            )),
                        )
                        .clicked()
                    {
                        install_request = Some((serial, checked_entries));
                    }
                });
                if dry_run {
                    ui.label("Dry-run activado: solo se mostrará el plan, sin instalar.");
                }
            }
            Err(message) => {
                ui.label(message);
                ui.label("La gestión de listados de arriba no necesita equipo.");
            }
        }
    }

    if let Some((serial, entries)) = install_request {
        // En dry-run no hace falta adb.exe; sin dry-run, si
        // no hay adb no se lanza el trabajo.
        let adb_path = if dry_run {
            None
        } else {
            match cli::find_adb() {
                Some(location) => Some(location.adb),
                None => {
                    app.apk_manager_state.output.push(
                        "No hay adb.exe (ni incluido ni instalado).".to_string(),
                    );
                    None
                }
            }
        };
        let launch = dry_run || adb_path.is_some();
        if launch {
            app.spawn_job("APK: instalar", JobOutput::ApkManager, move |tx| {
                let (ok, failed) = apk_manager::install_list(
                    adb_path.as_deref(),
                    &serial,
                    &entries,
                    dry_run,
                    &mut |line| send_line(&tx, line),
                );
                send_line(
                    &tx,
                    &format!("Instalación terminada: {ok} ok, {failed} fallidas."),
                );
            });
        }
    }

    if busy {
        ui.label("Trabajando…");
    }
    show_output(ui, &app.apk_manager_state.output, busy);
}
