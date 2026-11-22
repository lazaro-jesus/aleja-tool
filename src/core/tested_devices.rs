//! Read-only catalog of devices verified in the lab.
//!
//! Rule (2026-11-22, Lachi): the Tested Devices list only ever shows
//! satisfactory tests. A record whose outcome is not `Passed` is
//! dropped when a catalog is loaded, so a failed, partial or
//! inconclusive test can never appear in the list.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const STORE_VERSION: u32 = 1;
const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 10_000;
pub const MAX_LOG_BYTES: usize = 1024 * 1024;
const EMBEDDED_CATALOG: &str = include_str!("../../assets/tested-devices.json");

/// How a lab test was performed: a stable procedure identity, not free
/// text. The serialized form is a snake_case id that NEVER changes; the
/// visible label is derived from the variant, so renaming the label
/// never loses which procedure it was. Unknown methods survive as
/// `Other` with the original text, so the catalog never fails to load
/// over a method it does not know yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestMethod {
    SamsungFrpEnableAdbMtpTestMode,
    SamsungFrpAdbBypass,
    Frp14TalkbackChrome,
    OdinDumpPit,
    OdinEraseUserdata,
    OdinZeroFillPartitions,
    AdbReadInfo,
    AdbTest,
    Other(String),
}

impl TestMethod {
    /// Stable serialized id. For `Other` it is the original text itself.
    pub fn id(&self) -> &str {
        match self {
            Self::SamsungFrpEnableAdbMtpTestMode => "samsung_frp_enable_adb_mtp_test_mode",
            Self::SamsungFrpAdbBypass => "samsung_frp_adb_bypass",
            Self::Frp14TalkbackChrome => "frp14_talkback_chrome",
            Self::OdinDumpPit => "odin_dump_pit",
            Self::OdinEraseUserdata => "odin_erase_userdata",
            Self::OdinZeroFillPartitions => "odin_zero_fill_partitions",
            Self::AdbReadInfo => "adb_read_info",
            Self::AdbTest => "adb_test",
            Self::Other(text) => text,
        }
    }

    /// Human-readable label shown in the UI. Renaming a label never
    /// changes the procedure identity (see `id`).
    pub fn label(&self) -> &str {
        match self {
            Self::SamsungFrpEnableAdbMtpTestMode => "Samsung FRP Enable ADB (MTP) (Test Mode)",
            Self::SamsungFrpAdbBypass => "Samsung FRP (ADB)",
            Self::Frp14TalkbackChrome => "FRP 14/15 TalkBack → Chrome",
            Self::OdinDumpPit => "Odin: dump PIT",
            Self::OdinEraseUserdata => "Odin: erase userdata",
            Self::OdinZeroFillPartitions => "Odin: overwrite partitions with zeros",
            Self::AdbReadInfo => "ADB: read info",
            Self::AdbTest => "Test ADB",
            Self::Other(text) => text,
        }
    }

    /// Parse a stored method: accepts the stable id, the visible label,
    /// and the legacy free-text values ("Manual lab procedure" was the
    /// A505G record, whose procedure is the FRP enable-ADB one).
    /// Anything else is kept verbatim as `Other`, never an error.
    pub fn from_str(value: &str) -> Self {
        match value {
            "samsung_frp_enable_adb_mtp_test_mode"
            | "Samsung FRP Enable ADB (MTP) (Test Mode)"
            | "Manual lab procedure" => Self::SamsungFrpEnableAdbMtpTestMode,
            "samsung_frp_adb_bypass" | "Samsung FRP (ADB)" => Self::SamsungFrpAdbBypass,
            "frp14_talkback_chrome" | "FRP 14/15 TalkBack → Chrome" => {
                Self::Frp14TalkbackChrome
            }
            "odin_dump_pit" | "Odin: dump PIT" => Self::OdinDumpPit,
            "odin_erase_userdata" | "Odin: erase userdata" => Self::OdinEraseUserdata,
            "odin_zero_fill_partitions" | "Odin: overwrite partitions with zeros" => {
                Self::OdinZeroFillPartitions
            }
            "adb_read_info" | "ADB: read info" => Self::AdbReadInfo,
            "adb_test" | "Test ADB" => Self::AdbTest,
            other => Self::Other(other.to_string()),
        }
    }
}

impl Serialize for TestMethod {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for TestMethod {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_string(MethodVisitor)
    }
}

struct MethodVisitor;

