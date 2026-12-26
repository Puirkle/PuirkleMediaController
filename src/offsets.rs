//! Per-song lyric timing corrections, saved to small files so the main window
//! and the lyrics bar (a separate process) both see the same values. These
//! are the user's manual corrections; what automatic sync measures lives in
//! `syncmap`, and the lyrics use the sum of both.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use crate::media::Track;

/// How far one press of an adjust button/hotkey shifts the lyrics, in seconds.
pub const STEP: f64 = 0.25;

pub struct Offsets {
    file: &'static str,
    /// Keep entries of exactly 0 (for automatic sync, "checked, no shift
    /// needed" is a result worth remembering).
    keep_zero: bool,
    map: HashMap<String, f64>,
    stamp: Option<SystemTime>,
    checked: Option<Instant>,
}

impl Default for Offsets {
    /// The user's manual corrections.
    fn default() -> Self {
        Self::new("lyric_offsets.tsv", false)
    }
}

fn key(track: &Track) -> String {
    format!("{} | {}", track.title, track.artist).replace(['\t', '\n', '\r'], " ")
}

impl Offsets {
    fn new(file: &'static str, keep_zero: bool) -> Self {
        Self {
            file,
            keep_zero,
            map: HashMap::new(),
            stamp: None,
            checked: None,
        }
    }

    fn path(&self) -> PathBuf {
        crate::config::config_path().with_file_name(self.file)
    }

    /// Seconds to add to the playback position when picking the lyric line.
    /// Positive shows lines earlier, negative later.
    pub fn get(&mut self, track: &Track) -> f64 {
        self.stored(track).unwrap_or(0.0)
    }

    /// The saved value for this song, or None when there is none.
    pub fn stored(&mut self, track: &Track) -> Option<f64> {
        // Re-read a few times a second; another process may have changed it.
        if self.checked.is_none_or(|t| t.elapsed().as_millis() > 150) {
            self.checked = Some(Instant::now());
            self.reload_if_changed();
        }
        self.map.get(&key(track)).copied()
    }

    /// Shifts this song's lyrics by `delta` seconds and returns the new offset.
    pub fn nudge(&mut self, track: &Track, delta: f64) -> f64 {
        self.reload_if_changed();
        let value = (self.map.get(&key(track)).copied().unwrap_or(0.0) + delta).clamp(-30.0, 30.0);
        self.set(track, Some(value));
        value
    }

    /// Sets this song's offset directly.
    pub fn set_value(&mut self, track: &Track, value: f64) {
        self.reload_if_changed();
        self.set(track, Some(value.clamp(-30.0, 30.0)));
    }

    /// Forgets this song's value.
    pub fn reset(&mut self, track: &Track) {
        self.reload_if_changed();
        self.set(track, None);
    }

    fn set(&mut self, track: &Track, value: Option<f64>) {
        // Round to the millisecond so repeated steps don't accumulate float noise.
        let value = value.map(|v| (v * 1000.0).round() / 1000.0);
        match value {
            Some(v) if v != 0.0 || self.keep_zero => {
                self.map.insert(key(track), v);
            }
            _ => {
                self.map.remove(&key(track));
            }
        }
        let text: String = self
            .map
            .iter()
            .map(|(song, offset)| format!("{song}\t{offset}\n"))
            .collect();
        let _ = std::fs::write(self.path(), text);
        self.stamp = std::fs::metadata(self.path()).and_then(|m| m.modified()).ok();
    }

    fn reload_if_changed(&mut self) {
        let stamp = std::fs::metadata(self.path()).and_then(|m| m.modified()).ok();
        if stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        self.map = std::fs::read_to_string(self.path())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (song, offset) = line.rsplit_once('\t')?;
                Some((song.to_string(), offset.trim().parse().ok()?))
            })
            .collect();
    }
}
