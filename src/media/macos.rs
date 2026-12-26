//! macOS: the system's Now Playing info (MediaRemote). Since macOS 15.4
//! apps need an Apple entitlement to read it directly, so this uses the
//! `media-remote` crate's Perl adapter, which works without changing any
//! system setting.

use std::io::Cursor;
use std::time::{Instant, SystemTime};

use media_remote::prelude::*;

use super::Track;

pub struct Backend {
    now_playing: Option<NowPlayingPerl>,
    art: Vec<u8>,
    art_key: String,
}

impl Backend {
    pub fn new() -> Self {
        Self { now_playing: None, art: Vec::new(), art_key: String::new() }
    }

    pub fn poll(&mut self, _preferred_app: &str) -> Option<Track> {
        let now_playing = self.now_playing.get_or_insert_with(NowPlayingPerl::new);
        let guard = now_playing.get_info();
        let info = guard.as_ref()?;
        let title = info.title.clone().unwrap_or_default();
        if title.trim().is_empty() {
            return None;
        }
        let playing = info.is_playing.unwrap_or(false);
        let rate = info.playback_rate.filter(|r| *r > 0.0).unwrap_or(1.0);
        let duration = info.duration.unwrap_or(0.0).max(0.0);
        // The elapsed time is as of `info_update_time`; move it on to now.
        let mut position = info.elapsed_time.unwrap_or(0.0);
        if playing {
            if let Some(age) = info.info_update_time.and_then(|t| SystemTime::now().duration_since(t).ok()) {
                if age.as_secs_f64() < 24.0 * 3600.0 {
                    position += age.as_secs_f64() * rate;
                }
            }
        }
        if duration > 0.0 {
            position = position.min(duration);
        }

        // Encode the cover once per song, for the shared thumbnail code.
        let key = format!("{title}\u{1}{}", info.artist.clone().unwrap_or_default());
        if key != self.art_key {
            self.art_key = key;
            self.art = info
                .album_cover
                .as_ref()
                .and_then(|image| {
                    let mut png = Vec::new();
                    image.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
                    Some(png)
                })
                .unwrap_or_default();
        }

        Some(Track {
            title,
            artist: info.artist.clone().unwrap_or_default(),
            album: info.album.clone().unwrap_or_default(),
            app_id: info
                .bundle_name
                .clone()
                .or_else(|| info.bundle_id.clone())
                .unwrap_or_default(),
            playing,
            position: position.max(0.0),
            duration,
            rate,
            taken_at: Instant::now(),
        })
    }

    pub fn artwork(&mut self) -> Vec<u8> {
        self.art.clone()
    }

    pub fn toggle(&self) {
        if let Some(n) = &self.now_playing {
            n.toggle();
        }
    }

    pub fn skip(&self, next: bool) -> bool {
        let Some(n) = &self.now_playing else { return false };
        if next { n.next() } else { n.previous() }
    }

    pub fn can_skip(&self, _next: bool) -> bool {
        true
    }

    pub fn seek(&self, secs: f64) {
        if let Some(n) = &self.now_playing {
            n.set_elapsed_time(secs.max(0.0));
        }
    }
}
