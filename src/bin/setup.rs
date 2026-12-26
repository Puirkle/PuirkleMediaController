#![cfg_attr(windows, windows_subsystem = "windows")]
//! The installer for Puirkle Media Controller, with a real setup window.
//!
//! It carries the app inside itself (embedded at build time) and installs it
//! for the current user, with no administrator rights: pick a folder and
//! options, watch the progress, then launch. It adds Start menu / Desktop
//! shortcuts and an "Add or Remove Programs" entry, and the same program run
//! with `--uninstall` shows a matching window that removes everything again.

#[cfg(not(windows))]
fn main() {
    eprintln!("The installer is for Windows. On macOS and Linux, run the app from its download.");
}

#[cfg(windows)]
fn main() -> eframe::Result {
    installer::main()
}

#[cfg(windows)]
mod installer {
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, FontFamily, FontId, Layout, Rect, RichText, Sense, Stroke};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, SHGetKnownFolderPath, FOLDERID_Desktop, FOLDERID_Programs, FOS_FORCEFILESYSTEM,
    FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

const APP_NAME: &str = "Puirkle Media Controller";
const EXE_NAME: &str = "PuirkleMediaController.exe";
const FOLDER_NAME: &str = "PuirkleMediaController";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\PuirkleMediaController";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const WINDOW_TITLE: &str = "Puirkle Media Controller Setup";
/// Child programs (reg, powershell, taskkill, cmd) must not flash a console.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The whole app, baked into this installer at build time.
const APP_BYTES: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/target/release/puirkle-media-controller.exe"));
const LOGO: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/logo/kit/logo-256.png"));

const BG: Color32 = Color32::from_rgb(22, 23, 29);
const HEADER: Color32 = Color32::from_rgb(31, 33, 43);
const PANEL: Color32 = Color32::from_rgb(34, 36, 45);
const TEXT: Color32 = Color32::from_rgb(238, 239, 244);
const SUB: Color32 = Color32::from_rgb(150, 153, 168);
const ACCENT: Color32 = Color32::from_rgb(124, 140, 255);
const GOOD: Color32 = Color32::from_rgb(72, 196, 128);
const DANGER: Color32 = Color32::from_rgb(229, 72, 77);

