pub mod builder;
pub mod commands;
pub mod crypto;
pub mod db;
pub mod deployer;
pub mod error;
pub mod git_ops;
pub mod locks;
pub mod models;
pub mod notify;
pub mod scanner;
pub mod updater;
pub mod validators;

use crate::commands::AppState;
use crate::db::Database;
use crate::locks::TaskLocks;
use std::sync::{Arc, Mutex};
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_local_data_dir()
                .expect("failed to resolve app_local_data_dir");
            let db_path = data_dir.join("fe-packing.db");
            let artifacts_dir = data_dir.join("artifacts");
            let worktrees_dir = data_dir.join("worktrees");
            let logs_dir = data_dir.join("logs");

            std::fs::create_dir_all(&artifacts_dir)?;
            std::fs::create_dir_all(&worktrees_dir)?;
            std::fs::create_dir_all(&logs_dir)?;
            updater::ensure_exe_dir_backup_cleanup();

            let db = Arc::new(Database::open(&db_path)?);
            let operator = std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_else(|_| "local-user".to_string());

            app.manage(AppState {
                db,
                locks: TaskLocks::default(),
                data_dir,
                db_path,
                artifacts_dir,
                worktrees_dir,
                logs_dir,
                operator,
                wecom_capture_cancel: Arc::new(Mutex::new(None)),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_paths,
            commands::scan_project_directory,
            commands::scan_projects_batch_command,
            commands::list_projects,
            commands::save_project_with_envs,
            commands::update_project_settings,
            commands::delete_project,
            commands::set_project_pinned,
            commands::refresh_project_branches,
            commands::read_project_branches,
            commands::pull_project_branch,
            commands::sync_project_branch,
            commands::list_environments,
            commands::save_environment_config,
            commands::list_servers,
            commands::save_server,
            commands::delete_server,
            commands::trust_server_fingerprint,
            commands::test_server_connection,
            commands::scan_server_nginx_directories,
            commands::export_config_json,
            commands::import_config_json,
            commands::save_export_json_file,
            commands::get_app_settings,
            commands::save_app_settings,
            commands::send_system_notification,
            commands::test_wecom_notification,
            commands::capture_wecom_chat_id,
            commands::cancel_wecom_chat_capture,
            commands::notify_wecom_task_result,
            commands::start_build,
            commands::list_artifacts,
            commands::read_artifact_manifest,
            commands::inspect_remote_state,
            commands::start_deploy,
            commands::start_rollback,
            commands::list_tasks,
            commands::read_task_log,
            commands::get_app_version_info,
            commands::save_update_settings,
            commands::check_for_updates,
            commands::download_and_install_update,
            commands::open_external_url,
            commands::open_artifact_output_folder,
            commands::compare_artifact_with_remote,
        ])
        .run(tauri::generate_context!())
        .expect("error while running FE Packing");
}
