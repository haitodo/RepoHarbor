use crate::models::BackupStateMap;
use std::fs;
use std::path::Path;

/// `Backup/Config/backup_state.json` のロード
pub fn load_backup_state(backup_dest: &str) -> BackupStateMap {
    if backup_dest.trim().is_empty() {
        return BackupStateMap::new();
    }

    let config_dir = Path::new(backup_dest).join("Config");
    let state_file = config_dir.join("backup_state.json");

    if state_file.exists() {
        if let Ok(content) = fs::read_to_string(&state_file) {
            if let Ok(map) = serde_json::from_str::<BackupStateMap>(&content) {
                return map;
            }
        }
    }

    BackupStateMap::new()
}

/// `Backup/Config/backup_state.json` の保存
pub fn save_backup_state(backup_dest: &str, state: &BackupStateMap) -> Result<(), String> {
    if backup_dest.trim().is_empty() {
        return Err("バックアップ先が指定されていません。".to_string());
    }

    let config_dir = Path::new(backup_dest).join("Config");
    fs::create_dir_all(&config_dir)
        .map_err(|e| format!("Configフォルダの作成失敗: {}", e))?;

    let state_file = config_dir.join("backup_state.json");
    let content = serde_json::to_string_pretty(state)
        .map_err(|e| format!("backup_state のシリアライズ失敗: {}", e))?;

    fs::write(&state_file, content)
        .map_err(|e| format!("backup_state.json の保存失敗: {}", e))?;

    Ok(())
}
