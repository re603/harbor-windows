//! The Windows-only bits: start with Windows, the "Send to" menu, notifications, clipboard.

use std::fs;
use std::path::{Path, PathBuf};

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

pub const APP_ID: &str = "io.github.re603.harbor";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Harbor";

/// Set while developing so a test build does not register itself with Windows.
pub fn shell_integration() -> bool {
    std::env::var_os("HARBOR_NO_SHELL").is_none()
}

pub fn autostart() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_NAME))
        .is_ok()
}

pub fn set_autostart(on: bool) {
    let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY) else { return };
    if on {
        if let Ok(exe) = std::env::current_exe() {
            let _ = key.set_value(RUN_NAME, &format!("\"{}\" --tray", exe.display()));
        }
    } else {
        let _ = key.delete_value(RUN_NAME);
    }
}

/// Keeps the entry pointing at this copy of the program after a move or reinstall.
pub fn refresh_autostart() {
    if autostart() {
        set_autostart(true);
    }
}

fn file_safe(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c < ' ' || "<>:\"/\\|?*".contains(c) { ' ' } else { c })
        .collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() {
        "device".into()
    } else {
        s
    }
}

/// Keeps one entry per paired device in Explorer's right-click "Send to" menu.
pub fn sync_send_to(devices: &[(String, String)]) {
    if !shell_integration() {
        return;
    }
    let Some(dir) = dirs::data_dir().map(|d| d.join("Microsoft").join("Windows").join("SendTo")) else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("Harbor - ") && name.ends_with(".lnk") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    for (id, name) in devices {
        let file = dir.join(format!("Harbor - {}.lnk", file_safe(name)));
        if let Ok(mut link) = mslnk::ShellLink::new(&exe) {
            link.set_arguments(Some(format!("--to {id}")));
            link.set_name(Some("Send with Harbor".into()));
            let _ = link.create_lnk(&file);
        }
    }
}

/// Lets Windows show our name and icon on notifications.
pub fn register_for_notifications(icon: &Path) {
    let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(path) {
        let _ = key.set_value("DisplayName", &"Harbor");
        let _ = key.set_value("IconUri", &icon.to_string_lossy().into_owned());
    }
}

pub fn toast(title: &str, body: &str, on_click: impl Fn() + Send + 'static) {
    use tauri_winrt_notification::{Duration, Toast};
    let _ = Toast::new(APP_ID)
        .title(title)
        .text1(body)
        .duration(Duration::Short)
        .on_activated(move |_| {
            on_click();
            Ok(())
        })
        .show();
}

/// Files currently copied in Explorer (Ctrl+C), if any.
pub fn clipboard_files() -> Vec<PathBuf> {
    let files: Vec<String> =
        clipboard_win::get_clipboard(clipboard_win::formats::FileList).unwrap_or_default();
    files.into_iter().map(PathBuf::from).collect()
}