pub fn main() -> eframe::Result {
    let uninstall = std::env::args().any(|a| a == "--uninstall");
    let auto = !uninstall && std::env::args().any(|a| a == "--update");
    let icon = image::load_from_memory(LOGO)
        .map(|img| {
            let rgba = img.to_rgba8();
            egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
        })
        .unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([580.0, 420.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(Arc::new(icon)),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(WINDOW_TITLE, options, Box::new(move |cc| Ok(Box::new(Setup::new(cc, uninstall, auto)))))
}

// ---------------------------------------------------------------- state ----

#[derive(Clone, PartialEq)]
enum Page {
    Welcome,
    Working,
    InUse,
    Done,
    Failed(String),
}

enum Outcome {
    Done,
    InUse,
    Failed(String),
}

#[derive(Default)]
struct Progress {
    fraction: f32,
    step: String,
    outcome: Option<Outcome>,
}

type Shared = Arc<Mutex<Progress>>;

#[derive(Clone)]
struct Options {
    dir: PathBuf,
    desktop: bool,
    start_menu: bool,
    autostart: bool,
}

struct Setup {
    uninstall: bool,
    /// Started by the app's updater: no questions, restart the app when done.
    auto: bool,
    started: bool,
    finished_at: Option<std::time::Instant>,
    page: Page,
    dir: String,
    /// An earlier install was found (so this is an update).
    existing: bool,
    desktop: bool,
    start_menu: bool,
    autostart: bool,
    launch: bool,
    remove_data: bool,
    data_size: u64,
    progress: Shared,
    logo: egui::TextureHandle,
}

impl Setup {
    fn new(cc: &eframe::CreationContext<'_>, uninstall: bool, auto: bool) -> Self {
        style(&cc.egui_ctx);
        let logo = image::load_from_memory(LOGO)
            .map(|img| {
                let img = img.to_rgba8();
                egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
            })
            .unwrap_or_default();
        let logo = cc.egui_ctx.load_texture("logo", logo, egui::TextureOptions::LINEAR);

        let installed = installed_dir();
        let dir = if uninstall {
            // The uninstaller lives in the install folder.
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .or(installed.clone())
                .unwrap_or_else(default_dir)
        } else {
            installed.clone().unwrap_or_else(default_dir)
        };
        let links = shortcut_paths();
        let had = |i: usize| links.get(i).is_some_and(|p| p.exists());
        let existing = installed.is_some();
        Self {
            uninstall,
            auto,
            started: false,
            finished_at: None,
            page: Page::Welcome,
            dir: dir.display().to_string(),
            existing,
            // An update keeps the shortcuts the user has (or removed).
            desktop: !existing || had(1),
            start_menu: !existing || had(0),
            autostart: autostart_enabled(),
            launch: true,
            remove_data: false,
            data_size: folder_size(&data_dir()),
            progress: Shared::default(),
            logo,
        }
    }

    fn options(&self) -> Options {
        Options {
            dir: PathBuf::from(self.dir.trim()),
            desktop: self.desktop,
            start_menu: self.start_menu,
            autostart: self.autostart,
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        *self.progress.lock().unwrap() = Progress::default();
        self.page = Page::Working;
        let (progress, ctx, opts, remove_data) = (self.progress.clone(), ctx.clone(), self.options(), self.remove_data);
        if self.uninstall {
            std::thread::spawn(move || run_uninstall(&opts.dir, remove_data, &progress, &ctx));
        } else {
            std::thread::spawn(move || run_install(&opts, &progress, &ctx));
        }
    }
}

// ------------------------------------------------------------------- UI ----

fn style(ctx: &egui::Context) {
    let fonts_dir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into()).join("Fonts");
    let mut fonts = egui::FontDefinitions::default();
    for (name, file, family) in [
        ("segoe", "segoeui.ttf", FontFamily::Proportional),
        ("segoe-bold", "segoeuib.ttf", FontFamily::Name("bold".into())),
    ] {
        if let Ok(bytes) = fs::read(fonts_dir.join(file)) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(family).or_default().insert(0, name.into());
        }
    }
    // Fall back to the normal font if the bold one is missing.
    let normal = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.entry(FontFamily::Name("bold".into())).or_default().extend(normal);
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.extreme_bg_color = Color32::from_rgb(16, 17, 22);
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.6);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.hyperlink_color = ACCENT;
    for w in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active] {
        w.corner_radius = egui::CornerRadius::same(7);
    }
    visuals.widgets.inactive.bg_fill = PANEL;
    visuals.widgets.inactive.weak_bg_fill = PANEL;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(46, 49, 61);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(46, 49, 61);
    ctx.set_visuals(visuals);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 10.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.icon_width = 18.0;
        s.spacing.icon_spacing = 8.0;
        s.interaction.selectable_labels = false;
        for (text_style, size) in [
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 14.0),
            (egui::TextStyle::Small, 12.0),
        ] {
            s.text_styles.insert(text_style, FontId::proportional(size));
        }
    });
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// A large rounded button; `primary` fills it with the accent colour.
fn action(ui: &mut egui::Ui, text: &str, fill: Option<Color32>, enabled: bool) -> bool {
    let label = RichText::new(text).size(14.5).color(if fill.is_some() { Color32::WHITE } else { TEXT });
    let mut button = egui::Button::new(label).min_size(vec2(108.0, 36.0)).corner_radius(9);
    button = match fill {
        Some(color) => button.fill(color),
        None => button.fill(PANEL).stroke(Stroke::new(1.0_f32, Color32::from_rgb(56, 59, 72))),
    };
    ui.add_enabled(enabled, button).clicked()
}

