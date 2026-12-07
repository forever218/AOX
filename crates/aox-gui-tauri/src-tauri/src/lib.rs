#![forbid(unsafe_code)]

mod config;
mod events;
mod modules;
mod pty;
mod session;
mod state;

use std::sync::Arc;

use tauri::Manager;

pub fn run() {
    let state = Arc::new(state::AppState::new());
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        .setup(|app| {
            // The configured size can exceed a 150% scaled work area. Clamp it
            // and re-apply the size so WebView2 receives a resize after the
            // OS otherwise leaves it with a stale layout viewport.
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(Some(monitor)) = window.current_monitor() {
                    let size = monitor.size().to_logical::<f64>(monitor.scale_factor());
                    let width = 1706.0_f64.min((size.width - 40.0).max(960.0));
                    let height = 959.0_f64.min((size.height - 96.0).max(640.0));
                    let _ = window.set_size(tauri::LogicalSize::new(width, height));
                    let _ = window.center();
                }
            }
            let show = tauri::menu::MenuItem::with_id(app, "show", "Show AOX", true, None::<&str>)?;
            let hide = tauri::menu::MenuItem::with_id(app, "hide", "Hide AOX", true, None::<&str>)?;
            let quit = tauri::menu::MenuItem::with_id(app, "quit", "Quit AOX", true, None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app, &[&show, &hide, &quit])?;
            let mut tray = tauri::tray::TrayIconBuilder::with_id("aox")
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "hide" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.hide();
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            modules::session_api::bootstrap,
            modules::session_api::list_project_sessions,
            modules::session_api::open_session,
            modules::session_api::close_session,
            modules::session_api::delete_session,
            modules::session_api::rename_session,
            modules::session_api::archive_session,
            modules::session_api::pin_session,
            modules::session_api::search_sessions,
            modules::session_api::prune_sessions,
            modules::session_api::fork_session,
            modules::session_api::fork_session_at,
            modules::session_api::subscribe_events,
            modules::session_api::send_message,
            modules::session_api::interrupt_session,
            modules::session_api::respond_approval,
            modules::session_api::respond_question,
            modules::session_api::select_model,
            modules::session_api::rewind_last_turn,
            modules::session_api::compact_session,
            modules::session_api::edit_queued,
            modules::session_api::remove_queued,
            modules::session_api::stop_task,
            modules::session_api::set_working_directory,
            modules::session_api::continue_interrupted,
            modules::session_api::export_diagnostics,
            modules::session_api::set_additional_directories,
            modules::session_api::set_provider_credential,
            modules::session_api::clear_provider_credential,
            modules::session_api::test_provider,
            modules::session_api::reload_catalog,
            modules::session_api::leave_plan_mode,
            modules::session_api::jobs_list,
            modules::session_api::job_kill,
            modules::session_api::schedules_list,
            modules::session_api::schedule_set_active,
            modules::session_api::schedule_run_now,
            modules::session_api::schedule_delete,
            modules::session_api::schedule_create,
            modules::session_api::mcp_list,
            modules::session_api::mcp_set_enabled,
            modules::session_api::mcp_restart,
            modules::session_api::mcp_begin_oauth,
            modules::session_api::mcp_cancel_oauth,
            modules::session_api::mcp_approve,
            modules::session_api::mcp_revoke,
            modules::session_api::goal_command,
            modules::session_api::set_goal_round_driver,
            modules::session_api::provider_add,
            modules::session_api::provider_remove,
            modules::session_api::provider_model_update,
            modules::session_api::plugin_configure,
            modules::session_api::plugin_market_search,
            modules::session_api::plugin_market_install,
            modules::session_api::plugin_market_rollback,
            modules::session_api::plugin_install,
            modules::session_api::permission_rules,
            modules::session_api::add_permission_rule,
            modules::session_api::remove_permission_rule,
            modules::session_api::trust_project,
            modules::session_api::plugins_list,
            modules::session_api::plugin_enable,
            modules::session_api::plugin_disable,
            modules::session_api::plugin_uninstall,
            modules::session_api::set_permission_mode,
            modules::session_api::get_snapshot,
            modules::session_api::get_settings,
            modules::session_api::update_setting,
            modules::session_api::save_agent_defaults,
            modules::session_api::set_ui_locale,
            modules::browser::notify_desktop,
            modules::browser::detect_dev_servers,
            modules::browser::open_external,
            modules::fonts::list_system_fonts,
            modules::catalog::skills_list,
            modules::catalog::commands_list,
            modules::global_settings::global_providers,
            modules::global_settings::global_provider_scan_models,
            modules::global_settings::global_provider_save,
            modules::global_settings::global_provider_add,
            modules::global_settings::global_provider_remove,
            modules::global_settings::global_model_update,
            modules::global_settings::global_model_remove,
            modules::global_settings::global_set_provider_credential,
            modules::global_settings::global_clear_provider_credential,
            modules::global_settings::global_set_default_model,
            modules::global_settings::global_set_permission_mode,
            modules::global_settings::global_agent_defaults,
            modules::global_settings::global_save_agent_defaults,
            modules::global_settings::global_mcp_servers,
            modules::global_settings::global_mcp_upsert,
            modules::global_settings::global_mcp_remove,
            modules::global_settings::global_mcp_set_enabled,
            modules::files::list_dir,
            modules::files::search_files,
            modules::files::read_file,
            modules::git::git_summary,
            modules::git::git_file_diff,
            modules::worktree::list_worktrees,
            modules::worktree::create_worktree,
            modules::worktree::remove_worktree,
            modules::team::team_board,
            modules::team::team_task_add,
            modules::team::team_task_claim,
            modules::team::team_task_complete,
            modules::team::team_task_reopen,
            modules::team::team_task_reassign,
            modules::team::team_task_edit,
            modules::team::team_send,
            modules::team::team_mark_read,
            modules::updater::check_update,
            modules::updater::install_update,
            pty::pty_open,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_close,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build the AOX desktop shell")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<Arc<state::AppState>>() {
                    state.shutdown_all();
                }
            }
        });
}
