//! Volume for the app that is playing. Uses that app's own entry in the
//! Windows volume mixer when it can be found, otherwise the system volume.

use windows::core::{Interface, Result, GUID, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::media::app_display_name;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    /// 0.0 ..= 1.0
    pub level: f32,
    /// True when this is the playing app's own mixer volume, false for system volume.
    pub per_app: bool,
}

pub fn get(app_id: &str) -> Option<Volume> {
    unsafe {
        let device = default_device().ok()?;
        if let Some(level) = app_sessions(&device, app_id)
            .iter()
            .filter_map(|s| s.GetMasterVolume().ok())
            .reduce(f32::max)
        {
            return Some(Volume { level, per_app: true });
        }
        let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        let level = endpoint.GetMasterVolumeLevelScalar().ok()?;
        Some(Volume { level, per_app: false })
    }
}

pub fn set(app_id: &str, level: f32) {
    let level = level.clamp(0.0, 1.0);
    unsafe {
        let Ok(device) = default_device() else { return };
        let sessions = app_sessions(&device, app_id);
        if !sessions.is_empty() {
            for session in sessions {
                let _ = session.SetMasterVolume(level, &GUID::zeroed());
            }
            return;
        }
        if let Ok(endpoint) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
            let _ = endpoint.SetMasterVolumeLevelScalar(level, &GUID::zeroed());
        }
    }
}

unsafe fn default_device() -> Result<IMMDevice> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)
}

/// Mixer sessions that belong to the app Windows reports as the media source.
unsafe fn app_sessions(device: &IMMDevice, app_id: &str) -> Vec<ISimpleAudioVolume> {
    let mut found = Vec::new();
    let id = app_id.to_lowercase();
    let name = app_display_name(app_id).to_lowercase();
    if id.is_empty() {
        return found;
    }
    let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
        return found;
    };
    let Ok(sessions) = manager.GetSessionEnumerator() else {
        return found;
    };
    for index in 0..sessions.GetCount().unwrap_or(0) {
        let Ok(control) = sessions.GetSession(index) else { continue };
        let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
        let Some(exe) = control2.GetProcessId().ok().and_then(|pid| process_name(pid)) else {
            continue;
        };
        // "brave.exe" -> "brave"; matches app ids like "Brave", "MSEdge", "Spotify.exe".
        let stem = exe.trim_end_matches(".exe");
        let matches = stem.len() >= 3 && (stem == name || id.contains(stem) || stem.contains(&name));
        if matches {
            if let Ok(volume) = control.cast::<ISimpleAudioVolume>() {
                found.push(volume);
            }
        }
    }
    found
}

/// Lower-case executable file name of a process, e.g. "brave.exe".
unsafe fn process_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buffer = [0u16; 512];
    let mut len = buffer.len() as u32;
    let result = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        PWSTR(buffer.as_mut_ptr()),
        &mut len,
    );
    let _ = CloseHandle(handle);
    result.ok()?;
    let path = String::from_utf16_lossy(&buffer[..len as usize]);
    Some(path.rsplit('\\').next()?.to_lowercase())
}
