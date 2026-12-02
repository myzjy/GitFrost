//! Settings persistence.
//!
//! Stored as JSON in the platform config directory (`%APPDATA%\com.myzjy.gitfrost`
//! on Windows). A missing, unreadable or partly unknown file means defaults:
//! settings must never be able to block startup.

use std::path::PathBuf;

use gitfrost_ipc::Settings;
use tauri::{AppHandle, Manager};

const FILE_NAME: &str = "settings.json";

/// Absolute path of the settings file, None when the platform has no config dir.
pub fn settings_file(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join(FILE_NAME))
}

/// Reads the settings, falling back to defaults on any failure.
pub fn load(app: &AppHandle) -> Settings {
    let Some(path) = settings_file(app) else {
        return Settings::default();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Settings::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Writes the settings atomically enough for a desktop client: the parent
/// directory is created first, then the whole file is replaced.
pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = settings_file(app)
        .ok_or_else(|| "cannot resolve the settings directory on this platform".to_string())?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }

    let body = serde_json::to_string_pretty(settings)
        .map_err(|err| format!("cannot serialize settings: {err}"))?;

    std::fs::write(&path, body).map_err(|err| format!("cannot write {}: {err}", path.display()))
}
