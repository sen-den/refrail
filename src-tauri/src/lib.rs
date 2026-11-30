pub mod discovery;
pub mod git;
pub mod graph;
pub mod watch;

#[cfg(test)]
mod testutil;

/// Version of the git on PATH and whether replay-based operations are available.
#[tauri::command]
async fn git_info() -> Result<git::GitInfo, String> {
    tauri::async_runtime::spawn_blocking(|| git::info().map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![git_info])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
