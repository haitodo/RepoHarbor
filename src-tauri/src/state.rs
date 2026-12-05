use crate::config::write_atomic;
use crate::models::BackupStateMap;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use tauri::Manager;

static STATE_IO: Mutex<()> = Mutex::new(());
pub(crate) const CONFIG_DIR: &str = "Config";
pub(crate) const DESTINATION_LOCK_NAME: &str = "repository-backup.lock";

pub(crate) fn destination_lock_path(dest: &Path) -> PathBuf {
    dest.join(CONFIG_DIR).join(DESTINATION_LOCK_NAME)
}

pub(crate) fn backup_state_path(dest: &Path) -> PathBuf {
    dest.join(CONFIG_DIR).join("backup_state.json")
}

#[derive(Default)]
struct DestinationLockState {
    readers: usize,
    writing: bool,
    stop_reading: Arc<AtomicBool>,
}

static DESTINATION_LOCKS: LazyLock<(Mutex<HashMap<PathBuf, DestinationLockState>>, Condvar)> =
    LazyLock::new(|| (Mutex::new(HashMap::new()), Condvar::new()));

fn destination_key(dest: &Path) -> PathBuf {
    let resolved = crate::backup::resolved_path(dest).unwrap_or_else(|_| dest.to_path_buf());
    if cfg!(windows) {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    } else {
        resolved
    }
}

pub(crate) struct DestinationReadGuard {
    key: PathBuf,
    stop_reading: Arc<AtomicBool>,
}

impl DestinationReadGuard {
    pub(crate) fn should_yield(&self) -> bool {
        self.stop_reading.load(Ordering::Relaxed)
    }
}

impl Drop for DestinationReadGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*DESTINATION_LOCKS;
        let mut states = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = states.get_mut(&self.key) {
            state.readers = state.readers.saturating_sub(1);
            if state.readers == 0 {
                if !state.writing {
                    states.remove(&self.key);
                }
                cvar.notify_all();
            }
        }
    }
}

struct DestinationWriteGuard {
    key: PathBuf,
}

impl Drop for DestinationWriteGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*DESTINATION_LOCKS;
        let mut states = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = states.get_mut(&self.key) {
            state.writing = false;
            if state.readers == 0 {
                states.remove(&self.key);
            }
        }
        cvar.notify_all();
    }
}

/// Exclusive destination lock held across binding changes, copying, and the final catalog commit.
pub struct DestinationLock {
    _file: fs::File,
    _guard: DestinationWriteGuard,
}

pub(crate) fn try_lock_destination_read(dest: &Path) -> Option<DestinationReadGuard> {
    let key = destination_key(dest);
    let (lock, _) = &*DESTINATION_LOCKS;
    let mut states = lock.lock().ok()?;
    let state = states.entry(key.clone()).or_default();
    if state.writing {
        return None;
    }
    state.readers += 1;
    Some(DestinationReadGuard {
        key,
        stop_reading: Arc::clone(&state.stop_reading),
    })
}

/// Hold this lock open across binding changes, copying, and the final state write.
pub fn lock_repository_destination(dest: &Path) -> Result<DestinationLock, String> {
    let key = destination_key(dest);
    let (lock, cvar) = &*DESTINATION_LOCKS;
    let guard = {
        let mut states = lock.lock().map_err(|e| e.to_string())?;
        if states.get(&key).is_some_and(|state| state.writing) {
            return Err("保存先のバックアップ用ロックを取得できません: すでに処理中です".into());
        }
        let state = states.entry(key.clone()).or_default();
        state.writing = true;
        state.stop_reading.store(true, Ordering::Relaxed);
        let guard = DestinationWriteGuard { key: key.clone() };
        while states.get(&key).is_some_and(|state| state.readers > 0) {
            states = cvar.wait(states).map_err(|e| e.to_string())?;
        }
        guard
    };
    let dir = dest.join(CONFIG_DIR);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(destination_lock_path(dest))
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|e| format!("保存先のバックアップ用ロックを取得できません: {e}"))?;
    Ok(DestinationLock {
        _file: file,
        _guard: guard,
    })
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
    let path = backup_state_path(Path::new(dest));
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
    write_atomic(&backup_state_path(Path::new(dest)), &json)?;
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
