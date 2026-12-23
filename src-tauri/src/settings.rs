use crate::model::Settings;
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

fn path(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_data_dir().ok()?;
    fs::create_dir_all(&dir).ok()?;
    Some(dir.join("settings.json"))
}

pub fn load(app: &AppHandle) -> Settings {
    let Some(file) = path(app) else {
        return Settings::default();
    };
    let Ok(raw) = fs::read_to_string(file) else {
        return Settings::default();
    };
    serde_json::from_str::<Settings>(&raw)
        .unwrap_or_default()
        .normalized()
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let file = path(app).ok_or_else(|| "dossier local indisponible".to_string())?;
    let raw = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(file, raw).map_err(|e| e.to_string())
}
