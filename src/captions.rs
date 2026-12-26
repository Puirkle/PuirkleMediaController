//! Timed lyrics taken from a YouTube video's own subtitles.
//!
//! Many music videos carry their lyrics as a subtitle track, already timed to
//! the video. YouTube does not let other programs download subtitles directly,
//! but inside the floating player the YouTube page loads them itself (exactly
//! as when you press CC), and the player hands what the page received to this
//! store. Saved per video title, which is what Windows reports for YouTube, so
//! the lyrics also show up when the same video later plays in another browser.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use serde_json::Value;

use crate::lyrics::{Line, Lines};
use crate::media::Track;

/// Fewer lines than this is a caption, not lyrics (e.g. a single "[Music]").
const MIN_LINES: usize = 4;

fn normalize(title: &str) -> String {
    title.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn path(title: &str) -> PathBuf {
    // FNV-1a: a fixed hash so the file name is the same on every run.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalize(title).bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    crate::config::config_path()
        .with_file_name("youtube_captions")
        .join(format!("{hash:016x}.lrc"))
}

/// Saves the subtitles the player page sent: JSON with `title`, `id`,
/// `lang` and `lines` (`[[seconds, text], ...]`, a blank text ends a line).
pub fn save_from_page(json: &str) {
    let Ok(data) = serde_json::from_str::<Value>(json) else { return };
    let title = data["title"].as_str().unwrap_or("").trim();
    if title.is_empty() {
        return;
    }
    let lines: Vec<(f64, String)> = data["lines"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let time = row.get(0)?.as_f64()?;
                    let text = row.get(1)?.as_str()?.replace(['\n', '\r'], " ");
                    Some((time, text.trim().to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    if lines.iter().filter(|(_, text)| !text.is_empty()).count() < MIN_LINES {
        return;
    }

    let mut text = format!(
        "# {}\n#video {}\n#lang {}\n",
        title.replace(['\n', '\r'], " "),
        data["id"].as_str().unwrap_or(""),
        data["lang"].as_str().unwrap_or("")
    );
    for (time, words) in &lines {
        let minutes = (time / 60.0).floor();
        text.push_str(&format!("[{:02}:{:05.2}] {words}\n", minutes as u32, time - minutes * 60.0));
    }
    let file = path(title);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, text);
}

fn read(title: &str) -> Option<Lines> {
    let text = std::fs::read_to_string(path(title)).ok()?;
    // Guard against a hash collision: the file names the title it is for.
    let saved = text.lines().next()?.strip_prefix("# ")?;
    if normalize(saved) != normalize(title) {
        return None;
    }
    let mut lines: Vec<Line> = text
        .lines()
        .filter_map(|row| {
            let (stamp, words) = row.strip_prefix('[')?.split_once(']')?;
            let (minutes, seconds) = stamp.split_once(':')?;
            Some(Line {
                time: minutes.parse::<f64>().ok()? * 60.0 + seconds.parse::<f64>().ok()?,
                text: words.trim().to_string(),
                romaji: None,
            })
        })
        .collect();
    if lines.iter().filter(|l| !l.text.is_empty()).count() < MIN_LINES {
        return None;
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    crate::lyrics::add_romaji(&mut lines);
    Some(Arc::new(lines))
}

/// Cached reader; notices within a second when the player saves new subtitles.
#[derive(Default)]
pub struct Store {
    cache: HashMap<String, (Option<SystemTime>, Option<Lines>)>,
    checked: HashMap<String, Instant>,
}

impl Store {
    pub fn get(&mut self, track: &Track) -> Option<Lines> {
        let key = normalize(&track.title);
        if key.is_empty() {
            return None;
        }
        let due = self.checked.get(&key).is_none_or(|t| t.elapsed().as_millis() > 1000);
        if due {
            self.checked.insert(key.clone(), Instant::now());
            let stamp = std::fs::metadata(path(&track.title)).and_then(|m| m.modified()).ok();
            if self.cache.get(&key).is_none_or(|(old, _)| *old != stamp) {
                if self.cache.len() > 50 {
                    self.cache.clear();
                    self.checked.retain(|k, _| *k == key);
                }
                let lines = stamp.and_then(|_| read(&track.title));
                self.cache.insert(key.clone(), (stamp, lines));
            }
        }
        self.cache.get(&key).and_then(|(_, lines)| lines.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str) -> Track {
        Track {
            title: title.to_string(),
            artist: "Some Channel".to_string(),
            album: String::new(),
            app_id: "msedgewebview2.exe".to_string(),
            playing: true,
            position: 0.0,
            duration: 200.0,
            rate: 1.0,
            taken_at: Instant::now(),
        }
    }

    #[test]
    fn saved_page_captions_are_found_by_title() {
        let title = "Puirkle self-test video  [ OFFICIAL MV ]";
        let json = serde_json::json!({
            "id": "test", "title": title, "lang": "en",
            "lines": [[1.5, "first"], [4.0, "second"], [6.5, "third"], [9.0, "fourth"], [11.0, ""]]
        });
        save_from_page(&json.to_string());

        // Windows may report the title with different spacing or case.
        let lines = Store::default().get(&track("puirkle SELF-TEST video [ OFFICIAL MV ]")).expect("found");
        let _ = std::fs::remove_file(path(title));
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[1].text, "second");
        assert!((lines[1].time - 4.0).abs() < 0.01);
        assert_eq!(lines[4].text, "", "the blank ends the last line");
    }

    #[test]
    fn too_few_lines_are_not_lyrics() {
        let title = "Puirkle self-test short caption";
        save_from_page(&serde_json::json!({ "title": title, "lines": [[0.0, "[Music]"]] }).to_string());
        assert!(Store::default().get(&track(title)).is_none());
        assert!(!path(title).exists());
    }
}
