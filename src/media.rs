//! Reads "now playing" info from the system's media controls, so it works for
//! any app that reports media: browsers playing YouTube, Spotify, VLC, etc.
//!
//! The system part is in `media/<os>.rs` (`Backend`): Windows' media
//! transport controls, MPRIS on Linux, MediaRemote on macOS. This file holds
//! what is shared: the track and artwork types and the skip fallback.

use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg_attr(windows, path = "media/windows.rs")]
#[cfg_attr(target_os = "macos", path = "media/macos.rs")]
#[cfg_attr(all(unix, not(target_os = "macos")), path = "media/linux.rs")]
mod backend;
use backend::Backend;

const THUMB_SIZE: u32 = 256;
const BLUR_SIZE: u32 = 32;
const THUMB_REFRESH: Duration = Duration::from_secs(4);
/// Artwork larger than this is ignored.
pub(crate) const MAX_THUMB_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_id: String,
    pub playing: bool,
    /// Position in seconds at the moment `taken_at`.
    pub position: f64,
    /// Total length in seconds; 0 when unknown (e.g. live streams).
    pub duration: f64,
    pub rate: f64,
    pub taken_at: Instant,
}

impl Track {
    pub fn key(&self) -> String {
        format!("{}\u{1}{}\u{1}{}", self.app_id, self.title, self.artist)
    }

    /// Position right now, extrapolated from the last snapshot.
    pub fn live_position(&self) -> f64 {
        let mut pos = self.position;
        if self.playing {
            pos += self.taken_at.elapsed().as_secs_f64() * self.rate;
        }
        if self.duration > 0.0 {
            pos = pos.min(self.duration);
        }
        pos.max(0.0)
    }

    pub fn app_name(&self) -> String {
        app_display_name(&self.app_id)
    }
}

#[derive(Clone)]
pub struct Thumb {
    pub id: u64,
    pub size: [usize; 2],
    pub rgba: Arc<Vec<u8>>,
    /// Tiny blurred copy, stretched behind the UI as a backdrop.
    pub blur_size: [usize; 2],
    pub blur: Arc<Vec<u8>>,
    /// A bright colour taken from the artwork, used as the accent.
    pub accent: [u8; 3],
}

pub enum Command {
    TogglePlay,
    Next,
    Previous,
    Seek(f64),
    /// Jump relative to the current position, in seconds.
    SeekBy(f64),
    /// Set the playing app's volume, 0.0..=1.0 (handled by the worker, not the session).
    Volume(f32),
    /// Shift the current song's lyrics by this many seconds (handled by the worker).
    LyricsNudge(f64),
    /// Turn repeat of the current track on or off (handled by the worker).
    ToggleLoop,
    /// "This lyric line starts now": pin the nearest line to this moment.
    LyricsTap,
    /// Show or hide the controller (sent by the hotkey on macOS and Linux;
    /// on Windows the hotkey thread does it directly).
    #[cfg_attr(windows, allow(dead_code))]
    ToggleWindow,
}

pub struct MediaReader {
    backend: Backend,
    last: Option<Track>,
    preferred_app: String,
    thumb: Option<Thumb>,
    thumb_key: String,
    thumb_raw: Vec<u8>,
    thumb_checked: Option<Instant>,
    next_thumb_id: u64,
    /// A skip that was sent and is waiting to be confirmed (see `check_skip`).
    pending_skip: Option<PendingSkip>,
}

/// Some players accept "next" and then do nothing (a single YouTube video in
/// a browser reports a next track but has none), so a skip is checked a
/// moment later and replaced by a fallback when the song did not change.
struct PendingSkip {
    at: Instant,
    next: bool,
    title: String,
    position: f64,
}

/// How long a skip gets to show an effect before the fallback is used.
const SKIP_CONFIRM: Duration = Duration::from_millis(1500);

impl MediaReader {
    pub fn new() -> Self {
        Self {
            backend: Backend::new(),
            last: None,
            preferred_app: String::new(),
            thumb: None,
            thumb_key: String::new(),
            thumb_raw: Vec::new(),
            thumb_checked: None,
            next_thumb_id: 1,
            pending_skip: None,
        }
    }

    pub fn thumb(&self) -> Option<Thumb> {
        self.thumb.clone()
    }

    pub fn poll(&mut self) -> Option<Track> {
        let track = self.backend.poll(&self.preferred_app).map(|mut t| {
            // YouTube's auto-generated music channels are named "Artist - Topic".
            t.artist = t.artist.trim_end_matches(" - Topic").to_string();
            t
        });
        match &track {
            Some(t) => {
                self.preferred_app = t.app_id.clone();
                self.refresh_thumb(&t.key());
            }
            None => {
                self.thumb = None;
                self.thumb_key.clear();
                self.thumb_raw.clear();
            }
        }
        self.last = track.clone();
        self.check_skip();
        track
    }

    /// Falls back when a skip sent earlier had no visible effect: "next"
    /// jumps to the end (the site's autoplay then moves on), "previous"
    /// restarts the current song.
    fn check_skip(&mut self) {
        let Some(pending) = &self.pending_skip else { return };
        let Some(track) = &self.last else {
            self.pending_skip = None;
            return;
        };
        let changed = track.title != pending.title || track.live_position() + 2.0 < pending.position;
        if changed {
            self.pending_skip = None;
            return;
        }
        if pending.at.elapsed() < SKIP_CONFIRM {
            return;
        }
        let next = pending.next;
        self.pending_skip = None;
        self.fallback(next);
    }

