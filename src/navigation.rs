// navigation.rs — Secciones de navegación de ALEJA Tool.
//
// La división en módulos y submódulos (core/, adb/, fastboot/,
// samsung/, qualcomm/, spreadtrum/, mtk/, xiaomi/) tiene que
// verse EN EL PROGRAMA, no solo en el código: el menú de
// consola (menu.rs) y la barra lateral de la GUI (gui/app.rs)
// usan ESTAS secciones, no cada uno su propia lista.
//
// Este módulo es puro (sin USB, sin UI): define las secciones,
// su etiqueta y las acciones de consola de cada una. Así el
// reparto se puede testear sin hardware ni terminal: si una
// acción cambia de sección o se pierde, un test lo caza.
//
// Reparto (consola; la GUI tiene además acciones propias de
// panel que la consola no tiene, y viceversa — ver el informe
// de la reorganización):
//   General:        dispositivos, información, vigilar
//   ADB:            reboot, leer información por ADB
//   Fastboot:       getvar
//   Samsung:        MTP, Odin PIT, Odin LZ4, Odin erase userdata,
//                   FRP, FRP 14/15
//   Qualcomm EDL:   handshake Sahara
//   Spreadtrum:     versión, particiones, borrar
//   MTK:            BROM, BROM por serie, DA + flash info
//   Xiaomi:         device-info, anti-rollback, entrar a EDL
//   Test ADB:       probar métodos ADB
//
// El toggle de dry-run y la entrada a la GUI no son acciones
// de ninguna sección: viven en el menú principal de consola
// y en la barra superior de la GUI.

/// Una sección de navegación: un módulo (o grupo de módulos)
/// con sus acciones dentro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// Dispositivos, información del equipo y vigilar.
    General,
    /// ADB (adb/).
    Adb,
    /// Fastboot (fastboot/).
    Fastboot,
    /// Samsung: MTP, Download/Odin y FRP (samsung/).
    Samsung,
    /// Qualcomm EDL: Sahara + Firehose (qualcomm/).
    QualcommEdl,
    /// Spreadtrum (spreadtrum/).
    Spreadtrum,
    /// MediaTek: BROM, DA y seccfg (mtk/).
    Mtk,
    /// Xiaomi: bootloader y entrada a EDL (xiaomi/).
    Xiaomi,
    /// Test ADB: compara los métodos de trabajar con ADB
    /// (adb/test.rs). Sección propia desde 2026-11-19: el
    /// módulo de diagnóstico no se borró al limpiar el
    /// submódulo ADB, se movió aquí con su panel y su acción
    /// intactos.
    TestAdb,
}

impl Section {
    /// Todas las secciones, en el orden del menú principal.
    pub const ALL: [Section; 9] = [
        Section::General,
        Section::Adb,
        Section::Fastboot,
        Section::Samsung,
        Section::QualcommEdl,
        Section::Spreadtrum,
        Section::Mtk,
        Section::Xiaomi,
        Section::TestAdb,
    ];

