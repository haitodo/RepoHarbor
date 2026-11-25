use crate::config::write_atomic;
use crate::models::BackupStateMap;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::Manager;

static STATE_IO: Mutex<()> = Mutex::new(());

/// Hold this file open across binding changes, copying, and the final state write.
pub fn lock_repository_destination(dest: &Path) -> Result<fs::File, String> {
    let dir = dest.join("Config");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("repository-backup.lock"))
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|e| format!("保存先のバックアップ用ロックを取得できません: {e}"))?;
    Ok(file)
}

fn shadow_path(app: &tauri::AppHandle, dest: &str) -> Result<PathBuf, String> {
    let key = if cfg!(windows) {
        dest.replace('\\', "/").to_lowercase()
    } else {
        dest.to_owned()
    };
    let digest = Sha256::digest(key.trim_end_matches('/').as_bytes());
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join(format!("backup_state_{digest:x}.json")))
}

fn read_state(path: &Path) -> Result<BackupStateMap, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BackupStateMap::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn load_backup_state(app: &tauri::AppHandle, dest: &str) -> Result<BackupStateMap, String> {
    if dest.trim().is_empty() {
        return Ok(BackupStateMap::new());
    }
    let _guard = STATE_IO.lock().map_err(|e| e.to_string())?;
    let shadow = shadow_path(app, dest)?;
    if !Path::new(dest).is_dir() {
        return read_state(&shadow);
    }
    let path = Path::new(dest).join("Config/backup_state.json");
    let json = match fs::read_to_string(&path) {
        Ok(json) => json,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if shadow.is_file() {
                let _ = fs::remove_file(shadow);
            }
            return Ok(BackupStateMap::new());
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let state = serde_json::from_str(&json).map_err(|e| format!("{}: {e}", path.display()))?;
    if fs::read_to_string(&shadow).ok().as_deref() != Some(&json) {
        let _ = write_atomic(&shadow, &json);
    }
    Ok(state)
}

pub fn save_backup_state(
    app: &tauri::AppHandle,
    dest: &str,
    state: &BackupStateMap,
) -> Result<(), String> {
    if !Path::new(dest).is_dir() {
        return Err(format!("保存先にアクセスできません: {dest}"));
    }
    let _guard = STATE_IO.lock().map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    write_atomic(&Path::new(dest).join("Config/backup_state.json"), &json)?;
    write_atomic(&shadow_path(app, dest)?, &json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_state_starts_empty_and_damaged_state_reports_error() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("backup_state.json");
        assert!(read_state(&path).unwrap().is_empty());
        fs::write(&path, b"{incomplete").unwrap();
        assert!(read_state(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{incomplete");
    }
}