/// A round badge with a tick (success) or a cross (failure).
fn badge(ui: &mut egui::Ui, ok: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
    let painter = ui.painter();
    let c = rect.center();
    painter.circle_filled(c, 28.0, if ok { GOOD } else { DANGER }.gamma_multiply(0.18));
    painter.circle_filled(c, 21.0, if ok { GOOD } else { DANGER });
    let stroke = Stroke::new(3.5_f32, Color32::WHITE);
    if ok {
        painter.line_segment([c + vec2(-9.0, 0.5), c + vec2(-2.5, 7.0)], stroke);
        painter.line_segment([c + vec2(-2.5, 7.0), c + vec2(10.0, -7.0)], stroke);
    } else {
        painter.line_segment([c + vec2(-7.0, -7.0), c + vec2(7.0, 7.0)], stroke);
        painter.line_segment([c + vec2(7.0, -7.0), c + vec2(-7.0, 7.0)], stroke);
    }
}

fn progress_bar(ui: &mut egui::Ui, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, PANEL);
    let done = Rect::from_min_size(rect.min, vec2((rect.width() * fraction.clamp(0.0, 1.0)).max(10.0), rect.height()));
    painter.rect_filled(done, 5.0, ACCENT);
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.auto && !self.started {
            self.started = true;
            kill_app();
            self.start(ctx);
        }
        // Pick up the worker's result.
        if self.page == Page::Working {
            let outcome = self.progress.lock().unwrap().outcome.take();
            if let Some(outcome) = outcome {
                self.page = match outcome {
                    Outcome::Done => Page::Done,
                    Outcome::InUse if self.auto => {
                        kill_app();
                        self.start(ctx);
                        Page::Working
                    }
                    Outcome::InUse => Page::InUse,
                    Outcome::Failed(why) => Page::Failed(why),
                };
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        let subtitle = if self.uninstall {
            format!("Uninstall  ·  version {VERSION}")
        } else if self.existing {
            format!("Update  ·  version {VERSION}")
        } else {
            format!("Setup  ·  version {VERSION}")
        };
        egui::TopBottomPanel::top("header")
            .exact_height(96.0)
            .frame(egui::Frame::NONE.fill(HEADER))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter();
                painter.rect_filled(
                    Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.max),
                    0.0,
                    ACCENT.gamma_multiply(0.8),
                );
                let logo = Rect::from_center_size(pos2(rect.left() + 58.0, rect.center().y), vec2(60.0, 60.0));
                egui::Image::new(&self.logo).corner_radius(14).paint_at(ui, logo);
                let x = logo.right() + 18.0;
                painter.text(pos2(x, rect.center().y - 2.0), Align2::LEFT_BOTTOM, APP_NAME, bold(21.0), TEXT);
                painter.text(pos2(x, rect.center().y + 4.0), Align2::LEFT_TOP, subtitle, FontId::proportional(13.5), SUB);
            });

        let mut close = false;
        egui::TopBottomPanel::bottom("footer")
            .exact_height(64.0)
            .frame(egui::Frame::NONE.fill(BG).inner_margin(egui::Margin::symmetric(24, 0)))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                ui.painter().line_segment(
                    [pos2(rect.left() - 24.0, rect.top()), pos2(rect.right() + 24.0, rect.top())],
                    Stroke::new(1.0_f32, Color32::from_rgb(40, 42, 52)),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match self.page.clone() {
                        Page::Welcome => {
                            let (label, color) = if self.uninstall {
                                ("Uninstall", DANGER)
                            } else if self.existing {
                                ("Update", ACCENT)
                            } else {
                                ("Install", ACCENT)
                            };
                            let ready = !self.dir.trim().is_empty();
                            if action(ui, label, Some(color), ready) {
                                self.start(ctx);
                            }
                            if action(ui, "Cancel", None, true) {
                                close = true;
                            }
                        }
                        Page::Working => {
                            action(ui, "Please wait…", None, false);
                        }
                        Page::InUse => {
                            if action(ui, "Close it and continue", Some(ACCENT), true) {
                                kill_app();
                                self.start(ctx);
                            }
                            if action(ui, "Cancel", None, true) {
                                close = true;
                            }
                        }
                        Page::Done => {
                            if action(ui, "Finish", Some(ACCENT), true) {
                                if !self.uninstall && self.launch {
                                    let dir = self.options().dir;
                                    let _ = Command::new(dir.join(EXE_NAME)).current_dir(&dir).spawn();
                                }
                                close = true;
                            }
                        }
                        Page::Failed(_) => {
                            if action(ui, "Back", Some(ACCENT), true) {
                                self.page = Page::Welcome;
                            }
                            if action(ui, "Close", None, true) {
                                close = true;
                            }
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG).inner_margin(egui::Margin::symmetric(28, 22)))
            .show(ctx, |ui| match self.page.clone() {
                Page::Welcome if self.uninstall => self.uninstall_page(ui),
                Page::Welcome => self.welcome_page(ui),
                Page::Working => {
                    let (fraction, step) = {
                        let p = self.progress.lock().unwrap();
                        (p.fraction, p.step.clone())
                    };
                    ui.add_space(18.0);
                    let title = if self.uninstall { "Removing…" } else { "Installing…" };
                    ui.label(RichText::new(title).font(bold(18.0)).color(TEXT));
                    ui.add_space(6.0);
                    ui.label(RichText::new(step).color(SUB));
                    ui.add_space(14.0);
                    progress_bar(ui, fraction);
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{:.0}%", fraction * 100.0)).size(12.5).color(SUB));
                }
                Page::InUse => {
                    ui.add_space(10.0);
                    ui.label(RichText::new(format!("{APP_NAME} is running")).font(bold(18.0)).color(TEXT));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("It has to be closed before its files can be replaced. Close it now and continue? Anything playing keeps playing.")
                            .color(SUB),
                    );
                }
                Page::Done => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        badge(ui, true);
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            ui.add_space(6.0);
                            let (title, line) = if self.uninstall {
                                (format!("{APP_NAME} was removed"), "Thanks for trying it.".to_string())
                            } else {
                                (
                                    format!("{APP_NAME} is ready"),
                                    "Find it in the Start menu or on your Desktop.".to_string(),
                                )
                            };
                            ui.label(RichText::new(title).font(bold(18.0)).color(TEXT));
                            ui.label(RichText::new(line).color(SUB));
                        });
                    });
                    if !self.uninstall {
                        ui.add_space(22.0);
                        ui.checkbox(&mut self.launch, format!("Launch {APP_NAME} now"));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Tip: open its menu with the ☰ button or a right-click. Ctrl+Alt+P opens the floating player.")
                                .size(12.5)
                                .color(SUB),
                        );
                    }
                }
                Page::Failed(why) => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        badge(ui, false);
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            ui.add_space(6.0);
                            let title = if self.uninstall { "Could not finish removing" } else { "Could not finish installing" };
                            ui.label(RichText::new(title).font(bold(18.0)).color(TEXT));
                            ui.label(RichText::new(why).color(SUB));
                        });
                    });
                }
            });

        // An automatic update restarts the app by itself a moment after finishing.
        if self.auto && self.page == Page::Done {
            let at = *self.finished_at.get_or_insert_with(std::time::Instant::now);
            if at.elapsed() >= Duration::from_millis(1200) {
                let dir = self.options().dir;
                let _ = Command::new(dir.join(EXE_NAME)).current_dir(&dir).spawn();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if close {
            if self.uninstall && self.page == Page::Done {
                remove_install_folder_later(&self.options().dir);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl Setup {
    fn welcome_page(&mut self, ui: &mut egui::Ui) {
        let intro = if self.existing {
            "An earlier version is installed. It will be updated in place; your settings, lyric timings and sign-ins are kept."
        } else {
            "Installs for your Windows account only, so no administrator rights are needed. You can remove it any time from Add or Remove Programs."
        };
        ui.label(RichText::new(intro).color(SUB));
        ui.add_space(6.0);

        ui.label(RichText::new("Install folder").font(bold(14.0)).color(TEXT));
        ui.horizontal(|ui| {
            let browse_width = 96.0;
            let edit = egui::TextEdit::singleline(&mut self.dir)
                .desired_width(ui.available_width() - browse_width - 8.0)
                .font(FontId::proportional(13.5))
                .margin(vec2(10.0, 8.0));
            ui.add_enabled(!self.existing, edit);
            let browse = egui::Button::new("Browse…").min_size(vec2(browse_width, 34.0)).corner_radius(8);
            if ui.add_enabled(!self.existing, browse).clicked() {
                if let Some(folder) = pick_folder() {
                    let folder = if folder.file_name().is_some_and(|n| n.eq_ignore_ascii_case(FOLDER_NAME)) {
                        folder
                    } else {
                        folder.join(FOLDER_NAME)
                    };
                    self.dir = folder.display().to_string();
                }
            }
        });
        ui.label(
            RichText::new(format!("Space needed: about {} MB", APP_BYTES.len() * 2 / 1_048_576 + 1))
                .size(12.5)
                .color(SUB),
        );
        ui.add_space(4.0);
        ui.checkbox(&mut self.start_menu, "Add to the Start menu");
        ui.checkbox(&mut self.desktop, "Create a Desktop shortcut");
        ui.checkbox(&mut self.autostart, "Start automatically when I sign in to Windows");
    }

    fn uninstall_page(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(format!("Remove {APP_NAME}?")).font(bold(18.0)).color(TEXT));
        ui.add_space(2.0);
        ui.label(
            RichText::new("This removes the program, its shortcuts, its start-with-Windows setting and its entry in Add or Remove Programs.")
                .color(SUB),
        );
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(Color32::from_rgb(28, 30, 38))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(44, 47, 58)))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let size = if self.data_size > 0 {
                    format!(" ({})", human_size(self.data_size))
                } else {
                    String::new()
                };
                ui.checkbox(&mut self.remove_data, format!("Also delete my settings and downloaded data{size}"));
                ui.label(
                    RichText::new("Settings, lyric timings, player sign-ins and speech models. Leave this off to keep them for a later reinstall.")
                        .size(12.5)
                        .color(SUB),
                );
            });
    }
}

