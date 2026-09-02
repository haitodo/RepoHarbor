use crate::backup::perform_backup_single_with_progress;
use crate::config;
use crate::github::fetch_github_repositories;
use crate::matcher::match_repositories;
use crate::models::{
    AppConfig, BackupProgressPayload, BackupResult, GitHubRepo, LocalRepo, MatchedRepo,
};
use crate::scanner::scan_local_repositories_with_cache;
use crate::state::{load_backup_state, save_backup_state};
use std::fs;
use std::path::Path;
use std::process::Command;
use tauri::Emitter;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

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
        return Ok(vec!["保存先ドライブが非接続のため、ログを読み込めません。".to_string()]);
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
        if !p.trim().is_empty() {
            dialog = dialog.set_directory(p);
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

