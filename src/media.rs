//! Reads "now playing" info from Windows' system media transport controls
//! (the same source as the volume flyout), so it works for any app that
//! reports media: browsers playing YouTube, Spotify, VLC, etc.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::Result as WinResult;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

const THUMB_SIZE: u32 = 256;
const BLUR_SIZE: u32 = 32;
const THUMB_REFRESH: Duration = Duration::from_secs(4);
const MAX_THUMB_BYTES: u64 = 16 * 1024 * 1024;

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
}

pub struct MediaReader {
    manager: Option<Manager>,
    session: Option<Session>,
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
const SKIP_CONFIRM: std::time::Duration = std::time::Duration::from_millis(1500);

impl MediaReader {
    pub fn new() -> Self {
        Self {
            manager: None,
            session: None,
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
        if self.manager.is_none() {
            self.manager = Manager::RequestAsync().and_then(|op| op.get()).ok();
        }
        self.session = self.manager.as_ref().and_then(|m| self.pick_session(m));
        let track = self.session.as_ref().and_then(|s| read_track(s).ok());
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
        let (Some(s), Some(t)) = (&self.session, &self.last) else { return };
        let target = if next {
            if t.duration <= 1.0 {
                return;
            }
            t.duration - 0.25
        } else {
            0.0
        };
        let _ = s
            .TryChangePlaybackPositionAsync((target * 1e7) as i64)
            .and_then(|op| op.get());
    }

    pub fn run(&mut self, cmd: &Command) {
        let Some(s) = &self.session else { return };
        let seek = |secs: f64| {
            s.TryChangePlaybackPositionAsync((secs.max(0.0) * 1e7) as i64)
                .and_then(|op| op.get())
        };
        let _ = match cmd {
            Command::TogglePlay => s.TryTogglePlayPauseAsync().and_then(|op| op.get()),
            // A single YouTube video (not a playlist) offers no "next track",
            // so Windows' skip does nothing. Then jump to the very end: the
            // site's autoplay moves on to the next video, as at a video's end.
            Command::Next | Command::Previous => {
                let next = matches!(cmd, Command::Next);
                let sent = self.can_skip(next)
                    && if next {
                        s.TrySkipNextAsync().and_then(|op| op.get()).unwrap_or(false)
                    } else {
                        s.TrySkipPreviousAsync().and_then(|op| op.get()).unwrap_or(false)
                    };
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
                return;
            }
            Command::Seek(secs) => seek(*secs),
            Command::SeekBy(delta) => match &self.last {
                Some(t) if t.duration > 0.0 => {
                    seek((t.live_position() + delta).clamp(0.0, t.duration))
                }
                _ => return,
            },
            Command::Volume(_) | Command::LyricsNudge(_) | Command::ToggleLoop | Command::LyricsTap => return,
        };
    }

    /// Whether the app offers a next (or previous) track right now.
    pub fn can_skip(&self, next: bool) -> bool {
        let Some(s) = &self.session else { return false };
        s.GetPlaybackInfo()
            .and_then(|info| info.Controls())
            .and_then(|c| if next { c.IsNextEnabled() } else { c.IsPreviousEnabled() })
            .unwrap_or(true)
    }

    /// Keeps following the app we already show while it is playing, otherwise
    /// switches to whatever is playing, otherwise stays on the last one.
    fn pick_session(&self, manager: &Manager) -> Option<Session> {
        let sessions: Vec<Session> = manager.GetSessions().ok()?.into_iter().collect();
        let current = manager.GetCurrentSession().ok();
        let app = |s: &Session| {
            s.SourceAppUserModelId()
                .map(|h| h.to_string())
                .unwrap_or_default()
        };
        let playing = |s: &Session| {
            s.GetPlaybackInfo()
                .and_then(|i| i.PlaybackStatus())
                .map(|st| st == Status::Playing)
                .unwrap_or(false)
        };

        let preferred = sessions.iter().find(|s| app(s) == self.preferred_app);
        if let Some(s) = preferred.filter(|s| playing(s)) {
            return Some(s.clone());
        }
        if let Some(s) = current.as_ref().filter(|s| playing(s)) {
            return Some(s.clone());
        }
        if let Some(s) = sessions.iter().find(|s| playing(s)) {
            return Some(s.clone());
        }
        preferred.cloned().or(current).or_else(|| sessions.into_iter().next())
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

        let raw = self
            .session
            .as_ref()
            .and_then(|s| s.TryGetMediaPropertiesAsync().ok()?.get().ok()?.Thumbnail().ok())
            .and_then(|r| read_stream(&r).ok())
            .unwrap_or_default();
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

fn read_track(session: &Session) -> WinResult<Track> {
    let props = session.TryGetMediaPropertiesAsync()?.get()?;
    let playing = session.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing;
    let rate = session
        .GetPlaybackInfo()
        .and_then(|i| i.PlaybackRate())
        .and_then(|r| r.Value())
        .ok()
        .filter(|r| *r > 0.0)
        .unwrap_or(1.0);

    let mut position = 0.0;
    let mut duration = 0.0;
    if let Ok(tl) = session.GetTimelineProperties() {
        let secs = |ticks: i64| ticks as f64 / 1e7;
        let start = tl.StartTime().map(|t| secs(t.Duration)).unwrap_or(0.0);
        let end = tl.EndTime().map(|t| secs(t.Duration)).unwrap_or(0.0);
        duration = (end - start).max(0.0);
        position = tl.Position().map(|t| secs(t.Duration)).unwrap_or(0.0) - start;

        // The reported position is only as fresh as LastUpdatedTime (browsers
        // update it rarely), so advance it by the time that has passed since.
        let updated = tl.LastUpdatedTime().map(|t| t.UniversalTime).unwrap_or(0);
        if playing && updated > 0 {
            let elapsed = secs(filetime_now() - updated);
            if elapsed > 0.0 && elapsed < 24.0 * 3600.0 {
                position += elapsed * rate;
            }
        }
        if duration > 0.0 {
            position = position.min(duration);
        }
        position = position.max(0.0);
    }

    Ok(Track {
        title: props.Title()?.to_string(),
        // YouTube's auto-generated music channels are named "Artist - Topic".
        artist: props
            .Artist()
            .map(|s| s.to_string().trim_end_matches(" - Topic").to_string())
            .unwrap_or_default(),
        album: props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default(),
        app_id: session.SourceAppUserModelId()?.to_string(),
        playing,
        position,
        duration,
        rate,
        taken_at: Instant::now(),
    })
}

/// Current time as 100 ns ticks since 1601-01-01 (Windows FILETIME).
fn filetime_now() -> i64 {
    const UNIX_EPOCH_AS_FILETIME_SECS: i64 = 11_644_473_600;
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (unix.as_secs() as i64 + UNIX_EPOCH_AS_FILETIME_SECS) * 10_000_000
        + (unix.subsec_nanos() / 100) as i64
}

fn read_stream(reference: &IRandomAccessStreamReference) -> WinResult<Vec<u8>> {
    let stream = reference.OpenReadAsync()?.get()?;
    let size = stream.Size()?;
    if size == 0 || size > MAX_THUMB_BYTES {
        return Ok(Vec::new());
    }
    let reader = DataReader::CreateDataReader(&stream)?;
    reader.LoadAsync(size as u32)?.get()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf)?;
    Ok(buf)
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