// ------------------------------------------------------------- the work ----

fn run_install(opts: &Options, progress: &Shared, ctx: &egui::Context) {
    let set = |fraction: f32, step: &str| {
        let mut p = progress.lock().unwrap();
        p.fraction = fraction;
        p.step = step.to_string();
        drop(p);
        ctx.request_repaint();
    };
    let finish = |outcome: Outcome| {
        progress.lock().unwrap().outcome = Some(outcome);
        ctx.request_repaint();
    };
    let pause = || std::thread::sleep(Duration::from_millis(140));

    set(0.03, "Preparing the install folder…");
    if let Err(error) = fs::create_dir_all(&opts.dir) {
        finish(Outcome::Failed(explain(&error, &opts.dir)));
        return;
    }
    pause();

    let exe = opts.dir.join(EXE_NAME);
    let mut file = match fs::File::create(&exe) {
        Ok(file) => file,
        Err(error) if matches!(error.raw_os_error(), Some(32)) || (error.raw_os_error() == Some(5) && app_running()) => {
            finish(Outcome::InUse);
            return;
        }
        Err(error) => {
            finish(Outcome::Failed(explain(&error, &opts.dir)));
            return;
        }
    };
    let chunks = APP_BYTES.chunks(256 * 1024);
    let count = chunks.len().max(1) as f32;
    for (index, chunk) in chunks.enumerate() {
        if let Err(error) = file.write_all(chunk) {
            finish(Outcome::Failed(explain(&error, &opts.dir)));
            return;
        }
        set(0.06 + 0.64 * (index + 1) as f32 / count, &format!("Copying {APP_NAME}…"));
        std::thread::sleep(Duration::from_millis(12));
    }
    drop(file);

    set(0.74, "Adding the uninstaller…");
    let uninstaller = opts.dir.join("uninstall.exe");
    if let Ok(me) = std::env::current_exe() {
        if !same_file(&me, &uninstaller) {
            let _ = fs::copy(&me, &uninstaller);
        }
    }
    pause();

    set(0.82, "Creating shortcuts…");
    let mut links = Vec::new();
    if opts.start_menu {
        links.extend(known_folder(&FOLDERID_Programs));
    }
    if opts.desktop {
        links.extend(known_folder(&FOLDERID_Desktop));
    }
    remove_shortcuts(); // old ones, e.g. a Desktop shortcut the user now turned off
    make_shortcuts(&links, &exe, &opts.dir);
    pause();

    set(0.92, "Registering with Windows…");
    register(&exe, &uninstaller, &opts.dir);
    if opts.autostart {
        reg(&["add", RUN_KEY, "/v", FOLDER_NAME, "/t", "REG_SZ", "/d", &format!("\"{}\"", exe.display()), "/f"]);
    } else {
        reg(&["delete", RUN_KEY, "/v", FOLDER_NAME, "/f"]);
    }
    pause();

    set(1.0, "Done");
    finish(Outcome::Done);
}

