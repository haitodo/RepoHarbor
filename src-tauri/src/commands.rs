use crate::backup::{
    backup_custom_target, custom_target_needs_backup, perform_backup_single_with_progress,
    repo_files_need_backup, resolve_custom_target_dest_root, resolved_path, BackupOptions,
};
use crate::config;
use crate::github::fetch_github_repositories;
use crate::matcher::{match_with_catalog, output_paths};
use crate::models::{
    AppConfig, BackupChoice, BackupProgressPayload, BackupResult, CustomBackupTarget, FileInfo,
    GitHubRepo, LocalRepo, MatchedRepo, RepositoryList,
};
use crate::repo_storage::{available_backups, bind_backup, recorded_folder};
use crate::retention::{self, RetentionChange, RetentionPreview};
use crate::scanner::scan_local_repositories_with_cache;
use crate::state::{load_backup_state, lock_repository_destination, save_backup_state};
use crate::sync::{retirement_parent, SyncPreview};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::Emitter;

static BACKUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static SYNC_ANSWERS: OnceLock<Mutex<HashMap<String, mpsc::Sender<bool>>>> = OnceLock::new();

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncPrompt<'a> {
    request_id: &'a str,
    #[serde(flatten)]
    preview: &'a SyncPreview,
}

fn confirm_sync(app: &tauri::AppHandle, preview: SyncPreview) -> Result<(), String> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::channel();
    let pending = SYNC_ANSWERS.get_or_init(|| Mutex::new(HashMap::new()));
    pending
        .lock()
        .map_err(|e| e.to_string())?
        .insert(request_id.clone(), tx);
    let response = app
        .emit(
            "sync-preview",
            SyncPrompt {
                request_id: &request_id,
                preview: &preview,
            },
        )
        .map_err(|e| e.to_string())
        .and_then(|_| {
            rx.recv_timeout(Duration::from_secs(900))
                .map_err(|_| "同期の確認がタイムアウトしました。".to_owned())
        });
    pending
        .lock()
        .map_err(|e| e.to_string())?
        .remove(&request_id);
    if response? {
        Ok(())
    } else {
        Err(crate::sync::CANCELLED.into())
    }
}

#[tauri::command]
pub fn answer_sync_preview(request_id: String, approved: bool) -> Result<(), String> {
    let sender = SYNC_ANSWERS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|e| e.to_string())?
        .remove(&request_id)
        .ok_or("同期の確認は既に終了しています。")?;
    sender.send(approved).map_err(|e| e.to_string())
}

fn apply_repo_policy(config: &AppConfig, repo: &mut MatchedRepo) {
    let policy = config.repo_backup_policies.get(&repo.id);
    repo.sync_deletions = policy.is_none_or(|policy| policy.sync_deletions);
    repo.sync_revision = policy.map(|policy| policy.revision.clone());
}

#[tauri::command]
pub fn save_repo_backup_policy(
    app_handle: tauri::AppHandle,
    id: String,
    sync_deletions: bool,
) -> Result<(), String> {
    config::save_repo_backup_policy(&app_handle, id, sync_deletions)
}

fn custom_output_paths(target: &CustomBackupTarget, backup_dest: &str) -> Vec<PathBuf> {
    let Some(directory) = resolve_custom_target_dest_root(target, backup_dest) else {
        return Vec::new();
    };
    if target.is_directory {
        return vec![directory];
    }
    target
        .source_files()
        .filter(|(_, name)| !name.is_empty())
        .map(|(_, name)| directory.join(name))
        .collect()
}

