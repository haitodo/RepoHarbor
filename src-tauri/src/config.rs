use crate::models::{AppConfig, LocalRepo};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn write_atomic(path: &std::path::Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "config file has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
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

/// 設定ファイルの保存場所を取得
pub fn get_config_path(app_handle: &tauri::AppHandle) -> PathBuf {
    use tauri::Manager;
    if let Ok(dir) = app_handle.path().app_config_dir() {
        let _ = fs::create_dir_all(&dir);
        dir.join("config.json")
    } else {
        PathBuf::from("config.json")
    }
}

/// 設定ファイルを読み込み (存在しない場合はデフォルト値を保存して返す)
pub fn load_config(app_handle: &tauri::AppHandle) -> AppConfig {
    let path = get_config_path(app_handle);
    if path.exists() {
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(config) = serde_json::from_str::<AppConfig>(&content) {
                return config;
            }
        }
    }

    let default_config = AppConfig::default();
    let _ = save_config(app_handle, &default_config);
    default_config
}

/// 設定ファイルを物理保存
pub fn save_config(app_handle: &tauri::AppHandle, config: &AppConfig) -> Result<(), String> {
    let path = get_config_path(app_handle);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let content = serde_json::to_string_pretty(config)
        .map_err(|e| format!("設定のシリアライズエラー: {}", e))?;

    write_atomic(&path, &content)
        .map_err(|e| format!("設定ファイルの書き込みエラー ({}): {}", path.display(), e))?;

    Ok(())
}

/// キャッシュファイルの保存場所を取得 (`local_cache.json`)
pub fn get_cache_path(app_handle: &tauri::AppHandle) -> PathBuf {
    use tauri::Manager;
    if let Ok(dir) = app_handle.path().app_config_dir() {
        let _ = fs::create_dir_all(&dir);
        dir.join("local_cache.json")
    } else {
        PathBuf::from("local_cache.json")
    }
}

/// キャッシュファイルを読み込み
pub fn load_local_cache(app_handle: &tauri::AppHandle) -> Vec<LocalRepo> {
    let path = get_cache_path(app_handle);
    if path.exists() {
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(repos) = serde_json::from_str::<Vec<LocalRepo>>(&content) {
                return repos;
            }
        }
    }
    Vec::new()
}

/// キャッシュファイルを物理保存
pub fn save_local_cache(app_handle: &tauri::AppHandle, repos: &[LocalRepo]) -> Result<(), String> {
    let path = get_cache_path(app_handle);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let content = serde_json::to_string_pretty(repos)
        .map_err(|e| format!("キャッシュのシリアライズエラー: {}", e))?;

    write_atomic(&path, &content)
        .map_err(|e| format!("キャッシュファイルの書き込みエラー ({}): {}", path.display(), e))?;

    Ok(())
}
