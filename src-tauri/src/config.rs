use crate::models::AppConfig;
use std::fs;
use std::path::PathBuf;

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

    fs::write(&path, content)
        .map_err(|e| format!("設定ファイルの書き込みエラー ({}): {}", path.display(), e))?;

    Ok(())
}