fn check_exclusive_sync_destination(
    base: &Path,
    destination: &Path,
    custom_id: Option<&str>,
    registered: &[CustomBackupTarget],
    backup_dest: &str,
) -> Result<(), String> {
    crate::sync::validate_destination(base, destination)?;
    let root = resolved_path(destination).map_err(|e| e.to_string())?;
    let retired = resolved_path(&retirement_parent(destination)?).map_err(|e| e.to_string())?;
    let mut others: Vec<_> = registered
        .iter()
        .filter(|target| Some(target.id.as_str()) != custom_id)
        .flat_map(|target| custom_output_paths(target, backup_dest))
        .collect();
    if custom_id.is_some() && !backup_dest.trim().is_empty() && Path::new(backup_dest).is_dir() {
        others.extend(
            ["Repositories", "GitMirror", "Config", "Logs"]
                .map(|name| Path::new(backup_dest).join(name)),
        );
    }
    for other in others {
        let other = match resolved_path(&other) {
            Ok(path) => path,
            // Registered outputs on disconnected drives cannot overlap the mounted
            // destination. Keep checking disabled entries on any accessible drive.
            #[cfg(windows)]
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && other.ancestors().last().is_some_and(|drive| {
                        drive.is_absolute() && matches!(drive.try_exists(), Ok(false))
                    }) =>
            {
                continue
            }
            Err(error) => return Err(format!("{}: {error}", other.display())),
        };
        if other.starts_with(&root)
            || root.starts_with(&other)
            || other.starts_with(&retired)
            || retired.starts_with(&other)
        {
            return Err(format!(
                "他のバックアップと保存先が重なっています: {}",
                other.display()
            ));
        }
    }
    Ok(())
}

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
pub async fn save_app_config(
    app_handle: tauri::AppHandle,
    config: AppConfig,
    retention_change: Option<RetentionChange>,
) -> Result<AppConfig, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = retention_change
            .as_ref()
            .map(|_| {
                BACKUP_LOCK
                    .get_or_init(|| Mutex::new(()))
                    .try_lock()
                    .map_err(|_| "バックアップの完了後に保管設定を変更してください。".to_owned())
            })
            .transpose()?;
        config::save_settings(&app_handle, config, retention_change)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn preview_retired_retention(
    app_handle: tauri::AppHandle,
    backup_dest: String,
) -> Result<RetentionPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let config = config::load_config(&app_handle)?;
        Ok(retention::preview(&config, &backup_dest))
    })
    .await
    .map_err(|e| e.to_string())?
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
        let config = config::load_config(&app_handle)?;
        let excludes = custom_excludes
            .as_deref()
            .unwrap_or(&config.custom_exclude_patterns);
        let inspect = check_local_files.unwrap_or(true);
        let catalog = if inspect {
            crate::catalog::Catalog::status(Path::new(backup_dest.trim()))
        } else {
            Ok(None)
        };
        let reading_failed = catalog.is_err();
        let catalog = catalog.ok().flatten();
        let mut repos = match_with_catalog(
            &github_repos,
            &local_repos,
            &backup_state,
            Some(&backup_dest),
            excludes,
            false, // Apply the backup policy before inspecting each repository.
            catalog.as_ref(),
        );
        let destination = Path::new(&backup_dest);
        let online = destination.is_dir();
        for repo in &mut repos {
            apply_repo_policy(&config, repo);
            if !repo.needs_backup && online {
                let needed = (reading_failed && repo.local_path.is_some())
                    || repo_files_need_backup(
                        repo,
                        destination,
                        backup_state.get(&repo.id),
                        inspect,
                        BackupOptions {
                            excludes,
                            catalog: catalog.as_ref(),
                            journal: crate::journal::active(),
                            compare_contents: config.compare_file_contents,
                            validate_sync: None,
                        },
                    );
                repo.set_needs_backup(needed);
            }
        }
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
        let config = config::load_config(&app_handle)?;
        for target in &mut targets {
            if let Some(saved) = config
                .custom_targets
                .iter()
                .find(|saved| saved.id == target.id)
            {
                target.clone_from(saved);
            } else {
                target.sync_deletions = false;
                target.sync_scope = None;
            }
        }
        let needs_global = !repos.is_empty()
            || targets.iter().any(|t| {
                t.custom_destination
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            });
        let mut progress = BackupProgressPayload {
            total_repos: repos.len() + targets.len(),
            ..Default::default()
        };
        if let Some((name, id)) = repos
            .first()
            .map(|repo| (&repo.name, &repo.id))
            .or_else(|| targets.first().map(|target| (&target.name, &target.id)))
        {
            progress.current_repo.clone_from(name);
            progress.current_id.clone_from(id);
        }
        let report_preparation = |step: &str| {
            if progress.total_repos == 0 {
                return;
            }
            let _ = app_handle.emit(
                "backup-progress",
                BackupProgressPayload {
                    current_index: 1,
                    step: step.into(),
                    ..progress.clone()
                },
            );
        };
        report_preparation("保存先を確認中...");
        let global = (!backup_dest.trim().is_empty()).then(|| Path::new(backup_dest.trim()));
        if needs_global && !global.is_some_and(Path::is_dir) {
            return Err(format!(
                "共通バックアップ保存先にアクセスできません: {backup_dest}"
            ));
        }
        let confirm = |preview| confirm_sync(&app_handle, preview);
        let validate_sync = |base: &Path, destination: &Path, id: Option<&str>| {
            check_exclusive_sync_destination(
                base,
                destination,
                id,
                &config.custom_targets,
                &backup_dest,
            )
        };
        let mut results = Vec::with_capacity(progress.total_repos);
        let mut cleaned = HashSet::new();
        let common = if needs_global {
            Some(global.unwrap().canonicalize().map_err(|e| e.to_string())?)
        } else {
            global.and_then(|p| p.canonicalize().ok()).filter(|root| {
                targets.iter().any(|target| {
                    // Outputs in a common directory share its lock. Resolving the directory
                    // first avoids probing every named output on an unchanged backup.
                    resolve_custom_target_dest_root(target, &backup_dest)
                        .and_then(|dir| resolved_path(&dir).ok())
                        .is_some_and(|dir| {
                            dir.starts_with(root) || (target.is_directory && root.starts_with(dir))
                        })
                        || (!target.is_directory
                            && custom_output_paths(target, &backup_dest)
                                .iter()
                                .filter_map(|path| resolved_path(path).ok())
                                .any(|path| path.starts_with(root) || root.starts_with(path)))
                })
            })
        };
        let _destination = common
            .as_deref()
            .map(lock_repository_destination)
            .transpose()?;
        let catalog = if let Some(root) = common.as_deref() {
            report_preparation("バックアップ台帳を開いています...");
            Some(crate::catalog::Catalog::open_with_ledger(root)?)
        } else {
            None
        };
        if !repos.is_empty() {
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
                apply_repo_policy(&config, &mut updated);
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
                            BackupOptions {
                                catalog: catalog.as_ref(),
                                excludes,
                                journal: crate::journal::active(),
                                compare_contents: config.compare_file_contents,
                                validate_sync: Some(&validate_sync),
                            },
                            config.github_token.as_deref(),
                            &mut state,
                            &confirm,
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
                if let Some(c) = &catalog {
                    if res.success {
                        c.commit()?;
                    } else {
                        let _ = c.commit();
                    }
                }
                retention::after_success(
                    &config.retired_retention,
                    &mut cleaned,
                    Path::new(&backup_dest),
                    global,
                    &mut res,
                );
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
            let mut res = backup_custom_target(
                target,
                &backup_dest,
                BackupOptions {
                    catalog: catalog.as_ref(),
                    excludes: &config.custom_exclude_patterns,
                    journal: crate::journal::active(),
                    compare_contents: config.compare_file_contents,
                    validate_sync: Some(&validate_sync),
                },
                &confirm,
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
            if !res.success && !res.cancelled {
                target.needs_backup = true;
                target.last_status = Some("Failed".into());
            }
            if let Some(c) = &catalog {
                if res.success {
                    c.commit()?;
                } else {
                    let _ = c.commit();
                }
            }
            res.updated_target = config::save_target_result(&app_handle, target)?;
            let base = target
                .custom_destination
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .unwrap_or(backup_dest.trim());
            retention::after_success(
                &config.retired_retention,
                &mut cleaned,
                Path::new(base),
                global,
                &mut res,
            );
            finish_target(&app_handle, &mut progress, res, &mut results);
        }
        if let Some(last) = results.last_mut() {
            last.overlaps_invalidated = catalog
                .as_ref()
                .and_then(|c| c.ledger())
                .is_some_and(|ledger| ledger.overlaps_invalidated.get());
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
    let step = if result.cancelled {
        "同期をキャンセル"
    } else if result.success {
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
            let metadata = path_obj.metadata().ok();
            let exists = metadata.is_some();
            let is_dir = metadata.as_ref().is_some_and(fs::Metadata::is_dir);
            let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
            let last_modified = metadata.and_then(|m| m.modified().ok()).map(|systime| {
                let dt: chrono::DateTime<chrono::Local> = systime.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            });

            FileInfo {
                path: p,
                name,
                size,
                exists,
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
) -> Result<Option<Vec<CustomBackupTarget>>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let config = config::load_config(&app_handle)?;
        let global = Path::new(backup_dest.trim());
        let catalog = crate::catalog::Catalog::status(global);
        let unavailable_root = catalog
            .as_ref()
            .err()
            .map(|_| global.canonicalize().unwrap_or_else(|_| global.to_owned()));
        let catalog = catalog.ok().flatten();

        Ok(inspect_custom_targets(
            config,
            &backup_dest,
            catalog.as_ref(),
            unavailable_root.as_deref(),
        ))
    })
    .await
    .map_err(|e| format!("カスタムターゲット状態確認中にエラーが発生しました: {}", e))?
}

