#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autosync;
mod capture;
mod captions;
mod config;
mod discord;
mod generated;
mod hotkeys;
mod lyrics;
mod media;
mod offsets;
mod settings;
mod syncmap;
mod sys;
mod updater;
mod overlay;
mod player;
mod volume;
mod youtube;

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense};

use media::{Command, MediaReader, Thumb, Track};
use volume::Volume;

const POLL_EVERY: Duration = Duration::from_millis(500);
const WINDOW_TITLE: &str = "Puirkle Media Controller";
const WINDOW_SIZE: [f32; 2] = [440.0, 140.0];
const MIN_WINDOW_SIZE: [f32; 2] = [200.0, 34.0];
/// Height the full layout was designed at; everything scales relative to it.
const BASE_HEIGHT: f32 = 140.0;
/// Below this height the window becomes a single row without artwork.
const COMPACT_BELOW: f32 = 76.0;
const RESIZE_MARGIN: f32 = 6.0;

#[derive(Clone, Copy)]
struct Theme {
    name: &'static str,
    light: bool,
    bg: Color32,
    border: Color32,
    text: Color32,
    sub: Color32,
    accent: Color32,
    on_accent: Color32,
    /// Paint the blurred artwork behind everything and take the accent from it.
    artwork: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const THEMES: [Theme; 9] = [
    Theme {
        name: "Artwork",
        light: false,
        bg: rgb(20, 21, 26),
        border: rgb(70, 72, 84),
        text: rgb(255, 255, 255),
        sub: rgb(205, 207, 216),
        accent: rgb(140, 180, 255),
        on_accent: rgb(16, 17, 22),
        artwork: true,
    },
    Theme {
        // See-through: whatever is behind the window shows through the tint.
        name: "Glass",
        light: false,
        bg: Color32::from_rgba_premultiplied(8, 9, 12, 96),
        border: Color32::from_rgba_premultiplied(84, 84, 84, 84),
        text: rgb(255, 255, 255),
        sub: rgb(222, 224, 232),
        accent: rgb(255, 255, 255),
        on_accent: rgb(20, 22, 28),
        artwork: false,
    },
    Theme {
        name: "Midnight",
        light: false,
        bg: rgb(22, 23, 29),
        border: rgb(56, 58, 70),
        text: rgb(240, 242, 248),
        sub: rgb(150, 154, 170),
        accent: rgb(104, 160, 255),
        on_accent: rgb(12, 16, 26),
        artwork: false,
    },
    Theme {
        name: "Blurple",
        light: false,
        bg: rgb(30, 31, 34),
        border: rgb(64, 66, 73),
        text: rgb(242, 243, 245),
        sub: rgb(160, 164, 174),
        accent: rgb(110, 122, 255),
        on_accent: rgb(255, 255, 255),
        artwork: false,
    },
    Theme {
        name: "Mocha",
        light: false,
        bg: rgb(30, 30, 46),
        border: rgb(69, 71, 90),
        text: rgb(205, 214, 244),
        sub: rgb(147, 153, 178),
        accent: rgb(203, 166, 247),
        on_accent: rgb(24, 24, 37),
        artwork: false,
    },
    Theme {
        name: "Sakura",
        light: false,
        bg: rgb(38, 24, 32),
        border: rgb(88, 56, 72),
        text: rgb(255, 236, 243),
        sub: rgb(204, 160, 178),
        accent: rgb(255, 143, 177),
        on_accent: rgb(48, 16, 28),
        artwork: false,
    },
    Theme {
        name: "Forest",
        light: false,
        bg: rgb(18, 28, 24),
        border: rgb(44, 68, 58),
        text: rgb(228, 244, 236),
        sub: rgb(140, 172, 158),
        accent: rgb(110, 214, 152),
        on_accent: rgb(10, 30, 20),
        artwork: false,
    },
    Theme {
        name: "Sunset",
        light: false,
        bg: rgb(34, 24, 22),
        border: rgb(84, 56, 48),
        text: rgb(255, 240, 230),
        sub: rgb(206, 166, 148),
        accent: rgb(255, 150, 90),
        on_accent: rgb(44, 20, 8),
        artwork: false,
    },
    Theme {
        name: "Paper",
        light: true,
        bg: rgb(246, 246, 249),
        border: rgb(206, 208, 218),
        text: rgb(24, 26, 34),
        sub: rgb(104, 108, 124),
        accent: rgb(52, 110, 240),
        on_accent: rgb(255, 255, 255),
        artwork: false,
    },
];

#[derive(Clone, Copy, PartialEq)]
enum LyricsMode {
    Off,
    Window,
    Overlay,
}

impl LyricsMode {
    fn next(self) -> Self {
        match self {
            Self::Off => Self::Window,
            Self::Window => Self::Overlay,
            Self::Overlay => Self::Off,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Window => "in this window",
            Self::Overlay => "on screen",
        }
    }
}

#[derive(Default)]
struct Shared {
    track: Option<Track>,
    thumb: Option<Thumb>,
    lyrics: Option<lyrics::Lines>,
    volume: Option<Volume>,
    looping: bool,
    autosync: String,
    lyric_source: String,
    overlay: config::Overlay,
    discord: String,
    /// Hidden with the Show/Hide hotkey (macOS and Linux; Windows hides the
    /// window itself).
    hidden: bool,
}

/// The file that tells the lyrics bar (another process) the controller is hidden.
#[cfg_attr(windows, allow(dead_code))]
fn hidden_flag() -> std::path::PathBuf {
    config::config_path().with_file_name("controller_hidden")
}

/// True while the controller is hidden with the Show/Hide hotkey.
pub(crate) fn controller_hidden() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::core::{w, PCWSTR};
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};
        FindWindowW(PCWSTR::null(), w!("Puirkle Media Controller"))
            .map(|window| !IsWindowVisible(window).as_bool())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    hidden_flag().exists()
}

