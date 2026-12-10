// Interfaz gráfica (egui/eframe) de la herramienta.
//
// La GUI es una cáscara sobre los mismos módulos que usa el
// menú de consola (platform-tools para ADB/Fastboot, samsung/, qualcomm/,
// spreadtrum/, mtk/, xiaomi/, core/): cada panel llama a las
// mismas funciones y los trabajos largos corren en un hilo
// (GuiApp::spawn_job) para no congelar la ventana.
//
// Estructura:
//   app.rs             GuiApp, Panel, run_gui y el layout
//                      (barra superior + 4 columnas:
//                      navegación, modelos, operaciones
//                      y salida, cada una con su scroll).
//   theme.rs           Tema oscuro (GitHub) y claro (Fluent)
//                      + conmutador claro/oscuro, marcos de
//                      tarjeta con fondo escalonado,
//                      jerarquía tipográfica (títulos de
//                      sección, etiquetas secundarias) y
//                      fuente del sistema en Windows.
//   settings.rs        Ajustes persistentes (aleja-settings.json
//                      junto al .exe): hoy solo el tema.
//   logos.rs           Logos de marca (carga perezosa con
//                      caché, insignia de texto si falla) y
//                      encabezados de panel con logo.
//   logos_data.rs      (generado) bytes PNG de los logos.
//   panels_portada.rs   Portada: vista inicial (resumen y
//                      accesos rápidos, tanda 5 lote 1).
//   panels_devices.rs  (workers B/C) info del equipo y
//                      vigilancia (la lista de equipos vive
//                      en la columna 2 de Portada).
//   panels_adb.rs      reboot e info por ADB y Fastboot.
//   panels_apk_manager.rs APK manager: listados de APK/XAPK
//                      e instalación por ADB.
//   panels_samsung.rs  (workers B/C) MTP y Download/Odin.
//   panels_edl.rs      (este lote) EDL: Sahara y GPT
//                      (open_firehose compartido).
//   panels_edl_firehose.rs (este lote) EDL por Firehose:
//                      leer, programar y borrar partición.
//   panels_spd.rs      (este lote) Spreadtrum: versión, FDL,
//                      particiones, leer flash y borrar.
//   panels_mtk.rs      (este lote) MTK: BROM por USB y por
//                      serie, subida de la DA con flash info y
//                      DRAM (run_da_chain compartido).
//   panels_mtk_seccfg.rs (este lote) MTK: seccfg (lectura y
//                      escritura con sus guardas).
//   panels_mtk_erase.rs (este lote) MTK: borrado de partición
//                      por nombre, con copia antes y spot-check
//                      después.
//   panels_frp.rs      (workers B/C) FRP por AT, FRP 14/15 y
//                      vigilancia.
//   panels_xiaomi.rs   Xiaomi: estado del bootloader,
//                      anti-rollback y entrada a EDL.
//   panels_miassistant.rs Xiaomi: modo Mi Assistant
//                      (recovery → Connect with
//                      MiAssistant): Read Info, ROMs, flash,
//                      formats, FRP, Wipe EFS, reboots,
//                      minidump, List/Pull File.
//   panels_iphone.rs   iPhone: información, Recovery,
//                      restore con IPSW y DFU.
//   panels_tested_devices.rs catálogo local persistente de equipos probados.
//   models_column.rs   Columna 2: modelos del destino
//                      (tested-devices.json, mtk-devices.json
//                      y equipos conectados en Portada).
//   pickers.rs         campo de ruta + botón "Browse…" con el
//                      diálogo nativo (rfd) y "Reset to
//                      embedded DA" para el campo DA.
//   stepper.rs         stepper de pasos de los flujos guiados
//                      (tanda 5 lote 3): refleja el estado
//                      real, no dirige el flujo.
//
// Dependencia (Cargo.toml): eframe 0.37.0 con
// default-features = false y features ["glow",
// "default_fonts", "clipboard"]. Solo el backend glow
// (OpenGL): el cross-build Windows-GNU no necesita wgpu;
// "clipboard" la necesita el botón Copiar del registro (sin
// ella copy_text no llega al portapapeles del sistema). El
// renderer se fija además en NativeOptions
// (Renderer::Glow) en app::run_gui.

pub mod app;
pub mod logos;
mod logos_data;
pub mod models_column;
pub mod panels_adb;
pub mod panels_apk_manager;
pub mod panels_device_apps;
pub mod panels_devices;
pub mod panels_edl;
pub mod panels_edl_firehose;
pub mod panels_frp;
pub mod panels_huawei;
pub mod panels_iphone;
pub mod panels_miassistant;
pub mod panels_mtk;
pub mod panels_mtk_erase;
pub mod panels_mtk_seccfg;
pub mod panels_portada;
pub mod panels_samsung;
pub mod panels_spd;
pub mod panels_tested_devices;
pub mod panels_xiaomi;
pub mod pickers;
pub mod settings;
pub mod stepper;
mod theme;

pub use app::run_gui;
