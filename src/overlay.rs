//! The on-screen lyrics bar. It runs as its own process (started by the main
//! window with `--lyrics-overlay`) because per-pixel transparency only works
//! reliably for an app's main window, and the bar needs a see-through
//! background with rounded corners.

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Color32, FontId, Sense};

use crate::config;
use crate::lyrics::{self, Lines};
use crate::media::{MediaReader, Track};

const TITLE: &str = "Puirkle Lyrics";

#[derive(Default)]
struct State {
    track: Option<Track>,
    lines: Option<Lines>,
    /// False while the bar should not be seen (no lyrics, or the controller
    /// is hidden). Windows hides the window itself; elsewhere the bar draws
    /// nothing and lets clicks through.
    shown: bool,
}

pub fn run() -> eframe::Result {
    // The main window holds the other end of our stdin; when it exits (or
    // switches lyrics off) the pipe closes and the bar goes away with it.
    std::thread::spawn(|| {
        let mut buffer = [0u8; 64];
        let mut stdin = std::io::stdin();
        loop {
            if !matches!(stdin.read(&mut buffer), Ok(n) if n > 0) {
                std::process::exit(0);
            }
        }
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_icon(crate::app_icon())
            .with_inner_size([900.0, 110.0])
            .with_min_inner_size([120.0, 24.0])
            // Not maximisable, so dragging it never triggers Windows' snap layouts.
            .with_maximize_button(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(),
        ..Default::default()
    };
    eframe::run_native(TITLE, options, Box::new(|cc| Ok(Box::new(Bar::new(cc)))))
}

/// Follows the playing track and its lyrics, and hides the window while
/// there are no lyrics so an invisible bar never blocks clicks.
fn worker(state: Arc<Mutex<State>>, ctx: egui::Context) {
    let mut reader = MediaReader::new();
    let mut lookup = lyrics::Lookup::new();
    let mut cfg = config::Config::default();
    let mut stamp = None;
    let mut loaded = false;
    let mut visible = true;

    loop {
        let modified = config::modified();
        if !loaded || modified != stamp {
            if let Ok(new) = config::load() {
                cfg = new;
            }
            loaded = true;
            stamp = modified;
        }

        let track = reader.poll();
        let lines = track
            .as_ref()
            .filter(|_| cfg.lyrics_lookup)
            .and_then(|t| lookup.get(t));
        // Follow the controller: when the Show/Hide hotkey hides it, hide the bar too.
        let show = lines.is_some() && !crate::controller_hidden();
        if show != visible {
            visible = show;
            #[cfg(windows)]
            unsafe {
                use windows::core::{w, PCWSTR};
                use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE};
                if let Ok(window) = FindWindowW(PCWSTR::null(), w!("Puirkle Lyrics")) {
                    let _ = ShowWindow(window, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
            }
        }
        if let Ok(mut s) = state.lock() {
            s.track = track;
            s.lines = lines;
            s.shown = show;
        }
        ctx.request_repaint();
        std::thread::sleep(Duration::from_millis(500));
    }
}

struct Bar {
    state: Arc<Mutex<State>>,
    /// Line currently shown and when it appeared (for the fade-in).
    line: (String, Instant),
    size: Option<egui::Vec2>,
    /// False until the bar has been given its default spot once.
    placed: bool,
    /// Per-song lyric timing corrections (shared with the main window).
    offsets: crate::offsets::Offsets,
    sync_map: crate::syncmap::SyncMap,
    /// When the timing was last changed here, to show the new value briefly.
    nudged: Option<Instant>,
    /// Look settings, re-read whenever the config file changes.
    cfg: config::Overlay,
    cfg_stamp: Option<std::time::SystemTime>,
    cfg_loaded: bool,
    /// Whether the bar currently draws itself (see `State::shown`).
    shown: bool,
}

impl Bar {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let state = Arc::new(Mutex::new(State::default()));
        let (worker_state, ctx) = (state.clone(), cc.egui_ctx.clone());
        std::thread::spawn(move || worker(worker_state, ctx));
        Self {
            state,
            line: (String::new(), Instant::now()),
            size: None,
            placed: cc.storage.and_then(|s| s.get_string("placed")).is_some(),
            offsets: crate::offsets::Offsets::default(),
            sync_map: crate::syncmap::SyncMap::default(),
            nudged: None,
            cfg: config::Overlay::default(),
            cfg_stamp: None,
            cfg_loaded: false,
            shown: true,
        }
    }
}

impl eframe::App for Bar {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.placed {
            storage.set_string("placed", "1".to_string());
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::capture::refresh(crate::capture::Role::Lyrics);
        let (track, lines, shown) = match self.state.lock() {
            Ok(s) => (s.track.clone(), s.lines.clone(), s.shown),
            Err(_) => return,
        };
        // Outside Windows the window is never hidden: while it should not be
        // seen it draws nothing and lets clicks pass through.
        if cfg!(not(windows)) {
            if shown != self.shown {
                self.shown = shown;
                ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(!shown));
            }
            if !shown {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |_| {});
                ctx.request_repaint_after(Duration::from_millis(300));
                return;
            }
        }
        // Checking the file's timestamp each frame is cheap and makes the
        // settings page's sliders act on the bar immediately.
        let stamp = config::modified();
        if !self.cfg_loaded || stamp != self.cfg_stamp {
            self.cfg_loaded = true;
            self.cfg_stamp = stamp;
            if let Ok(loaded) = config::load() {
                self.cfg = loaded.lyrics_overlay;
            }
        }
        let cfg = self.cfg.clone();
        let has_romaji = lines.as_ref().is_some_and(|l| l.iter().any(|x| x.romaji.is_some()));
        let (now, next) = match (&track, &lines) {
            (Some(t), Some(lines)) => {
                let offset = self.offsets.get(t) + self.sync_map.offset_at(t, t.live_position());
                let (now, next) = lyrics::current(lines, t.live_position() + offset);
                (now.cloned(), next.cloned())
            }
            _ => (None, None),
        };

        // Size follows the settings: one row per enabled line.
        let main_size = cfg.font_size.clamp(10.0, 120.0);
        let romaji_size = cfg.romaji_size.clamp(8.0, 100.0);
        let next_size = cfg.next_size.clamp(8.0, 100.0);
        let show_romaji = cfg.romaji && has_romaji;
        let pad = main_size * 0.42;
        let mut height = pad * 2.0 + main_size * 1.3;
        if show_romaji {
            height += romaji_size * 1.35;
        }
        if cfg.next_line {
            height += next_size * 1.5;
        }
        let size = vec2(cfg.width.clamp(200.0, 6000.0), height);
        if self.size != Some(size) {
            self.size = Some(size);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
        if !self.placed {
            if let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) {
                self.placed = true;
                let spot = pos2((monitor.x - size.x) / 2.0, monitor.y - size.y - 110.0);
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(spot));
            }
        }

        let text = now.as_ref().map(|l| l.text.trim()).unwrap_or("").to_string();
        if text != self.line.0 {
            self.line = (text.clone(), Instant::now());
        }
        let fade = if cfg.fade_ms <= 0.0 {
            1.0
        } else {
            (self.line.1.elapsed().as_secs_f32() * 1000.0 / cfg.fade_ms).clamp(0.0, 1.0)
        };
        let ease = 1.0 - (1.0 - fade).powi(3);

        let text_color = crate::parse_color(&cfg.text_color).unwrap_or(Color32::WHITE);
        let romaji_color =
            crate::parse_color(&cfg.romaji_color).unwrap_or(Color32::from_rgb(168, 199, 255));
        let background =
            Color32::from_black_alpha((cfg.background_opacity.clamp(0.0, 1.0) * 255.0) as u8);
        let romaji = now.as_ref().and_then(|l| l.romaji.clone()).filter(|_| show_romaji);
        let upcoming = next
            .as_ref()
            .map(|l| l.text.trim().to_string())
            .filter(|t| cfg.next_line && !t.is_empty());

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let area = ui.max_rect();
                let radius = cfg.corner_radius.clamp(0.0, area.height() / 2.0);
                let painter = ui.painter().clone();
                painter.rect_filled(area, radius, background);

                // Drag anywhere to move; double-click opens the settings file.
                let drag = ui.interact(area, ui.id().with("move"), Sense::click_and_drag());
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let _ = std::process::Command::new("notepad.exe")
                        .arg(config::config_path())
                        .spawn();
                }
                // Scroll over the bar to correct this song's lyric timing.
                if let (true, Some(t)) = (drag.hovered(), &track) {
                    let scroll = ui.input(|i| i.raw_scroll_delta.y);
                    if scroll != 0.0 {
                        self.offsets.nudge(t, scroll.signum() as f64 * crate::offsets::STEP);
                        self.nudged = Some(Instant::now());
                    }
                }
                if let (Some(t), Some(_)) = (&track, self.nudged.filter(|at| at.elapsed() < Duration::from_secs(2))) {
                    let offset = self.offsets.get(t);
                    painter.text(
                        area.right_top() + vec2(-pad, pad * 0.6),
                        egui::Align2::RIGHT_TOP,
                        format!("timing {offset:+.2}s"),
                        FontId::proportional(13.0),
                        text_color.gamma_multiply(0.7),
                    );
                }


                // One line of text, shrunk when it is wider than the bar.
                let fit = |text: &str, size: f32, color: Color32| {
                    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(size), color);
                    let room = area.width() - pad * 2.0;
                    if galley.size().x <= room {
                        return galley;
                    }
                    let smaller = (size * room / galley.size().x).max(8.0);
                    painter.layout_no_wrap(text.to_string(), FontId::proportional(smaller), color)
                };
                let centred = |galley: Arc<egui::Galley>, top: f32, row: f32, color: Color32| {
                    let y = top + (row - galley.size().y) / 2.0;
                    painter.galley(pos2(area.center().x - galley.size().x / 2.0, y), galley, color);
                };
                let slide = (1.0 - ease) * main_size * 0.25;
                let mut y = area.top() + pad;

                let (shown, color) = if text.is_empty() {
                    ("♪", text_color.gamma_multiply(0.5))
                } else {
                    (text.as_str(), text_color.gamma_multiply(ease))
                };
                centred(fit(shown, main_size, color), y + slide, main_size * 1.3, color);
                y += main_size * 1.3;

                if show_romaji {
                    if let Some(reading) = &romaji {
                        let color = romaji_color.gamma_multiply(ease);
                        centred(fit(reading, romaji_size, color), y + slide, romaji_size * 1.35, color);
                    }
                    y += romaji_size * 1.35;
                }
                if let Some(upcoming) = &upcoming {
                    let color = text_color.gamma_multiply(0.5);
                    centred(fit(upcoming, next_size, color), y, next_size * 1.5, color);
                }
            });

        if fade < 1.0 {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }
}