impl Visitor<'_> for MethodVisitor {
    type Value = TestMethod;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a test method id or label string")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<TestMethod, E> {
        Ok(TestMethod::from_str(value))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<TestMethod, E> {
        Ok(TestMethod::from_str(&value))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestedDevice {
    pub manufacturer: String,
    pub model: String,
    pub model_code: String,
    pub variant: String,
    pub chipset: String,
    pub android_version: String,
    pub build: String,
    pub security_patch: String,
    pub method: TestMethod,
    pub outcome: TestOutcome,
    pub tested_at: String,
    pub notes: String,
    #[serde(default)]
    pub session_log: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    Passed,
    Partial,
    Failed,
    Inconclusive,
}

impl TestOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "Passed",
            Self::Partial => "Partial",
            Self::Failed => "Failed",
            Self::Inconclusive => "Inconclusive",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Store {
    version: u32,
    devices: Vec<TestedDevice>,
}

pub fn default_store_path() -> Result<PathBuf, String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "LOCALAPPDATA is not available".to_string())?;
    Ok(PathBuf::from(local_app_data)
        .join("ALEJA Tool")
        .join("tested-devices.json"))
}

pub fn load_embedded() -> Result<Vec<TestedDevice>, String> {
    parse_store(EMBEDDED_CATALOG.as_bytes())
}

pub fn load(path: &Path) -> Result<Vec<TestedDevice>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "cannot read tested devices from {}: {error}",
                path.display()
            ));
        }
    };
    parse_store(&bytes)
}

pub fn load_catalog(path: &Path) -> Result<Vec<TestedDevice>, String> {
    let mut devices = load_embedded()?;
    for device in load(path)? {
        if !devices.contains(&device) {
            devices.push(device);
        }
    }
    if devices.len() > MAX_RECORDS {
        return Err(format!(
            "combined tested devices catalog exceeds the {MAX_RECORDS}-record limit"
        ));
    }
    Ok(devices)
}

