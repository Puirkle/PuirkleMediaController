use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::SystemTime;

const DEFAULT_CONFIG: &str = r#"# Puirkle Media Controller settings. Saved changes are picked up automatically.

# Show what is playing on your Discord profile (true or false).
discord = true

# Look for new versions now and then and offer to install them.
check_updates = true

# What viewers see when you share your screen or record it (Discord, OBS...):
# "show" = everything, "lyrics" = only the lyrics bar, "hide" = none of the
# app's windows. You always see them yourself; the music is not affected.
screen_share = "show"

# How Discord labels the activity: "listening", "watching" or "playing".
# "listening" gives the Spotify-style card with a progress bar.
activity_type = "listening"

# Keep the activity visible (without a progress bar) while media is paused.
show_when_paused = false

# Apps whose media is NOT sent to Discord (matched against the source app id,
# case-insensitive). Spotify already has its own Discord integration.
ignore_apps = ["spotify"]

# Fallback Rich Presence art when no YouTube thumbnail is found: an asset key
# uploaded to your Discord application or an https image URL.
large_image = ""
"#;

/// Settings added after the first release; appended to older config files.
const V2_SECTION: &str = r#"
# Look up browser media on YouTube (searches youtube.com for the title) so
# Discord shows the video thumbnail and a "Watch on YouTube" link.
youtube_lookup = true

# Search lrclib.net for time-synced lyrics of the current song. Whether they
# are shown (in the window or as an on-screen overlay) is the lyrics button.
lyrics_lookup = true

# Global hotkeys, usable from any app. Modifiers: Ctrl, Alt, Shift, Win.
# Keys: A-Z, 0-9, F1-F24, Space, Left, Right, Up, Down, Home, End, PageUp,
# PageDown, Insert, Delete, and [ ] , . - =. Set a hotkey to "" to turn it off.
# lyrics_earlier / lyrics_later shift the current song's lyrics by 0.25 s.
[hotkeys]
play_pause = "Ctrl+Alt+Space"
next = "Ctrl+Alt+Right"
previous = "Ctrl+Alt+Left"
seek_forward = "Ctrl+Alt+Up"
seek_back = "Ctrl+Alt+Down"
toggle_window = "Ctrl+Alt+M"
lyrics_earlier = "Ctrl+Alt+]"
lyrics_later = "Ctrl+Alt+["
toggle_loop = "Ctrl+Alt+L"
lyrics_tap = "Ctrl+Alt+Enter"
toggle_player = "Ctrl+Alt+P"        # open, hide or show the floating player
"#;

/// Settings for the on-screen lyrics bar; appended to config files that lack it.
const OVERLAY_SECTION: &str = r##"
# The on-screen lyrics bar (lyrics button -> "on screen"). Drag the bar with
# the mouse to move it anywhere; its position is remembered. Double-click the
# bar to open this file. Changes apply as soon as you save.
[lyrics_overlay]
font_size = 30            # size of the current line
romaji = true             # show a romaji reading under Japanese lines
romaji_size = 18
next_line = true          # show the upcoming line underneath
next_size = 16
width = 900               # width of the bar in pixels
background_opacity = 0.55 # 0 = no background, 1 = solid black
corner_radius = 18
text_color = "#FFFFFF"
romaji_color = "#A8C7FF"
fade_ms = 220             # fade-in time when the line changes; 0 = instant
"##;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Overlay {
    pub font_size: f32,
    pub romaji: bool,
    pub romaji_size: f32,
    pub next_line: bool,
    pub next_size: f32,
    pub width: f32,
    pub background_opacity: f32,
    pub corner_radius: f32,
    pub text_color: String,
    pub romaji_color: String,
    pub fade_ms: f32,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            font_size: 30.0,
            romaji: true,
            romaji_size: 18.0,
            next_line: true,
            next_size: 16.0,
            width: 900.0,
            background_opacity: 0.55,
            corner_radius: 18.0,
            text_color: "#FFFFFF".into(),
            romaji_color: String::new(),
            fade_ms: 220.0,
        }
    }
}

/// Settings for automatic lyric sync; appended to config files that lack it.
const AUTO_SYNC_SECTION: &str = r#"
# Automatic lyric sync (experimental): listens to what is playing, recognises
# the singing with a local speech model and shifts the lyrics to match.
# The model is downloaded on first use: "small" (190 MB), "base" (60 MB,
# faster) or "turbo" (575 MB, slower but much better at Thai).
[auto_sync]
enabled = true
# Write lyrics by ear for songs that no lyric source has. They are written
# while the song plays and shown from the next play on.
generate = true
model = "small"
"#;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct AutoSync {
    pub enabled: bool,
    /// Write lyrics by ear for songs no lyric source has.
    pub generate: bool,
    pub model: String,
}

