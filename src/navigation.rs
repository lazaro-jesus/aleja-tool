// navigation.rs — Secciones de navegación de ALEJA Tool.
//
// La división en módulos y submódulos (core/, platform-tools para
// ADB/Fastboot,
// samsung/, qualcomm/, spreadtrum/, mtk/, xiaomi/) tiene que
// verse EN EL PROGRAMA, no solo en el código: el menú de
// consola (menu.rs) usa ESTAS secciones. La barra lateral de la
// GUI (gui/app.rs) usa destinos (NavDestination) que las
// reflejan — cada sección es un destino, salvo General, que se
// parte en Portada y Dispositivos probados —, no cada
// una su propia lista.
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
//                   (la GUI añade Dispositivos probados)
//   ADB / Fastboot: ADB reboot/info; Fastboot reboot/info;
//                   APK instalar/gestionar; apps del equipo
//                   (listar, backup, desinstalar)
//   Samsung:        MTP, respaldo Odin PIT, Odin LZ4, Odin erase userdata,
//                   Odin leer PIT y limpiar particiones con ceros, FRP, FRP 14/15,
//                   Odin PIT alias FRP (7.6) y verificación del PIT
//   Qualcomm EDL:   handshake Sahara
//   Spreadtrum:     versión, particiones, borrar, escribir
//   MTK:            procedimientos (Read Info, Read
//                   partitions, Partition manager, seccfg,
//                   BROM por serie, verificar assets DA)
//   Xiaomi:         device-info, anti-rollback, entrar a EDL,
//                   Mi Assistant (submenú con las 18
//                   acciones de miasst, incluida Wipe EFS)
//   iPhone:         información, entrar/salir de Recovery,
//                   actualizar/restaurar con IPSW, DFU,
//                   batería, almacenamiento, energía,
//                   captura, apps, log en vivo, crash reports,
//                   copia de seguridad (crear, listar,
//                   detalles, restaurar), archivos y fotos por
//                   AFC (listar, bajar, subir, crear carpeta,
//                   borrar, Documents de una app) (iphone/)
//   Huawei:         unlock bootloader temporal y permanente,
//                   flash y backup (huawei/)
//
// La entrada a la GUI no es una acción de ninguna sección:
// vive en el menú principal de consola.

/// Una sección de navegación: un módulo (o grupo de módulos)
/// con sus acciones dentro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// Dispositivos, información del equipo y vigilar.
    General,
    /// ADB y Fastboot (platform-tools).
    AdbFastboot,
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
    /// iPhone/iPad: info, Recovery, restore con IPSW y DFU,
    /// diagnóstico, apps, log en vivo, crash reports,
    /// copia de seguridad y archivos por AFC (iphone/).
    Iphone,
    /// Huawei HiSilicon: unlock bootloader (temporal y
    /// permanente), flash y backup (huawei/).
    Huawei,
}

impl Section {
    /// Todas las secciones, en el orden del menú principal.
    pub const ALL: [Section; 9] = [
        Section::General,
        Section::AdbFastboot,
        Section::Samsung,
        Section::QualcommEdl,
        Section::Spreadtrum,
        Section::Mtk,
        Section::Xiaomi,
        Section::Iphone,
        Section::Huawei,
    ];