fn main() -> eframe::Result {
    config::ensure_exists();
    // `--lyrics <title> <artist> <seconds>` prints what each lyric source finds.
    let args: Vec<String> = std::env::args().collect();
    if let Some(at) = args.iter().position(|a| a == "--lyrics") {
        let text = |i: usize| args.get(at + i).map(String::as_str).unwrap_or("");
        lyrics::debug_sources(text(1), text(2), text(3).parse().unwrap_or(0.0));
        return Ok(());
    }
    // `--check-update` prints what the update source offers.
    if std::env::args().any(|a| a == "--check-update") {
        println!("this version: {}", updater::VERSION);
        println!("latest: {:?}", updater::latest());
        return Ok(());
    }
    if std::env::args().any(|a| a == "--write-test") {
        autosync::write_test();
        return Ok(());
    }
    if std::env::args().any(|a| a == "--autosync-test") {
        autosync::test();
        return Ok(());
    }
    // `--player [url]` is the floating always-on-top web player.
    if let Some(at) = args.iter().position(|a| a == "--player") {
        player::run(args.get(at + 1).cloned());
        return Ok(());
    }
    if std::env::args().any(|a| a == "--lyrics-overlay") {
        return overlay::run();
    }

    // `--dump` prints what is playing and what the lookups find, then exits.
    if std::env::args().any(|a| a == "--dump") {
        let mut reader = MediaReader::new();
        match reader.poll() {
            Some(t) => {
                println!("{t:#?}");
                println!("artwork: {}", reader.thumb().is_some());
                println!("skip offered: next={} previous={}", reader.can_skip(true), reader.can_skip(false));
                println!("volume: {:?}", volume::get(&t.app_id));
                println!("youtube: {:?}", youtube::search(&t.title, &t.artist));
                println!("lyric sources:");
                lyrics::debug_sources(&t.title, &t.artist, t.duration);
                match lyrics::search(&t.title, &t.artist, t.duration) {
                    Ok(Some(found)) => {
                        let now = lyrics::current(&found.lines, t.live_position()).0;
                        println!("lyrics: {} lines from {}, now: {now:?}", found.lines.len(), found.source);
                    }
                    other => println!("lyrics: {:?}", other.map(|_| "none")),
                }
            }
            None => println!("No media session found."),
        }
        return Ok(());
    }

    let icon = app_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_icon(icon)
            .with_inner_size(WINDOW_SIZE)
            .with_min_inner_size(MIN_WINDOW_SIZE)
            .with_resizable(true)
            // A window that cannot be maximised is not offered Windows' snap
            // layouts while it is being dragged.
            .with_maximize_button(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(),
        ..Default::default()
    };
    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

/// The app logo for window title bars and the taskbar, decoded once.
pub(crate) fn app_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let icon = image::load_from_memory(include_bytes!("../logo/kit/logo-256.png"))
            .map(|img| {
                let rgba = img.to_rgba8();
                egui::IconData {
                    width: rgba.width(),
                    height: rgba.height(),
                    rgba: rgba.into_raw(),
                }
            })
            .unwrap_or_default();
        Arc::new(icon)
    })
    .clone()
}

