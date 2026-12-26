//! Checks for a newer version and installs it.
//!
//! New versions are published as GitHub releases of `REPO`, each carrying the
//! installer as `ASSET`. The app asks GitHub for the latest release now and
//! then; when it is newer, "Update" appears in the menu and settings. Updating
//! downloads the installer, checks it against the SHA-256 GitHub reports for
//! it, and runs it with `--update`, which closes this app, replaces it and
//! starts the new version.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = "Puirkle/PuirkleMediaController";
const ASSET: &str = "PuirkleMediaController-Setup.exe";
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const USER_AGENT: &str = concat!("PuirkleMediaController/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// The update source has no release yet.
    NothingPublished,
    Available(Release),
    Downloading { version: String, done: f32 },
    /// The installer is running; this app is about to close.
    Installing,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The release's web page (macOS and Linux update from there).
    page: String,
    url: String,
    size: u64,
    sha256: Option<String>,
}

#[derive(Default)]
struct State {
    status: Status,
    checked: Option<Instant>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

fn set(status: Status) {
    if let Ok(mut s) = state().lock() {
        s.status = status;
    }
}

pub fn status() -> Status {
    state().lock().map(|s| s.status.clone()).unwrap_or_default()
}

/// The newer version that can be installed, if any.
pub fn available() -> Option<String> {
    match status() {
        Status::Available(release) => Some(release.version),
        _ => None,
    }
}

/// Looks for a new version in the background. Without `now`, at most once
/// every few hours.
pub fn check(now: bool) {
    {
        let Ok(mut s) = state().lock() else { return };
        let busy = matches!(s.status, Status::Checking | Status::Downloading { .. } | Status::Installing);
        let recent = s.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY);
        if busy || (!now && recent) {
            return;
        }
        s.checked = Some(Instant::now());
        s.status = Status::Checking;
    }
    std::thread::spawn(|| set(match latest() {
        Ok(Some(release)) if newer(&release.version, VERSION) => Status::Available(release),
        Ok(Some(_)) => Status::UpToDate,
        Ok(None) => Status::NothingPublished,
        Err(error) => Status::Failed(error),
    }));
}

/// Downloads and starts the installer for the available version. On macOS
/// and Linux it opens the release page instead, to download the new build.
pub fn install() {
    let Status::Available(release) = status() else { return };
    if cfg!(not(windows)) {
        crate::sys::open(&release.page);
        return;
    }
    set(Status::Downloading { version: release.version.clone(), done: 0.0 });
    std::thread::spawn(move || match download(&release) {
        Ok(path) => match std::process::Command::new(&path).arg("--update").spawn() {
            Ok(_) => set(Status::Installing),
            Err(error) => set(Status::Failed(format!("Could not start the installer: {error}"))),
        },
        Err(error) => set(Status::Failed(error)),
    });
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).build()
}

/// The latest published release that carries the installer.
pub(crate) fn latest() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let response = agent()
        .get(&url)
        .timeout(Duration::from_secs(15))
        .set("User-Agent", USER_AGENT)
        .set("Accept", "application/vnd.github+json")
        .call();
    let body: Value = match response {
        Ok(r) => {
            let text = r.into_string().map_err(|e| e.to_string())?;
            serde_json::from_str(&text).map_err(|e| e.to_string())?
        }
        // No such repository or no release yet.
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(ureq::Error::Status(code, _)) => return Err(format!("the update server answered {code}")),
        Err(_) => return Err("could not reach the update server".into()),
    };
    let version = body["tag_name"].as_str().unwrap_or("").trim_start_matches(['v', 'V']).to_string();
    let asset = body["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some(ASSET)));
    // Windows updates by running the installer, so it needs that file.
    if version.is_empty() || (cfg!(windows) && asset.is_none()) {
        return Ok(None);
    }
    let asset = asset.cloned().unwrap_or(Value::Null);
    Ok(Some(Release {
        version,
        page: body["html_url"].as_str().unwrap_or("").to_string(),
        url: asset["browser_download_url"].as_str().unwrap_or("").to_string(),
        size: asset["size"].as_u64().unwrap_or(0),
        sha256: asset["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::to_lowercase),
    }))
}

fn download(release: &Release) -> Result<PathBuf, String> {
    if !release.url.starts_with("https://github.com/") {
        return Err("the update link is not on GitHub".into());
    }
    let response = agent()
        .get(&release.url)
        .timeout(Duration::from_secs(600))
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|_| "the download failed".to_string())?;
    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(release.size)
        .max(1);

    let path = std::env::temp_dir().join(format!("PuirkleMediaController-Setup-{}.exe", release.version));
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut reader = response.into_reader().take(200 * 1024 * 1024);
    let (mut hasher, mut buffer, mut received) = (Sha256::new(), vec![0u8; 64 * 1024], 0u64);
    loop {
        let n = reader.read(&mut buffer).map_err(|_| "the download was interrupted".to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        received += n as u64;
        set(Status::Downloading { version: release.version.clone(), done: received as f32 / total as f32 });
    }
    drop(file);

    let fail = |why: &str| {
        let _ = std::fs::remove_file(&path);
        Err(why.to_string())
    };
    if release.size > 0 && received != release.size {
        return fail("the download is incomplete");
    }
    if let Some(expected) = &release.sha256 {
        let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if &actual != expected {
            return fail("the downloaded installer did not match its checksum, so it was not run");
        }
    }
    Ok(path)
}

/// True when version `a` is newer than `b` ("1.10.0" > "1.9.2").
fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split(['.', '-', '+'])
            .map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.3.1", "0.3.0"));
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("0.3.0", "0.3.0"));
        assert!(!newer("0.2.9", "0.3.0"));
        assert!(newer("0.4", "0.3.7"));
    }
}
