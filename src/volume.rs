//! Volume for the app that is playing: its own mixer entry when the system
//! has one (Windows mixer, PulseAudio/PipeWire on Linux), otherwise the
//! system volume (always on macOS).

#[cfg_attr(windows, path = "volume/windows.rs")]
#[cfg_attr(target_os = "macos", path = "volume/macos.rs")]
#[cfg_attr(all(unix, not(target_os = "macos")), path = "volume/linux.rs")]
mod backend;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    /// 0.0 ..= 1.0
    pub level: f32,
    /// True when this is the playing app's own mixer volume, false for system volume.
    pub per_app: bool,
}

pub fn get(app_id: &str) -> Option<Volume> {
    backend::get(app_id)
}

pub fn set(app_id: &str, level: f32) {
    backend::set(app_id, level.clamp(0.0, 1.0));
}