/// Background loop: reads the media session, runs transport commands, looks up
/// the video and lyrics, and keeps Discord in sync, so the UI never blocks.
fn worker(
    shared: Arc<Mutex<Shared>>,
    commands: Receiver<Command>,
    hotkeys: hotkeys::Hotkeys,
    ctx: egui::Context,
) {
    let mut reader = MediaReader::new();
    let mut presence = discord::Presence::new();
    let mut videos = youtube::Lookup::new();
    let mut lyric_lookup = lyrics::Lookup::new();
    let mut cfg = config::Config::default();
    let mut cfg_error: Option<String> = None;
    let mut cfg_stamp = None;
    let mut cfg_loaded = false;
    let mut app_id = String::new();
    let mut offsets = offsets::Offsets::default();
    let mut looping = false;
    let mut sync_map = syncmap::SyncMap::default();
    let sync = autosync::spawn();

    loop {
        let stamp = config::modified();
        if !cfg_loaded || stamp != cfg_stamp {
            match config::load() {
                Ok(new) => {
                    if !cfg_loaded || new.hotkeys != cfg.hotkeys {
                        hotkeys.apply(&new.hotkeys);
                    }
                    cfg = new;
                    cfg_error = None;
                }
                Err(e) => {
                    if !cfg_loaded {
                        hotkeys.apply(&cfg.hotkeys);
                    }
                    cfg_error = Some(format!("Settings error: {e}"));
                }
            }
            cfg_loaded = true;
            cfg_stamp = stamp;
        }

        if cfg.check_updates {
            updater::check(false);
        }
        let track = reader.poll();
        app_id = track.as_ref().map(|t| t.app_id.clone()).unwrap_or(app_id);
        let video = track
            .as_ref()
            .filter(|_| cfg.youtube_lookup)
            .and_then(|t| videos.get(t));
        let lines = track
            .as_ref()
            .filter(|_| cfg.lyrics_lookup)
            .and_then(|t| lyric_lookup.get(t));
        let lyric_source = track
            .as_ref()
            .filter(|_| cfg.lyrics_lookup)
            .and_then(|t| lyric_lookup.source(t));
        if let Ok(mut input) = sync.input.lock() {
            // Lyrics written by ear are already timed to this audio.
            let needs_sync = lyric_source != Some("written by ear");
            input.enabled = cfg.auto_sync.enabled && cfg.lyrics_lookup;
            input.generate = cfg.auto_sync.generate && cfg.lyrics_lookup;
            input.model = cfg.auto_sync.model.clone();
            input.track = track.clone();
            input.lines = lines.clone().filter(|_| needs_sync);
            input.missing = track.as_ref().is_some_and(|t| lyric_lookup.missing(t));
        }
        let level = track.as_ref().and_then(|t| volume::get(&t.app_id));
        // Repeat: players such as browsers ignore the system repeat setting, so
        // jump back to the start just before the track would end.
        if let Some(t) = track.as_ref().filter(|t| looping && t.playing && t.duration > 3.0) {
            if t.live_position() >= t.duration - 1.2 {
                reader.run(&Command::Seek(0.0));
            }
        }
        let current = track.clone();
        let current_lines = lines.clone();
        let discord = presence.update(track.as_ref(), video.as_ref(), &cfg);
        if let Ok(mut s) = shared.lock() {
            s.track = track;
            s.thumb = reader.thumb();
            s.lyrics = lines;
            s.volume = level;
            s.looping = looping;
            s.autosync = sync.status.lock().map(|t| t.clone()).unwrap_or_default();
            s.lyric_source = lyric_source.unwrap_or("").to_string();
            s.overlay = cfg.lyrics_overlay.clone();
            s.discord = cfg_error.clone().unwrap_or(discord);
        }
        ctx.request_repaint();

        let mut run = |cmd: Command| match cmd {
            Command::Volume(level) => volume::set(&app_id, level),
            Command::ToggleLoop => looping = !looping,
            Command::ToggleWindow => {
                if let Ok(mut s) = shared.lock() {
                    s.hidden = !s.hidden;
                    if s.hidden {
                        let _ = std::fs::write(hidden_flag(), "1");
                    } else {
                        let _ = std::fs::remove_file(hidden_flag());
                    }
                }
                ctx.request_repaint();
            }
            Command::LyricsTap => {
                if let (Some(track), Some(lines)) = (&current, &current_lines) {
                    tap_sync(&mut offsets, &mut sync_map, track, lines);
                }
            }
            Command::LyricsNudge(delta) => {
                if let Some(track) = &current {
                    offsets.nudge(track, delta);
                }
            }
            other => reader.run(&other),
        };
        match commands.recv_timeout(POLL_EVERY) {
            Ok(cmd) => {
                let volume_only =
                    matches!(cmd, Command::Volume(_) | Command::LyricsNudge(_) | Command::LyricsTap);
                run(cmd);
                while let Ok(more) = commands.try_recv() {
                    run(more);
                }
                if !volume_only {
                    // Give the player a moment to apply it before re-reading.
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// "This line starts now": pins the lyric line nearest to where the lyrics
/// currently are to this moment, for the part of the song around it.
fn tap_sync(
    offsets: &mut offsets::Offsets,
    sync_map: &mut syncmap::SyncMap,
    track: &Track,
    lines: &[lyrics::Line],
) {
    // People press a little after they hear the line begin.
    const REACTION_SECS: f64 = 0.15;
    let position = track.live_position() - REACTION_SECS;
    let manual = offsets.get(track);
    let shown_at = position + manual + sync_map.offset_at(track, position);
    let nearest = lines
        .iter()
        .filter(|l| !l.text.trim().is_empty())
        .min_by(|a, b| (a.time - shown_at).abs().total_cmp(&(b.time - shown_at).abs()));
    if let Some(line) = nearest {
        sync_map.add(
            track,
            syncmap::Part {
                from: position - 8.0,
                to: position + 8.0,
                offset: line.time - position - manual,
                manual: true,
            },
        );
    }
}

struct Art {
    id: u64,
    image: egui::TextureHandle,
    blur: egui::TextureHandle,
    accent: Color32,
}

struct App {
    shared: Arc<Mutex<Shared>>,
    commands: Sender<Command>,
    hotkey_status: hotkeys::Status,
    art: Option<Art>,
    theme: usize,
    lyrics_mode: LyricsMode,
    visuals_light: Option<bool>,
    on_top: bool,
    /// Seek-bar value while dragging, and briefly after release so the knob
    /// doesn't jump back before the player reports the new position.
    seek: Option<(f64, Instant)>,
    dragging_seek: bool,
    /// Same idea for the volume slider.
    volume_hold: Option<(f32, Instant)>,
    /// The on-screen lyrics bar, which runs as a separate process.
    overlay: Option<std::process::Child>,
    /// Per-song lyric timing corrections.
    offsets: offsets::Offsets,
    /// Shifts measured by automatic sync, per part of each song; added to the manual one.
    sync_map: syncmap::SyncMap,
    /// Whether repeat is on (mirrors the worker's state).
    looping: bool,
    /// The settings page, while it is open.
    settings: Option<settings::Settings>,
    /// The menu of large tiles is showing instead of the controls.
    menu_open: bool,
    /// Hidden with the Show/Hide hotkey (see `Shared::hidden`).
    hidden: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.style_mut(|s| {
            s.interaction.selectable_labels = false;
        });

        let stored = |key: &str| cc.storage.and_then(|s| s.get_string(key));
        let theme = stored("theme")
            .and_then(|name| THEMES.iter().position(|t| t.name == name))
            .unwrap_or(0);
        let lyrics_mode = match stored("lyrics").as_deref() {
            Some("off") => LyricsMode::Off,
            Some("overlay") => LyricsMode::Overlay,
            _ => LyricsMode::Window,
        };

        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = mpsc::channel();
        // A hidden state left over from the last run does not carry over.
        let _ = std::fs::remove_file(hidden_flag());
        let hotkeys = hotkeys::Hotkeys::spawn(tx.clone());
        let hotkey_status = hotkeys.status.clone();
        let (worker_shared, ctx) = (shared.clone(), cc.egui_ctx.clone());
        std::thread::spawn(move || worker(worker_shared, rx, hotkeys, ctx));

        Self {
            shared,
            commands: tx,
            hotkey_status,
            art: None,
            theme,
            lyrics_mode,
            visuals_light: None,
            on_top: true,
            seek: None,
            dragging_seek: false,
            volume_hold: None,
            overlay: None,
            offsets: offsets::Offsets::default(),
            sync_map: syncmap::SyncMap::default(),
            looping: false,
            settings: None,
            menu_open: false,
            hidden: false,
        }
    }

    /// Shows the settings page in its own normal window while it is open.
    fn settings_window(&mut self, ctx: &egui::Context, track: Option<&Track>) {
        let Some(mut page) = self.settings.take() else {
            return;
        };
        let themes: Vec<&'static str> = THEMES.iter().map(|t| t.name).collect();
        let hotkey_status = self.hotkey_status.lock().map(|l| l.clone()).unwrap_or_default();
        let builder = egui::ViewportBuilder::default()
            .with_title("Puirkle Media Controller - Settings")
            .with_icon(app_icon())
            .with_inner_size([480.0, 700.0])
            .with_min_inner_size([400.0, 320.0]);
        let (theme, lyrics_mode, offsets) = (&mut self.theme, &mut self.lyrics_mode, &mut self.offsets);
        let sync_map = &mut self.sync_map;
        let (sync_status, lyric_source) = self
            .shared
            .lock()
            .map(|s| (s.autosync.clone(), s.lyric_source.clone()))
            .unwrap_or_default();

        let closed = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("settings"),
            builder,
            |ctx, _class| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        page.ui(
                            ui,
                            theme,
                            &themes,
                            lyrics_mode,
                            offsets,
                            sync_map,
                            &sync_status,
                            &lyric_source,
                            track,
                            &hotkey_status,
                        );
                    });
                });
                ctx.input(|i| i.viewport().close_requested())
            },
        );
        page.flush(closed);
        if page.has_pending() {
            ctx.request_repaint();
        }
        if !closed {
            self.settings = Some(page);
        }
    }

    /// Runs the lyrics bar process while lyrics are set to "on screen".
    fn sync_overlay(&mut self) {
        let wanted = self.lyrics_mode == LyricsMode::Overlay;
        if let Some(child) = &mut self.overlay {
            let exited = !matches!(child.try_wait(), Ok(None));
            if exited || !wanted {
                let _ = child.kill();
                let _ = child.wait();
                self.overlay = None;
            }
        }
        if wanted && self.overlay.is_none() {
            // The bar exits by itself when this pipe closes, i.e. when we exit.
            self.overlay = std::env::current_exe().ok().and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--lyrics-overlay")
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    .ok()
            });
        }
    }

    fn send(&self, cmd: Command) {
        let _ = self.commands.send(cmd);
    }

    fn sync_art(&mut self, ctx: &egui::Context, thumb: Option<Thumb>) {
        let Some(t) = thumb else {
            self.art = None;
            return;
        };
        if self.art.as_ref().map(|a| a.id) == Some(t.id) {
            return;
        }
        let linear = egui::TextureOptions::LINEAR;
        let image = egui::ColorImage::from_rgba_unmultiplied(t.size, &t.rgba);
        let blur = egui::ColorImage::from_rgba_unmultiplied(t.blur_size, &t.blur);
        self.art = Some(Art {
            id: t.id,
            image: ctx.load_texture("artwork", image, linear),
            blur: ctx.load_texture("artwork-blur", blur, linear),
            accent: rgb(t.accent[0], t.accent[1], t.accent[2]),
        });
    }

    fn current_theme(&self) -> Theme {
        let mut theme = THEMES[self.theme % THEMES.len()];
        if theme.artwork {
            if let Some(art) = &self.art {
                theme.accent = art.accent;
            }
        }
        theme
    }

    fn background(&self, ui: &egui::Ui, rect: Rect, theme: &Theme) {
        let radius = (rect.height() / 2.0).min(14.0);
        let painter = ui.painter();
        painter.rect_filled(rect, radius, theme.bg);
        if let (true, Some(art)) = (theme.artwork, &self.art) {
            // Show the horizontal band of the square artwork that matches the
            // window's shape, then darken it so text stays readable.
            let band = (rect.height() / rect.width().max(1.0)).min(1.0) / 2.0;
            let uv = Rect::from_min_max(pos2(0.0, 0.5 - band), pos2(1.0, 0.5 + band));
            egui::Image::new(&art.blur)
                .uv(uv)
                .corner_radius(radius)
                .paint_at(ui, rect);
            painter.rect_filled(rect, radius, Color32::from_black_alpha(140));
        }
        if theme.bg.a() < 255 {
            // Glass: a soft light edge along the top, like a pane catching light.
            let y = rect.top() + 1.5;
            painter.line_segment(
                [pos2(rect.left() + radius, y), pos2(rect.right() - radius, y)],
                egui::Stroke::new(1.0_f32, Color32::from_white_alpha(70)),
            );
        }
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0_f32, theme.border),
            egui::StrokeKind::Inside,
        );
    }

    fn artwork(&self, ui: &egui::Ui, rect: Rect, theme: &Theme, s: f32) {
        let radius = 10.0 * s;
        match &self.art {
            Some(art) => {
                egui::Image::new(&art.image)
                    .corner_radius(radius)
                    .paint_at(ui, rect);
            }
            None => {
                ui.painter()
                    .rect_filled(rect, radius, theme.text.gamma_multiply(0.08));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "♪",
                    FontId::proportional(rect.height() * 0.4),
                    theme.sub,
                );
            }
        }
    }

    /// Menu and close buttons, added right to left. Everything else lives in
    /// the menu, which has room for clear labels.
    fn window_buttons(&mut self, ui: &mut egui::Ui, theme: &Theme, size: f32) {
        let ctx = ui.ctx().clone();
        ui.spacing_mut().item_spacing.x = 2.0;
        if glyph_button(ui, "✖", size, theme.sub, theme, "Close").clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let color = if self.menu_open { theme.accent } else { theme.text.gamma_multiply(0.85) };
        let tip = "Menu: floating player, lyrics, theme, always on top, settings\n(or right-click anywhere)";
        let response = menu_button(ui, size, color, theme, tip);
        if updater::available().is_some() {
            let corner = response.rect.right_top() + vec2(-4.0, 4.0);
            ui.painter().circle_filled(corner, 3.5, rgb(255, 120, 90));
        }
        if response.clicked() {
            self.menu_open = !self.menu_open;
        }
    }

    fn toggle_settings(&mut self) {
        self.settings = match self.settings.take() {
            Some(mut open) => {
                open.flush(true);
                None
            }
            None => Some(settings::Settings::open()),
        };
    }

    fn toggle_on_top(&mut self, ctx: &egui::Context) {
        self.on_top = !self.on_top;
        let level = if self.on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
    }

    /// The menu: the whole window turns into a grid of large labelled tiles,
    /// so every option is easy to read and hit even when the window is small.
    fn quick_panel(&mut self, ui: &mut egui::Ui, rect: Rect, theme: &Theme) {
        #[derive(Clone, Copy)]
        enum Act {
            Player,
            Lyrics,
            Theme,
            OnTop,
            Settings,
            Update,
            Back,
        }
        struct Tile {
            act: Act,
            icon: &'static str,
            label: &'static str,
            sub: String,
            active: bool,
            tip: &'static str,
        }

        let ctx = ui.ctx().clone();
        let player_key = self
            .hotkey_status
            .lock()
            .ok()
            .and_then(|lines| {
                lines
                    .iter()
                    .find_map(|l| l.strip_prefix("Floating player: ").map(str::to_string))
            })
            .unwrap_or_else(|| "Open or hide".to_string());
        let lyrics = match self.lyrics_mode {
            LyricsMode::Off => "Off",
            LyricsMode::Window => "In window",
            LyricsMode::Overlay => "On screen",
        };
        let update = match updater::status() {
            updater::Status::Available(release) => Some(format!("Get v{}", release.version)),
            updater::Status::Downloading { done, .. } => Some(format!("Downloading {:.0}%", done * 100.0)),
            updater::Status::Installing => Some("Installing…".to_string()),
            _ => None,
        };
        let mut tiles = vec![
            Tile {
                act: Act::Player,
                icon: "📺",
                label: "Player",
                sub: player_key,
                active: false,
                tip: "Floating always-on-top player for YouTube or any website",
            },
            Tile {
                act: Act::Lyrics,
                icon: "🎤",
                label: "Lyrics",
                sub: lyrics.to_string(),
                active: self.lyrics_mode != LyricsMode::Off,
                tip: "Click to switch: off, in this window, on screen",
            },
            Tile {
                act: Act::Theme,
                icon: "🎨",
                label: "Theme",
                sub: theme.name.to_string(),
                active: false,
                tip: "Click for the next theme",
            },
            Tile {
                act: Act::OnTop,
                icon: "📌",
                label: "On top",
                sub: if self.on_top { "On" } else { "Off" }.to_string(),
                active: self.on_top,
                tip: "Keep this window above other windows",
            },
            Tile {
                act: Act::Settings,
                icon: "⚙",
                label: "Settings",
                sub: "All options".to_string(),
                active: self.settings.is_some(),
                tip: "Hotkeys, lyrics bar, Discord, automatic lyric sync",
            },
            Tile {
                act: Act::Back,
                icon: "←",
                label: "Back",
                sub: String::new(),
                active: false,
                tip: "Back to the controls (Esc)",
            },
        ];
        if let Some(sub) = update {
            tiles.insert(
                tiles.len() - 1,
                Tile {
                    act: Act::Update,
                    icon: "⬆",
                    label: "Update",
                    sub,
                    active: true,
                    tip: "A new version is ready: download and install it (the app restarts)",
                },
            );
        }

        // A solid backdrop: tiles must stay readable over any desktop, even
        // with the see-through Glass theme.
        let radius = (rect.height() / 2.0).min(14.0);
        let backdrop = if theme.light { rgb(246, 246, 250) } else { rgb(22, 23, 29) };
        ui.painter().rect_filled(rect, radius, backdrop.gamma_multiply(0.94));

        // Widest name at font size 10, to know when words fit beside an icon.
        let label_w10 = tiles
            .iter()
            .map(|t| {
                ui.fonts(|f| {
                    f.layout_no_wrap(t.label.to_string(), FontId::proportional(10.0), theme.text)
                        .size()
                        .x
                })
            })
            .fold(0.0_f32, f32::max);

        #[derive(Clone, Copy, PartialEq)]
        enum Look {
            Beside,
            Stacked,
            IconOnly,
        }
        let pad = (rect.height() * 0.06).clamp(4.0, 10.0);
        let inner = rect.shrink(pad);
        let gap = (pad * 0.7).max(3.0);
        let count = tiles.len();
        let icon_size = |h: f32| (h * 0.42).clamp(12.0, 22.0);
        let label_size = |h: f32| (h * 0.27).clamp(10.5, 15.0);
        let grid = |rows: usize| {
            let cols = count.div_ceil(rows);
            let w = (inner.width() - gap * (cols - 1) as f32) / cols as f32;
            let h = (inner.height() - gap * (rows - 1) as f32) / rows as f32;
            let words = label_w10 * label_size(h) / 10.0;
            let look = if w >= icon_size(h) * 1.6 + 14.0 + words {
                Look::Beside
            } else if h >= 54.0 && w >= words + 8.0 {
                Look::Stacked
            } else {
                Look::IconOnly
            };
            (cols, w, h, look)
        };
        // Prefer a comfortable wide tile shape, and strongly prefer layouts
        // that leave room for the words.
        let score = |rows: usize| {
            let (_, w, h, look) = grid(rows);
            ((w / h) / 1.9).ln().abs() + if look == Look::IconOnly { 1.0 } else { 0.0 }
        };
        let rows = (1..=count)
            .filter(|&rows| {
                let (_, w, h, _) = grid(rows);
                w >= 36.0 && h >= 20.0
            })
            .min_by(|&a, &b| score(a).total_cmp(&score(b)))
            .unwrap_or(1);
        let (cols, tile_w, tile_h, look) = grid(rows);
        let (icon_px, label_px) = (icon_size(tile_h), label_size(tile_h));
        let sub_px = label_px * 0.82;

        let mut chosen = None;
        for (index, tile) in tiles.iter().enumerate() {
            let (row, col) = (index / cols, index % cols);
            let area = Rect::from_min_size(
                pos2(
                    inner.left() + col as f32 * (tile_w + gap),
                    inner.top() + row as f32 * (tile_h + gap),
                ),
                vec2(tile_w, tile_h),
            );
            let response = ui.interact(area, ui.id().with(("menu-tile", index)), Sense::click());
            let hovered = response.hovered();
            let painter = ui.painter().with_clip_rect(area);
            let fill = if tile.active {
                theme.accent.gamma_multiply(if hovered { 0.5 } else { 0.36 })
            } else {
                theme.text.gamma_multiply(if hovered { 0.18 } else { 0.09 })
            };
            painter.rect_filled(area, 9.0_f32.min(tile_h / 3.0), fill);

            let sub_color = if tile.active { theme.text.gamma_multiply(0.85) } else { theme.sub };
            let center = area.center();
            match look {
                Look::Beside => {
                    let icon_x = area.left() + 6.0 + icon_px * 0.8;
                    painter.text(pos2(icon_x, center.y), Align2::CENTER_CENTER, tile.icon, FontId::proportional(icon_px), theme.text);
                    let text_x = icon_x + icon_px * 0.8 + 8.0;
                    if tile.sub.is_empty() || tile_h < 44.0 {
                        painter.text(pos2(text_x, center.y), Align2::LEFT_CENTER, tile.label, FontId::proportional(label_px), theme.text);
                    } else {
                        painter.text(pos2(text_x, center.y + 1.0), Align2::LEFT_BOTTOM, tile.label, FontId::proportional(label_px), theme.text);
                        painter.text(pos2(text_x, center.y + 2.0), Align2::LEFT_TOP, &tile.sub, FontId::proportional(sub_px), sub_color);
                    }
                }
                Look::Stacked => {
                    painter.text(pos2(center.x, area.top() + tile_h * 0.34), Align2::CENTER_CENTER, tile.icon, FontId::proportional(icon_px), theme.text);
                    painter.text(pos2(center.x, area.top() + tile_h * 0.68), Align2::CENTER_CENTER, tile.label, FontId::proportional(label_px), theme.text);
                    if !tile.sub.is_empty() && tile_h >= 72.0 {
                        painter.text(pos2(center.x, area.top() + tile_h * 0.86), Align2::CENTER_CENTER, &tile.sub, FontId::proportional(sub_px), sub_color);
                    }
                }
                Look::IconOnly => {
                    painter.text(center, Align2::CENTER_CENTER, tile.icon, FontId::proportional(icon_px), theme.text);
                }
            }

            let tip = if tile.sub.is_empty() {
                format!("{}\n{}", tile.label, tile.tip)
            } else {
                format!("{}: {}\n{}", tile.label, tile.sub, tile.tip)
            };
            if response.on_hover_text(tip).clicked() {
                chosen = Some(tile.act);
            }
        }

        match chosen {
            Some(Act::Player) => {
                player::toggle();
                self.menu_open = false;
            }
            Some(Act::Lyrics) => self.lyrics_mode = self.lyrics_mode.next(),
            Some(Act::Theme) => self.theme = (self.theme + 1) % THEMES.len(),
            Some(Act::OnTop) => self.toggle_on_top(&ctx),
            Some(Act::Settings) => {
                self.toggle_settings();
                self.menu_open = false;
            }
            Some(Act::Update) => updater::install(),
            Some(Act::Back) => self.menu_open = false,
            None => {}
        }
    }

    fn transport_buttons(&mut self, ui: &mut egui::Ui, track: Option<&Track>, theme: &Theme, side: f32, main: f32) {
        let enabled = track.is_some();
        let playing = track.is_some_and(|t| t.playing);
        if transport(ui, Icon::Previous, side, theme, false, enabled, "Previous") {
            self.send(Command::Previous);
        }
        let (icon, tip) = if playing { (Icon::Pause, "Pause") } else { (Icon::Play, "Play") };
        if transport(ui, icon, main, theme, true, enabled, tip) {
            self.send(Command::TogglePlay);
        }
        if transport(ui, Icon::Next, side, theme, false, enabled, "Next") {
            self.send(Command::Next);
        }
        let (color, tip) = if self.looping {
            (theme.accent, "Repeat this track: on")
        } else {
            (theme.sub, "Repeat this track: off")
        };
        if glyph_button(ui, "🔁", side * 0.62, color, theme, tip).clicked() {
            self.send(Command::ToggleLoop);
        }
    }

    fn controls_row(
        &mut self,
        ui: &mut egui::Ui,
        track: Option<&Track>,
        volume: Option<Volume>,
        theme: &Theme,
        s: f32,
    ) {
        ui.spacing_mut().item_spacing.x = 8.0 * s;
        self.transport_buttons(ui, track, theme, 26.0 * s, 34.0 * s);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let width = (92.0 * s).min(ui.available_width() - 8.0 * s);
            if width >= 48.0 * s {
                let (rect, _) = ui.allocate_exact_size(vec2(width, 18.0 * s), Sense::hover());
                self.volume_control(ui, rect, volume, theme, s);
            }
        });
    }

    /// Speaker icon plus a slider; drag, click or scroll over it to change volume.
    fn volume_control(&mut self, ui: &mut egui::Ui, rect: Rect, volume: Option<Volume>, theme: &Theme, s: f32) {
        let Some(volume) = volume else { return };
        if self.volume_hold.is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(1)) {
            self.volume_hold = None;
        }
        let level = self.volume_hold.map(|(l, _)| l).unwrap_or(volume.level);

        let icon_width = 16.0 * s;
        let glyph = if level <= 0.005 { "🔇" } else if level < 0.5 { "🔉" } else { "🔊" };
        ui.painter().text(
            pos2(rect.left() + icon_width / 2.0, rect.center().y),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(12.0 * s),
            theme.sub,
        );
        let bar = Rect::from_min_max(pos2(rect.left() + icon_width + 4.0 * s, rect.top()), rect.max);
        let (response, picked) = slim_bar(ui, bar, "volume", level, theme, s, true);

        let mut target = picked;
        if response.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll != 0.0 {
                target = Some((level + scroll.signum() * 0.05).clamp(0.0, 1.0));
            }
        }
        if let Some(new_level) = target {
            self.volume_hold = Some((new_level, Instant::now()));
            self.send(Command::Volume(new_level));
        }
        let scope = if volume.per_app { "this app" } else { "system" };
        response.on_hover_text(format!("Volume {:.0}% ({scope})", level * 100.0));
    }

    fn progress_row(&mut self, ui: &mut egui::Ui, row: Rect, track: &Track, theme: &Theme, s: f32) {
        if self.seek.is_some_and(|(_, at)| !self.dragging_seek && at.elapsed() > Duration::from_secs(1)) {
            self.seek = None;
        }
        let has_timeline = track.duration > 0.0;
        let pos = self.seek.map(|(p, _)| p).unwrap_or_else(|| track.live_position());
        let font = FontId::proportional(11.0 * s);
        let painter = ui.painter().clone();

        let left = painter.text(row.left_center(), Align2::LEFT_CENTER, clock(pos), font.clone(), theme.sub);
        let end = if has_timeline { clock(track.duration) } else { "LIVE".to_string() };
        let right = painter.text(row.right_center(), Align2::RIGHT_CENTER, end, font, theme.sub);

        let gap = 8.0 * s;
        let bar = Rect::from_min_max(
            pos2(left.right() + gap, row.top()),
            pos2((right.left() - gap).max(left.right() + gap + 10.0), row.bottom()),
        );
        let fraction = if has_timeline { (pos / track.duration) as f32 } else { 0.0 };
        let (response, picked) = slim_bar(ui, bar, "seek", fraction, theme, s, has_timeline);
        if let Some(fraction) = picked {
            self.seek = Some((fraction as f64 * track.duration, Instant::now()));
            self.dragging_seek = response.dragged();
        }
        if has_timeline && (response.drag_stopped() || response.clicked()) {
            self.dragging_seek = false;
            if let Some((target, _)) = self.seek {
                self.seek = Some((target, Instant::now()));
                self.send(Command::Seek(target));
            }
        }
    }

    /// Single-row layout for a very short window: no artwork, everything in a line.
    /// Parts drop out as the window gets narrower, least important first.
    fn compact(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        track: Option<&Track>,
        lyric: Option<&lyrics::Line>,
        volume: Option<Volume>,
        theme: &Theme,
    ) {
        let s = (rect.height() / 44.0).clamp(0.8, 1.6);
        let inner = rect.shrink2(vec2(8.0 * s, 1.0));
        let width = inner.width();
        let seek_inline = width >= 620.0 && track.is_some();

        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("compact")
                .max_rect(inner)
                .layout(Layout::right_to_left(Align::Center)),
        );
        let ui = &mut row;
        self.window_buttons(ui, theme, 13.0 * s.min(1.3));
        ui.spacing_mut().item_spacing.x = 8.0 * s;
        if width >= 440.0 && volume.is_some() {
            let (area, _) = ui.allocate_exact_size(vec2(84.0 * s, 16.0 * s), Sense::hover());
            self.volume_control(ui, area, volume, theme, s);
        }
        if let (true, Some(t)) = (seek_inline, track) {
            let seek_width = (width * 0.3).clamp(160.0, 340.0);
            let (area, _) = ui.allocate_exact_size(vec2(seek_width, 16.0 * s), Sense::hover());
            self.progress_row(ui, area, t, theme, s * 0.95);
        }

        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0 * s;
            self.transport_buttons(ui, track, theme, 22.0 * s, 28.0 * s);
            ui.add_space(6.0 * s);

            let (title, extra, extra_color) = match (track, lyric) {
                (Some(t), Some(line)) if !line.text.trim().is_empty() => {
                    (t.title.clone(), format!("♪ {}", line.text.trim()), theme.accent)
                }
                (Some(t), _) if t.artist.trim().is_empty() => (t.title.clone(), t.app_name(), theme.sub),
                (Some(t), _) => (t.title.clone(), t.artist.clone(), theme.sub),
                (None, _) => ("Nothing playing".to_string(), String::new(), theme.sub),
            };
            let mut job = egui::text::LayoutJob::default();
            let format = |size: f32, color: Color32| egui::TextFormat {
                font_id: FontId::proportional(size),
                color,
                ..Default::default()
            };
            job.append(&title, 0.0, format(14.0 * s, theme.text));
            if !extra.is_empty() {
                job.append(&extra, 10.0 * s, format(12.5 * s, extra_color));
            }
            ui.add(egui::Label::new(job).truncate());
        });

        // Without room for a seek bar, show progress as a hairline on the bottom edge.
        if let Some(t) = track.filter(|t| !seek_inline && t.duration > 0.0) {
            let fraction = (t.live_position() / t.duration).clamp(0.0, 1.0) as f32;
            let inset = (rect.height() / 2.0).min(14.0);
            let line = Rect::from_min_max(
                pos2(rect.left() + inset, rect.bottom() - 3.5),
                pos2(rect.right() - inset, rect.bottom() - 1.5),
            );
            let painter = ui.painter();
            painter.rect_filled(line, 1.0, theme.text.gamma_multiply(0.16));
            let done = Rect::from_min_max(line.min, pos2(line.left() + line.width() * fraction, line.bottom()));
            painter.rect_filled(done, 1.0, theme.accent);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(mut child) = self.overlay.take() {
            let _ = child.kill();
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("theme", THEMES[self.theme % THEMES.len()].name.to_string());
        let lyrics = match self.lyrics_mode {
            LyricsMode::Off => "off",
            LyricsMode::Window => "window",
            LyricsMode::Overlay => "overlay",
        };
        storage.set_string("lyrics", lyrics.to_string());
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        capture::refresh(capture::Role::Controller);
        hotkeys::pump();
        // Hidden with the hotkey (macOS and Linux): draw nothing and let clicks
        // through, so the window keeps running and can come back.
        let hidden = self.shared.lock().map(|s| s.hidden).unwrap_or(false);
        if hidden != self.hidden {
            self.hidden = hidden;
            ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(hidden));
        }
        if hidden {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |_| {});
            self.sync_overlay();
            ctx.request_repaint_after(Duration::from_millis(300));
            return;
        }
        let (track, thumb, lines, volume, overlay_cfg, discord) = match self.shared.lock() {
            Ok(s) => (
                s.track.clone(),
                s.thumb.clone(),
                s.lyrics.clone(),
                s.volume,
                s.overlay.clone(),
                s.discord.clone(),
            ),
            Err(_) => (None, None, None, None, config::Overlay::default(), String::new()),
        };
        self.looping = self.shared.lock().map(|s| s.looping).unwrap_or(false);
        self.sync_art(ctx, thumb);
        let theme = self.current_theme();
        if self.visuals_light != Some(theme.light) {
            self.visuals_light = Some(theme.light);
            ctx.set_visuals(if theme.light { egui::Visuals::light() } else { egui::Visuals::dark() });
        }

        // Current lyric line and the next one, when lyrics were found.
        let lyric: Option<(Option<lyrics::Line>, Option<lyrics::Line>)> = match (&track, &lines) {
            (Some(t), Some(lines)) if self.lyrics_mode != LyricsMode::Off => {
                let position = t.live_position();
                let offset = self.offsets.get(t) + self.sync_map.offset_at(t, position);
                let (now, next) = lyrics::current(lines, t.live_position() + offset);
                Some((now.cloned(), next.cloned()))
            }
            _ => None,
        };
        let lyric_now = lyric.as_ref().and_then(|(now, _)| now.as_ref());
        let in_window = self.lyrics_mode == LyricsMode::Window;

        let on_edge = resize_from_edges(ctx);

        if updater::status() == updater::Status::Installing {
            if let Some(mut open) = self.settings.take() {
                open.flush(true);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.menu_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.menu_open = false;
        }

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            let rect = ui.max_rect();
            self.background(ui, rect, &theme);

            // Whole background drags the window; widgets drawn later win clicks.
            let background = ui.interact(rect, ui.id().with("drag"), Sense::click_and_drag());
            if background.drag_started() && !on_edge {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            // Right-click anywhere also opens (or closes) the menu.
            if background.secondary_clicked() {
                self.menu_open = !self.menu_open;
            }
            if self.menu_open {
                self.quick_panel(ui, rect, &theme);
                return;
            }

            if rect.height() < COMPACT_BELOW {
                let line = lyric_now.filter(|_| in_window);
                self.compact(ui, rect, track.as_ref(), line, volume, &theme);
                return;
            }

            let s = (rect.height() / BASE_HEIGHT).clamp(0.6, 2.6);
            let pad = 12.0 * s.min(1.5);
            let inner = rect.shrink(pad);
            let art_side = inner.height().min(inner.width() * 0.42);
            let art_rect = Rect::from_min_size(
                pos2(inner.left(), inner.center().y - art_side / 2.0),
                vec2(art_side, art_side),
            );
            self.artwork(ui, art_rect, &theme, s);
            let content = Rect::from_min_max(pos2(art_rect.right() + pad, inner.top()), inner.max);

            // Rows are placed by hand so they spread evenly at any window size.
            #[derive(Clone, Copy, PartialEq)]
            enum Row {
                Title,
                Subtitle,
                Lyric,
                Controls,
                Progress,
                Status,
            }
            let mut rows = vec![(Row::Title, 22.0 * s), (Row::Subtitle, 16.0 * s)];
            if lyric.is_some() && in_window {
                rows.push((Row::Lyric, 18.0 * s));
            }
            rows.push((Row::Controls, 34.0 * s));
            if track.is_some() {
                rows.push((Row::Progress, 16.0 * s));
            }
            let used: f32 = rows.iter().map(|(_, h)| h).sum();
            if used + 14.0 * s + 2.0 * rows.len() as f32 <= content.height() {
                rows.push((Row::Status, 14.0 * s));
            }
            let used: f32 = rows.iter().map(|(_, h)| h).sum();
            let gaps = (rows.len() - 1).max(1) as f32;
            let gap = ((content.height() - used) / gaps).clamp(0.0, 12.0 * s);
            let mut y = content.center().y - (used + gap * gaps) / 2.0;

            for (index, (row, height)) in rows.iter().copied().enumerate() {
                let row_rect = Rect::from_min_size(pos2(content.left(), y), vec2(content.width(), height));
                y += height + gap;
                let layout = if row == Row::Title {
                    Layout::right_to_left(Align::Center)
                } else {
                    Layout::left_to_right(Align::Center)
                };
                let mut row_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(index)
                        .max_rect(row_rect)
                        .layout(layout),
                );
                let ui = &mut row_ui;
                match row {
                    Row::Title => {
                        let title = match &track {
                            Some(t) if !t.title.trim().is_empty() => t.title.clone(),
                            Some(_) => "Unknown title".to_string(),
                            None => "Nothing playing".to_string(),
                        };
                        self.window_buttons(ui, &theme, 14.0 * s.min(1.4));
                        ui.add_space(4.0);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title).size(16.0 * s).strong().color(theme.text),
                                )
                                .truncate(),
                            );
                        });
                    }
                    Row::Subtitle => {
                        let text = match &track {
                            Some(t) if t.artist.trim().is_empty() => t.app_name(),
                            Some(t) => format!("{}  ·  {}", t.artist, t.app_name()),
                            None => "Play something in any app".to_string(),
                        };
                        ui.add(
                            egui::Label::new(RichText::new(text).size(12.5 * s).color(theme.sub))
                                .truncate(),
                        );
                    }
                    Row::Lyric => {
                        let hover_row = ui.ctx().pointer_hover_pos().is_some_and(|p| row_rect.contains(p));
                        let line = lyric_now.map(|l| l.text.trim()).unwrap_or("");
                        let mut job = egui::text::LayoutJob::default();
                        let format = |size: f32, color: Color32| egui::TextFormat {
                            font_id: FontId::proportional(size),
                            color,
                            ..Default::default()
                        };
                        job.append(if line.is_empty() { "♪" } else { line }, 0.0, format(13.5 * s, theme.accent));
                        if let Some(reading) = lyric_now.and_then(|l| l.romaji.as_deref()).filter(|_| overlay_cfg.romaji) {
                            job.append(reading, 10.0 * s, format(11.5 * s, theme.sub));
                        }
                        // Timing correction for this song on the right: later / reset / earlier.
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 1.0;
                            if let Some(t) = &track {
                                let size = 11.0 * s.min(1.4);
                                let offset = self.offsets.get(t);
                                if hover_row && glyph_button(ui, "●", size * 0.8, theme.accent, &theme, "This line starts now: press exactly when a line begins").clicked() {
                                    self.send(Command::LyricsTap);
                                }
                                if hover_row && glyph_button(ui, "+", size, theme.sub, &theme, "Lyrics earlier (0.25 s)").clicked() {
                                    self.offsets.nudge(t, offsets::STEP);
                                }
                                if offset != 0.0 {
                                    let label = RichText::new(format!("{offset:+.2}s")).size(10.0 * s).color(theme.sub);
                                    let reset = ui
                                        .add(egui::Label::new(label).sense(Sense::click()))
                                        .on_hover_text("Lyric timing for this song. Click to reset.");
                                    if reset.clicked() {
                                        self.offsets.reset(t);
                                    }
                                }
                                if hover_row && glyph_button(ui, "−", size, theme.sub, &theme, "Lyrics later (0.25 s)").clicked() {
                                    self.offsets.nudge(t, -offsets::STEP);
                                }
                                ui.add_space(4.0);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(job).truncate());
                            });
                        });
                    }
                    Row::Controls => self.controls_row(ui, track.as_ref(), volume, &theme, s),
                    Row::Progress => {
                        if let Some(t) = &track {
                            self.progress_row(ui, row_rect, t, &theme, s);
                        }
                    }
                    Row::Status => {
                        let synced = discord == "Discord: synced";
                        let color = if synced { rgb(96, 200, 132) } else { theme.sub };
                        let (dot, _) = ui.allocate_exact_size(vec2(7.0 * s, height), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.0 * s, color);
                        ui.add(
                            egui::Label::new(RichText::new(&discord).size(10.5 * s).color(theme.sub))
                                .truncate(),
                        );
                    }
                }
            }
        });

        self.sync_overlay();
        self.settings_window(ctx, track.as_ref());

        // Keep the clock, progress bar and lyrics moving while something plays.
        let playing = track.as_ref().is_some_and(|t| t.playing);
        ctx.request_repaint_after(Duration::from_millis(if playing { 200 } else { 1000 }));
    }
}

