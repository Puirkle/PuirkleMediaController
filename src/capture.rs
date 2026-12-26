//! Keeps the app's windows out of screen sharing and recordings when asked.
//!
//! Windows and macOS can leave a window out of captures (Discord screen
//! share, OBS, recordings) while it stays on your own screen. A process may
//! only set that on its own windows, so the controller, the lyrics bar and
//! the floating player (three processes) each call `refresh` with their role,
//! and it follows the "screen_share" setting. Linux has no such feature
//! (neither X11 nor Wayland lets an app hide a window from capture).

use std::sync::Mutex;
use std::time::{Instant, SystemTime};

/// Whether this system can hide windows from capture at all.
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

/// Which of the app's windows this process owns.
#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    Controller,
    Lyrics,
    Player,
}

/// The modes of the "screen_share" setting.
pub const MODES: [(&str, &str); 3] = [
    ("show", "Show everything"),
    ("lyrics", "Show the lyrics bar only"),
    ("hide", "Hide everything"),
];

/// Whether `role`'s windows are hidden from capture in `mode`.
pub fn hidden(mode: &str, role: Role) -> bool {
    match mode {
        "hide" => true,
        "lyrics" => role != Role::Lyrics,
        _ => false,
    }
}

struct State {
    checked: Option<Instant>,
    stamp: Option<SystemTime>,
    mode: String,
}

static STATE: Mutex<State> = Mutex::new(State { checked: None, stamp: None, mode: String::new() });

/// Applies the setting to this process's windows. Cheap enough to call
/// every frame: it works at most once a second (new windows, like the
/// settings page, are picked up within that second).
pub fn refresh(role: Role) {
    let Ok(mut state) = STATE.lock() else { return };
    if state.checked.is_some_and(|t| t.elapsed().as_millis() < 1000) {
        return;
    }
    state.checked = Some(Instant::now());
    let stamp = crate::config::modified();
    if state.mode.is_empty() || stamp != state.stamp {
        state.stamp = stamp;
        state.mode = crate::config::load().map(|c| c.screen_share).unwrap_or_default();
    }
    apply(hidden(&state.mode, role));
}

/// Sets capture exclusion on this process's own app windows.
///
/// Only visible windows titled "Puirkle…" are touched: the graphics driver
/// keeps hidden helper windows in the process ("__wglDummyWindowFodder",
/// "OGLDC invisible"), and changing their capture setting makes Windows show
/// them as big blank windows. A window is also left alone when it already
/// has the wanted setting.
#[cfg(windows)]
fn apply(hide: bool) {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowDisplayAffinity, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };

    unsafe extern "system" fn each(window: HWND, data: LPARAM) -> BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid != GetCurrentProcessId() || !IsWindowVisible(window).as_bool() {
            return true.into();
        }
        let mut title = [0u16; 64];
        let length = GetWindowTextW(window, &mut title).max(0) as usize;
        if !String::from_utf16_lossy(&title[..length]).starts_with("Puirkle") {
            return true.into();
        }
        let wanted = if data.0 != 0 { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        let mut current = 0u32;
        let known = GetWindowDisplayAffinity(window, &mut current).is_ok();
        if !known || current != wanted.0 {
            let _ = SetWindowDisplayAffinity(window, wanted);
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(hide as isize));
    }
}

/// macOS: the sharing type of each of this app's windows ("none" keeps a
/// window out of screen capture). Must run on the main thread, which is where
/// the controller, the lyrics bar and the player call `refresh`.
#[cfg(target_os = "macos")]
fn apply(hide: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindowSharingType};
    let Some(mtm) = MainThreadMarker::new() else { return };
    let wanted = if hide { NSWindowSharingType::None } else { NSWindowSharingType::ReadOnly };
    let app = NSApplication::sharedApplication(mtm);
    #[allow(unused_unsafe)]
    unsafe {
        for window in app.windows().iter() {
            if window.sharingType() != wanted {
                window.setSharingType(wanted);
            }
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn apply(_hide: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_hide_the_right_windows() {
        for role in [Role::Controller, Role::Lyrics, Role::Player] {
            assert!(!hidden("show", role));
            assert!(hidden("hide", role));
        }
        assert!(!hidden("lyrics", Role::Lyrics));
        assert!(hidden("lyrics", Role::Controller));
        assert!(hidden("lyrics", Role::Player));
        assert!(!hidden("", Role::Controller), "unknown or missing setting shows windows");
    }
}
