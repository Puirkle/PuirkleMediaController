//! Mirrors the current track to Discord Rich Presence over Discord's local IPC.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use discord_rich_presence::activity::{
    Activity, ActivityType, Assets, Button, StatusDisplayType, Timestamps,
};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

use crate::config::Config;
use crate::media::Track;
use crate::youtube::Video;

const RECONNECT_EVERY: Duration = Duration::from_secs(10);
/// Discord allows 5 presence updates per 20 s; stay well under that.
const MIN_SEND_GAP: Duration = Duration::from_secs(4);
/// Re-send when the progress bar would be off by more than this (seek, buffering).
const DRIFT_SECS: i64 = 3;

#[derive(PartialEq)]
struct Sent {
    key: String,
    playing: bool,
    start: i64,
    end: Option<i64>,
    settings: (String, String, Option<Video>),
}

/// The app's own Discord application, so Discord works for everyone with no
/// setup. The ID is not in the source code: `build.rs` reads it at build time
/// from the `PUIRKLE_DISCORD_ID` environment variable or a git-ignored
/// `discord_id.txt`, and stores it masked so it is not plain text in the
/// program. A build without it simply has no built-in ID (set
/// `discord_client_id` in the settings file to use your own application).
/// It is never shown in the settings or written to the file.
mod built_in {
    include!(concat!(env!("OUT_DIR"), "/discord_id.rs"));
}

pub(crate) fn builtin_id() -> String {
    built_in::MASKED_ID
        .iter()
        .enumerate()
        .map(|(i, b)| (b ^ built_in::MASK[i % built_in::MASK.len()]) as char)
        .collect()
}

pub struct Presence {
    client: Option<DiscordIpcClient>,
    client_id: String,
    last_attempt: Option<Instant>,
    last_send: Option<Instant>,
    sent: Option<Sent>,
}

impl Presence {
    pub fn new() -> Self {
        Self {
            client: None,
            client_id: String::new(),
            last_attempt: None,
            last_send: None,
            sent: None,
        }
    }

    /// Brings Discord in line with `track` and returns a short status line.
    pub fn update(&mut self, track: Option<&Track>, video: Option<&Video>, cfg: &Config) -> String {
        let own = cfg.discord_client_id.trim();
        let id = if !cfg.discord {
            String::new()
        } else if own.is_empty() {
            builtin_id()
        } else {
            own.to_string()
        };
        let id = id.as_str();
        if id != self.client_id {
            self.disconnect();
            self.client_id = id.to_string();
            self.last_attempt = None;
        }
        if id.is_empty() {
            return "Discord: off".into();
        }
        if !id.chars().all(|c| c.is_ascii_digit()) {
            return "Discord off: application ID must be digits only".into();
        }

        if self.client.is_none() {
            if self.last_attempt.is_some_and(|t| t.elapsed() < RECONNECT_EVERY) {
                return "Discord: not running, retrying".into();
            }
            self.last_attempt = Some(Instant::now());
            let mut client = DiscordIpcClient::new(id);
            if client.connect().is_err() {
                return "Discord: not running, retrying".into();
            }
            self.client = Some(client);
            self.sent = None;
            self.last_send = None;
        }

        let shareable = track.filter(|t| {
            let app = t.app_id.to_lowercase();
            !t.title.trim().is_empty()
                && (t.playing || cfg.show_when_paused)
                && !cfg
                    .ignore_apps
                    .iter()
                    .any(|i| !i.trim().is_empty() && app.contains(&i.trim().to_lowercase()))
        });

        let Some(track) = shareable else {
            if self.sent.is_some() {
                let cleared = self.client.as_mut().map(|c| c.clear_activity().is_ok());
                if cleared != Some(true) {
                    self.disconnect();
                    return "Discord: connection lost, retrying".into();
                }
                self.sent = None;
            }
            return match track {
                Some(t) if !t.playing => "Discord: hidden while paused".into(),
                Some(_) => "Discord: this app is ignored".into(),
                None => "Discord: connected".into(),
            };
        };

        let want = self.desired(track, video, cfg);
        let changed = match &self.sent {
            None => true,
            Some(prev) => {
                prev.key != want.key
                    || prev.playing != want.playing
                    || prev.settings != want.settings
                    || prev.end.is_some() != want.end.is_some()
                    || (want.playing && (prev.start - want.start).abs() > DRIFT_SECS)
            }
        };
        let too_soon = self.last_send.is_some_and(|t| t.elapsed() < MIN_SEND_GAP);
        if changed && !too_soon {
            let ok = match self.client.as_mut() {
                Some(c) => c.set_activity(build_activity(track, video, cfg, &want)).is_ok(),
                None => false,
            };
            if !ok {
                self.disconnect();
                return "Discord: connection lost, retrying".into();
            }
            self.last_send = Some(Instant::now());
            self.sent = Some(want);
        }
        "Discord: synced".into()
    }

