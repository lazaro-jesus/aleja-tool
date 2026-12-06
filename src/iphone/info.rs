// info.rs — información de un iPhone por `ideviceinfo`.
//
// `ideviceinfo` (libimobiledevice) imprime la información
// del equipo como líneas `Clave: valor`, una por línea, sin
// indentación. Este módulo solo parsea esa salida: no toca
// USB ni lanza procesos (eso es cli.rs). Las claves que no
// se conocen se guardan en `other`, en orden, para que
// ninguna se pierda: un modelo nuevo puede traer claves
// que esta versión no lista.
//
// Campos que se muestran (los que usa la GUI y la consola):
// nombre, modelo (ProductType, p. ej. iPhone16,1), iOS
// (ProductVersion + BuildVersion), serie, UDID y estado de
// activación. El UDID y la serie son identificadores del
// equipo: se muestran solo en la salida de la operación,
// nunca se guardan en el catálogo de probados ni se
// registran en MEMORY.md (misma regla que los IMEI).

/// Información leída de un iPhone con `ideviceinfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IphoneInfo {
    /// Nombre del equipo ("iPhone de Lachi").
    pub device_name: Option<String>,
    /// Modelo interno (p. ej. "iPhone16,1").
    pub product_type: Option<String>,
    /// Nombre comercial (p. ej. "iPhone 15 Pro").
    pub product_name: Option<String>,
    /// Versión de iOS (p. ej. "27.0.1").
    pub product_version: Option<String>,
    /// Build de iOS (p. ej. "24A446").
    pub build_version: Option<String>,
    /// Número de serie.
    pub serial_number: Option<String>,
    /// UDID (UniqueDeviceID, 40 hex).
    pub udid: Option<String>,
    /// Clase de equipo ("iPhone", "iPad"...).
    pub device_class: Option<String>,
    /// Modelo de hardware (p. ej. "D83AP").
    pub hardware_model: Option<String>,
    /// Estado de activación ("Activated", "Unactivated"...).
    pub activation_state: Option<String>,
    /// Versión del baseband, si la expone.
    pub baseband_version: Option<String>,
    /// Claves no listadas arriba, en el orden en que salieron.
    pub other: Vec<(String, String)>,
}

impl IphoneInfo {
    /// Líneas para mostrar (solo los campos presentes, en
    /// orden fijo): la GUI y la consola usan las mismas.
    pub fn display_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut push = |label: &str, value: &Option<String>| {
            if let Some(value) = value {
                if !value.is_empty() {
                    lines.push(format!("{label}: {value}"));
                }
            }
        };
        push("Nombre", &self.device_name);
        push("Modelo", &self.product_type);
        push("Nombre comercial", &self.product_name);
        push("iOS", &self.product_version);
        push("Build", &self.build_version);
        push("Serie", &self.serial_number);
        push("UDID", &self.udid);
        push("Clase", &self.device_class);
        push("Hardware", &self.hardware_model);
        push("Activación", &self.activation_state);
        push("Baseband", &self.baseband_version);
        for (key, value) in &self.other {
            lines.push(format!("{key}: {value}"));
        }
        lines
    }
}

