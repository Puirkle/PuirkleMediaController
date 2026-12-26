//! The settings page: every option from the config file as a form. Changes are
//! written to the file as you make them, and the running app (and the lyrics
//! bar) pick them up from there, so sliders act in real time.

use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::config::{self, Config};
use crate::media::Track;
use crate::offsets::Offsets;
use crate::LyricsMode;

/// Wait this long after the last change before writing, so dragging a slider
/// doesn't rewrite the file every frame.
const WRITE_DELAY: Duration = Duration::from_millis(80);

pub struct Settings {
    cfg: Config,
    ignore_apps: String,
    dirty: Option<Instant>,
    error: Option<String>,
}

impl Settings {
    pub fn open() -> Self {
        let (cfg, error) = match config::load() {
            Ok(cfg) => (cfg, None),
            Err(e) => (
                Config::default(),
                Some(format!("The settings file could not be read ({e}); showing defaults.")),
            ),
        };
        Self {
            ignore_apps: cfg.ignore_apps.join(", "),
            cfg,
            dirty: None,
            error,
        }
    }

    /// Writes pending changes; `force` skips the short delay (used on close).
    pub fn flush(&mut self, force: bool) {
        if self.dirty.is_some_and(|at| force || at.elapsed() >= WRITE_DELAY) {
            self.dirty = None;
            self.error = config::save(&self.cfg).err();
        }
    }