/// The window has no title bar or frame, so start a native resize when the
/// pointer presses within a few pixels of an edge. Returns true on an edge.
fn resize_from_edges(ctx: &egui::Context) -> bool {
    let rect = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return false;
    };
    // A thinner grab zone on short windows, so the row's buttons stay clickable.
    let margin = RESIZE_MARGIN.min(rect.height() / 8.0);
    let left = pos.x <= rect.left() + margin;
    let right = pos.x >= rect.right() - margin;
    let top = pos.y <= rect.top() + margin;
    let bottom = pos.y >= rect.bottom() - margin;

    use egui::{CursorIcon as Cursor, ResizeDirection as Dir};
    let (direction, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (Dir::NorthWest, Cursor::ResizeNwSe),
        (_, true, _, true) => (Dir::SouthEast, Cursor::ResizeNwSe),
        (true, _, _, true) => (Dir::SouthWest, Cursor::ResizeNeSw),
        (_, true, true, _) => (Dir::NorthEast, Cursor::ResizeNeSw),
        (true, _, _, _) => (Dir::West, Cursor::ResizeHorizontal),
        (_, true, _, _) => (Dir::East, Cursor::ResizeHorizontal),
        (_, _, true, _) => (Dir::North, Cursor::ResizeVertical),
        (_, _, _, true) => (Dir::South, Cursor::ResizeVertical),
        _ => return false,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
    }
    true
}

