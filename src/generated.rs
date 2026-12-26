//! Lyrics the app wrote itself by recognising the singing (see `autosync`),
//! kept as one small file per song so they are there the next time it plays.
//!
//! File format: `#cov <from> <to>` lines list which parts of the song have
//! been listened to; `[mm:ss.xx] text` lines are the lyrics.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use crate::lyrics::{Line, Lines};
use crate::media::Track;

fn path(track: &Track) -> PathBuf {
    // FNV-1a: a fixed, simple hash so the file name is the same on every run.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("{} | {}", track.title, track.artist).bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    crate::config::config_path()
        .with_file_name("generated_lyrics")
        .join(format!("{hash:016x}.lrc"))
}

/// Lyric lines and the listened-to ranges saved for this song.
fn read(track: &Track) -> (Vec<Line>, Vec<(f64, f64)>) {
    let text = std::fs::read_to_string(path(track)).unwrap_or_default();
    let (mut lines, mut covered) = (Vec::new(), Vec::new());
    for row in text.lines() {
        if let Some(range) = row.strip_prefix("#cov ") {
            let mut parts = range.split_whitespace().filter_map(|p| p.parse::<f64>().ok());
            if let (Some(from), Some(to)) = (parts.next(), parts.next()) {
                covered.push((from, to));
            }
        } else if let Some((stamp, words)) = row.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let time = stamp.split_once(':').and_then(|(m, s)| {
                Some(m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?)
            });
            if let Some(time) = time {
                lines.push(Line {
                    time,
                    text: words.trim().to_string(),
                    romaji: None,
                });
            }
        }
    }
    (lines, covered)
}

/// How much of `from..to` has already been listened to, 0.0..=1.0.
pub fn coverage(track: &Track, from: f64, to: f64) -> f64 {
    let (_, covered) = read(track);
    let overlap: f64 = covered
        .iter()
        .map(|(a, b)| (b.min(to) - a.max(from)).max(0.0))
        .sum();
    (overlap / (to - from).max(0.001)).min(1.0)
}

/// Saves the lines recognised in `from..to`, replacing what was there for that part.
pub fn add(track: &Track, new_lines: Vec<Line>, from: f64, to: f64) {
    let (mut lines, mut covered) = read(track);
    lines.retain(|l| l.time < from || l.time >= to);
    lines.extend(new_lines);
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));

    // Merge the new range into the listened-to ranges.
    covered.push((from, to));
    covered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in covered {
        match merged.last_mut() {
            Some(last) if a <= last.1 + 0.5 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }

    let mut text = format!("# {} | {}\n", track.title, track.artist).replace('\r', " ");
    for (a, b) in &merged {
        text.push_str(&format!("#cov {a:.2} {b:.2}\n"));
    }
    for line in &lines {
        let minutes = (line.time / 60.0).floor();
        text.push_str(&format!(
            "[{:02}:{:05.2}] {}\n",
            minutes as u32,
            line.time - minutes * 60.0,
            line.text.replace(['\n', '\r'], " ")
        ));
    }
    let file = path(track);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, text);
}

/// Cached reader used for display; re-reads a song's file when it changes.
#[derive(Default)]
pub struct Store {
    cache: HashMap<String, (Option<SystemTime>, Option<Lines>)>,
    checked: Option<Instant>,
}

impl Store {
    pub fn get(&mut self, track: &Track) -> Option<Lines> {
        let key = track.key();
        let due = self.checked.is_none_or(|t| t.elapsed().as_millis() > 1000);
        if due || !self.cache.contains_key(&key) {
            self.checked = Some(Instant::now());
            let stamp = std::fs::metadata(path(track)).and_then(|m| m.modified()).ok();
            if self.cache.get(&key).is_none_or(|(old, _)| *old != stamp) {
                if self.cache.len() > 50 {
                    self.cache.clear();
                }
                let lines = stamp.and_then(|_| display_lines(track));
                self.cache.insert(key.clone(), (stamp, lines));
            }
        }
        self.cache.get(&key).and_then(|(_, lines)| lines.clone())
    }
}

fn display_lines(track: &Track) -> Option<Lines> {
    let (mut lines, covered) = read(track);
    if lines.is_empty() {
        return None;
    }
    // A blank line where a listened-to range ends, so the last line heard
    // doesn't stay on screen through a part that hasn't been written yet.
    for (_, end) in covered {
        lines.push(Line {
            time: end,
            text: String::new(),
            romaji: None,
        });
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    crate::lyrics::add_romaji(&mut lines);
    Some(Arc::new(lines))
}
