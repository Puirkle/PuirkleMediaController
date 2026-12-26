//! Windows: the system media transport controls (the same source as the
//! volume flyout).

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows::core::Result as WinResult;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

use super::{Track, MAX_THUMB_BYTES};

pub struct Backend {
    manager: Option<Manager>,
    session: Option<Session>,
}

impl Backend {
    pub fn new() -> Self {
        Self { manager: None, session: None }
    }

    pub fn poll(&mut self, preferred_app: &str) -> Option<Track> {
        if self.manager.is_none() {
            self.manager = Manager::RequestAsync().and_then(|op| op.get()).ok();
        }
        self.session = self.manager.as_ref().and_then(|m| pick_session(m, preferred_app));
        self.session.as_ref().and_then(|s| read_track(s).ok())
    }

    /// The current artwork as an encoded image, or empty.
    pub fn artwork(&mut self) -> Vec<u8> {
        self.session
            .as_ref()
            .and_then(|s| s.TryGetMediaPropertiesAsync().ok()?.get().ok()?.Thumbnail().ok())
            .and_then(|r| read_stream(&r).ok())
            .unwrap_or_default()
    }

    pub fn toggle(&self) {
        if let Some(s) = &self.session {
            let _ = s.TryTogglePlayPauseAsync().and_then(|op| op.get());
        }
    }

    /// Sends next/previous; true when the app accepted it.
    pub fn skip(&self, next: bool) -> bool {
        let Some(s) = &self.session else { return false };
        if next {
            s.TrySkipNextAsync().and_then(|op| op.get()).unwrap_or(false)
        } else {
            s.TrySkipPreviousAsync().and_then(|op| op.get()).unwrap_or(false)
        }
    }

    pub fn can_skip(&self, next: bool) -> bool {
        let Some(s) = &self.session else { return false };
        s.GetPlaybackInfo()
            .and_then(|info| info.Controls())
            .and_then(|c| if next { c.IsNextEnabled() } else { c.IsPreviousEnabled() })
            .unwrap_or(true)
    }

    pub fn seek(&self, secs: f64) {
        if let Some(s) = &self.session {
            let _ = s
                .TryChangePlaybackPositionAsync((secs.max(0.0) * 1e7) as i64)
                .and_then(|op| op.get());
        }
    }
}

/// Keeps following the app we already show while it is playing, otherwise
/// switches to whatever is playing, otherwise stays on the last one.
fn pick_session(manager: &Manager, preferred_app: &str) -> Option<Session> {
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

    let preferred = sessions.iter().find(|s| app(s) == preferred_app);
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
        artist: props.Artist().map(|s| s.to_string()).unwrap_or_default(),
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

