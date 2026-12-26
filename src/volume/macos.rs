//! macOS: the system output volume (macOS has no per-app volume).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::Volume;
use crate::sys::command;

/// `osascript` is a separate program, so its answer is kept for a moment.
const CACHE_FOR: Duration = Duration::from_millis(1500);
static CACHE: Mutex<Option<(Instant, Option<Volume>)>> = Mutex::new(None);

pub fn get(_app_id: &str) -> Option<Volume> {
    if let Ok(cache) = CACHE.lock() {
        if let Some((at, volume)) = cache.as_ref().filter(|(at, _)| at.elapsed() < CACHE_FOR) {
            let _ = at;
            return *volume;
        }
    }
    let volume = command("osascript")
        .args(["-e", "output volume of (get volume settings)"])
        .output()
        .ok()
        .and_then(|out| String::from_utf8_lossy(&out.stdout).trim().parse::<f32>().ok())
        .map(|percent| Volume { level: (percent / 100.0).clamp(0.0, 1.0), per_app: false });
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((Instant::now(), volume));
    }
    volume
}

pub fn set(_app_id: &str, level: f32) {
    let percent = (level * 100.0).round() as u32;
    let _ = command("osascript").args(["-e", &format!("set volume output volume {percent}")]).status();
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
}
