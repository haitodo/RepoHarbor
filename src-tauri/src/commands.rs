use crate::backup::{
    check_custom_target_needs_backup, perform_backup_custom_target_with_progress,
    perform_backup_single_with_progress, resolve_custom_target_dest_root,
};
use crate::config;
use crate::github::fetch_github_repositories;
use crate::matcher::match_repositories;
use crate::models::{
    AppConfig, BackupProgressPayload, BackupResult, CustomBackupTarget, FileInfo, GitHubRepo, LocalRepo,
    MatchedRepo,
};
use crate::scanner::scan_local_repositories_with_cache;
use crate::state::{load_backup_state, save_backup_state};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use tauri::Emitter;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

static BACKUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn backup_lock() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    BACKUP_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "another backup is finishing; please try again".to_string())
}

#[tauri::command]
pub fn get_config(app_handle: tauri::AppHandle) -> AppConfig {
    config::load_config(&app_handle)
}

#[tauri::command]
pub fn save_app_config(app_handle: tauri::AppHandle, config: AppConfig) -> Result<(), String> {
    config::save_config(&app_handle, &config)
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
pub fn match_all_repos(
    app_handle: tauri::AppHandle,
    github_repos: Vec<GitHubRepo>,
    local_repos: Vec<LocalRepo>,
    backup_dest: String,
) -> Vec<MatchedRepo> {
    let backup_state = load_backup_state(&app_handle, &backup_dest);
    match_repositories(
        &github_repos,
        &local_repos,
        &backup_state,
        Some(&backup_dest),
    )
}

#[tauri::command]
pub async fn backup_single_repo(
    app_handle: tauri::AppHandle,
    repo: MatchedRepo,
    backup_dest: String,
    custom_excludes: Vec<String>,
) -> Result<BackupResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _backup_guard = backup_lock()?;
        if backup_dest.trim().is_empty() || !Path::new(&backup_dest).exists() {
            return Err(format!(
                "バックアップ保存先 ({}) にアクセスできません。外付けドライブが接続されているか確認してください。",
                backup_dest
            ));
        }

        let config = config::load_config(&app_handle);
        let github_token = config.github_token.clone();
        let mut backup_state = load_backup_state(&app_handle, &backup_dest);

        let app = app_handle.clone();
        let repo_name = repo.name.clone();
        let emit_progress = move |step: &str, is_finished: bool, success_count: usize, failed_count: usize, skipped_count: usize| {
            let payload = BackupProgressPayload {
                current_repo: repo_name.clone(),
                current_index: 1,
                total_repos: 1,
                step: step.to_string(),
                is_finished,
                success_count,
                failed_count,
                skipped_count,
                ..Default::default()
            };
            let _ = app.emit("backup-progress", payload);
        };

        emit_progress("開始準備中...", false, 0, 0, 0);

        let app_for_step = app_handle.clone();
        let repo_name_for_step = repo.name.clone();
        let result = perform_backup_single_with_progress(
            &repo,
            &backup_dest,
            &custom_excludes,
            github_token.as_deref(),
            &mut backup_state,
            move |step_msg| {
                let payload = BackupProgressPayload {
                    current_repo: repo_name_for_step.clone(),
                    current_index: 1,
                    total_repos: 1,
                    step: step_msg.to_string(),
                    is_finished: false,
                    success_count: 0,
                    failed_count: 0,
                    skipped_count: 0,
                    ..Default::default()
                };
                let _ = app_for_step.emit("backup-progress", payload);
            },
        );

        let _ = save_backup_state(&app_handle, &backup_dest, &backup_state);

        let (s_count, f_count, sk_count) = if result.skipped {
            (0, 0, 1)
        } else if result.success {
            (1, 0, 0)
        } else {
            (0, 1, 0)
        };
        emit_progress(
            if result.skipped {
                "スキップ（最新）"
            } else if result.success {
                "完了"
            } else {
                "エラー"
            },
            true,
            s_count,
            f_count,
            sk_count,
        );

        Ok(result)
    })
    .await
    .map_err(|e| format!("バックアップ処理中にエラーが発生しました: {}", e))?
}