fn run_uninstall(dir: &Path, remove_data: bool, progress: &Shared, ctx: &egui::Context) {
    let set = |fraction: f32, step: &str| {
        let mut p = progress.lock().unwrap();
        p.fraction = fraction;
        p.step = step.to_string();
        drop(p);
        ctx.request_repaint();
    };
    let pause = || std::thread::sleep(Duration::from_millis(180));

    set(0.1, &format!("Closing {APP_NAME}…"));
    kill_app();
    pause();

    set(0.3, "Removing shortcuts…");
    remove_shortcuts();
    pause();

    set(0.5, "Removing it from Windows…");
    reg(&["delete", UNINSTALL_KEY, "/f"]);
    reg(&["delete", RUN_KEY, "/v", FOLDER_NAME, "/f"]);
    pause();

    set(0.7, "Removing the program…");
    let exe = dir.join(EXE_NAME);
    for _ in 0..10 {
        if fs::remove_file(&exe).is_ok() || !exe.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    if remove_data {
        set(0.85, "Removing your settings and data…");
        let _ = fs::remove_dir_all(data_dir());
        pause();
    }

    set(1.0, "Done");
    progress.lock().unwrap().outcome = Some(if exe.exists() {
        Outcome::Failed(format!("{} could not be deleted. Restart Windows and run the uninstaller again.", exe.display()))
    } else {
        Outcome::Done
    });
    ctx.request_repaint();
}

// -------------------------------------------------------------- helpers ----

fn hidden(program: &str) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

fn reg(args: &[&str]) {
    let _ = hidden("reg").args(args).output();
}

fn default_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    Path::new(&base).join("Programs").join(FOLDER_NAME)
}

