use crate::backup::{
    check_custom_target_needs_backup, perform_backup_custom_target_with_progress,
    perform_backup_single_with_progress, resolve_custom_target_dest_root,
};
use crate::config;
use crate::github::fetch_github_repositories;
use crate::matcher::{match_with_excludes, output_paths};
use crate::models::{
    AppConfig, BackupChoice, BackupProgressPayload, BackupResult, CustomBackupTarget, FileInfo,
    GitHubRepo, LocalRepo, MatchedRepo, RepositoryList,
};
use crate::repo_storage::{available_backups, bind_backup, recorded_folder};
use crate::scanner::scan_local_repositories_with_cache;
use crate::state::{load_backup_state, lock_repository_destination, save_backup_state};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use tauri::Emitter;

static BACKUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn backup_lock() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    BACKUP_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "another backup is finishing; please try again".to_string())
}

#[tauri::command]
pub fn get_config(app_handle: tauri::AppHandle) -> Result<AppConfig, String> {
    config::load_config(&app_handle)
}

#[tauri::command]
pub fn save_app_config(app_handle: tauri::AppHandle, config: AppConfig) -> Result<(), String> {
    config::save_settings(&app_handle, config)
}

#[tauri::command]
pub fn get_local_cache(app_handle: tauri::AppHandle) -> Vec<LocalRepo> {
    config::load_local_cache(&app_handle)
}

#[tauri::command]
pub async fn scan_local(
    app_handle: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<Vec<LocalRepo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let existing_cache = config::load_local_cache(&app_handle);
        let repos = scan_local_repositories_with_cache(&paths, &existing_cache);
        let _ = config::save_local_cache(&app_handle, &repos);
        repos
    })
    .await
    .map_err(|e| format!("スキャン処理中にエラーが発生しました: {}", e))
}

#[tauri::command]
pub async fn fetch_github(
    token: Option<String>,
    exclude_forks: bool,
    exclude_archived: bool,
) -> Result<Vec<GitHubRepo>, String> {
    fetch_github_repositories(token.as_deref(), exclude_forks, exclude_archived).await
}

#[tauri::command]
pub async fn match_all_repos(
    app_handle: tauri::AppHandle,
    github_repos: Vec<GitHubRepo>,
    local_repos: Vec<LocalRepo>,
    backup_dest: String,
    custom_excludes: Option<Vec<String>>,
) -> Result<Vec<MatchedRepo>, String> {
    Ok(match_repository_list(
        app_handle,
        github_repos,
        local_repos,
        backup_dest,
        custom_excludes,
        None,
    )
    .await?
    .repos)
}

