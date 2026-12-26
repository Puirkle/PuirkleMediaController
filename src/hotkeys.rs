//! System-wide hotkeys. A dedicated thread owns the registrations (Windows
//! delivers WM_HOTKEY to the thread that registered them) and turns key
//! presses into media commands.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetMessageW, IsWindowVisible, PeekMessageW, PostThreadMessageW, ShowWindow, MSG,
    PM_NOREMOVE, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_HOTKEY,
};

use crate::config;
use crate::media::Command;

const SEEK_STEP_SECS: f64 = 10.0;
const ACTION_COUNT: i32 = 11;

/// One line per hotkey for display, e.g. "Next: Ctrl+Alt+Right".
pub type Status = Arc<Mutex<Vec<String>>>;

pub struct Hotkeys {
    thread_id: u32,
    updates: Sender<config::Hotkeys>,
    pub status: Status,
}

impl Hotkeys {
    pub fn spawn(commands: Sender<Command>) -> Self {
        let (updates, update_rx) = mpsc::channel();
        let (id_tx, id_rx) = mpsc::channel();
        let status: Status = Arc::default();
        let thread_status = status.clone();
        std::thread::spawn(move || run(commands, update_rx, id_tx, thread_status));
        Self {
            thread_id: id_rx.recv().unwrap_or(0),
            updates,
            status,
        }
    }

    /// Replaces the registered hotkeys with the ones in `cfg`.
    pub fn apply(&self, cfg: &config::Hotkeys) {
        if self.updates.send(cfg.clone()).is_ok() && self.thread_id != 0 {
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn run(
    commands: Sender<Command>,
    updates: Receiver<config::Hotkeys>,
    id_tx: Sender<u32>,
    status: Status,
) {
    unsafe {
        let mut msg = MSG::default();
        // Touching the queue creates it, so PostThreadMessageW can reach us.
        let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
        let _ = id_tx.send(GetCurrentThreadId());

        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.message == WM_APP {
                if let Some(cfg) = updates.try_iter().last() {
                    register(&cfg, &status);
                }
            } else if msg.message == WM_HOTKEY {
                let command = match msg.wParam.0 {
                    1 => Some(Command::TogglePlay),
                    2 => Some(Command::Next),
                    3 => Some(Command::Previous),
                    4 => Some(Command::SeekBy(SEEK_STEP_SECS)),
                    5 => Some(Command::SeekBy(-SEEK_STEP_SECS)),
                    6 => {
                        toggle_window();
                        None
                    }
                    7 => Some(Command::LyricsNudge(crate::offsets::STEP)),
                    8 => Some(Command::LyricsNudge(-crate::offsets::STEP)),
                    9 => Some(Command::ToggleLoop),
                    10 => Some(Command::LyricsTap),
                    11 => {
                        crate::player::toggle();
                        None
                    }
                    _ => None,
                };
                if let Some(command) = command {
                    if commands.send(command).is_err() {
                        break;
                    }
                }
            }
        }
    }
}

unsafe fn register(cfg: &config::Hotkeys, status: &Status) {
    for id in 1..=ACTION_COUNT {
        let _ = UnregisterHotKey(HWND::default(), id);
    }
    let actions = [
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
    ];
    let mut lines = Vec::new();
    for (index, (label, text, repeat)) in actions.into_iter().enumerate() {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let line = match parse(text) {
            None => format!("{label}: {text} (not a valid hotkey)"),
            Some((mut modifiers, key)) => {
                if !repeat {
                    modifiers |= MOD_NOREPEAT;
                }
                match RegisterHotKey(HWND::default(), index as i32 + 1, modifiers, key) {
                    Ok(()) => format!("{label}: {text}"),
                    Err(_) => format!("{label}: {text} (in use by another app)"),
                }
            }
        };
        lines.push(line);
    }
    if let Ok(mut current) = status.lock() {
        *current = lines;
    }
}

/// Hides or shows the controller window without touching what is playing.
unsafe fn toggle_window() {
    let Ok(window) = FindWindowW(PCWSTR::null(), w!("Puirkle Media Controller")) else {
        return;
    };
    let show = !IsWindowVisible(window).as_bool();
    let _ = ShowWindow(window, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
}

/// Parses text like "Ctrl+Alt+Right" into modifier flags and a virtual-key code.
fn parse(text: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    let mut key = None;
    for part in text.split('+') {
        let part = part.trim().to_lowercase();
        match part.as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" => modifiers |= MOD_WIN,
            other => {
                if key.is_some() {
                    return None;
                }
                key = Some(virtual_key(other)?);
            }
        }
    }
    // A hotkey without any modifier would swallow that key in every app.
    if modifiers.0 == 0 {
        return None;
    }
    Some((modifiers, key?))
}

fn virtual_key(name: &str) -> Option<u32> {
    let named = match name {
        "enter" | "return" => 0x0D,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "=" | "plus" => 0xBB,
        "," => 0xBC,
        "-" | "minus" => 0xBD,
        "." => 0xBE,
        "[" => 0xDB,
        "]" => 0xDD,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&number).then_some(0x70 + number - 1);
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as u32),
        _ => None,
    }
}
