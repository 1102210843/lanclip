#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard_service;
mod commands;
mod runtime;
mod snapshot;
mod transfer_io;
mod tray;

use tauri::Manager;
use tauri_plugin_autostart::MacosLauncher;

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::runtime_command
        ])
        .setup(|app| {
            let handle = runtime::start(app.handle().clone()).map_err(std::io::Error::other)?;
            app.manage(handle.clone());
            tray::create(app.handle(), &handle.snapshot())?;
            let window = app
                .get_webview_window("main")
                .ok_or_else(|| std::io::Error::other("主窗口不存在"))?;
            if std::env::args().any(|arg| arg == "--hidden") {
                let _ = window.hide();
            }
            let window_for_close = window.clone();
            window.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window_for_close.hide();
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build LanClip");

    app.run(|app_handle, event| {
        // On macOS, clicking the Dock icon after the last window was hidden sends Reopen.
        // Without handling it the app stays alive but no window is shown.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = event {
            tray::show_main(app_handle);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app_handle, event);
    });
}
