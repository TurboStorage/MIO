//! Native lifecycle for Cell's optional pop-out window.
//!
//! The window is created from Rust so Windows and Linux use the same label,
//! route, dimensions, and singleton behavior.  The frontend can invoke these
//! commands from either the main window or the Cell window.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

pub const CELL_WINDOW_LABEL: &str = "cell";
const CELL_WINDOW_ROUTE: &str = "index.html";

/// Show Cell in its own native window, creating it once if necessary.
///
/// Calling this repeatedly reuses the existing window and focuses it instead
/// of creating duplicate Cell windows.
#[tauri::command]
pub async fn assistant_open_window(app: AppHandle) -> Result<(), String> {
    let window = if let Some(window) = app.get_webview_window(CELL_WINDOW_LABEL) {
        window
    } else {
        WebviewWindowBuilder::new(
            &app,
            CELL_WINDOW_LABEL,
            WebviewUrl::App(CELL_WINDOW_ROUTE.into()),
        )
        .title("Cell · MapIO")
        .inner_size(460.0, 720.0)
        .min_inner_size(360.0, 480.0)
        .resizable(true)
        .build()
        .map_err(|error| format!("failed to create Cell window: {error}"))?
    };

    window
        .show()
        .map_err(|error| format!("failed to show Cell window: {error}"))?;
    let _ = window.unminimize();
    window
        .set_focus()
        .map_err(|error| format!("failed to focus Cell window: {error}"))
}

/// Close Cell's native window if it is open.  This is intentionally a no-op
/// when Cell is hosted only in the main window.
#[tauri::command]
pub fn assistant_close_window(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(CELL_WINDOW_LABEL) {
        window
            .close()
            .map_err(|error| format!("failed to close Cell window: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CELL_WINDOW_LABEL, CELL_WINDOW_ROUTE};

    #[test]
    fn cell_window_identity_is_stable() {
        assert_eq!(CELL_WINDOW_LABEL, "cell");
        assert_eq!(CELL_WINDOW_ROUTE, "index.html");
    }
}
