//! Read-only catalog of devices verified in the lab.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const STORE_VERSION: u32 = 1;
const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 10_000;
pub const MAX_LOG_BYTES: usize = 1024 * 1024;
const EMBEDDED_CATALOG: &str = include_str!("../../assets/tested-devices.json");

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
    pub method: String,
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
    let store: Store = serde_json::from_slice(bytes)
        .map_err(|error| format!("cannot parse tested devices file: {error}"))?;
    if store.version != STORE_VERSION {
        return Err(format!(
            "unsupported tested devices file version: {}",
            store.version
        ));
    }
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
            method: "Manual".to_string(),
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
