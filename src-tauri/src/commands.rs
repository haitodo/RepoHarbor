use crate::backup::perform_backup_single;
use crate::config;
use crate::github::fetch_github_repositories;
use crate::matcher::match_repositories;
use crate::models::{
    AppConfig, BackupResult, GitHubRepo, LocalRepo, MatchedRepo,
};
use crate::scanner::scan_local_repositories;
use crate::state::{load_backup_state, save_backup_state};
use std::fs;
use std::path::Path;
use std::process::Command;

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
pub fn scan_local(paths: Vec<String>) -> Vec<LocalRepo> {
    scan_local_repositories(&paths)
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
    github_repos: Vec<GitHubRepo>,
    local_repos: Vec<LocalRepo>,
    backup_dest: String,
) -> Vec<MatchedRepo> {
    let backup_state = load_backup_state(&backup_dest);
    match_repositories(&github_repos, &local_repos, &backup_state)
}

#[tauri::command]
pub fn backup_single_repo(
    repo: MatchedRepo,
    backup_dest: String,
    custom_excludes: Vec<String>,
) -> BackupResult {
    let mut backup_state = load_backup_state(&backup_dest);
    let result = perform_backup_single(&repo, &backup_dest, &custom_excludes, &mut backup_state);
    let _ = save_backup_state(&backup_dest, &backup_state);
    result
}

#[tauri::command]
pub fn backup_batch(
    repos: Vec<MatchedRepo>,
    backup_dest: String,
    custom_excludes: Vec<String>,
) -> Vec<BackupResult> {
    let mut backup_state = load_backup_state(&backup_dest);
    let mut results = Vec::new();

    for repo in repos {
        let res = perform_backup_single(&repo, &backup_dest, &custom_excludes, &mut backup_state);
        results.push(res);
    }

    let _ = save_backup_state(&backup_dest, &backup_state);
    results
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

    cmd.arg(path);
    cmd.spawn()
        .map_err(|e| format!("エクスプローラー起動失敗: {}", e))?;

    Ok(())
}

#[tauri::command]
pub fn read_recent_logs(backup_dest: String) -> Result<Vec<String>, String> {
    if backup_dest.trim().is_empty() {
        return Ok(Vec::new());
    }

    let logs_dir = Path::new(&backup_dest).join("Logs");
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
