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
pub async fn runtime_command(
    runtime: State<'_, RuntimeHandle>,
    command: UiCommand,
) -> Result<(), String> {
    runtime.inner().command(command).await
}