#[tauri::command]
pub async fn match_repository_list(
    app_handle: tauri::AppHandle,
    github_repos: Vec<GitHubRepo>,
    local_repos: Vec<LocalRepo>,
    backup_dest: String,
    custom_excludes: Option<Vec<String>>,
    check_local_files: Option<bool>,
) -> Result<RepositoryList, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let backup_state = load_backup_state(&app_handle, &backup_dest)?;
        let repos = match_with_excludes(
            &github_repos,
            &local_repos,
            &backup_state,
            Some(&backup_dest),
            custom_excludes.as_deref().unwrap_or_default(),
            check_local_files.unwrap_or(true),
        );
        Ok(RepositoryList {
            repos,
            available_backups: available_backups(&backup_state, &local_repos),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn backup_single_repo(
    app_handle: tauri::AppHandle,
    repo: MatchedRepo,
    backup_dest: String,
    custom_excludes: Vec<String>,
    choice: Option<BackupChoice>,
) -> Result<BackupResult, String> {
    let choices = choice.map(|c| HashMap::from([(repo.id.clone(), c)]));
    backup_targets(
        app_handle,
        vec![repo],
        vec![],
        backup_dest,
        Some(custom_excludes),
        choices,
    )
    .await?
    .pop()
    .ok_or_else(|| "バックアップ結果がありません。".to_owned())
}

#[tauri::command]
pub async fn backup_batch(
    app_handle: tauri::AppHandle,
    repos: Vec<MatchedRepo>,
    backup_dest: String,
    custom_excludes: Vec<String>,
) -> Result<Vec<BackupResult>, String> {
    backup_targets(
        app_handle,
        repos,
        vec![],
        backup_dest,
        Some(custom_excludes),
        None,
    )
    .await
}

#[tauri::command]
pub async fn backup_targets(
    app_handle: tauri::AppHandle,
    repos: Vec<MatchedRepo>,
    mut targets: Vec<CustomBackupTarget>,
    backup_dest: String,
    custom_excludes: Option<Vec<String>>,
    choices: Option<HashMap<String, BackupChoice>>,
) -> Result<Vec<BackupResult>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = backup_lock()?;
        let needs_global = !repos.is_empty()
            || targets.iter().any(|t| {
                t.custom_destination
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            });
        if needs_global && !Path::new(&backup_dest).is_dir() {
            return Err(format!(
                "共通バックアップ保存先にアクセスできません: {backup_dest}"
            ));
        }
        let config = config::load_config(&app_handle)?;
        let mut progress = BackupProgressPayload {
            total_repos: repos.len() + targets.len(),
            ..Default::default()
        };
        let mut results = Vec::with_capacity(progress.total_repos);
        if !repos.is_empty() {
            let _destination = lock_repository_destination(Path::new(&backup_dest))?;
            let mut state = load_backup_state(&app_handle, &backup_dest)?;
            let mut available = available_backups(&state, &config::load_local_cache(&app_handle));
            available.retain(|c| {
                !repos.iter().any(|r| {
                    r.id == c.state_key && r.local_git_status.as_deref() != Some("Offline")
                })
            });
            let excludes = custom_excludes
                .as_deref()
                .unwrap_or(&config.custom_exclude_patterns);
            for repo in &repos {
                progress.current_index += 1;
                progress.current_repo.clone_from(&repo.name);
                progress.current_id.clone_from(&repo.id);
                let choice = choices.as_ref().and_then(|c| c.get(&repo.id));
                let mut updated = repo.clone();
                let binding = if repo
                    .local_path
                    .as_ref()
                    .is_some_and(|p| !Path::new(p).join(".git").exists())
                {
                    Err("コピー元の Git リポジトリにアクセスできません。".into())
                } else {
                    bind_backup(repo, &mut state, &available, choice)
                };
                let mut res = match binding {
                    Err(message) => BackupResult {
                        repo_name: repo.name.clone(),
                        target_type: "GitRepo".into(),
                        message,
                        timestamp: chrono::Local::now().to_rfc3339(),
                        ..Default::default()
                    },
                    Ok(reserved) => {
                        if reserved {
                            save_backup_state(&app_handle, &backup_dest, &state)?;
                            available.retain(|c| state.contains_key(&c.state_key));
                            updated.backup_folder = state
                                .get(&repo.id)
                                .and_then(recorded_folder)
                                .map(str::to_owned);
                        }
                        perform_backup_single_with_progress(
                            &updated,
                            &backup_dest,
                            excludes,
                            config.github_token.as_deref(),
                            &mut state,
                            |step, checked, skipped, copied, bytes| {
                                let _ = app_handle.emit(
                                    "backup-progress",
                                    BackupProgressPayload {
                                        step: step.to_owned(),
                                        files_checked: progress.files_checked + checked,
                                        files_skipped: progress.files_skipped + skipped,
                                        files_copied: progress.files_copied + copied,
                                        bytes_transferred: progress.bytes_transferred + bytes,
                                        ..progress.clone()
                                    },
                                );
                            },
                        )
                    }
                };
                if res.success && !res.skipped {
                    save_backup_state(&app_handle, &backup_dest, &state)?;
                }
                let entry = state.get(&repo.id);
                updated.set_needs_backup(!res.success);
                updated.backup_folder = entry
                    .filter(|e| e.source == "Local")
                    .and_then(recorded_folder)
                    .map(str::to_owned);
                if let Some(entry) = entry {
                    updated.last_backup.clone_from(&entry.last_backup);
                    if repo.local_path.is_some() {
                        updated.local_last_backup.clone_from(&entry.last_backup);
                    } else {
                        updated
                            .github_mirror_last_fetched
                            .clone_from(&entry.last_backup);
                    }
                    updated.backup_path = output_paths(repo, Path::new(&backup_dest), Some(entry))
                        .map(|(source, mirror)| {
                            if repo.local_path.is_some() {
                                source
                            } else {
                                mirror
                            }
                        })
                        .filter(|path| res.success || path.exists())
                        .map(|p| p.to_string_lossy().into_owned());
                }
                if let Some(local) = &res.local_repo {
                    updated.head_sha.clone_from(&local.head_sha);
                    updated.local_git_status = Some(local.git_status_summary.clone());
                }
                res.updated_repo = Some(updated);
                finish_target(&app_handle, &mut progress, res, &mut results);
            }
        }
        for target in &mut targets {
            progress.current_index += 1;
            progress.current_repo.clone_from(&target.name);
            progress.current_id.clone_from(&target.id);
            let mut res = perform_backup_custom_target_with_progress(
                target,
                &backup_dest,
                &config.custom_exclude_patterns,
                |step, checked, skipped, copied, bytes| {
                    let _ = app_handle.emit(
                        "backup-progress",
                        BackupProgressPayload {
                            step: step.to_owned(),
                            files_checked: progress.files_checked + checked,
                            files_skipped: progress.files_skipped + skipped,
                            files_copied: progress.files_copied + copied,
                            bytes_transferred: progress.bytes_transferred + bytes,
                            ..progress.clone()
                        },
                    );
                },
            );
            if !res.success {
                target.needs_backup = true;
                target.last_status = Some("Failed".into());
            }
            res.updated_target = config::save_target_result(&app_handle, target)?;
            finish_target(&app_handle, &mut progress, res, &mut results);
        }
        progress.is_finished = true;
        progress.step = if progress.failed_count > 0 {
            format!("{} 件失敗", progress.failed_count)
        } else {
            "完了".to_owned()
        };
        let _ = app_handle.emit("backup-progress", progress);
        Ok(results)
    })
    .await
    .map_err(|e| format!("バックアップ処理エラー: {e}"))?
}

