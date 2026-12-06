use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn default_host_id() -> String {
    Uuid::new_v4().to_string()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseEngineKind {
    #[default]
    Postgres,
}

impl DatabaseEngineKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostConfig {
    #[serde(default = "default_host_id")]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub engine: DatabaseEngineKind,
    pub connection_string: String,
}

impl HostConfig {
    pub fn new(name: String, engine: DatabaseEngineKind, connection_string: String) -> Self {
        Self {
            id: default_host_id(),
            name,
            engine,
            connection_string,
        }
    }
}

// ==================== GLOBAL STATE ====================
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DatabaseViewerHosts {
    pub hosts: Vec<HostConfig>,
}

impl DatabaseViewerHosts {
    const STORAGE_FILENAME: &'static str = "database_viewer_hosts.json";

    fn get_zed_data_dir() -> PathBuf {
        if let Some(data_dir) = std::env::var_os("ZED_DATA_DIR") {
            return PathBuf::from(data_dir);
        }
        if cfg!(target_os = "windows") {
            if let Some(app_data) = std::env::var_os("APPDATA") {
                return PathBuf::from(app_data).join("Zed");
            }
        } else if cfg!(target_os = "macos") {
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home).join("Library/Application Support/Zed");
            }
        }
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(data_home).join("zed");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".local/share/zed");
        }
        PathBuf::from(".")
    }

    pub fn load() -> Result<Self> {
        let storage_path = Self::get_zed_data_dir().join(Self::STORAGE_FILENAME);
        if storage_path.exists() {
            let content = std::fs::read_to_string(&storage_path)
                .with_context(|| format!("Failed to read {}", storage_path.display()))?;
            let hosts: DatabaseViewerHosts = serde_json::from_str(&content)
                .with_context(|| format!("Failed to parse {}", storage_path.display()))?;
            Ok(hosts)
        } else {
            Ok(Self::default())
        }
    }

    pub fn save(&self) -> Result<()> {
        let data_dir = Self::get_zed_data_dir();
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("Failed to create dir {}", data_dir.display()))?;
        let storage_path = data_dir.join(Self::STORAGE_FILENAME);
        let content = serde_json::to_string_pretty(self).context("Failed to serialize hosts")?;
        std::fs::write(&storage_path, content)
            .with_context(|| format!("Failed to write {}", storage_path.display()))?;
        Ok(())
    }
}

impl gpui::Global for DatabaseViewerHosts {}
