//! Finds the YouTube video that matches what a browser is playing, so Discord
//! can show its thumbnail and a link. Windows only tells us the title and
//! channel, so this searches YouTube for them and accepts an exact title match.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use crate::media::Track;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
const RETRY_FAILED_AFTER: Duration = Duration::from_secs(60);
const BROWSERS: [&str; 7] = [
    "chrome", "msedge", "firefox", "308046b0af4a39cb", "brave", "opera", "vivaldi",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Video {
    pub url: String,
    pub thumbnail: String,
}

enum Entry {
    Found(Video),
    Missing,
    Failed(Instant),
}

type Outcome = (String, Result<Option<Video>, String>);

/// Caches lookups and runs each search on its own thread so polling never waits.
pub struct Lookup {
    cache: HashMap<String, Entry>,
    pending: HashSet<String>,
    tx: Sender<Outcome>,
    rx: Receiver<Outcome>,
}

impl Lookup {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cache: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
        }
    }

    pub fn get(&mut self, track: &Track) -> Option<Video> {
        while let Ok((key, outcome)) = self.rx.try_recv() {
            self.pending.remove(&key);
            if self.cache.len() > 300 {
                self.cache.clear();
            }
            let entry = match outcome {
                Ok(Some(video)) => Entry::Found(video),
                Ok(None) => Entry::Missing,
                Err(_) => Entry::Failed(Instant::now()),
            };
            self.cache.insert(key, entry);
        }

        if track.title.trim().is_empty() || !is_browser(&track.app_id) {
            return None;
        }
        let key = track.key();
        match self.cache.get(&key) {
            Some(Entry::Found(video)) => return Some(video.clone()),
            Some(Entry::Missing) => return None,
            Some(Entry::Failed(at)) if at.elapsed() < RETRY_FAILED_AFTER => return None,
            _ => {}
        }
        if self.pending.insert(key.clone()) {
            let (tx, title, artist) = (self.tx.clone(), track.title.clone(), track.artist.clone());
            std::thread::spawn(move || {
                let _ = tx.send((key, search(&title, &artist)));
            });
        }
        None
    }
}

/// True when the media source is a web browser (where YouTube plays).
pub fn is_browser(app_id: &str) -> bool {
    let app = app_id.to_lowercase();
    BROWSERS.iter().any(|b| app.contains(b))
}

/// Searches YouTube and returns the first video whose title is exactly `title`.
pub fn search(title: &str, artist: &str) -> Result<Option<Video>, String> {
    let query = format!("{title} {artist}");
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(8)).build();
    // Many videos have translated titles, and YouTube answers with the title
    // in the language it is asked in, so an English search can never match a
    // browser showing the original. Ask in the title's own language first.
    let mut last_error = None;
    for language in languages(title) {
        // sp=EgIQAQ== restricts results to videos (no channels/playlists).
        let url = format!(
            "https://www.youtube.com/results?search_query={}&sp=EgIQAQ%3D%3D&hl={language}",
            percent_encode(query.trim())
        );
        let html = agent
            .get(&url)
            .set("User-Agent", USER_AGENT)
            .set("Accept-Language", &format!("{language},en;q=0.5"))
            .call()
            .map_err(|e| e.to_string())
            .and_then(|r| r.into_string().map_err(|e| e.to_string()));
        match html {
            Ok(html) => {
                if let Some(video) = find_video(&html, title) {
                    return Ok(Some(video));
                }
            }
            Err(error) => last_error = Some(error),
        }
    }
    match last_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

/// YouTube interface languages to search in: the one the title is written
/// in (by its alphabet), then English.
fn languages(title: &str) -> Vec<&'static str> {
    let has = |from: char, to: char| title.chars().any(|c| (from..=to).contains(&c));
    let first = if has('\u{0e00}', '\u{0e7f}') {
        Some("th")
    } else if has('\u{3040}', '\u{30ff}') || has('\u{ff61}', '\u{ff9f}') {
        Some("ja")
    } else if has('\u{ac00}', '\u{d7af}') {
        Some("ko")
    } else if has('\u{4e00}', '\u{9fff}') {
        Some("zh-TW")
    } else if has('\u{0400}', '\u{04ff}') {
        Some("ru")
    } else if has('\u{0600}', '\u{06ff}') {
        Some("ar")
    } else {
        None
    };
    first.into_iter().chain(std::iter::once("en")).collect()
}

fn find_video(html: &str, title: &str) -> Option<Video> {
    const RENDERER: &str = "\"videoRenderer\":{\"videoId\":\"";
    const TITLE: &str = "\"title\":{\"runs\":[{\"text\":";
    let wanted = normalize(title);

    let mut rest = html;
    while let Some(at) = rest.find(RENDERER) {
        let body = &rest[at + RENDERER.len()..];
        let next = body.find(RENDERER).unwrap_or(body.len());
        let item = &body[..next];
        rest = &body[next..];

        let id = item.split('"').next().unwrap_or("");
        let valid_id = id.len() == 11
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid_id {
            continue;
        }
        let found = item
            .find(TITLE)
            .and_then(|t| json_string(&item[t + TITLE.len()..]));
        if found.is_some_and(|t| normalize(&t) == wanted) {
            return Some(Video {
                url: format!("https://www.youtube.com/watch?v={id}"),
                // 16:9 without black bars, so Discord's square crop looks clean.
                thumbnail: format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
            });
        }
    }
    None
}

/// Decodes the JSON string literal that `text` starts with.
fn json_string(text: &str) -> Option<String> {
    let text = text.trim_start();
    if !text.starts_with('"') {
        return None;
    }
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return serde_json::from_str(&text[..=i]).ok(),
            _ => {}
        }
    }
    None
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
