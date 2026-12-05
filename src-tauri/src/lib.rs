pub mod backup;
mod catalog;
pub mod commands;
pub mod config;
#[cfg(windows)]
mod content_cache;
mod copy_engine;
pub mod github;
mod journal;
mod ledger;
mod managed;
pub mod matcher;
pub mod models;
mod repo_storage;
pub mod retention;
pub mod scanner;
pub mod state;
mod sync;

use commands::*;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            use tauri::Manager;
            if let Ok(dir) = app.path().app_cache_dir() {
                journal::initialize(dir.join("ntfs-journal-v1"));
            }
            Ok(())
        })
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_app_config,
            preview_retired_retention,
            save_repo_backup_policy,
            get_local_cache,
            scan_local,
            fetch_github,
            match_all_repos,
            match_repository_list,
            backup_single_repo,
            backup_batch,
            backup_targets,
            answer_sync_preview,
            open_in_explorer,
            open_external_url,
            read_recent_logs,
            select_folder,
            select_file,
            select_files,
            get_files_info,
            check_path_exists,
            backup_single_custom_target,
            backup_custom_targets_batch,
            check_custom_targets_status
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