/// Parsea la salida de `ideviceinfo` (líneas `Clave:
/// valor`). Las líneas sin `:` se ignoran; el valor se
/// recorta de espacios. Una clave repetida se queda con el
/// primer valor.
pub fn parse_ideviceinfo_output(text: &str) -> IphoneInfo {
    let mut info = IphoneInfo::default();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().to_string();
        if value.is_empty() {
            continue;
        }
        match key {
            "DeviceName" => {
                if info.device_name.is_none() {
                    info.device_name = Some(value);
                }
            }
            "ProductType" => {
                if info.product_type.is_none() {
                    info.product_type = Some(value);
                }
            }
            "ProductName" => {
                if info.product_name.is_none() {
                    info.product_name = Some(value);
                }
            }
            "ProductVersion" => {
                if info.product_version.is_none() {
                    info.product_version = Some(value);
                }
            }
            "BuildVersion" => {
                if info.build_version.is_none() {
                    info.build_version = Some(value);
                }
            }
            "SerialNumber" => {
                if info.serial_number.is_none() {
                    info.serial_number = Some(value);
                }
            }
            "UniqueDeviceID" => {
                if info.udid.is_none() {
                    info.udid = Some(value);
                }
            }
            "DeviceClass" => {
                if info.device_class.is_none() {
                    info.device_class = Some(value);
                }
            }
            "HardwareModel" => {
                if info.hardware_model.is_none() {
                    info.hardware_model = Some(value);
                }
            }
            "ActivationState" => {
                if info.activation_state.is_none() {
                    info.activation_state = Some(value);
                }
            }
            "BasebandVersion" => {
                if info.baseband_version.is_none() {
                    info.baseband_version = Some(value);
                }
            }
            _ => {
                if !info.other.iter().any(|(other_key, _)| other_key == key) {
                    info.other.push((key.to_string(), value));
                }
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
DeviceName: iPhone de Lachi
ProductType: iPhone16,1
ProductName: iPhone 15 Pro
ProductVersion: 27.0.1
BuildVersion: 24A446
SerialNumber: F2LX12345678
UniqueDeviceID: 00008110-001234567890001E
DeviceClass: iPhone
HardwareModel: D83AP
ActivationState: Activated
BasebandVersion: 4.02.01
InternationalMobileEquipmentIdentity: 355339327616044
";

    #[test]
    fn parse_sample_reads_known_fields() {
        let info = parse_ideviceinfo_output(SAMPLE);
        assert_eq!(info.device_name.as_deref(), Some("iPhone de Lachi"));
        assert_eq!(info.product_type.as_deref(), Some("iPhone16,1"));
        assert_eq!(info.product_name.as_deref(), Some("iPhone 15 Pro"));
        assert_eq!(info.product_version.as_deref(), Some("27.0.1"));
        assert_eq!(info.build_version.as_deref(), Some("24A446"));
        assert_eq!(info.serial_number.as_deref(), Some("F2LX12345678"));
        assert_eq!(
            info.udid.as_deref(),
            Some("00008110-001234567890001E")
        );
        assert_eq!(info.device_class.as_deref(), Some("iPhone"));
        assert_eq!(info.hardware_model.as_deref(), Some("D83AP"));
        assert_eq!(info.activation_state.as_deref(), Some("Activated"));
        assert_eq!(info.baseband_version.as_deref(), Some("4.02.01"));
        // La clave no listada se guarda en `other`, no se pierde.
        assert_eq!(info.other.len(), 1);
        assert_eq!(
            info.other[0].0, "InternationalMobileEquipmentIdentity"
        );
    }

    #[test]
    fn parse_ignores_blank_lines_and_lines_without_colon() {
        let info = parse_ideviceinfo_output("\nGarbage line\nDeviceName: X\n\n");
        assert_eq!(info.device_name.as_deref(), Some("X"));
        assert!(info.other.is_empty());
    }

    #[test]
    fn parse_keeps_first_value_on_duplicate_key() {
        let info = parse_ideviceinfo_output("DeviceName: A\nDeviceName: B\n");
        assert_eq!(info.device_name.as_deref(), Some("A"));
    }

    #[test]
    fn display_lines_only_shows_present_fields_in_fixed_order() {
        let info = parse_ideviceinfo_output("ProductType: iPhone16,1\nProductVersion: 27.0.1\n");
        let lines = info.display_lines();
        assert_eq!(lines, vec!["Modelo: iPhone16,1", "iOS: 27.0.1"]);
    }

    #[test]
    fn empty_output_gives_empty_info() {
        let info = parse_ideviceinfo_output("");
        assert_eq!(info, IphoneInfo::default());
        assert!(info.display_lines().is_empty());
    }
}