// None means the writer preempted this scan. Never publish a mixture of inspected
// rows and the older snapshots loaded from config.json.
fn inspect_custom_targets(
    mut config: AppConfig,
    backup_dest: &str,
    catalog: Option<&crate::catalog::Catalog>,
    unavailable_root: Option<&Path>,
) -> Option<Vec<CustomBackupTarget>> {
    for target in config.custom_targets.iter_mut().filter(|t| t.enabled) {
        crate::catalog::check_status(catalog).ok()?;
        let destination = resolve_custom_target_dest_root(target, backup_dest);
        let common_unavailable = unavailable_root.is_some_and(|root| {
            destination
                .as_deref()
                .and_then(|dest| resolved_path(dest).ok())
                .is_none_or(|path| path.starts_with(root))
        });
        target.needs_backup = common_unavailable
            || custom_target_needs_backup(
                target,
                backup_dest,
                BackupOptions {
                    excludes: &config.custom_exclude_patterns,
                    catalog,
                    journal: crate::journal::active(),
                    compare_contents: config.compare_file_contents,
                    validate_sync: None,
                },
            );
        crate::catalog::check_status(catalog).ok()?;
        target.backup_path = destination
            .map(|dest| target.backup_item_path(dest))
            .filter(|path| !target.needs_backup || path.exists())
            .map(|path| path.to_string_lossy().into_owned());
    }
    Some(config.custom_targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(base: &Path) -> CustomBackupTarget {
        serde_json::from_value(serde_json::json!({
            "id": "other", "name": "docs", "path": base.join("source"),
            "isDirectory": true, "customDestination": base
        }))
        .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn sync_ignores_disconnected_drive_but_protects_disabled_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let destination = base.join("Repositories/docs");
        let offline = (b'D'..=b'Z')
            .rev()
            .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
            .find(|root| matches!(root.try_exists(), Ok(false)))
            .expect("test requires a free drive letter");
        let mut target = folder(&offline.join("Backups"));
        target.enabled = false;
        let check = |other: &CustomBackupTarget| {
            check_exclusive_sync_destination(
                base,
                &destination,
                None,
                std::slice::from_ref(other),
                base.to_str().unwrap(),
            )
        };
        check(&target).unwrap();
        target.custom_destination = Some(base.join("Repositories").display().to_string());
        assert!(check(&target).is_err());
    }

    #[test]
    fn interrupted_status_never_returns_unchecked_rows() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let mut config = AppConfig::default();
        config.custom_targets.push(folder(base));
        let catalog = crate::catalog::Catalog::status(base).unwrap().unwrap();
        let root = base.to_owned();
        let writer = std::thread::spawn(move || {
            let _lock = lock_repository_destination(&root).unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while crate::catalog::check_status(Some(&catalog)).is_ok() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let dest = base.to_str().unwrap();
        assert!(inspect_custom_targets(config.clone(), dest, Some(&catalog), None).is_none());
        drop(catalog);
        writer.join().unwrap();
        let next = crate::catalog::Catalog::status(base).unwrap().unwrap();
        assert!(inspect_custom_targets(config, dest, Some(&next), None).unwrap()[0].needs_backup);
    }
}
