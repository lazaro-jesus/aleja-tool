//! Persistencia local del catálogo de dispositivos comprobados
//! en laboratorio.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const STORE_VERSION: u32 = 1;
const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 10_000;
pub const MAX_LOG_BYTES: usize = 1024 * 1024;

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
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(format!(
            "tested devices file exceeds the {MAX_STORE_BYTES}-byte limit"
        ));
    }
    let store: Store = serde_json::from_slice(&bytes)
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
    Ok(store.devices)
}

pub fn save(path: &Path, devices: &[TestedDevice]) -> Result<(), String> {
    if devices.len() > MAX_RECORDS {
        return Err(format!(
            "cannot save more than {MAX_RECORDS} tested devices"
        ));
    }
    let bytes = serde_json::to_vec_pretty(&Store {
        version: STORE_VERSION,
        devices: devices.to_vec(),
    })
    .map_err(|error| format!("cannot serialize tested devices: {error}"))?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(format!(
            "tested devices file exceeds the {MAX_STORE_BYTES}-byte limit"
        ));
    }

    let parent = path
        .parent()
        .ok_or_else(|| format!("tested devices path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create tested devices directory {}: {error}",
            parent.display()
        )
    })?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .ok_or_else(|| format!("tested devices path has no file name: {}", path.display()))?;
    let temp_path = path.with_file_name(format!(
        "{}.{}-{nonce}.tmp",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|error| format!("cannot create tested devices temporary file: {error}"))?;
        file.write_all(&bytes)
            .map_err(|error| format!("cannot write tested devices file: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("cannot flush tested devices file: {error}"))?;
        fs::rename(&temp_path, path).map_err(|error| {
            format!(
                "cannot replace tested devices file {}: {error}",
                path.display()
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "aleja-tested-devices-{}-{nonce}",
            std::process::id()
        ))
    }

    fn sample_device() -> TestedDevice {
        TestedDevice {
            manufacturer: "Samsung".to_string(),
            model: "Galaxy A50".to_string(),
            model_code: "SM-A505G".to_string(),
            variant: "A505GUBU9CVE1".to_string(),
            chipset: "Exynos 9610".to_string(),
            android_version: "11".to_string(),
            build: "RP1A.200720.012".to_string(),
            security_patch: "2022-05-01".to_string(),
            method: "Manual lab procedure".to_string(),
            outcome: TestOutcome::Passed,
            tested_at: "2026-11-19 21:00:00 UTC".to_string(),
            notes: "ADB became available".to_string(),
            session_log: String::new(),
        }
    }

    #[test]
    fn missing_store_loads_as_empty() {
        let dir = temp_dir();
        let path = dir.join("tested-devices.json");
        assert!(load(&path).unwrap().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = temp_dir();
        let path = dir.join("tested-devices.json");
        let devices = vec![sample_device()];
        save(&path, &devices).unwrap();
        assert_eq!(load(&path).unwrap(), devices);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_store_is_reported() {
        let dir = temp_dir();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tested-devices.json");
        fs::write(&path, b"{not json").unwrap();
        assert!(load(&path).unwrap_err().contains("cannot parse"));
        fs::remove_dir_all(dir).unwrap();
    }
}