    /// Etiqueta que se muestra en el menú principal de
    /// consola.
    pub fn label(&self) -> &'static str {
        match self {
            Section::General => "General",
            Section::AdbFastboot => "ADB / Fastboot",
            Section::Samsung => "Samsung",
            Section::QualcommEdl => "Qualcomm (EDL)",
            Section::Spreadtrum => "Spreadtrum",
            Section::Mtk => "MTK",
            Section::Xiaomi => "Xiaomi",
            Section::Iphone => "iPhone",
            Section::Huawei => "Huawei",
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
            Section::AdbFastboot => &[
                "ADB: reiniciar (reboot)",
                "ADB: leer información",
                "APK: instalar APK/XAPK",
                "APK: gestionar listados (crear, agregar, borrar)",
                "Apps: listar apps del equipo (ADB)",
                "Apps: hacer backup de los APK de una app",
                "Apps: desinstalar una app",
                "Fastboot: flashear partición",
                "Fastboot: ejecutar script (.bat/.xml)",
            ],
            Section::Samsung => &[
                "Download/Odin: respaldar archivo PIT",
                "Download/Odin: flashear .lz4",
                "Download/Odin: borrar datos de usuario",
                "Download/Odin: leer PIT y limpiar particiones con ceros",
                "FRP",
                "FRP Samsung TalkBack/Chrome (Android 14/15)",
                "AT: reiniciar a Download con SUDDLMOD",
                "Download/Odin: flashear firmware .tar/.tar.md5 (BL/AP/CP/CSC/USERDATA)",
                // «Reiniciar a Download Mode» es el reinicio al
                // modo Download; el panel «Download Mode» de la
                // GUI vuelca el PIT, no reinicia.
                "Download/Odin: reiniciar a Download Mode",
                "Samsung: desactivar actualizaciones del sistema",
                "Samsung: restaurar actualizaciones del sistema",
                "Download/Odin: exportar scatter desde el PIT del CSC",
                "Download/Odin: PIT alias FRP (7.6, método MTK 2026)",
                "Download/Odin: verificar PIT contra respaldo (7.6)",
                "Download/Odin: enviar PIT original (diagnóstico 7.6)",
                "Download/Odin: PIT alias solo a persistent (7.6)",
                "Download/Odin: PIT alias solo a frp (7.6)",
                "AT: enviar comando manual por módem",
                "AT: cambiar CSC (sales code) por AT",
            ],
            Section::QualcommEdl => &[
                "EDL: handshake Sahara",
                "EDL: leer información del equipo",
                "EDL: leer GPT / particiones",
                "EDL: leer partición a fichero",
                "EDL: programar partición (flash)",
                "EDL: borrar frp (wipe frp)",
                "EDL: borrar userdata (wipe data)",
                "EDL: leer ramdump (0x900e)",
            ],
            Section::Spreadtrum => &[
                "Spreadtrum: pedir versión",
                "Spreadtrum: listar particiones",
                "Spreadtrum: borrar zona flash",
                "Spreadtrum: escribir zona flash (con backup)",
            ],
            Section::Mtk => &[
                "MTK: Read Info",
                "MTK: Read partitions",
                "MTK: Partition manager",
                "MTK: leer seccfg",
                "MTK: escribir seccfg (bloquear/desbloquear)",
                "MTK: BROM por serie COM",
                "MTK: verificar assets DA",
            ],
            Section::Xiaomi => &[
                "Xiaomi: estado del bootloader (oem device-info)",
                "Xiaomi: anti-rollback (getvar anti)",
                "Xiaomi: entrar a EDL",
                // Submenú propio en menu.rs con las 18
                // acciones de miasst (misma numeración 1–18,
                // incluida la 10 Wipe EFS).
                "Xiaomi: Mi Assistant",
            ],
            Section::Iphone => &[
                "iPhone: leer información",
                "iPhone: entrar a Recovery",
                "iPhone: salir de Recovery",
                "iPhone: actualizar/restaurar con IPSW",
                "iPhone: consultar DFU (irecovery)",
                "iPhone: entrar a DFU (pasos manuales)",
                "iPhone: batería (diagnóstico)",
                "iPhone: almacenamiento",
                "iPhone: reiniciar",
                "iPhone: apagar",
                "iPhone: captura de pantalla",
                "iPhone: listar apps",
                "iPhone: instalar .ipa",
                "iPhone: actualizar app (.ipa)",
                "iPhone: desinstalar app",
                "iPhone: log en vivo (syslog)",
                "iPhone: bajar crash reports",
                "iPhone: crear backup",
                "iPhone: listar copias de seguridad",
                "iPhone: detalles de la copia",
                "iPhone: restaurar backup",
                "iPhone: listar archivos (AFC)",
                "iPhone: bajar fichero (AFC)",
                "iPhone: subir fichero (AFC)",
                "iPhone: crear carpeta (AFC)",
                "iPhone: borrar entrada (AFC)",
                "iPhone: listar Documents de una app (AFC)",
                "iPhone: informe de verificación",
            ],
            Section::Huawei => &[
                "Huawei: leer información (fastboot)",
                "Huawei: unlock temporal (factory fastboot)",
                "Huawei: unlock permanente (escribir código)",
                "Huawei: listar particiones (getvar ptable)",
                "Huawei: flashear partición (con backup)",
                "Huawei: backup de partición (volcado)",
                "Huawei: backup de oeminfo",
                "Huawei: restaurar oeminfo",
                "Huawei: permitir downgrade (borrar versiones)",
                "Huawei: verificar bootloaders en disco",
            ],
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
    fn console_action_count_is_92() {
        let total: usize = Section::ALL
            .iter()
            .map(|section| section.console_items().len())
            .sum();
        // 3 general + 9 ADB/Fastboot + 19 Samsung + 8 EDL +
        // 4 Spreadtrum + 7 MTK + 4 Xiaomi + 28 iPhone +
        // 10 Huawei (sin borrado FRP automatizado) = 92.
        assert_eq!(total, 92);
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
        let labels: HashSet<&str> = Section::ALL.iter().map(|section| section.label()).collect();
        assert_eq!(labels.len(), Section::ALL.len());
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
        assert_eq!(items.len(), 19);
        // Sin listar por MTP ni leer por WPD en consola: esas
        // acciones se eliminaron por completo (GUI y consola).
        assert!(!items.iter().any(|item| item.contains("MTP")));
        assert!(!items.iter().any(|item| item.contains("WPD")));
        assert!(items.iter().any(|item| item.contains("PIT")));
        assert!(items.iter().any(|item| item.contains(".lz4")));
        assert!(items.iter().any(|item| item.contains(".tar.md5")));
        assert!(items.iter().any(|item| item.contains("scatter")));
        assert!(items
            .iter()
            .any(|item| item.contains("reiniciar a Download Mode")));
        assert!(items
            .iter()
            .any(|item| item.contains("borrar datos de usuario")));
        assert!(items
            .iter()
            .any(|item| item.contains("leer PIT y limpiar particiones con ceros")));
        assert!(items.iter().any(|item| item.contains("FRP")));
        assert!(items
            .iter()
            .any(|item| item.contains("FRP Samsung TalkBack")));
        assert!(items.iter().any(|item| item.contains("SUDDLMOD")));
        assert!(items
            .iter()
            .any(|item| item.contains("desactivar actualizaciones")));
        assert!(items
            .iter()
            .any(|item| item.contains("restaurar actualizaciones")));
        assert!(items.iter().any(|item| item.contains("PIT alias FRP (7.6")));
        assert!(items
            .iter()
            .any(|item| item.contains("verificar PIT contra respaldo")));
        assert!(items
            .iter()
            .any(|item| item.contains("enviar PIT original")));
        assert!(items.iter().any(|item| item.contains("solo a persistent")));
        assert!(items.iter().any(|item| item.contains("solo a frp")));
        assert!(items
            .iter()
            .any(|item| item.contains("enviar comando manual por módem")));
        assert!(items
            .iter()
            .any(|item| item.contains("cambiar CSC (sales code) por AT")));
        assert!(!items.iter().any(|item| item.contains("experimental")));
    }

    #[test]
    fn frp_at_action_is_just_frp() {
        // El submódulo FRP Samsung por AT se llama "FRP" a
        // secas en el menú de consola. En la GUI el panel
        // equivalente se muestra como «ADB» / «Samsung: ADB»
        // (Panel::SamsungAdb), no como «FRP».
        let items = Section::Samsung.console_items();
        assert!(items.contains(&"FRP"));
        assert!(!items.iter().any(|item| item.contains("FRP Samsung por AT")));
    }

    #[test]
    fn mtk_holds_partition_manager_and_seccfg() {
        // Patch Misc (recovery wipe) vive DENTRO del
        // submenú Partition manager, no como acción nueva
        // de la sección. La verificación de assets DA sí es
        // acción propia: MTK tiene 7 acciones y el conteo
        // total es 52.
        let items = Section::Mtk.console_items();
        assert_eq!(items.len(), 7);
        assert!(items.contains(&"MTK: Partition manager"));
        assert!(!items.iter().any(|item| item.contains("Patch Misc")));
        assert!(items.contains(&"MTK: Read Info"));
        assert!(items.contains(&"MTK: Read partitions"));
        assert!(items.contains(&"MTK: leer seccfg"));
        assert!(items.contains(&"MTK: escribir seccfg (bloquear/desbloquear)"));
        assert!(items.contains(&"MTK: BROM por serie COM"));
        assert!(items.contains(&"MTK: verificar assets DA"));
    }

    #[test]
    fn xiaomi_holds_device_info_anti_and_edl() {
        let items = Section::Xiaomi.console_items();
        assert_eq!(items.len(), 4);
        assert!(items.iter().any(|item| item.contains("device-info")));
        assert!(items.iter().any(|item| item.contains("anti-rollback")));
        assert!(items.iter().any(|item| item.contains("entrar a EDL")));
        assert!(items.contains(&"Xiaomi: Mi Assistant"));
    }

    #[test]
    fn iphone_holds_info_recovery_restore_and_dfu() {
        let items = Section::Iphone.console_items();
        assert_eq!(items.len(), 28);
        assert!(items.iter().any(|item| item.contains("leer información")));
        assert!(items.iter().any(|item| item.contains("entrar a Recovery")));
        assert!(items.iter().any(|item| item.contains("salir de Recovery")));
        assert!(items
            .iter()
            .any(|item| item.contains("actualizar/restaurar con IPSW")));
        assert!(items.iter().any(|item| item.contains("consultar DFU")));
        assert!(items.iter().any(|item| item.contains("entrar a DFU")));
        assert!(items.iter().any(|item| item.contains("batería")));
        assert!(items.iter().any(|item| item.contains("almacenamiento")));
        assert!(items.iter().any(|item| item.contains("reiniciar")));
        assert!(items.iter().any(|item| item.contains("apagar")));
        assert!(items
            .iter()
            .any(|item| item.contains("captura de pantalla")));
        assert!(items.iter().any(|item| item.contains("listar apps")));
        assert!(items.iter().any(|item| item.contains("instalar .ipa")));
        assert!(items
            .iter()
            .any(|item| item.contains("actualizar app (.ipa)")));
        assert!(items.iter().any(|item| item.contains("desinstalar app")));
        assert!(items.iter().any(|item| item.contains("log en vivo")));
        assert!(items.iter().any(|item| item.contains("crash reports")));
        assert!(items.iter().any(|item| item.contains("crear backup")));
        assert!(items.iter().any(|item| item.contains("listar copias")));
        assert!(items
            .iter()
            .any(|item| item.contains("detalles de la copia")));
        assert!(items.iter().any(|item| item.contains("restaurar backup")));
        assert!(items
            .iter()
            .any(|item| item.contains("listar archivos (AFC)")));
        assert!(items
            .iter()
            .any(|item| item.contains("bajar fichero (AFC)")));
        assert!(items
            .iter()
            .any(|item| item.contains("subir fichero (AFC)")));
        assert!(items
            .iter()
            .any(|item| item.contains("crear carpeta (AFC)")));
        assert!(items
            .iter()
            .any(|item| item.contains("borrar entrada (AFC)")));
        assert!(items
            .iter()
            .any(|item| item.contains("listar Documents de una app")));
        assert!(items
            .iter()
            .any(|item| item.contains("informe de verificación")));
        // Sin bypass: nada de passcode, Activation Lock,
        // MDM ni desbloqueo de operadora en las acciones.
        assert!(!items.iter().any(|item| item.contains("passcode")));
        assert!(!items.iter().any(|item| item.contains("Activation")));
        assert!(!items.iter().any(|item| item.contains("MDM")));
        assert!(!items.iter().any(|item| item.contains("operadora")));
    }

    #[test]
    fn adb_fastboot_section_combines_both_protocols() {
        let items = Section::AdbFastboot.console_items();
        assert_eq!(items.len(), 9);
        assert!(items.iter().any(|item| item.contains("reboot")));
        assert!(items.iter().any(|item| item.contains("leer información")));
        assert!(items.iter().any(|item| item.contains("APK: instalar")));
        assert!(items.iter().any(|item| item.contains("APK: gestionar")));
        assert!(items.iter().any(|item| item.contains("Apps: listar")));
        assert!(items.iter().any(|item| item.contains("Apps: hacer backup")));
        assert!(items.iter().any(|item| item.contains("Apps: desinstalar")));
        assert!(items.iter().any(|item| item.contains("Fastboot: flashear")));
        assert!(items
            .iter()
            .any(|item| item.contains("Fastboot: ejecutar script")));
        assert!(!items.iter().any(|item| item.contains("shell")));
        assert!(!items.iter().any(|item| item.contains("/sdcard")));
    }
}
