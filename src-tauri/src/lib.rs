pub mod builder;
pub mod commands;
pub mod crypto;
pub mod db;
pub mod deployer;
pub mod dev_server;
pub mod error;
pub mod git_ops;
pub mod locks;
pub mod models;
pub mod notify;
pub mod scanner;
pub mod storage;
pub mod updater;
pub mod validators;

use crate::builder::BuildCancelRegistry;
use crate::commands::AppState;
use crate::db::Database;
use crate::dev_server::DevServerManager;
use crate::locks::TaskLocks;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;

struct TrayExitFlag(AtomicBool);

impl TrayExitFlag {
    fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    fn allow_exit(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn is_exit_allowed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

fn show_and_focus_main_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let win = app
        .get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next());
    if let Some(window) = win {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_and_focus_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(TrayExitFlag::new())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let allow_exit = window.app_handle().state::<TrayExitFlag>().is_exit_allowed();
                if !allow_exit {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(|app| {
            let data_dir = app
                .path()
                .app_local_data_dir()
                .expect("failed to resolve app_local_data_dir");
            let db_path = data_dir.join("fe-packing.db");
            let artifacts_dir = data_dir.join("artifacts");
            let logs_dir = data_dir.join("logs");

            std::fs::create_dir_all(&artifacts_dir)?;
            std::fs::create_dir_all(&logs_dir)?;
            updater::ensure_exe_dir_backup_cleanup();

            let db = Arc::new(Database::open(&db_path)?);
            let worktrees_dir =
                storage::resolve_worktrees_dir(&data_dir, &db.get_custom_worktrees_dir());
            let _ = std::fs::create_dir_all(&worktrees_dir);
            let _ = db.mark_stale_running_tasks_interrupted();
            let locks = TaskLocks::default();
            let operator = std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_else(|_| "local-user".to_string());

            // Background startup housekeeping: clear cached installers & enforce retention policies
            {
                let bg_db = Arc::clone(&db);
                let bg_locks = locks.clone();
                let bg_data = data_dir.clone();
                let bg_wt = worktrees_dir.clone();
                let bg_logs = logs_dir.clone();
                std::thread::spawn(move || {
                    let _ = storage::cleanup_updates_cache(&bg_data);
                    if let Ok(settings) = bg_db.get_app_settings() {
                        let _ = storage::prune_all_artifacts(
                            &bg_db,
                            settings.artifact_retention_count,
                        );
                        let _ = storage::prune_task_logs(
                            &bg_db,
                            &bg_logs,
                            settings.task_log_retention_count,
                        );
                    }
                    let _ = storage::cleanup_worktrees(&bg_db, &bg_wt, &bg_locks, false);
                });
            }

            app.manage(AppState {
                db,
                locks,
                data_dir,
                db_path,
                artifacts_dir,
                logs_dir,
                operator,
                wecom_capture_cancel: Arc::new(Mutex::new(None)),
                build_cancels: BuildCancelRegistry::default(),
                dev_servers: DevServerManager::default(),
            });

            let show_item = MenuItem::with_id(app, "tray_show", "显示主窗口", true, None::<&str>)?;
            let sep_item = PredefinedMenuItem::separator(app)?;
            let quit_item =
                MenuItem::with_id(app, "tray_quit", "退出 FE Packing", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &sep_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip("FE Packing — 前端发布工作台")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "tray_show" => show_and_focus_main_window(app),
                    "tray_quit" => {
                        let st = app.state::<AppState>();
                        st.build_cancels.cancel_all();
                        st.dev_servers.stop_all_silent();
                        app.state::<TrayExitFlag>().allow_exit();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        show_and_focus_main_window(tray.app_handle());
                    }
                    _ => {}
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            tray_builder.build(app)?;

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
            commands::delete_projects_batch,
            commands::rebind_project_repo_path,
            commands::auto_bind_unbound_projects,
            commands::set_project_pinned,
            commands::set_project_lockfile_fallback,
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
            commands::cancel_build,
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
            commands::get_storage_stats,
            commands::save_storage_settings,
            commands::run_storage_cleanup,
            commands::delete_artifact_item,
            commands::delete_worktree_item,
            commands::migrate_worktrees_directory,
            commands::list_dev_projects,
            commands::start_dev_server,
            commands::stop_dev_server,
            commands::restart_dev_server,
            commands::stop_all_dev_servers,
            commands::get_dev_server_logs,
            commands::clear_dev_server_logs,
            commands::list_dev_groups,
            commands::save_dev_group,
            commands::delete_dev_group,
            commands::start_dev_group,
            commands::stop_dev_group,
        ])
        .build(tauri::generate_context!())
        .expect("error while building FE Packing")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                let st = app_handle.state::<AppState>();
                st.build_cancels.cancel_all();
                st.dev_servers.stop_all_silent();
            }
        });
}