fn finish_target(
    app: &tauri::AppHandle,
    progress: &mut BackupProgressPayload,
    result: BackupResult,
    results: &mut Vec<BackupResult>,
) {
    progress.record(&result);
    let step = if result.success {
        "保存完了"
    } else {
        "失敗"
    }
    .to_owned();
    let _ = app.emit(
        "backup-progress",
        BackupProgressPayload {
            step,
            completed: Some(result.clone()),
            ..progress.clone()
        },
    );
    results.push(result);
}

#[tauri::command]
pub fn open_in_explorer(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err("指定されたパスが存在しません。".to_string());
    }

    if p.is_file() {
        tauri_plugin_opener::reveal_item_in_dir(p)
    } else {
        tauri_plugin_opener::open_path(p, None::<String>)
    }
    .map_err(|e| format!("フォルダを開けません: {e}"))
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("無効なURL形式です。".to_string());
    }

    tauri_plugin_opener::open_url(trimmed, None::<String>)
        .map_err(|e| format!("ブラウザ起動失敗: {}", e))
}

#[tauri::command]
pub fn read_recent_logs(backup_dest: String) -> Result<Vec<String>, String> {
    if backup_dest.trim().is_empty() {
        return Ok(Vec::new());
    }

    let dest_path = Path::new(&backup_dest);
    if !dest_path.exists() {
        return Ok(vec![
            "保存先ドライブが非接続のため、ログを読み込めません。".to_string()
        ]);
    }

    let logs_dir = dest_path.join("Logs");
    if !logs_dir.exists() {
        return Ok(Vec::new());
    }

    let mut log_files: Vec<_> = fs::read_dir(logs_dir)
        .map_err(|e| format!("ログディレクトリ読込失敗: {}", e))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "log"))
        .collect();

    log_files.sort();

    let mut lines = Vec::new();
    for file in log_files.iter().rev().take(3) {
        if let Ok(content) = fs::read_to_string(file) {
            for l in content.lines().rev() {
                if !l.trim().is_empty() {
                    lines.push(l.to_string());
                }
            }
        }
    }

    Ok(lines)
}

