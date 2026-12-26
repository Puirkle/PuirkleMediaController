//! macOS and Linux: global hotkeys through the `global-hotkey` crate.
//!
//! The crate's manager must be created and changed on the UI (main) thread,
//! so it lives in a thread-local there; `Hotkeys::apply` (called from the
//! worker) only queues the new settings and `pump` (called by the UI every
//! frame) registers them. Key presses arrive on the crate's channel and a
//! small thread turns them into commands.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use super::{action, actions, Action, Status};
use crate::config;
use crate::media::Command;

/// Registered hotkey id -> action id (1-based).
type Ids = Arc<Mutex<HashMap<u32, usize>>>;

struct Main {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    updates: Receiver<config::Hotkeys>,
    ids: Ids,
    status: Status,
}

thread_local! {
    static MAIN: RefCell<Option<Main>> = const { RefCell::new(None) };
}

pub struct Hotkeys {
    updates: Sender<config::Hotkeys>,
    pub status: Status,
}

impl Hotkeys {
    /// Must be called on the UI thread.
    pub fn spawn(commands: Sender<Command>) -> Self {
        let (updates, update_rx) = mpsc::channel();
        let status: Status = Arc::default();
        let ids: Ids = Arc::default();
        match GlobalHotKeyManager::new() {
            Ok(manager) => MAIN.with(|main| {
                *main.borrow_mut() = Some(Main {
                    manager,
                    registered: Vec::new(),
                    updates: update_rx,
                    ids: ids.clone(),
                    status: status.clone(),
                })
            }),
            Err(error) => {
                if let Ok(mut lines) = status.lock() {
                    *lines = vec![format!("Hotkeys are not available here ({error})")];
                }
            }
        }
        std::thread::spawn(move || {
            let events = GlobalHotKeyEvent::receiver();
            while let Ok(event) = events.recv() {
                if event.state() != HotKeyState::Pressed {
                    continue;
                }
                let id = ids.lock().ok().and_then(|ids| ids.get(&event.id()).copied());
                match id.and_then(action) {
                    Some(Action::Send(command)) => {
                        if commands.send(command).is_err() {
                            break;
                        }
                    }
                    Some(Action::ToggleWindow) => {
                        let _ = commands.send(Command::ToggleWindow);
                    }
                    Some(Action::TogglePlayer) => crate::player::toggle(),
                    None => {}
                }
            }
        });
        Self { updates, status }
    }

    /// Replaces the registered hotkeys with the ones in `cfg` (on the next `pump`).
    pub fn apply(&self, cfg: &config::Hotkeys) {
        let _ = self.updates.send(cfg.clone());
    }
}

/// Applies queued hotkey changes. Call on the UI thread, every frame.
pub fn pump() {
    MAIN.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(main) = guard.as_mut() else { return };
        let Some(cfg) = main.updates.try_iter().last() else { return };
        let _ = main.manager.unregister_all(&main.registered);
        main.registered.clear();
        let mut ids = HashMap::new();
        let mut lines = Vec::new();
        for (index, (label, text, repeat)) in actions(&cfg).into_iter().enumerate() {
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let line = match parse(text) {
                None => format!("{label}: {text} (not a valid hotkey)"),
                Some((mods, code)) => {
                    let hotkey = HotKey::new_with_repeat(Some(mods), code, repeat);
                    match main.manager.register(hotkey) {
                        Ok(()) => {
                            ids.insert(hotkey.id(), index + 1);
                            main.registered.push(hotkey);
                            format!("{label}: {text}")
                        }
                        Err(_) => format!("{label}: {text} (in use by another app)"),
                    }
                }
            };
            lines.push(line);
        }
        if let Ok(mut current) = main.ids.lock() {
            *current = ids;
        }
        if let Ok(mut status) = main.status.lock() {
            *status = lines;
        };
    });
}

/// Parses text like "Ctrl+Alt+Right" into modifiers and a key. "Win" (or
/// "Super", "Cmd") is the Windows / Command key.
fn parse(text: &str) -> Option<(Modifiers, Code)> {
    let mut mods = Modifiers::empty();
    let mut key = None;
    for part in text.split('+') {
        let part = part.trim().to_lowercase();
        match part.as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" | "option" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "win" | "super" | "cmd" | "command" => mods |= Modifiers::META,
            other => {
                if key.is_some() {
                    return None;
                }
                key = Some(code(other)?);
            }
        }
    }
    // A hotkey without any modifier would swallow that key in every app.
    if mods.is_empty() {
        return None;
    }
    Some((mods, key?))
}

fn code(name: &str) -> Option<Code> {
    let w3c = match name {
        "enter" | "return" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        "end" => "End".to_string(),
        "home" => "Home".to_string(),
        "left" => "ArrowLeft".to_string(),
        "up" => "ArrowUp".to_string(),
        "right" => "ArrowRight".to_string(),
        "down" => "ArrowDown".to_string(),
        "insert" => "Insert".to_string(),
        "delete" => "Delete".to_string(),
        "=" | "plus" => "Equal".to_string(),
        "," => "Comma".to_string(),
        "-" | "minus" => "Minus".to_string(),
        "." => "Period".to_string(),
        "[" => "BracketLeft".to_string(),
        "]" => "BracketRight".to_string(),
        _ => {
            if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                if !(1..=24).contains(&number) {
                    return None;
                }
                format!("F{number}")
            } else {
                let mut chars = name.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
                    (Some(c), None) if c.is_ascii_digit() => format!("Digit{c}"),
                    _ => return None,
                }
            }
        }
    };
    w3c.parse::<Code>().ok()
}