/// Thin rounded slider used for seeking and volume. Returns the response and,
/// while the pointer is pressing on it, the fraction (0..=1) under the pointer.
fn slim_bar(
    ui: &mut egui::Ui,
    rect: Rect,
    id: &str,
    fraction: f32,
    theme: &Theme,
    s: f32,
    enabled: bool,
) -> (egui::Response, Option<f32>) {
    let sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
    let response = ui.interact(rect, ui.id().with(id), sense);
    let mut picked = None;
    if enabled && (response.dragged() || response.clicked() || response.drag_started()) {
        if let Some(pointer) = response.interact_pointer_pos() {
            picked = Some(((pointer.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
        }
    }

    let active = enabled && (response.hovered() || response.dragged());
    let thickness = if active { 5.0 } else { 3.5 } * s;
    let groove = Rect::from_center_size(rect.center(), vec2(rect.width(), thickness));
    let painter = ui.painter();
    painter.rect_filled(groove, thickness / 2.0, theme.text.gamma_multiply(0.18));
    if enabled {
        let x = groove.left() + groove.width() * picked.unwrap_or(fraction).clamp(0.0, 1.0);
        let filled = Rect::from_min_max(groove.min, pos2(x, groove.bottom()));
        painter.rect_filled(filled, thickness / 2.0, theme.accent);
        if active {
            painter.circle_filled(pos2(x, groove.center().y), 5.5 * s, theme.accent);
        }
    }
    (response, picked)
}

/// Small flat icon button for the title row; highlights on hover.
fn glyph_button(
    ui: &mut egui::Ui,
    glyph: &str,
    size: f32,
    color: Color32,
    theme: &Theme,
    tip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size + 9.0), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 6.0, theme.text.gamma_multiply(0.14));
    }
    let color = if response.hovered() { theme.text } else { color };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(size),
        color,
    );
    response.on_hover_text(tip)
}

