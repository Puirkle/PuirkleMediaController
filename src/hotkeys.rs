//! System-wide hotkeys that work while other apps have focus.
//!
//! Windows registers them on a thread of its own (`hotkeys/windows.rs`);
//! macOS and Linux use the `global-hotkey` crate (`hotkeys/global.rs`), whose
//! registrations live on the UI thread, so the controller calls `pump` every
//! frame. On Linux they need X11 (or XWayland): Wayland does not let apps
//! take global shortcuts.

use std::sync::{Arc, Mutex};

use crate::config;
use crate::media::Command;

#[cfg_attr(windows, path = "hotkeys/windows.rs")]
#[cfg_attr(not(windows), path = "hotkeys/global.rs")]
mod backend;
pub use backend::{pump, Hotkeys};

const SEEK_STEP_SECS: f64 = 10.0;

/// One line per hotkey for display, e.g. "Next: Ctrl+Alt+Right".
pub type Status = Arc<Mutex<Vec<String>>>;

/// What a hotkey does.
pub(crate) enum Action {
    Send(Command),
    ToggleWindow,
    TogglePlayer,
}

/// Every hotkey as (label, setting text, repeats while held), in id order
/// (the id of the first is 1).
pub(crate) fn actions(cfg: &config::Hotkeys) -> [(&'static str, &String, bool); 11] {
    [
        ("Play/Pause", &cfg.play_pause, false),
        ("Next", &cfg.next, false),
        ("Previous", &cfg.previous, false),
        ("Forward 10s", &cfg.seek_forward, true),
        ("Back 10s", &cfg.seek_back, true),
        ("Show/Hide", &cfg.toggle_window, false),
        ("Lyrics earlier", &cfg.lyrics_earlier, true),
        ("Lyrics later", &cfg.lyrics_later, true),
        ("Loop", &cfg.toggle_loop, false),
        ("Lyric line starts now", &cfg.lyrics_tap, false),
        ("Floating player", &cfg.toggle_player, false),
    ]
}

/// The action for hotkey `id` (1-based, as in `actions`).
pub(crate) fn action(id: usize) -> Option<Action> {
    Some(match id {
        1 => Action::Send(Command::TogglePlay),
        2 => Action::Send(Command::Next),
        3 => Action::Send(Command::Previous),
        4 => Action::Send(Command::SeekBy(SEEK_STEP_SECS)),
        5 => Action::Send(Command::SeekBy(-SEEK_STEP_SECS)),
        6 => Action::ToggleWindow,
        7 => Action::Send(Command::LyricsNudge(crate::offsets::STEP)),
        8 => Action::Send(Command::LyricsNudge(-crate::offsets::STEP)),
        9 => Action::Send(Command::ToggleLoop),
        10 => Action::Send(Command::LyricsTap),
        11 => Action::TogglePlayer,
        _ => return None,
    })
}
