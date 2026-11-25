pub mod backup;
pub mod commands;
pub mod config;
pub mod github;
pub mod matcher;
pub mod models;
mod repo_storage;
pub mod scanner;
pub mod state;

use commands::*;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_app_config,
            get_local_cache,
            scan_local,
            fetch_github,
            match_all_repos,
            match_repository_list,
            backup_single_repo,
            backup_batch,
            backup_targets,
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