impl Default for AutoSync {
    fn default() -> Self {
        Self {
            enabled: true,
            generate: true,
            model: "small".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Show the activity on Discord.
    pub discord: bool,
    /// Optional own application ID. Empty means the app's built-in one, and
    /// an empty value is never written to the file.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub discord_client_id: String,
    pub activity_type: String,
    pub show_when_paused: bool,
    pub ignore_apps: Vec<String>,
    pub large_image: String,
    pub youtube_lookup: bool,
    pub lyrics_lookup: bool,
    pub hotkeys: Hotkeys,
    pub lyrics_overlay: Overlay,
    pub auto_sync: AutoSync,
    pub check_updates: bool,
    pub screen_share: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            discord: true,
            check_updates: true,
            screen_share: "show".into(),
            discord_client_id: String::new(),
            activity_type: "listening".into(),
            show_when_paused: false,
            ignore_apps: vec!["spotify".into()],
            large_image: String::new(),
            youtube_lookup: true,
            lyrics_lookup: true,
            hotkeys: Hotkeys::default(),
            lyrics_overlay: Overlay::default(),
            auto_sync: AutoSync::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Hotkeys {
    pub play_pause: String,
    pub next: String,
    pub previous: String,
    pub seek_forward: String,
    pub seek_back: String,
    pub toggle_window: String,
    pub lyrics_earlier: String,
    pub lyrics_later: String,
    pub toggle_loop: String,
    /// "This lyric line starts now".
    pub lyrics_tap: String,
    /// Opens the floating player, or hides/shows it when it is running.
    pub toggle_player: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            play_pause: "Ctrl+Alt+Space".into(),
            next: "Ctrl+Alt+Right".into(),
            previous: "Ctrl+Alt+Left".into(),
            seek_forward: "Ctrl+Alt+Up".into(),
            seek_back: "Ctrl+Alt+Down".into(),
            toggle_window: "Ctrl+Alt+M".into(),
            lyrics_earlier: "Ctrl+Alt+]".into(),
            lyrics_later: "Ctrl+Alt+[".into(),
            toggle_loop: "Ctrl+Alt+L".into(),
            lyrics_tap: "Ctrl+Alt+Enter".into(),
            toggle_player: "Ctrl+Alt+P".into(),
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("PuirkleMediaController").join("config.toml")
}

/// Creates the config file when missing and adds newer settings to older files,
/// so every option is visible for editing.
pub fn ensure_exists() {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let mut updated = text.trim_end().to_string();
            // The application ID is built into the app now: drop the old
            // setting (and its help lines) when it is empty or the built-in one.
            if updated.contains("discord_client_id") {
                let builtin = crate::discord::builtin_id();
                let mut kept: Vec<&str> = Vec::new();
                for line in updated.lines() {
                    let value = line
                        .trim()
                        .strip_prefix("discord_client_id")
                        .and_then(|rest| rest.trim_start().strip_prefix('='))
                        .map(|v| v.split('#').next().unwrap_or("").trim().trim_matches('"').to_string());
                    match value {
                        Some(v) if v.is_empty() || v == builtin => {
                            while kept.last().is_some_and(|l| {
                                l.contains("discord.com/developers") || l.contains("New Application")
                            }) {
                                kept.pop();
                            }
                        }
                        _ => kept.push(line),
                    }
                }
                updated = kept.join("\n");
            }
            if !text.contains("[hotkeys]") && !text.contains("youtube_lookup") {
                updated = format!("{updated}\n{V2_SECTION}");
            }
            // Hotkeys added later go right after the last original one, so
            // they stay inside the [hotkeys] table.
            if !updated.contains("lyrics_earlier") {
                if let Some(at) = updated.find("toggle_window") {
                    let end = updated[at..].find('\n').map_or(updated.len(), |n| at + n);
                    updated.insert_str(
                        end,
                        "\nlyrics_earlier = \"Ctrl+Alt+]\"  # shift this song's lyrics 0.25 s earlier\nlyrics_later = \"Ctrl+Alt+[\"    # ... or later",
                    );
                }
            }
            if !updated.contains("toggle_loop") {
                if let Some(at) = updated.find("lyrics_later") {
                    let end = updated[at..].find('\n').map_or(updated.len(), |n| at + n);
                    updated.insert_str(end, "\ntoggle_loop = \"Ctrl+Alt+L\"       # repeat the current track on/off");
                }
            }
            if !updated.contains("lyrics_tap") {
                if let Some(at) = updated.find("toggle_loop") {
                    let end = updated[at..].find('\n').map_or(updated.len(), |n| at + n);
                    updated.insert_str(end, "\nlyrics_tap = \"Ctrl+Alt+Enter\"");
                }
            }
            if !text.contains("[lyrics_overlay]") {
                updated = format!("{}\n{OVERLAY_SECTION}", updated.trim_end());
            }
            if !text.contains("[auto_sync]") {
                updated = format!("{}\n{AUTO_SYNC_SECTION}", updated.trim_end());
            }
            if updated != text.trim_end() {
                let _ = std::fs::write(&path, updated);
            }
        }
        Err(_) => {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(
                &path,
                format!("{DEFAULT_CONFIG}{V2_SECTION}{OVERLAY_SECTION}{AUTO_SYNC_SECTION}"),
            );
        }
    }
}

/// Writes the whole config (used by the settings page).
pub fn save(cfg: &Config) -> Result<(), String> {
    let body = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let text = format!(
        "# Puirkle Media Controller settings. Edit here or on the app's settings page;\n\
         # changes apply as soon as the file is saved.\n\n{body}"
    );
    std::fs::write(config_path(), text).map_err(|e| e.to_string())
}

pub fn modified() -> Option<SystemTime> {
    std::fs::metadata(config_path()).ok()?.modified().ok()
}

/// Returns the config, or the parse error text when the file is invalid.
pub fn load() -> Result<Config, String> {
    let text = match std::fs::read_to_string(config_path()) {
        Ok(t) => t,
        Err(_) => return Ok(Config::default()),
    };
    toml::from_str(&text).map_err(|e| e.message().to_string())
}
