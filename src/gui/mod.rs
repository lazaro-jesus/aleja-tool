// Interfaz gráfica (egui/eframe) de la herramienta.
//
// La GUI es una cáscara sobre los mismos módulos que usa el
// menú de consola (adb/, fastboot/, samsung/, qualcomm/,
// spreadtrum/, mtk/, xiaomi/, core/): cada panel llama a las
// mismas funciones y los trabajos largos corren en un hilo
// (GuiApp::spawn_job) para no congelar la ventana.
//
// Estructura:
//   app.rs             GuiApp, Panel, run_gui y el layout
//                      (barra superior, lateral, central,
//                      registro).
//   panels_devices.rs  (workers B/C) lista de equipos e info.
//   panels_adb.rs      (workers B/C) reboot e info por ADB y
//                      Fastboot getvar (la shell y el listado
//                      /sdcard salieron del submódulo ADB).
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
//   panels_frp.rs      (workers B/C) FRP por AT, FRP 14/15 y
//                      vigilancia.
//   panels_xiaomi.rs   (este lote) Xiaomi: estado del
//                      bootloader, anti-rollback y entrada a
//                      EDL (reusa fastboot/ y adb/).
//   panels_test_adb.rs (este lote) Test ADB: compara todos
//                      los métodos ADB en este PC.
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
pub mod panels_adb;
pub mod panels_devices;
pub mod panels_edl;
pub mod panels_edl_firehose;
pub mod panels_frp;
pub mod panels_mtk;
pub mod panels_mtk_seccfg;
pub mod panels_samsung;
pub mod panels_spd;
pub mod panels_test_adb;
pub mod panels_xiaomi;

pub use app::run_gui;