fn data_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    Path::new(&base).join(FOLDER_NAME)
}

/// Where an earlier install lives, from its Add or Remove Programs entry.
fn installed_dir() -> Option<PathBuf> {
    let out = hidden("reg").args(["query", UNINSTALL_KEY, "/v", "InstallLocation"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("InstallLocation"))?;
    let value = line.split("REG_SZ").nth(1)?.trim();
    let dir = PathBuf::from(value);
    dir.join(EXE_NAME).exists().then_some(dir)
}

fn autostart_enabled() -> bool {
    hidden("reg")
        .args(["query", RUN_KEY, "/v", FOLDER_NAME])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn app_running() -> bool {
    hidden("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {EXE_NAME}"), "/NH"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(EXE_NAME))
}

fn kill_app() {
    let _ = hidden("taskkill").args(["/IM", EXE_NAME, "/F"]).output();
    std::thread::sleep(Duration::from_millis(500));
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn explain(error: &std::io::Error, dir: &Path) -> String {
    if error.raw_os_error() == Some(5) {
        format!(
            "Windows did not allow writing to {}. Choose a folder inside your user profile, or keep the suggested one.",
            dir.display()
        )
    } else {
        format!("{} ({})", error, dir.display())
    }
}

fn folder_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => folder_size(&e.path()),
            _ => e.metadata().map(|m| m.len()).unwrap_or(0),
        })
        .sum()
}

