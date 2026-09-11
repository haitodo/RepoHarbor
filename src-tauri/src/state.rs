use crate::models::BackupStateMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "state file has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("create state directory: {e}"))?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = parent.join(format!(".{name}.{nonce}.tmp"));
    let result = (|| {
        let mut file = fs::File::create(&temp).map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut file, content.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let old = parent.join(format!(".{name}.{nonce}.old"));
        let had_old = path.exists();
        if had_old {
            fs::rename(path, &old).map_err(|e| e.to_string())?;
        }
        if let Err(error) = fs::rename(&temp, path) {
            if had_old {
                let _ = fs::rename(&old, path);
            }
            return Err(error.to_string());
        }
        if had_old {
            let _ = fs::remove_file(old);
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// ローカル設定領域内のシャドウキャッシュファイルパスを取得 (`backup_state_cache.json`)
fn get_shadow_state_path(app_handle: &tauri::AppHandle) -> PathBuf {
    if let Ok(dir) = app_handle.path().app_config_dir() {
        let _ = fs::create_dir_all(&dir);
        dir.join("backup_state_cache.json")
    } else {
        PathBuf::from("backup_state_cache.json")
    }
}

/// `Backup/Config/backup_state.json` のロード (ドライブ非接続時はローカルシャドウキャッシュから復元)
pub fn load_backup_state(app_handle: &tauri::AppHandle, backup_dest: &str) -> BackupStateMap {
    if !backup_dest.trim().is_empty() {
        let config_dir = Path::new(backup_dest).join("Config");
        let state_file = config_dir.join("backup_state.json");

        if state_file.exists() {
            if let Ok(content) = fs::read_to_string(&state_file) {
                if let Ok(map) = serde_json::from_str::<BackupStateMap>(&content) {
                    // 外付けドライブから正常読み込みできたら、ローカルのシャドウキャッシュも更新しておく
                    let shadow_path = get_shadow_state_path(app_handle);
                    if let Ok(json) = serde_json::to_string_pretty(&map) {
                        let _ = write_atomic(&shadow_path, &json);
                    }
                    return map;
                }
            }
        }
    }

    // 外付けドライブが非接続またはファイルが存在しない場合、ローカルのシャドウキャッシュを試行
    let shadow_path = get_shadow_state_path(app_handle);
    if shadow_path.exists() {
        if let Ok(content) = fs::read_to_string(&shadow_path) {
            if let Ok(map) = serde_json::from_str::<BackupStateMap>(&content) {
                return map;
            }
        }
    }

    BackupStateMap::new()
}

/// `Backup/Config/backup_state.json` およびローカルシャドウキャッシュの保存
pub fn save_backup_state(
    app_handle: &tauri::AppHandle,
    backup_dest: &str,
    state: &BackupStateMap,
) -> Result<(), String> {
    let content = serde_json::to_string_pretty(state)
        .map_err(|e| format!("backup_state のシリアライズ失敗: {}", e))?;

    // 1. ローカル設定領域のシャドウコピーを必ず更新
    let shadow_path = get_shadow_state_path(app_handle);
    let shadow_error = write_atomic(&shadow_path, &content).err();

    // 2. 外付けドライブ側の状態保存
    if backup_dest.trim().is_empty() {
        return Err("バックアップ先が指定されていません。".to_string());
    }

    let dest_path = Path::new(backup_dest);
    if !dest_path.exists() {
        return Err(format!(
            "バックアップ先 ({}) にアクセスできません。外付けドライブが接続されているか確認してください。",
            backup_dest
        ));
    }

    let config_dir = dest_path.join("Config");
    fs::create_dir_all(&config_dir)
        .map_err(|e| format!("Configフォルダの作成失敗: {}", e))?;

    let state_file = config_dir.join("backup_state.json");
    write_atomic(&state_file, &content)
        .map_err(|e| format!("backup_state.json の保存失敗: {}", e))?;

    if let Some(error) = shadow_error {
        return Err(format!("local state cache could not be saved: {error}"));
    }

    Ok(())
}
