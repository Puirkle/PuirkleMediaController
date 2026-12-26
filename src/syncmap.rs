//! What automatic sync has worked out, per song and per part of the song.
//!
//! One shift for a whole song is not enough: a music video can add an
//! interlude halfway, so the lyrics are on time before it and late after it.
//! So each checked stretch of the song keeps its own shift, saved to a file
//! that the main window and the lyrics bar both read.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use crate::media::Track;

/// A stretch of the song (in seconds of playback) and the shift measured there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub from: f64,
    pub to: f64,
    /// Seconds to add to the playback position when picking the lyric line.
    pub offset: f64,
    /// Set by the user ("this line starts now"); automatic sync never replaces it.
    pub manual: bool,
}

#[derive(Default)]
pub struct SyncMap {
    map: HashMap<String, Vec<Part>>,
    stamp: Option<SystemTime>,
    checked: Option<Instant>,
}

fn path() -> PathBuf {
    crate::config::config_path().with_file_name("lyric_sync_map.tsv")
}

fn key(track: &Track) -> String {
    format!("{} | {}", track.title, track.artist).replace(['\t', '\n', '\r'], " ")
}

impl SyncMap {
    /// The shift to use at `position`: the part that contains it, otherwise
    /// the nearest checked part (a shift usually holds until the next change).
    pub fn offset_at(&mut self, track: &Track, position: f64) -> f64 {
        self.refresh();
        let Some(parts) = self.map.get(&key(track)) else {
            return 0.0;
        };
        let distance = |p: &Part| {
            if position < p.from {
                p.from - position
            } else if position > p.to {
                position - p.to
            } else {
                0.0
            }
        };
        // Nearest part wins; at equal distance the user's own mapping does.
        parts
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)).then(b.manual.cmp(&a.manual)))
            .map_or(0.0, |p| p.offset)
    }

    pub fn parts(&mut self, track: &Track) -> Vec<Part> {
        self.refresh();
        self.map.get(&key(track)).cloned().unwrap_or_default()
    }

    /// How much of `from..to` has already been checked, 0.0..=1.0.
    pub fn coverage(&mut self, track: &Track, from: f64, to: f64) -> f64 {
        let overlap: f64 = self
            .parts(track)
            .iter()
            .map(|p| (p.to.min(to) - p.from.max(from)).max(0.0))
            .sum();
        (overlap / (to - from).max(0.001)).min(1.0)
    }

    /// Records a newly measured part, replacing older parts it mostly covers.
    pub fn add(&mut self, track: &Track, part: Part) {
        self.reload_if_changed();
        let parts = self.map.entry(key(track)).or_default();
        parts.retain(|old| {
            let overlap = (old.to.min(part.to) - old.from.max(part.from)).max(0.0);
            (old.manual && !part.manual) || overlap < (old.to - old.from) * 0.5
        });
        parts.push(part);
        parts.sort_by(|a, b| a.from.total_cmp(&b.from));
        self.write();
    }

    /// True when the user mapped any of `from..to` by hand.
    pub fn has_manual(&mut self, track: &Track, from: f64, to: f64) -> bool {
        self.parts(track).iter().any(|p| p.manual && p.from < to && p.to > from)
    }

    /// Forgets everything measured for this song, so it is checked again.
    pub fn reset(&mut self, track: &Track) {
        self.reload_if_changed();
        self.map.remove(&key(track));
        self.write();
    }

    fn refresh(&mut self) {
        // Re-read a few times a second; the other process may have changed it.
        if self.checked.is_none_or(|t| t.elapsed().as_millis() > 150) {
            self.checked = Some(Instant::now());
            self.reload_if_changed();
        }
    }

    fn write(&mut self) {
        let mut text = String::new();
        for (song, parts) in &self.map {
            let row: Vec<String> = parts
                .iter()
                .map(|p| format!("{:.2},{:.2},{:.3},{}", p.from, p.to, p.offset, p.manual as u8))
                .collect();
            text.push_str(&format!("{song}\t{}\n", row.join(";")));
        }
        let _ = std::fs::write(path(), text);
        self.stamp = std::fs::metadata(path()).and_then(|m| m.modified()).ok();
    }

    fn reload_if_changed(&mut self) {
        let stamp = std::fs::metadata(path()).and_then(|m| m.modified()).ok();
        if stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        self.map = std::fs::read_to_string(path())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (song, row) = line.rsplit_once('\t')?;
                let parts: Vec<Part> = row
                    .split(';')
                    .filter_map(|part| {
                        let mut numbers = part.split(',').filter_map(|n| n.parse::<f64>().ok());
                        Some(Part {
                            from: numbers.next()?,
                            to: numbers.next()?,
                            offset: numbers.next()?,
                            manual: numbers.next() == Some(1.0),
                        })
                    })
                    .collect();
                Some((song.to_string(), parts))
            })
            .collect();
    }
}
