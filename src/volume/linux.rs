//! Linux: the playing app's own stream volume through `pactl`, which works
//! with PulseAudio and with PipeWire (pipewire-pulse); otherwise the default
//! output's volume.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::Volume;
use crate::media::app_display_name;
use crate::sys::command;

/// `pactl` is a separate program, so its answer is kept for a moment.
const CACHE_FOR: Duration = Duration::from_millis(1500);
static CACHE: Mutex<Option<(String, Instant, Option<Volume>)>> = Mutex::new(None);

pub fn get(app_id: &str) -> Option<Volume> {
    if let Ok(cache) = CACHE.lock() {
        if let Some((app, at, volume)) = cache.as_ref() {
            if app == app_id && at.elapsed() < CACHE_FOR {
                return *volume;
            }
        }
    }
    let volume = read(app_id);
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((app_id.to_string(), Instant::now(), volume));
    }
    volume
}

pub fn set(app_id: &str, level: f32) {
    let percent = format!("{}%", (level * 100.0).round() as u32);
    let streams = app_streams(app_id);
    if streams.is_empty() {
        let _ = command("pactl").args(["set-sink-volume", "@DEFAULT_SINK@", &percent]).status();
    } else {
        for (index, _) in streams {
            let _ = command("pactl").args(["set-sink-input-volume", &index.to_string(), &percent]).status();
        }
    }
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
}

fn read(app_id: &str) -> Option<Volume> {
    let streams = app_streams(app_id);
    if let Some(level) = streams.iter().map(|(_, level)| *level).reduce(f32::max) {
        return Some(Volume { level, per_app: true });
    }
    // "Volume: front-left: 42597 /  65% / -11.23 dB, ..."
    let out = command("pactl").args(["get-sink-volume", "@DEFAULT_SINK@"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let percent = text.split('%').next()?.rsplit(|c: char| !c.is_ascii_digit()).next()?;
    let level = percent.parse::<f32>().ok()? / 100.0;
    Some(Volume { level: level.clamp(0.0, 1.0), per_app: false })
}

/// (stream index, volume 0..1) of every audio stream that belongs to the app.
fn app_streams(app_id: &str) -> Vec<(u64, f32)> {
    let id = app_id.to_lowercase();
    let name = app_display_name(app_id).to_lowercase();
    if id.is_empty() {
        return Vec::new();
    }
    let Ok(out) = command("pactl").args(["-f", "json", "list", "sink-inputs"]).output() else {
        return Vec::new();
    };
    let Ok(Value::Array(streams)) = serde_json::from_slice::<Value>(&out.stdout) else {
        return Vec::new();
    };
    streams
        .iter()
        .filter_map(|stream| {
            let props = stream.get("properties")?;
            let field = |key: &str| props.get(key).and_then(Value::as_str).unwrap_or("").to_lowercase();
            let (app, binary) = (field("application.name"), field("application.process.binary"));
            let matches = [app.as_str(), binary.as_str()]
                .iter()
                .any(|n| n.len() >= 3 && (n.contains(&name) || name.contains(n) || id.contains(n)));
            if !matches {
                return None;
            }
            let channels = stream.get("volume")?.as_object()?;
            let levels: Vec<f32> = channels
                .values()
                .filter_map(|c| c.get("value")?.as_f64())
                .map(|v| (v / 65536.0) as f32)
                .collect();
            let level = levels.iter().sum::<f32>() / levels.len().max(1) as f32;
            Some((stream.get("index")?.as_u64()?, level.clamp(0.0, 1.0)))
        })
        .collect()
}