fn parse_store(bytes: &[u8]) -> Result<Vec<TestedDevice>, String> {
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(format!(
            "tested devices file exceeds the {MAX_STORE_BYTES}-byte limit"
        ));
    }
    let mut store: Store = serde_json::from_slice(bytes)
        .map_err(|error| format!("cannot parse tested devices file: {error}"))?;
    if store.version != STORE_VERSION {
        return Err(format!(
            "unsupported tested devices file version: {}",
            store.version
        ));
    }
    // Only satisfactory tests are listed: drop any record whose
    // outcome is not Passed.
    store
        .devices
        .retain(|device| device.outcome == TestOutcome::Passed);
    if store.devices.len() > MAX_RECORDS {
        return Err(format!(
            "tested devices file exceeds the {MAX_RECORDS}-record limit"
        ));
    }
    if store
        .devices
        .iter()
        .any(|device| device.session_log.len() > MAX_LOG_BYTES)
    {
        return Err(format!(
            "tested device session log exceeds the {MAX_LOG_BYTES}-byte limit"
        ));
    }
    Ok(store.devices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "aleja-tested-devices-{}-{nonce}",
            std::process::id(),
        ))
    }

    fn sample_device() -> TestedDevice {
        TestedDevice {
            manufacturer: "Example".to_string(),
            model: "External model".to_string(),
            model_code: "EXTERNAL-1".to_string(),
            variant: String::new(),
            chipset: String::new(),
            android_version: String::new(),
            build: String::new(),
            security_patch: String::new(),
            method: TestMethod::Other("Manual".to_string()),
            outcome: TestOutcome::Passed,
            tested_at: "2026-11-19 UTC".to_string(),
            notes: String::new(),
            session_log: String::new(),
        }
    }

    #[test]
    fn embedded_catalog_contains_the_tested_galaxy_a50() {
        let devices = load_embedded().unwrap();
        assert!(devices.iter().any(|device| device.model_code == "SM-A505G"));
    }

    #[test]
    fn embedded_a505g_record_uses_the_stable_frp_method_id() {
        let devices = load_embedded().unwrap();
        let device = devices
            .iter()
            .find(|device| device.model_code == "SM-A505G")
            .unwrap();
        assert_eq!(device.method, TestMethod::SamsungFrpEnableAdbMtpTestMode);
        assert_eq!(
            device.method.label(),
            "Samsung FRP Enable ADB (MTP) (Test Mode)"
        );
    }

    #[test]
    fn method_id_deserializes_to_the_frp_variant() {
        let method: TestMethod =
            serde_json::from_str("\"samsung_frp_enable_adb_mtp_test_mode\"").unwrap();
        assert_eq!(method, TestMethod::SamsungFrpEnableAdbMtpTestMode);
        assert_eq!(method.id(), "samsung_frp_enable_adb_mtp_test_mode");
        assert_eq!(method.label(), "Samsung FRP Enable ADB (MTP) (Test Mode)");
    }

    #[test]
    fn legacy_method_texts_migrate_to_their_variant() {
        // Old free-text values still load, mapped to the procedure they were.
        let from_label: TestMethod =
            serde_json::from_str("\"Samsung FRP Enable ADB (MTP) (Test Mode)\"").unwrap();
        assert_eq!(from_label, TestMethod::SamsungFrpEnableAdbMtpTestMode);
        let from_old_label: TestMethod =
            serde_json::from_str("\"Manual lab procedure\"").unwrap();
        assert_eq!(from_old_label, TestMethod::SamsungFrpEnableAdbMtpTestMode);
        // "Manual" names no procedure: it is kept verbatim, never lost.
        let manual: TestMethod = serde_json::from_str("\"Manual\"").unwrap();
        assert_eq!(manual, TestMethod::Other("Manual".to_string()));
    }

    #[test]
    fn unknown_method_loads_as_other_without_breaking_the_catalog() {
        let mut device = sample_device();
        device.method = TestMethod::Other("brand new procedure".to_string());
        let store = Store {
            version: STORE_VERSION,
            devices: vec![device],
        };
        let devices = parse_store(&serde_json::to_vec(&store).unwrap()).unwrap();
        assert_eq!(
            devices[0].method,
            TestMethod::Other("brand new procedure".to_string())
        );
    }

    #[test]
    fn renaming_the_label_keeps_the_procedure_identity() {
        // The id is what identifies the procedure: the same whether the
        // stored text was the id or the visible label, and it survives
        // a serialize/deserialize round trip unchanged.
        let from_id = TestMethod::from_str("samsung_frp_enable_adb_mtp_test_mode");
        let from_label = TestMethod::from_str("Samsung FRP Enable ADB (MTP) (Test Mode)");
        assert_eq!(from_id, from_label);
        assert_eq!(from_id.id(), "samsung_frp_enable_adb_mtp_test_mode");
        let back: TestMethod =
            serde_json::from_str(&serde_json::to_string(&from_id).unwrap()).unwrap();
        assert_eq!(back, from_id);
    }

    #[test]
    fn missing_external_catalog_loads_as_empty() {
        let directory = temp_dir();
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("tested-devices.json");
        assert!(load(&path).unwrap().is_empty());
    }

    #[test]
    fn catalog_merges_manual_records_with_embedded_devices() {
        let directory = temp_dir();
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tested-devices.json");
        let store = Store {
            version: STORE_VERSION,
            devices: vec![sample_device()],
        };
        fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();

        let devices = load_catalog(&path).unwrap();
        assert!(devices.iter().any(|device| device.model_code == "SM-A505G"));
        assert!(devices
            .iter()
            .any(|device| device.model_code == "EXTERNAL-1"));

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn only_passed_records_are_listed() {
        // Rule (2026-11-22): the Tested Devices list only shows
        // satisfactory tests. Any other outcome is dropped on load.
        let mut passed = sample_device();
        passed.model_code = "PASSED-1".to_string();
        let mut failed = sample_device();
        failed.model_code = "FAILED-1".to_string();
        failed.outcome = TestOutcome::Failed;
        let mut partial = sample_device();
        partial.model_code = "PARTIAL-1".to_string();
        partial.outcome = TestOutcome::Partial;
        let mut inconclusive = sample_device();
        inconclusive.model_code = "INCONCLUSIVE-1".to_string();
        inconclusive.outcome = TestOutcome::Inconclusive;
        let store = Store {
            version: STORE_VERSION,
            devices: vec![failed, partial, inconclusive, passed],
        };
        let devices = parse_store(&serde_json::to_vec(&store).unwrap()).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].model_code, "PASSED-1");
    }

    #[test]
    fn malformed_store_is_reported() {
        let directory = temp_dir();
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tested-devices.json");
        fs::write(&path, b"{not json").unwrap();
        assert!(load(&path).unwrap_err().contains("cannot parse"));
        fs::remove_dir_all(directory).unwrap();
    }
}
