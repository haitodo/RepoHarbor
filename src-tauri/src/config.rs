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

    let write_res = (|| {
        let mut file = fs::File::create(&temp).map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut file, content.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file); // Windowsではリネーム前に必ずファイルハンドルをクローズする必要がある
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }

    let old = parent.join(format!(".{name}.{nonce}.old"));
    let had_old = path.exists();

    if had_old {
        if let Err(e) = fs::rename(path, &old) {
            let _ = fs::remove_file(&temp);
            return Err(format!("既存ファイルの一時退避に失敗: {}", e));
        }
    }

    if let Err(e) = fs::rename(&temp, path) {
        if had_old {
            let _ = fs::rename(&old, path);
        }
        let _ = fs::remove_file(&temp);
        return Err(format!("一時ファイルのリネームに失敗: {}", e));
    }

    if had_old {
        let _ = fs::remove_file(old);
    }

    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_write_atomic_create_and_overwrite() {
        let temp_dir = std::env::temp_dir().join("repoharbor_atomic_test");
        let _ = fs::create_dir_all(&temp_dir);
        let test_file = temp_dir.join("test_config.json");

        // 1回目 (新規作成)
        assert!(write_atomic(&test_file, "{\"first\": 1}").is_ok());
        assert_eq!(fs::read_to_string(&test_file).unwrap(), "{\"first\": 1}");

        // 2回目 (既存ファイルの上書き)
        assert!(write_atomic(&test_file, "{\"second\": 2}").is_ok());
        assert_eq!(fs::read_to_string(&test_file).unwrap(), "{\"second\": 2}");

        let _ = fs::remove_file(&test_file);
        let _ = fs::remove_dir(&temp_dir);
    }
}