#[tauri::command]
pub fn select_folder(default_path: Option<String>) -> Option<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(ref p) = default_path {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            let mut curr = Path::new(trimmed);
            while !curr.exists() {
                match curr.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => curr = parent,
                    _ => break,
                }
            }
            if curr.exists() {
                dialog = dialog.set_directory(curr);
            }
        }
    }
    let res = dialog.pick_folder();
    res.map(|path| path.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn check_path_exists(path: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let trimmed = path.trim();
        !trimmed.is_empty() && Path::new(trimmed).exists()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn select_file(default_path: Option<String>) -> Option<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(ref p) = default_path {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            let mut curr = Path::new(trimmed);
            if curr.is_file() {
                if let Some(parent) = curr.parent() {
                    curr = parent;
                }
            }
            while !curr.exists() {
                match curr.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => curr = parent,
                    _ => break,
                }
            }
            if curr.exists() {
                dialog = dialog.set_directory(curr);
            }
        }
    }
    let res = dialog.pick_file();
    res.map(|path| path.to_string_lossy().to_string())
}

#[tauri::command]
pub fn select_files(default_path: Option<String>) -> Vec<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(ref p) = default_path {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            let candidate = Path::new(trimmed);
            let dir = if candidate.is_file() {
                candidate.parent()
            } else {
                Some(candidate)
            };
            if let Some(dir) = dir.filter(|p| p.exists()) {
                dialog = dialog.set_directory(dir);
            }
        }
    }
    dialog
        .pick_files()
        .unwrap_or_default()
        .into_iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect()
}

/// 選択またはドロップされたファイルの一覧からメタ情報（存在有無、サイズ、種別、更新日時）を取得
#[tauri::command]
pub fn get_files_info(paths: Vec<String>) -> Vec<FileInfo> {
    paths
        .into_iter()
        .map(|p| {
            let path_obj = Path::new(&p);
            let name = path_obj
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.clone());
            if !path_obj.exists() {
                return FileInfo {
                    path: p,
                    name,
                    size: 0,
                    exists: false,
                    is_dir: false,
                    last_modified: None,
                };
            }

            let is_dir = path_obj.is_dir();
            let metadata = path_obj.metadata().ok();
            let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
            let last_modified = metadata.and_then(|m| m.modified().ok()).map(|systime| {
                let dt: chrono::DateTime<chrono::Local> = systime.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            });

            FileInfo {
                path: p,
                name,
                size,
                exists: true,
                is_dir,
                last_modified,
            }
        })
        .collect()
}

#[tauri::command]
pub async fn backup_single_custom_target(
    app_handle: tauri::AppHandle,
    target: CustomBackupTarget,
    backup_dest: String,
) -> Result<BackupResult, String> {
    backup_custom_targets_batch(app_handle, vec![target], backup_dest)
        .await?
        .pop()
        .ok_or_else(|| "バックアップ結果がありません。".to_owned())
}

#[tauri::command]
pub async fn backup_custom_targets_batch(
    app_handle: tauri::AppHandle,
    targets: Vec<CustomBackupTarget>,
    backup_dest: String,
) -> Result<Vec<BackupResult>, String> {
    backup_targets(app_handle, vec![], targets, backup_dest, None, None).await
}

#[tauri::command]
pub async fn check_custom_targets_status(
    app_handle: tauri::AppHandle,
    backup_dest: String,
) -> Result<Vec<CustomBackupTarget>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut config = config::load_config(&app_handle)?;
        let global_excludes = &config.custom_exclude_patterns;

        for target in config.custom_targets.iter_mut().filter(|t| t.enabled) {
            target.backup_path = resolve_custom_target_dest_root(target, &backup_dest)
                .map(|dest| {
                    if target.is_directory || !target.source_paths.is_empty() {
                        dest
                    } else {
                        dest.join(Path::new(&target.path).file_name().unwrap_or_default())
                    }
                })
                .filter(|path| path.exists())
                .map(|path| path.to_string_lossy().into_owned());
            target.needs_backup =
                check_custom_target_needs_backup(target, &backup_dest, global_excludes);
        }
        Ok(config.custom_targets)
    })
    .await
    .map_err(|e| format!("カスタムターゲット状態確認中にエラーが発生しました: {}", e))?
}