#[tauri::command]
pub async fn backup_batch(
    app_handle: tauri::AppHandle,
    repos: Vec<MatchedRepo>,
    backup_dest: String,
    custom_excludes: Vec<String>,
) -> Result<Vec<BackupResult>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _backup_guard = backup_lock()?;
        if backup_dest.trim().is_empty() || !Path::new(&backup_dest).exists() {
            return Err(format!(
                "バックアップ保存先 ({}) にアクセスできません。外付けドライブが接続されているか確認してください。",
                backup_dest
            ));
        }

        let config = config::load_config(&app_handle);
        let github_token = config.github_token.clone();
        let mut backup_state = load_backup_state(&app_handle, &backup_dest);
        let mut results = Vec::new();
        let total = repos.len();
        let mut success_count = 0;
        let mut failed_count = 0;
        let mut skipped_count = 0;
        let mut files_checked = 0;
        let mut files_skipped = 0;
        let mut files_copied = 0;
        let mut bytes_transferred = 0;

        for (idx, repo) in repos.iter().enumerate() {
            let current_index = idx + 1;
            let repo_name = repo.name.clone();

            let app_step = app_handle.clone();
            let name_step = repo_name.clone();
            let s_c = success_count;
            let f_c = failed_count;
            let sk_c = skipped_count;

            let _ = app_handle.emit(
                "backup-progress",
                BackupProgressPayload {
                    current_repo: repo_name.clone(),
                    current_index,
                    total_repos: total,
                    step: "準備中...".to_string(),
                    is_finished: false,
                    success_count,
                    failed_count,
                    skipped_count,
                    ..Default::default()
                },
            );

            let res = perform_backup_single_with_progress(
                repo,
                &backup_dest,
                &custom_excludes,
                github_token.as_deref(),
                &mut backup_state,
                move |step_msg| {
                    let _ = app_step.emit(
                        "backup-progress",
                        BackupProgressPayload {
                            current_repo: name_step.clone(),
                            current_index,
                            total_repos: total,
                            step: step_msg.to_string(),
                            is_finished: false,
                            success_count: s_c,
                            failed_count: f_c,
                            skipped_count: sk_c,
                            ..Default::default()
                        },
                    );
                },
            );

            if res.skipped {
                skipped_count += 1;
            } else if res.success {
                success_count += 1;
            } else {
                failed_count += 1;
            }

            results.push(res);
            let last = results.last().expect("result was just pushed");
            files_checked += last.files_checked;
            files_skipped += last.files_skipped;
            files_copied += last.source_files_copied;
            bytes_transferred += last.bytes_transferred;
            // Persist checkpoints during long batches so a disconnect or crash
            // only requires a small amount of work to be retried.
            if current_index % 5 == 0 {
                let _ = save_backup_state(&app_handle, &backup_dest, &backup_state);
            }
        }

        let _ = save_backup_state(&app_handle, &backup_dest, &backup_state);

        let last_repo = repos.last().map(|r| r.name.clone()).unwrap_or_default();
        let _ = app_handle.emit(
            "backup-progress",
            BackupProgressPayload {
                current_repo: last_repo,
                current_index: total,
                total_repos: total,
                step: "一括バックアップ完了".to_string(),
                is_finished: true,
                success_count,
                failed_count,
                skipped_count,
                files_checked,
                files_skipped,
                files_copied,
                bytes_transferred,
            },
        );

        Ok(results)
    })
    .await
    .map_err(|e| format!("一括バックアップ処理中にエラーが発生しました: {}", e))?
}

