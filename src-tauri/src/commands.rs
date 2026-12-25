use tauri::State;

use crate::{
    runtime::RuntimeHandle,
    snapshot::{AppSnapshot, UiCommand},
};

#[tauri::command]
pub fn get_state(runtime: State<'_, RuntimeHandle>) -> AppSnapshot {
    runtime.snapshot()
}

#[tauri::command]
pub fn stage_android_files(uris: Vec<String>) -> Result<Vec<String>, String> {
    #[cfg(target_os = "android")]
    {
        let raw = lanclip_platform::android::stage_content_uris(&uris)?;
        let value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|error| format!("无法解析所选文件：{error}"))?;
        let paths: Vec<String> = value
            .get("paths")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if paths.is_empty() {
            let errors: Vec<String> = value
                .get("errors")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            return Err(format!("无法读取所选文件：{}", errors.join("；")));
        }
        Ok(paths)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = uris;
        Err("仅 Android 支持此操作".into())
    }
}

#[tauri::command]
pub async fn runtime_command(
    runtime: State<'_, RuntimeHandle>,
    command: UiCommand,
) -> Result<(), String> {
    runtime.inner().command(command).await
}