    fn desired(&self, track: &Track, video: Option<&Video>, cfg: &Config) -> Sent {
        let key = track.key();
        let now = unix_now();
        let (start, end) = if track.duration > 0.0 {
            let start = now - track.live_position().round() as i64;
            (start, Some(start + track.duration.round() as i64))
        } else {
            // No timeline (live stream etc.): count up from when we first saw it.
            let first_seen = self
                .sent
                .as_ref()
                .filter(|s| s.key == key && s.end.is_none())
                .map(|s| s.start);
            (first_seen.unwrap_or(now), None)
        };
        Sent {
            key,
            playing: track.playing,
            start,
            end,
            settings: (
                cfg.activity_type.clone(),
                cfg.large_image.clone(),
                video.cloned(),
            ),
        }
    }

    fn disconnect(&mut self) {
        if let Some(mut client) = self.client.take() {
            let _ = client.close();
        }
        self.sent = None;
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(client) = self.client.as_mut() {
            let _ = client.clear_activity();
        }
        self.disconnect();
    }
}

fn build_activity<'a>(
    track: &'a Track,
    video: Option<&'a Video>,
    cfg: &'a Config,
    want: &Sent,
) -> Activity<'a> {
    let kind = match cfg.activity_type.trim().to_lowercase().as_str() {
        "watching" => ActivityType::Watching,
        "playing" => ActivityType::Playing,
        _ => ActivityType::Listening,
    };
    let mut activity = Activity::new()
        .activity_type(kind)
        .status_display_type(StatusDisplayType::Details)
        .details(fit(&track.title));

    let by = if track.artist.trim().is_empty() {
        track.app_name()
    } else {
        track.artist.clone()
    };
    activity = activity.state(fit(&if track.playing { by } else { format!("Paused · {by}") }));

    if track.playing {
        let mut stamps = Timestamps::new().start(want.start);
        if let Some(end) = want.end {
            stamps = stamps.end(end);
        }
        activity = activity.timestamps(stamps);
    }

    let hover = if track.album.trim().is_empty() {
        format!("via {}", track.app_name())
    } else {
        track.album.clone()
    };
    match video {
        // A matched YouTube video: its thumbnail as the art, and the title,
        // art and a button all open the video for anyone viewing the profile.
        Some(video) => {
            activity = activity
                .name("YouTube")
                .details_url(video.url.as_str())
                .assets(
                    Assets::new()
                        .large_image(video.thumbnail.as_str())
                        .large_text(fit(&hover))
                        .large_url(video.url.as_str()),
                )
                .buttons(vec![Button::new("Watch on YouTube", video.url.as_str())]);
        }
        None => {
            let image = cfg.large_image.trim();
            if !image.is_empty() {
                activity =
                    activity.assets(Assets::new().large_image(image).large_text(fit(&hover)));
            }
        }
    }
    activity
}

/// Discord requires text fields to be 2..=128 characters.
fn fit(text: &str) -> String {
    let text = text.trim();
    let mut out: String = text.chars().take(128).collect();
    if text.chars().count() > 128 {
        out = out.chars().take(127).collect::<String>() + "…";
    }
    while out.chars().count() < 2 {
        out.push('\u{2800}'); // blank braille cell: counts as a character, renders empty
    }
    out
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn builtin_id_is_digits_or_absent() {
        let id = super::builtin_id();
        assert!(id.is_empty() || (id.len() >= 17 && id.chars().all(|c| c.is_ascii_digit())));
    }
}