    /// Etiqueta que se muestra en el menú principal y como
    /// cabecera de grupo en la barra lateral de la GUI.
    pub fn label(&self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Adb => "ADB",
            Section::Fastboot => "Fastboot",
            Section::Samsung => "Samsung",
            Section::QualcommEdl => "Qualcomm (EDL)",
            Section::Spreadtrum => "Spreadtrum",
            Section::Mtk => "MTK",
            Section::Xiaomi => "Xiaomi",
            Section::TestAdb => "Test ADB",
        }
    }

    /// Índice de la sección en `Section::ALL`: para guardar
    /// el estado abierto/cerrado de los acordeones de la
    /// barra lateral de la GUI (`GuiApp::sections_open`).
    pub fn index(&self) -> usize {
        match self {
            Section::General => 0,
            Section::Adb => 1,
            Section::Fastboot => 2,
            Section::Samsung => 3,
            Section::QualcommEdl => 4,
            Section::Spreadtrum => 5,
            Section::Mtk => 6,
            Section::Xiaomi => 7,
            Section::TestAdb => 8,
        }
    }

    /// Acciones de consola de la sección, en orden, con la
    /// misma redacción que tenían en la lista plana. El menú
    /// añade "Volver" al final; estas etiquetas son la fuente
    /// de verdad del reparto (ver los tests de abajo).
    pub fn console_items(&self) -> &'static [&'static str] {
        match self {
            Section::General => &[
                "Listar dispositivos USB conectados",
                "Información del equipo",
                "Vigilar conexiones (modo automático)",
            ],
            Section::Adb => &["ADB: reiniciar (reboot)", "ADB: leer información"],
            Section::Fastboot => &["Fastboot: getvar"],
            Section::Samsung => &[
                "MTP: listar almacenamientos y raíz",
                "Download/Odin: volcar el PIT",
                "Download/Odin: flashear .lz4",
                "Download/Odin: borrar datos de usuario",
                "FRP",
                "FRP Samsung TalkBack/Chrome (Android 14/15)",
            ],
            Section::QualcommEdl => &["EDL: handshake Sahara"],
            Section::Spreadtrum => &[
                "Spreadtrum: pedir versión",
                "Spreadtrum: listar particiones",
                "Spreadtrum: borrar zona flash",
            ],
            Section::Mtk => &[
                "MTK: handshake BROM + chip info + ME ID",
                "MTK: handshake BROM por puerto serie COM",
                "MTK: subir DA y leer flash info",
            ],
            Section::Xiaomi => &[
                "Xiaomi: estado del bootloader (oem device-info)",
                "Xiaomi: anti-rollback (getvar anti)",
                "Xiaomi: entrar a EDL",
            ],
            Section::TestAdb => &["ADB: probar métodos (Test ADB)"],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Section;
    use std::collections::HashSet;

    #[test]
    fn every_section_has_at_least_one_console_action() {
        for section in Section::ALL {
            assert!(
                !section.console_items().is_empty(),
                "la sección {} no tiene acciones",
                section.label()
            );
        }
    }

    #[test]
    fn console_action_count_is_23() {
        let total: usize = Section::ALL
            .iter()
            .map(|section| section.console_items().len())
            .sum();
        // 3 general + 2 ADB + 1 Fastboot + 6 Samsung + 1 EDL +
        // 3 Spreadtrum + 3 MTK + 3 Xiaomi + 1 Test ADB = 23.
        // La limpieza del submódulo ADB (2026-11-19) quitó
        // shell, shell v2 y /sdcard (-3), añadió leer info
        // por ADB (+1) y movió Test ADB a sección propia (0:
        // sale de ADB y entra en Test ADB). El borrado de
        // userdata Odin (2026-11-19) añadió una acción (+1).
        assert_eq!(total, 23);
    }

    #[test]
    fn no_console_action_is_in_two_sections() {
        let mut seen: HashSet<&str> = HashSet::new();
        for section in Section::ALL {
            for item in section.console_items() {
                assert!(
                    seen.insert(item),
                    "la acción {item} está en más de una sección"
                );
            }
        }
    }

    #[test]
    fn section_labels_are_unique() {
        let labels: HashSet<&str> =
            Section::ALL.iter().map(|section| section.label()).collect();
        assert_eq!(labels.len(), Section::ALL.len());
    }

    #[test]
    fn section_index_matches_all_position() {
        // El índice es la posición en ALL: lo usa la GUI
        // para guardar el acordeón de cada sección.
        for (index, section) in Section::ALL.iter().enumerate() {
            assert_eq!(section.index(), index);
        }
    }

    #[test]
    fn general_holds_devices_info_and_watch() {
        let items = Section::General.console_items();
        assert!(items.contains(&"Listar dispositivos USB conectados"));
        assert!(items.contains(&"Información del equipo"));
        assert!(items.contains(&"Vigilar conexiones (modo automático)"));
    }

    #[test]
    fn samsung_holds_mtp_odin_and_frp() {
        let items = Section::Samsung.console_items();
        assert_eq!(items.len(), 6);
        assert!(items.iter().any(|item| item.starts_with("MTP:")));
        assert!(items.iter().any(|item| item.contains("PIT")));
        assert!(items.iter().any(|item| item.contains(".lz4")));
        assert!(items
            .iter()
            .any(|item| item.contains("borrar datos de usuario")));
        assert!(items.iter().any(|item| item.contains("FRP")));
        assert!(items.iter().any(|item| item.contains("FRP Samsung TalkBack")));
    }

    #[test]
    fn frp_at_action_is_just_frp() {
        // El submódulo FRP Samsung por AT se llama "FRP" a
        // secas en el menú, la navegación y la GUI.
        let items = Section::Samsung.console_items();
        assert!(items.contains(&"FRP"));
        assert!(!items.iter().any(|item| item.contains("FRP Samsung por AT")));
    }

    #[test]
    fn xiaomi_holds_device_info_anti_and_edl() {
        let items = Section::Xiaomi.console_items();
        assert_eq!(items.len(), 3);
        assert!(items.iter().any(|item| item.contains("device-info")));
        assert!(items.iter().any(|item| item.contains("anti-rollback")));
        assert!(items.iter().any(|item| item.contains("entrar a EDL")));
    }

    #[test]
    fn adb_holds_only_reboot_and_info() {
        // El submódulo ADB es solo reboot e info (2026-11-19):
        // shell, shell v2 y /sdcard se quitaron; Test ADB es
        // sección propia.
        let items = Section::Adb.console_items();
        assert_eq!(items.len(), 2);
        assert!(items.iter().any(|item| item.contains("reboot")));
        assert!(items.iter().any(|item| item.contains("leer información")));
        assert!(!items.iter().any(|item| item.contains("shell")));
        assert!(!items.iter().any(|item| item.contains("/sdcard")));
        assert!(!items.iter().any(|item| item.contains("Test ADB")));
        assert!(!items.iter().any(|item| item.contains("getvar")));
    }

    #[test]
    fn test_adb_is_its_own_section() {
        // Test ADB no se borró: es sección propia con su única
        // acción intacta.
        let items = Section::TestAdb.console_items();
        assert_eq!(items, &["ADB: probar métodos (Test ADB)"]);
        assert_eq!(Section::TestAdb.label(), "Test ADB");
    }

    #[test]
    fn fastboot_holds_only_getvar() {
        // Fastboot queda como submódulo propio, solo con lo
        // que ya tenía (sin funciones nuevas por el momento).
        let items = Section::Fastboot.console_items();
        assert_eq!(items, &["Fastboot: getvar"]);
    }
}
