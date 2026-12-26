//! Linux: MPRIS over D-Bus, which browsers (YouTube), Spotify, VLC, mpv and
//! most players publish.

use std::io::Read;
use std::time::{Duration, Instant};

use mpris::{PlaybackStatus, Player, PlayerFinder};

use super::{Track, MAX_THUMB_BYTES};

pub struct Backend {
    finder: Option<PlayerFinder>,
    player: Option<Player>,
    art_url: String,
}

impl Backend {
    pub fn new() -> Self {
        Self { finder: None, player: None, art_url: String::new() }
    }

    pub fn poll(&mut self, preferred_app: &str) -> Option<Track> {
        if self.finder.is_none() {
            self.finder = PlayerFinder::new().ok();
        }
        let players = self.finder.as_ref()?.find_all().ok()?;
        self.player = pick(players, preferred_app);
        let player = self.player.as_ref()?;

        let metadata = player.get_metadata().ok()?;
        let title = metadata.title().unwrap_or("").to_string();
        if title.trim().is_empty() {
            return None;
        }
        let playing = player.get_playback_status().ok() == Some(PlaybackStatus::Playing);
        let duration = metadata.length().map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let mut position = player.get_position().map(|d| d.as_secs_f64()).unwrap_or(0.0);
        if duration > 0.0 {
            position = position.min(duration);
        }
        self.art_url = metadata.art_url().unwrap_or("").to_string();
        Some(Track {
            title,
            artist: metadata.artists().map(|a| a.join(", ")).unwrap_or_default(),
            album: metadata.album_name().unwrap_or("").to_string(),
            app_id: player.identity().to_string(),
            playing,
            position: position.max(0.0),
            duration,
            rate: player.get_playback_rate().ok().filter(|r| *r > 0.0).unwrap_or(1.0),
            taken_at: Instant::now(),
        })
    }

    /// The current artwork as an encoded image, or empty. Players give a
    /// `file://` path (browsers cache the thumbnail) or a web address.
    pub fn artwork(&mut self) -> Vec<u8> {
        let url = self.art_url.as_str();
        if let Some(path) = url.strip_prefix("file://") {
            return std::fs::read(percent_decode(path))
                .ok()
                .filter(|b| b.len() as u64 <= MAX_THUMB_BYTES)
                .unwrap_or_default();
        }
        if url.starts_with("https://") || url.starts_with("http://") {
            let mut bytes = Vec::new();
            let fetched = ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(6))
                .build()
                .get(url)
                .call()
                .ok()
                .map(|r| r.into_reader().take(MAX_THUMB_BYTES).read_to_end(&mut bytes));
            if matches!(fetched, Some(Ok(_))) {
                return bytes;
            }
        }
        Vec::new()
    }

    pub fn toggle(&self) {
        if let Some(p) = &self.player {
            let _ = p.play_pause();
        }
    }

    /// Sends next/previous; true when the player accepted it.
    pub fn skip(&self, next: bool) -> bool {
        let Some(p) = &self.player else { return false };
        if next { p.next() } else { p.previous() }.is_ok()
    }

    pub fn can_skip(&self, next: bool) -> bool {
        let Some(p) = &self.player else { return false };
        if next { p.can_go_next() } else { p.can_go_previous() }.unwrap_or(true)
    }

    pub fn seek(&self, secs: f64) {
        let Some(p) = &self.player else { return };
        let target = Duration::from_secs_f64(secs.max(0.0));
        // SetPosition needs the track id; players without one get a relative seek.
        let done = p
            .get_metadata()
            .ok()
            .and_then(|m| m.track_id())
            .is_some_and(|id| p.set_position(id, &target).is_ok());
        if !done {
            if let Ok(now) = p.get_position() {
                let delta = (target.as_secs_f64() - now.as_secs_f64()) * 1e6;
                let _ = p.seek(delta as i64);
            }
        }
    }
}

/// The player we showed before while it plays, else any playing one, else
/// the one we showed, else the first.
fn pick(players: Vec<Player>, preferred_app: &str) -> Option<Player> {
    let playing = |p: &Player| p.get_playback_status().ok() == Some(PlaybackStatus::Playing);
    let preferred = players.iter().position(|p| p.identity() == preferred_app);
    let choice = preferred
        .filter(|&i| playing(&players[i]))
        .or_else(|| players.iter().position(playing))
        .or(preferred)
        .or(if players.is_empty() { None } else { Some(0) })?;
    players.into_iter().nth(choice)
}

/// Decodes `%20`-style escapes in a file URL path.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