fn human_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 1.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{} KB", bytes / 1024 + 1)
    }
}

/// A user folder such as Desktop or Start menu Programs (redirected folders included).
fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, HANDLE::default()).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text.map(PathBuf::from)
    }
}

fn shortcut_paths() -> Vec<PathBuf> {
    [known_folder(&FOLDERID_Programs), known_folder(&FOLDERID_Desktop)]
        .into_iter()
        .flatten()
        .map(|folder| folder.join(format!("{APP_NAME}.lnk")))
        .collect()
}

fn remove_shortcuts() {
    for link in shortcut_paths() {
        let _ = fs::remove_file(link);
    }
}

fn make_shortcuts(folders: &[PathBuf], exe: &Path, dir: &Path) {
    if folders.is_empty() {
        return;
    }
    let quote = |p: &Path| p.display().to_string().replace('\'', "''");
    let mut script = String::from("$ws = New-Object -ComObject WScript.Shell\n");
    for folder in folders {
        let link = folder.join(format!("{APP_NAME}.lnk"));
        script.push_str(&format!(
            "$s = $ws.CreateShortcut('{}'); $s.TargetPath = '{}'; $s.WorkingDirectory = '{}'; \
             $s.IconLocation = '{},0'; $s.Description = '{APP_NAME}'; $s.Save()\n",
            quote(&link),
            quote(exe),
            quote(dir),
            quote(exe),
        ));
    }
    let _ = hidden("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output();
}

fn register(exe: &Path, uninstaller: &Path, dir: &Path) {
    reg(&["add", UNINSTALL_KEY, "/f"]);
    let size_kb = (APP_BYTES.len() / 1024).to_string();
    let values: [(&str, &str, String); 9] = [
        ("DisplayName", "REG_SZ", APP_NAME.to_string()),
        ("DisplayVersion", "REG_SZ", VERSION.to_string()),
        ("Publisher", "REG_SZ", "Puirkle".to_string()),
        ("DisplayIcon", "REG_SZ", exe.display().to_string()),
        ("InstallLocation", "REG_SZ", dir.display().to_string()),
        ("UninstallString", "REG_SZ", format!("\"{}\" --uninstall", uninstaller.display())),
        ("EstimatedSize", "REG_DWORD", size_kb),
        ("NoModify", "REG_DWORD", "1".to_string()),
        ("NoRepair", "REG_DWORD", "1".to_string()),
    ];
    for (name, kind, value) in values {
        reg(&["add", UNINSTALL_KEY, "/v", name, "/t", kind, "/d", &value, "/f"]);
    }
}

/// The uninstaller runs from inside the install folder, so it cannot delete
/// itself. A hidden shell does it a moment after this window closes. It only
/// deletes our uninstaller and then the folder if that left it empty, so
/// nothing else a user may have put there is ever removed.
fn remove_install_folder_later(dir: &Path) {
    let uninstaller = dir.join("uninstall.exe");
    let script = format!(
        "ping 127.0.0.1 -n 3 >nul & del /f /q \"{}\" & rmdir \"{}\"",
        uninstaller.display(),
        dir.display()
    );
    let _ = hidden("cmd").args(["/c", &script]).spawn();
}

/// The Windows folder picker, owned by the setup window.
fn pick_folder() -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = dialog.SetTitle(w!("Choose where to install Puirkle Media Controller"));
        let owner = FindWindowW(PCWSTR::null(), w!("Puirkle Media Controller Setup")).unwrap_or(HWND::default());
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text.map(PathBuf::from)
    }
}

}
