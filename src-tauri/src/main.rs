#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::{LogicalSize, Manager};

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            // Windows widens small windows to its default minimum on creation, so set the size again.
            let widget = app.get_webview_window("widget").expect("widget window");
            widget.set_size(LogicalSize::new(56.0, 56.0))?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to start app");
}
