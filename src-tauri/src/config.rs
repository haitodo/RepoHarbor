use crate::models::{AppConfig, CustomBackupTarget, LocalRepo, RepoBackupPolicy};
use crate::retention::{self, RetentionChange};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

pub(crate) fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(content.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

/// 設定ファイルの保存場所を取得
pub fn get_config_path(app_handle: &tauri::AppHandle) -> PathBuf {
    use tauri::Manager;
    if let Ok(dir) = app_handle.path().app_config_dir() {
        dir.join("config.json")
    } else {
        PathBuf::from("config.json")
    }
}

/// 設定ファイルを読み込み (存在しない場合はデフォルト値を保存して返す)
pub fn load_config(app_handle: &tauri::AppHandle) -> Result<AppConfig, String> {
    let path = get_config_path(app_handle);
    match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

static CONFIG_WRITE: Mutex<()> = Mutex::new(());

fn same_target(a: &CustomBackupTarget, b: &CustomBackupTarget) -> bool {
    a.path == b.path
        && a.is_directory == b.is_directory
        && a.sync_deletions == b.sync_deletions
        && a.name == b.name
        && a.category == b.category
        && a.source_paths == b.source_paths
        && a.source_names == b.source_names
        && a.custom_destination == b.custom_destination
        && a.destination_folder == b.destination_folder
        && a.custom_excludes == b.custom_excludes
}

fn copy_backup_status(from: &CustomBackupTarget, to: &mut CustomBackupTarget) {
    to.last_backup.clone_from(&from.last_backup);
    to.last_status.clone_from(&from.last_status);
    to.last_copied_files = from.last_copied_files;
    to.last_total_files = from.last_total_files;
    to.last_bytes_copied = from.last_bytes_copied;
    to.needs_backup = from.needs_backup;
    to.backup_path.clone_from(&from.backup_path);
    to.sync_scope.clone_from(&from.sync_scope);
}

pub fn save_settings(
    app: &tauri::AppHandle,
    mut next: AppConfig,
    retention_change: Option<RetentionChange>,
) -> Result<AppConfig, String> {
    let _guard = CONFIG_WRITE.lock().map_err(|e| e.to_string())?;
    let current = load_config(app)?;
    if current.custom_exclude_patterns != next.custom_exclude_patterns {
        for pattern in &next.custom_exclude_patterns {
            glob::Pattern::new(pattern)
                .map_err(|e| format!("無効な除外パターン {pattern}: {e}"))?;
        }
    }
    next.repo_backup_policies
        .clone_from(&current.repo_backup_policies);
    next.retired_retention = match retention_change {
        Some(change) => retention::apply_change(&current, &next.backup_destination, change)?,
        None => current.retired_retention.clone(),
    };
    let existing: std::collections::HashMap<_, _> =
        current.custom_targets.iter().map(|t| (&t.id, t)).collect();
    for target in &mut next.custom_targets {
        target.sync_scope = None;
        if let Some(old) = existing
            .get(&target.id)
            .filter(|old| same_target(old, target))
        {
            copy_backup_status(old, target);
        } else {
            crate::backup::validate_target_settings(target)?;
            target.needs_backup = true;
            target.backup_path = None;
        }
    }
    save_config(app, &next)?;
    Ok(next)
}

pub fn save_repo_backup_policy(
    app: &tauri::AppHandle,
    id: String,
    sync_deletions: bool,
) -> Result<(), String> {
    let _guard = CONFIG_WRITE.lock().map_err(|e| e.to_string())?;
    let mut config = load_config(app)?;
    config.repo_backup_policies.insert(
        id,
        RepoBackupPolicy {
            sync_deletions,
            revision: uuid::Uuid::new_v4().to_string(),
        },
    );
    save_config(app, &config)
}

pub fn save_target_result(
    app: &tauri::AppHandle,
    result: &CustomBackupTarget,
) -> Result<Option<CustomBackupTarget>, String> {
    let _guard = CONFIG_WRITE.lock().map_err(|e| e.to_string())?;
    let mut config = load_config(app)?;
    let Some(target) = config
        .custom_targets
        .iter_mut()
        .find(|t| t.id == result.id && same_target(t, result))
    else {
        return Ok(None);
    };
    let mut updated = target.clone();
    copy_backup_status(result, &mut updated);
    if *target != updated {
        target.clone_from(&updated);
        save_config(app, &config)?;
    }
    Ok(Some(updated))
}

/// 設定ファイルを物理保存
pub fn save_config(app_handle: &tauri::AppHandle, config: &AppConfig) -> Result<(), String> {
    let path = get_config_path(app_handle);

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
        dir.join("local_cache.json")
    } else {
        PathBuf::from("local_cache.json")
    }
}

/// キャッシュファイルを読み込み
pub fn load_local_cache(app_handle: &tauri::AppHandle) -> Vec<LocalRepo> {
    let path = get_cache_path(app_handle);
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// キャッシュファイルを物理保存
pub fn save_local_cache(app_handle: &tauri::AppHandle, repos: &[LocalRepo]) -> Result<(), String> {
    let path = get_cache_path(app_handle);

    let content = serde_json::to_string_pretty(repos)
        .map_err(|e| format!("キャッシュのシリアライズエラー: {}", e))?;

    write_atomic(&path, &content).map_err(|e| {
        format!(
            "キャッシュファイルの書き込みエラー ({}): {}",
            path.display(),
            e
        )
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_replace_a_directory_and_cleans_up_temp_file() {
        let temp = tempfile::tempdir().unwrap();
        let existing = temp.path().join("config.json");
        fs::create_dir(&existing).unwrap();
        assert!(write_atomic(&existing, "{}").is_err());
        assert!(existing.is_dir());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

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