/// Three-line menu button, drawn by hand so it looks the same in every font.
fn menu_button(ui: &mut egui::Ui, size: f32, color: Color32, theme: &Theme, tip: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size + 9.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 6.0, theme.text.gamma_multiply(0.14));
    }
    let color = if response.hovered() { theme.text } else { color };
    let (width, spacing, center) = (size * 0.82, size * 0.3, rect.center());
    let stroke = egui::Stroke::new((size * 0.13).max(1.5), color);
    for step in [-1.0, 0.0, 1.0] {
        let y = center.y + step * spacing;
        ui.painter()
            .line_segment([pos2(center.x - width / 2.0, y), pos2(center.x + width / 2.0, y)], stroke);
    }
    response.on_hover_text(tip)
}

#[derive(Clone, Copy)]
enum Icon {
    Previous,
    Play,
    Pause,
    Next,
}

/// Round transport button with a vector-drawn icon. Returns true when clicked.
fn transport(
    ui: &mut egui::Ui,
    icon: Icon,
    size: f32,
    theme: &Theme,
    primary: bool,
    enabled: bool,
    tip: &str,
) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size), sense);
    let painter = ui.painter();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let fade = if enabled { 1.0 } else { 0.35 };

    let color = if primary {
        let radius = size / 2.0 * if pressed { 0.92 } else if hovered { 1.06 } else { 1.0 };
        painter.circle_filled(rect.center(), radius, theme.accent.gamma_multiply(fade));
        theme.on_accent
    } else {
        if hovered {
            painter.circle_filled(rect.center(), size / 2.0, theme.text.gamma_multiply(0.14));
        }
        theme.text.gamma_multiply(if hovered { 1.0 } else { 0.85 } * fade)
    };

    let side = size * if primary { 0.36 } else { 0.42 };
    let r = Rect::from_center_size(rect.center(), egui::Vec2::splat(side));
    let (l, t, rt, b, cy, w) = (r.left(), r.top(), r.right(), r.bottom(), r.center().y, r.width());
    let triangle = |a: egui::Pos2, b: egui::Pos2, c: egui::Pos2| {
        painter.add(egui::Shape::convex_polygon(vec![a, b, c], color, egui::Stroke::NONE));
    };
    let bar = |x0: f32, x1: f32| {
        painter.rect_filled(Rect::from_min_max(pos2(x0, t), pos2(x1, b)), 1.0, color);
    };
    match icon {
        Icon::Play => {
            let shift = w * 0.12; // optical centring of the triangle
            triangle(pos2(l + shift, t), pos2(rt + shift, cy), pos2(l + shift, b));
        }
        Icon::Pause => {
            bar(l + w * 0.06, l + w * 0.38);
            bar(rt - w * 0.38, rt - w * 0.06);
        }
        Icon::Next => {
            triangle(pos2(l, t), pos2(l + w * 0.74, cy), pos2(l, b));
            bar(rt - w * 0.2, rt);
        }
        Icon::Previous => {
            triangle(pos2(rt, t), pos2(rt - w * 0.74, cy), pos2(rt, b));
            bar(l, l + w * 0.2);
        }
    }
    let clicked = response.clicked();
    response.on_hover_text(tip);
    clicked
}

/// Parses "#RRGGBB" (with or without the #).
pub(crate) fn parse_color(text: &str) -> Option<Color32> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(rgb(channel(0)?, channel(2)?, channel(4)?))
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// egui's built-in font has no Thai/CJK glyphs, which titles and lyrics often
/// use, so add the Windows system fonts as fallbacks.
pub(crate) fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for path in sys::font_files() {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if fonts.font_data.contains_key(&name) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            fonts.font_data.insert(name.clone(), Arc::new(egui::FontData::from_owned(bytes)));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push(name.clone());
            }
        }
    }
    ctx.set_fonts(fonts);
}