#[tauri::command]
pub fn open_in_explorer(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err("指定されたパスが存在しません。".to_string());
    }

    let mut cmd = Command::new("explorer");
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    #[cfg(target_os = "windows")]
    {
        if p.is_file() {
            cmd.arg(format!("/select,{}", path));
        } else {
            cmd.arg(path);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        cmd.arg(path);
    }

    cmd.spawn()
        .map_err(|e| format!("エクスプローラー起動失敗: {}", e))?;

    Ok(())
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("無効なURL形式です。".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("ブラウザ起動失敗: {}", e))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        tauri_plugin_opener::open_url(trimmed, None::<String>)
            .map_err(|e| format!("ブラウザ起動失敗: {}", e))
    }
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
        .filter(|p| p.is_file() && p.extension().map_or(false, |ext| ext == "log"))
        .collect();

    log_files.sort();
    log_files.reverse(); // 最新順

    let mut lines = Vec::new();
    for file in log_files.iter().take(3) {
        if let Ok(content) = fs::read_to_string(file) {
            for l in content.lines() {
                if !l.trim().is_empty() {
                    lines.push(l.to_string());
                }
            }
        }
    }

    lines.reverse(); // 時系列順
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
pub fn check_path_exists(path: String) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    Path::new(trimmed).exists()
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
            let last_modified = metadata
                .and_then(|m| m.modified().ok())
                .map(|systime| {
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
    mut target: CustomBackupTarget,
    backup_dest: String,
) -> Result<BackupResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _backup_guard = backup_lock()?;
        let has_custom = target.custom_destination.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
        if !has_custom && (backup_dest.trim().is_empty() || !Path::new(&backup_dest).exists()) {
            return Err(format!(
                "共通バックアップ保存先 ({}) にアクセスできません。外付けドライブが接続されているか確認してください。",
                backup_dest
            ));
        }

        let config = config::load_config(&app_handle);
        let global_excludes = config.custom_exclude_patterns.clone();

        let app = app_handle.clone();
        let target_name = target.name.clone();
        let emit_progress = move |step: &str, is_finished: bool, success_count: usize, failed_count: usize, skipped_count: usize, checked: usize, skipped: usize, copied: usize, bytes: u64| {
            let payload = BackupProgressPayload {
                current_repo: target_name.clone(),
                current_index: 1,
                total_repos: 1,
                step: step.to_string(),
                is_finished,
                success_count,
                failed_count,
                skipped_count,
                files_checked: checked,
                files_skipped: skipped,
                files_copied: copied,
                bytes_transferred: bytes,
            };
            let _ = app.emit("backup-progress", payload);
        };

        emit_progress("差分検査の準備中...", false, 0, 0, 0, 0, 0, 0, 0);

        let app_step = app_handle.clone();
        let name_step = target.name.clone();
        let result = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest,
            &global_excludes,
            move |step_msg, checked, skipped, copied, bytes| {
                let _ = app_step.emit(
                    "backup-progress",
                    BackupProgressPayload {
                        current_repo: name_step.clone(),
                        current_index: 1,
                        total_repos: 1,
                        step: step_msg.to_string(),
                        is_finished: false,
                        success_count: 0,
                        failed_count: 0,
                        skipped_count: 0,
                        files_checked: checked,
                        files_skipped: skipped,
                        files_copied: copied,
                        bytes_transferred: bytes,
                    },
                );
            },
        );

        // AppConfig 内の対象ターゲットを更新して保存 (存在しない場合は末尾に追加)
        let mut cfg = config::load_config(&app_handle);
        if let Some(pos) = cfg.custom_targets.iter().position(|t| t.id == target.id) {
            cfg.custom_targets[pos] = target.clone();
        } else {
            cfg.custom_targets.push(target.clone());
        }
        let _ = config::save_config(&app_handle, &cfg);

        let (s_count, f_count, sk_count) = if result.skipped {
            (0, 0, 1)
        } else if result.success {
            (1, 0, 0)
        } else {
            (0, 1, 0)
        };

        emit_progress(
            if result.skipped {
                "スキップ（差分なし）"
            } else if result.success {
                "完了"
            } else {
                "エラー"
            },
            true,
            s_count,
            f_count,
            sk_count,
            result.files_checked,
            result.files_skipped,
            result.source_files_copied,
            result.bytes_transferred,
        );

        Ok(result)
    })
    .await
    .map_err(|e| format!("差分バックアップ処理中にエラーが発生しました: {}", e))?
}

