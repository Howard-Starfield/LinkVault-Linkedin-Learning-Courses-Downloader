//! Main-window activation shared by tray, blocked-exit, and second launch.

use tauri::{Emitter, Manager};

use super::cooperative_exit::ExitReason;

/// Keep the native title bar, system menu, snap targets and close lifecycle.
#[tauri::command]
pub(crate) fn style_main_window(
    window: tauri::WebviewWindow,
    dark: bool,
    section: String,
    colors: Option<[[u8; 3]; 2]>,
) -> Result<(), String> {
    if window.label() != "main" || section.len() > 64 || section.chars().any(char::is_control) {
        return Err("Invalid window caption.".into());
    }
    let title = if section.is_empty() {
        "LinkedVault".to_owned()
    } else {
        format!("LinkedVault   ·   {section}")
    };
    window.set_title(&title).map_err(|e| e.to_string())?;
    let theme = if dark {
        tauri::Theme::Dark
    } else {
        tauri::Theme::Light
    };
    window.set_theme(Some(theme)).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_TEXT_COLOR,
        };
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        let values = colors
            .map(|pair| pair.map(color_ref))
            .unwrap_or([DWMWA_COLOR_DEFAULT; 2]);
        for (attribute, value) in [DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR]
            .into_iter()
            .zip(values)
        {
            // SAFETY: Tauri owns this HWND. Both DWM attributes take a pointer to
            // a single COLORREF, which lives through this synchronous call.
            // Earlier Windows versions retain the native theme set above.
            unsafe {
                DwmSetWindowAttribute(
                    hwnd.0,
                    attribute as u32,
                    std::ptr::from_ref(&value).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = colors;
    Ok(())
}

#[cfg(any(windows, test))]
fn color_ref([red, green, blue]: [u8; 3]) -> u32 {
    u32::from_le_bytes([red, green, blue, 0])
}

#[test]
fn title_bar_uses_windows_colorref_order() {
    assert_eq!(color_ref([0x2b, 0x2d, 0x33]), 0x00332d2b);
}

pub fn show_main_window(app: &tauri::AppHandle) -> bool {
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    true
}

pub fn restore_main_window(app: &tauri::AppHandle, reason: ExitReason) {
    show_main_window(app);
    let _ = app.emit(
        "linkvault://exit-blocked",
        serde_json::json!({ "reason": reason }),
    );
}

pub fn activate_existing_instance(app: &tauri::AppHandle) {
    show_main_window(app);
    let _ = app.emit("linkvault://instance-activated", ());
}
