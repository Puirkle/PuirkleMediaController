//! Small helpers whose details differ between Windows, macOS and Linux.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;

/// A command for a helper program (reg, pactl, osascript...). On Windows it
/// starts without flashing a console window.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Opens a web address or file with the system's default app.
pub fn open(target: &str) {
    #[cfg(windows)]
    let _ = command("cmd").args(["/c", "start", "", target]).spawn();
    #[cfg(target_os = "macos")]
    let _ = command("open").arg(target).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = command("xdg-open").arg(target).spawn();
}

/// The folder for settings and data: `%APPDATA%` on Windows,
/// `~/Library/Application Support` on macOS, `$XDG_CONFIG_HOME` (or
/// `~/.config`) on Linux.
pub fn data_root() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    #[cfg(windows)]
    let root = var("APPDATA");
    #[cfg(target_os = "macos")]
    let root = var("HOME").map(|home| home.join("Library").join("Application Support"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let root = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")));
    root.unwrap_or_else(|| PathBuf::from("."))
}

/// Font files to try, in order, so titles and lyrics in Thai, Japanese,
/// Korean and Chinese have glyphs (egui's own font has only Latin).
pub fn font_files() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| "C:\\Windows".into())
            .join("Fonts");
        ["segoeui.ttf", "LeelawUI.ttf", "YuGothM.ttc", "malgun.ttf", "msyh.ttc"]
            .iter()
            .map(|f| dir.join(f))
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        [
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Thonburi.ttc",
            "/System/Library/Fonts/Thonburi.ttc",
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/System/Library/Fonts/PingFang.ttc",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        [
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
            "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSansThai-Regular.ttf",
            "/usr/share/fonts/truetype/tlwg/Loma.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJKjp-Regular.otf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
}
