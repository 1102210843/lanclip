mod clipboard_service;
mod commands;
mod runtime;
mod snapshot;
mod transfer_io;
#[cfg(desktop)]
mod tray;

use tauri::Manager;
#[cfg(desktop)]
use tauri_plugin_autostart::MacosLauncher;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();

    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ));

    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::runtime_command,
            commands::stage_android_files
        ])
        .setup(|app| {
            let handle = runtime::start(app.handle().clone()).map_err(std::io::Error::other)?;
            app.manage(handle.clone());

            #[cfg(desktop)]
            {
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
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build LanClip");

    app.run(|app_handle, event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = event {
            tray::show_main(app_handle);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app_handle, event);
    });
}