#[tauri::command]
pub async fn backup_custom_targets_batch(
    app_handle: tauri::AppHandle,
    targets: Vec<CustomBackupTarget>,
    backup_dest: String,
) -> Result<Vec<BackupResult>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _backup_guard = backup_lock()?;
        let any_needs_global = targets.iter().any(|t| t.custom_destination.as_deref().unwrap_or("").trim().is_empty());
        if any_needs_global && (backup_dest.trim().is_empty() || !Path::new(&backup_dest).exists()) {
            return Err(format!(
                "共通バックアップ保存先 ({}) にアクセスできません。外付けドライブが接続されているか確認してください。",
                backup_dest
            ));
        }

        let config = config::load_config(&app_handle);
        let global_excludes = config.custom_exclude_patterns.clone();
        let total = targets.len();
        let mut results = Vec::new();
        let mut success_count = 0;
        let mut failed_count = 0;
        let mut skipped_count = 0;
        let mut files_checked = 0;
        let mut files_skipped = 0;
        let mut files_copied = 0;
        let mut bytes_transferred = 0;

        let mut updated_targets = Vec::new();

        for (idx, mut target) in targets.into_iter().enumerate() {
            let current_index = idx + 1;
            let target_name = target.name.clone();

            let app_step = app_handle.clone();
            let name_step = target_name.clone();
            let s_c = success_count;
            let f_c = failed_count;
            let sk_c = skipped_count;

            let _ = app_handle.emit(
                "backup-progress",
                BackupProgressPayload {
                    current_repo: target_name.clone(),
                    current_index,
                    total_repos: total,
                    step: "準備中...".to_string(),
                    is_finished: false,
                    success_count,
                    failed_count,
                    skipped_count,
                    ..Default::default()
                },
            );

            let res = perform_backup_custom_target_with_progress(
                &mut target,
                &backup_dest,
                &global_excludes,
                move |step_msg, checked, skipped, copied, bytes| {
                    let _ = app_step.emit(
                        "backup-progress",
                        BackupProgressPayload {
                            current_repo: name_step.clone(),
                            current_index,
                            total_repos: total,
                            step: step_msg.to_string(),
                            is_finished: false,
                            success_count: s_c,
                            failed_count: f_c,
                            skipped_count: sk_c,
                            files_checked: checked,
                            files_skipped: skipped,
                            files_copied: copied,
                            bytes_transferred: bytes,
                        },
                    );
                },
            );

            if res.skipped {
                skipped_count += 1;
            } else if res.success {
                success_count += 1;
            } else {
                failed_count += 1;
            }

            results.push(res);
            let last = results.last().expect("result was just pushed");
            files_checked += last.files_checked;
            files_skipped += last.files_skipped;
            files_copied += last.source_files_copied;
            bytes_transferred += last.bytes_transferred;
            updated_targets.push(target);
        }

        // 設定内のターゲット情報を更新 (存在しない場合は末尾に追加)
        let mut cfg = config::load_config(&app_handle);
        for ut in updated_targets {
            if let Some(pos) = cfg.custom_targets.iter().position(|t| t.id == ut.id) {
                cfg.custom_targets[pos] = ut;
            } else {
                cfg.custom_targets.push(ut);
            }
        }
        let _ = config::save_config(&app_handle, &cfg);

        let _ = app_handle.emit(
            "backup-progress",
            BackupProgressPayload {
                current_repo: "一括完了".to_string(),
                current_index: total,
                total_repos: total,
                step: "ファイル・フォルダの一括差分バックアップ完了".to_string(),
                is_finished: true,
                success_count,
                failed_count,
                skipped_count,
                files_checked,
                files_skipped,
                files_copied,
                bytes_transferred,
            },
        );

        Ok(results)
    })
    .await
    .map_err(|e| format!("ファイル一括差分バックアップ処理中にエラーが発生しました: {}", e))?
}

#[tauri::command]
pub async fn check_custom_targets_status(
    app_handle: tauri::AppHandle,
    backup_dest: String,
) -> Result<Vec<CustomBackupTarget>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut config = config::load_config(&app_handle);
        let global_excludes = config.custom_exclude_patterns.clone();
        let mut changed = false;

        for target in config.custom_targets.iter_mut() {
            if let Some(dest_root) = resolve_custom_target_dest_root(target, &backup_dest) {
                let actual_path = if target.is_directory || !target.source_paths.is_empty() {
                    dest_root
                } else {
                    let file_name = Path::new(&target.path).file_name().unwrap_or_default();
                    dest_root.join(file_name)
                };
                if actual_path.exists() {
                    let path_str = actual_path.to_string_lossy().to_string();
                    if target.backup_path.as_deref() != Some(&path_str) {
                        target.backup_path = Some(path_str);
                        changed = true;
                    }
                }
            }
            let needed = check_custom_target_needs_backup(target, &backup_dest, &global_excludes);
            if target.needs_backup != needed {
                target.needs_backup = needed;
                changed = true;
            }
        }

        if changed {
            let _ = config::save_config(&app_handle, &config);
        }
        Ok(config.custom_targets)
    })
    .await
    .map_err(|e| format!("カスタムターゲット状態確認中にエラーが発生しました: {}", e))?
}
