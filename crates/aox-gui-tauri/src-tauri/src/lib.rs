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
        .plugin(tauri_plugin_dialog::init())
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
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            modules::session_api::bootstrap,
            modules::session_api::list_project_sessions,
            modules::session_api::open_session,
            modules::session_api::close_session,
            modules::session_api::fork_session,
            modules::session_api::subscribe_events,
            modules::session_api::send_message,
            modules::session_api::interrupt_session,
            modules::session_api::respond_approval,
            modules::session_api::respond_question,
            modules::session_api::select_model,
            modules::session_api::set_permission_mode,
            modules::session_api::get_snapshot,
            modules::session_api::get_settings,
            modules::session_api::update_setting,
            modules::files::list_dir,
            modules::files::search_files,
            modules::files::read_file,
            modules::git::git_summary,
            modules::git::git_file_diff,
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