    pub fn has_pending(&self) -> bool {
        self.dirty.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        theme: &mut usize,
        themes: &[&'static str],
        lyrics_mode: &mut LyricsMode,
        offsets: &mut Offsets,
        sync_map: &mut crate::syncmap::SyncMap,
        sync_status: &str,
        lyric_source: &str,
        track: Option<&Track>,
        hotkey_status: &[String],
    ) {
        let before = self.cfg.clone();
        ui.spacing_mut().item_spacing.y = 7.0;
        if let Some(error) = &self.error {
            ui.colored_label(egui::Color32::from_rgb(230, 120, 100), error);
        }

        section(ui, "Appearance");
        grid(ui, "appearance", |ui| {
            ui.label("Theme");
            egui::ComboBox::from_id_salt("theme")
                .selected_text(themes.get(*theme).copied().unwrap_or(""))
                .show_ui(ui, |ui| {
                    for (index, name) in themes.iter().enumerate() {
                        ui.selectable_value(theme, index, *name);
                    }
                });
            ui.end_row();

            ui.label("Show lyrics");
            egui::ComboBox::from_id_salt("lyrics-mode")
                .selected_text(lyrics_mode.label())
                .show_ui(ui, |ui| {
                    for mode in [LyricsMode::Off, LyricsMode::Window, LyricsMode::Overlay] {
                        ui.selectable_value(lyrics_mode, mode, mode.label());
                    }
                });
            ui.end_row();
        });

        section(ui, "Lyric timing");
        match track {
            Some(t) => {
                ui.label(RichText::new(&t.title).weak());
                let mut offset = offsets.get(t);
                ui.horizontal(|ui| {
                    ui.spacing_mut().slider_width = 240.0;
                    let slider = egui::Slider::new(&mut offset, -10.0..=10.0)
                        .step_by(0.05)
                        .fixed_decimals(2)
                        .suffix(" s");
                    if ui.add(slider).changed() {
                        offsets.set_value(t, offset);
                    }
                    if ui.button("Reset").clicked() {
                        offsets.reset(t);
                    }
                });
                ui.label(
                    RichText::new(
                        "Right = lyrics appear earlier, left = later. Saved for this song only. \
                         To fix one part, press the \"Lyric line starts now\" hotkey (or the dot button \
                         beside the lyric) exactly when a line begins.",
                    )
                        .small()
                        .weak(),
                );
            }
            None => {
                ui.label(RichText::new("Play a song to adjust its lyric timing.").weak());
            }
        }

        section(ui, "Automatic lyric sync (experimental)");
        ui.checkbox(
            &mut self.cfg.auto_sync.enabled,
            "Listen to the song and line the lyrics up automatically",
        );
        ui.checkbox(
            &mut self.cfg.auto_sync.generate,
            "Write lyrics by ear when no source has them (shown from the next play)",
        );
        grid(ui, "auto-sync", |ui| {
            ui.label("Speech model");
            egui::ComboBox::from_id_salt("sync-model")
                .selected_text(match self.cfg.auto_sync.model.as_str() {
                    "base" => "Base (60 MB, faster)",
                    "turbo" => "Large turbo (575 MB, best for Thai)",
                    _ => "Small (190 MB, more accurate)",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.cfg.auto_sync.model, "small".to_string(), "Small (190 MB, more accurate)");
                    ui.selectable_value(&mut self.cfg.auto_sync.model, "base".to_string(), "Base (60 MB, faster)");
                    ui.selectable_value(
                        &mut self.cfg.auto_sync.model,
                        "turbo".to_string(),
                        "Large turbo (575 MB, best for Thai)",
                    );
                });
            ui.end_row();

            ui.label("Status");
            ui.label(if sync_status.is_empty() { "Starting" } else { sync_status });
            ui.end_row();
        });
        if let Some(t) = track {
            let parts = sync_map.parts(t);
            if !parts.is_empty() {
                let (low, high) = parts.iter().fold((f64::MAX, f64::MIN), |(low, high), p| {
                    (low.min(p.offset), high.max(p.offset))
                });
                ui.label(
                    RichText::new(format!(
                        "This song: {} parts checked, shift between {low:+.2} s and {high:+.2} s",
                        parts.len()
                    ))
                    .weak(),
                );
                if ui.button("Clear this song's sync (auto and by hand)").clicked() {
                    sync_map.reset(t);
                }
            }
        }
        ui.label(
            RichText::new(
                "Listens to what the PC is playing in 20 s stretches while a song plays and recognises it on this PC, \
                 so each part of the song gets its own shift. Results are remembered per song. \
                 Your manual timing above is added on top.",
            )
            .small()
            .weak(),
        );

        section(ui, "Lyrics bar (on screen)");
        let bar = &mut self.cfg.lyrics_overlay;
        grid(ui, "bar", |ui| {
            ui.label("Text size");
            ui.add(egui::Slider::new(&mut bar.font_size, 12.0..=90.0).fixed_decimals(0));
            ui.end_row();

            ui.label("Text colour");
            color(ui, &mut bar.text_color);
            ui.end_row();

            ui.label("Romaji line");
            ui.checkbox(&mut bar.romaji, "Show for Japanese songs");
            ui.end_row();

            ui.label("Romaji size");
            ui.add_enabled(bar.romaji, egui::Slider::new(&mut bar.romaji_size, 8.0..=60.0).fixed_decimals(0));
            ui.end_row();

            ui.label("Romaji colour");
            color(ui, &mut bar.romaji_color);
            ui.end_row();

            ui.label("Next line");
            ui.checkbox(&mut bar.next_line, "Show the upcoming line");
            ui.end_row();

            ui.label("Next line size");
            ui.add_enabled(bar.next_line, egui::Slider::new(&mut bar.next_size, 8.0..=60.0).fixed_decimals(0));
            ui.end_row();

            ui.label("Bar width");
            ui.add(egui::Slider::new(&mut bar.width, 300.0..=2600.0).fixed_decimals(0));
            ui.end_row();

            ui.label("Background");
            ui.add(egui::Slider::new(&mut bar.background_opacity, 0.0..=1.0).fixed_decimals(2));
            ui.end_row();

            ui.label("Corner roundness");
            ui.add(egui::Slider::new(&mut bar.corner_radius, 0.0..=60.0).fixed_decimals(0));
            ui.end_row();

            ui.label("Fade-in");
            ui.add(egui::Slider::new(&mut bar.fade_ms, 0.0..=1000.0).fixed_decimals(0).suffix(" ms"));
            ui.end_row();
        });
        ui.label(RichText::new("Drag the bar itself to move it.").small().weak());

        section(ui, "Lookups");
        ui.checkbox(
            &mut self.cfg.lyrics_lookup,
            "Search for synced lyrics (lrclib.net, NetEase, Kugou)",
        );
        if track.is_some() {
            let source = if lyric_source.is_empty() { "none found yet" } else { lyric_source };
            ui.label(RichText::new(format!("This song's lyrics: {source}")).weak());
        }
        ui.checkbox(&mut self.cfg.youtube_lookup, "Find the YouTube video for thumbnail and link");

        section(ui, "Screen sharing");
        ui.label("What viewers see when you share your screen or record it (Discord, OBS…). You always see everything yourself.");
        if !crate::capture::SUPPORTED {
            ui.label(
                RichText::new("Not available on Linux: X11 and Wayland do not let an app hide its windows from screen sharing.")
                    .weak(),
            );
        }
        ui.add_enabled_ui(crate::capture::SUPPORTED, |ui| {
            for (value, label) in crate::capture::MODES {
                ui.radio_value(&mut self.cfg.screen_share, value.to_string(), label);
            }
        });
        ui.label(
            RichText::new(
                "The music is not changed by this. Discord sends sound only from what you share: share your Entire                  Screen with \"Sound\" on, or share the browser or Puirkle Player window that plays the music.",
            )
            .small()
            .weak(),
        );

        section(ui, "Discord");
        grid(ui, "discord", |ui| {
            ui.label("Show on Discord");
            ui.checkbox(&mut self.cfg.discord, "Show what is playing on my Discord profile");
            ui.end_row();

            ui.label("Activity type");
            egui::ComboBox::from_id_salt("activity")
                .selected_text(self.cfg.activity_type.clone())
                .show_ui(ui, |ui| {
                    for kind in ["listening", "watching", "playing"] {
                        ui.selectable_value(&mut self.cfg.activity_type, kind.to_string(), kind);
                    }
                });
            ui.end_row();

            ui.label("While paused");
            ui.checkbox(&mut self.cfg.show_when_paused, "Keep showing the activity");
            ui.end_row();

            ui.label("Ignored apps");
            if ui.text_edit_singleline(&mut self.ignore_apps).changed() {
                self.cfg.ignore_apps = self
                    .ignore_apps
                    .split(',')
                    .map(|app| app.trim().to_string())
                    .filter(|app| !app.is_empty())
                    .collect();
            }
            ui.end_row();

            ui.label("Fallback image");
            ui.text_edit_singleline(&mut self.cfg.large_image);
            ui.end_row();
        });

        section(ui, "Updates");
        ui.horizontal(|ui| {
            ui.label(format!("Version {}", crate::updater::VERSION));
            let status = crate::updater::status();
            let text = match &status {
                crate::updater::Status::Idle => String::new(),
                crate::updater::Status::Checking => "Checking…".into(),
                crate::updater::Status::UpToDate => "You have the latest version.".into(),
                crate::updater::Status::NothingPublished => "No updates published yet.".into(),
                crate::updater::Status::Available(r) => format!("Version {} is available.", r.version),
                crate::updater::Status::Downloading { done, .. } => format!("Downloading… {:.0}%", done * 100.0),
                crate::updater::Status::Installing => "Starting the installer…".into(),
                crate::updater::Status::Failed(why) => format!("Update check failed: {why}"),
            };
            ui.label(RichText::new(text).weak());
        });
        ui.horizontal(|ui| {
            let busy = matches!(
                crate::updater::status(),
                crate::updater::Status::Checking
                    | crate::updater::Status::Downloading { .. }
                    | crate::updater::Status::Installing
            );
            if ui.add_enabled(!busy, egui::Button::new("Check now")).clicked() {
                crate::updater::check(true);
            }
            if crate::updater::available().is_some() && ui.button("Update now").clicked() {
                crate::updater::install();
            }
        });
        ui.checkbox(&mut self.cfg.check_updates, "Check for updates automatically");

        section(ui, "Hotkeys");
        let keys = &mut self.cfg.hotkeys;
        grid(ui, "hotkeys", |ui| {
            for (label, value) in [
                ("Play / Pause", &mut keys.play_pause),
                ("Next", &mut keys.next),
                ("Previous", &mut keys.previous),
                ("Forward 10 s", &mut keys.seek_forward),
                ("Back 10 s", &mut keys.seek_back),
                ("Show / hide window", &mut keys.toggle_window),
                ("Lyrics earlier", &mut keys.lyrics_earlier),
                ("Lyrics later", &mut keys.lyrics_later),
                ("Repeat on / off", &mut keys.toggle_loop),
                ("Lyric line starts now", &mut keys.lyrics_tap),
                ("Floating player", &mut keys.toggle_player),
            ] {
                ui.label(label);
                ui.text_edit_singleline(value);
                ui.end_row();
            }
        });
        ui.label(
            RichText::new("Format: Ctrl+Alt+Space. Keys: A-Z, 0-9, F1-F24, arrows, [ ] , . - =. Empty = off.")
                .small()
                .weak(),
        );
        for line in hotkey_status.iter().filter(|line| line.contains('(')) {
            ui.colored_label(egui::Color32::from_rgb(230, 160, 90), line);
        }

        ui.add_space(10.0);
        if ui.button("Open the settings file").clicked() {
            let _ = std::process::Command::new("notepad.exe")
                .arg(config::config_path())
                .spawn();
        }
        ui.add_space(8.0);

        if self.cfg != before {
            self.dirty = Some(Instant::now());
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(title).strong().size(15.0));
    ui.separator();
}

fn grid(ui: &mut egui::Ui, id: &str, contents: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([16.0, 7.0])
        .show(ui, contents);
}

/// Colour picker bound to a "#RRGGBB" string.
fn color(ui: &mut egui::Ui, hex: &mut String) {
    let current = crate::parse_color(hex).unwrap_or(egui::Color32::WHITE);
    let mut rgb = [current.r(), current.g(), current.b()];
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        *hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
    }
}