    fn fallback(&self, next: bool) {
        let Some(t) = &self.last else { return };
        let target = if next {
            if t.duration <= 1.0 {
                return;
            }
            t.duration - 0.25
        } else {
            0.0
        };
        self.backend.seek(target);
    }

    pub fn run(&mut self, cmd: &Command) {
        if self.last.is_none() {
            return;
        }
        match cmd {
            Command::TogglePlay => self.backend.toggle(),
            // A single YouTube video (not a playlist) offers no "next track",
            // so the system's skip does nothing. Then jump to the very end: the
            // site's autoplay moves on to the next video, as at a video's end.
            Command::Next | Command::Previous => {
                let next = matches!(cmd, Command::Next);
                let sent = self.can_skip(next) && self.backend.skip(next);
                if sent {
                    // Confirm on the next polls; fall back if nothing changed.
                    self.pending_skip = self.last.as_ref().map(|t| PendingSkip {
                        at: Instant::now(),
                        next,
                        title: t.title.clone(),
                        position: t.live_position(),
                    });
                } else {
                    self.fallback(next);
                }
            }
            Command::Seek(secs) => self.backend.seek(secs.max(0.0)),
            Command::SeekBy(delta) => {
                if let Some(t) = self.last.as_ref().filter(|t| t.duration > 0.0) {
                    self.backend.seek((t.live_position() + delta).clamp(0.0, t.duration));
                }
            }
            Command::Volume(_)
            | Command::LyricsNudge(_)
            | Command::ToggleLoop
            | Command::LyricsTap
            | Command::ToggleWindow => {}
        }
    }

    /// Whether the app offers a next (or previous) track right now.
    pub fn can_skip(&self, next: bool) -> bool {
        self.backend.can_skip(next)
    }

    fn refresh_thumb(&mut self, key: &str) {
        if key != self.thumb_key {
            self.thumb_key = key.to_string();
            self.thumb_checked = None;
        }
        // Browsers publish the artwork a moment after the title, so re-check
        // periodically instead of reading it only once per track.
        if self.thumb_checked.is_some_and(|t| t.elapsed() < THUMB_REFRESH) {
            return;
        }
        self.thumb_checked = Some(Instant::now());

        let raw = self.backend.artwork();
        if raw == self.thumb_raw {
            return;
        }
        self.thumb = decode_thumb(&raw).map(|(rgba, blur, accent)| {
            let id = self.next_thumb_id;
            self.next_thumb_id += 1;
            Thumb {
                id,
                size: [THUMB_SIZE as usize, THUMB_SIZE as usize],
                rgba: Arc::new(rgba),
                blur_size: [BLUR_SIZE as usize, BLUR_SIZE as usize],
                blur: Arc::new(blur),
                accent,
            }
        });
        self.thumb_raw = raw;
    }
}

/// Decodes artwork into a centre-cropped square of RGBA pixels, a small
/// blurred copy of it, and an accent colour.
fn decode_thumb(raw: &[u8]) -> Option<(Vec<u8>, Vec<u8>, [u8; 3])> {
    if raw.is_empty() {
        return None;
    }
    let filter = image::imageops::FilterType::Triangle;
    let img = image::load_from_memory(raw).ok()?;
    let square = img.resize_to_fill(THUMB_SIZE, THUMB_SIZE, filter);
    let blur = square
        .resize_exact(BLUR_SIZE, BLUR_SIZE, filter)
        .blur(2.5)
        .to_rgba8();

    // Average colour, pushed to full brightness and lifted toward white so it
    // stays readable on the darkened backdrop.
    let mut sum = [0u64; 3];
    for px in blur.pixels() {
        for c in 0..3 {
            sum[c] += px.0[c] as u64;
        }
    }
    let count = (BLUR_SIZE * BLUR_SIZE) as f32;
    let avg = sum.map(|s| s as f32 / count);
    let peak = avg.iter().cloned().fold(1.0_f32, f32::max);
    let accent = avg.map(|c| {
        let vivid = c / peak * 255.0;
        (vivid * 0.72 + 255.0 * 0.28).round().clamp(0.0, 255.0) as u8
    });

    Some((square.to_rgba8().into_raw(), blur.into_raw(), accent))
}

pub fn app_display_name(app_id: &str) -> String {
    let lower = app_id.to_lowercase();
    let known = [
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("308046b0af4a39cb", "Firefox"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("vivaldi", "Vivaldi"),
        ("spotify", "Spotify"),
        ("vlc", "VLC"),
        ("zunemusic", "Media Player"),
        ("zunevideo", "Movies & TV"),
        ("applemusic", "Apple Music"),
        ("foobar", "foobar2000"),
        ("mpv", "mpv"),
    ];
    if let Some((_, name)) = known.iter().find(|(needle, _)| lower.contains(needle)) {
        return name.to_string();
    }
    // "Vendor.App_abc123!App" or "something.exe" -> a readable short name.
    let base = app_id.split('!').next().unwrap_or(app_id);
    let base = base.split('_').next().unwrap_or(base);
    let base = base.rsplit('\\').next().unwrap_or(base);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    let base = base.rsplit('.').next().unwrap_or(base);
    if base.is_empty() {
        "Media".to_string()
    } else {
        base.to_string()
    }
}
