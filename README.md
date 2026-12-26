# Puirkle Media Controller

A small always-on-top media controller that works with whatever is playing:
YouTube in a browser, Spotify, anything that shows up in the system's media
controls.

- **Controller**: play/pause, next/previous, seek, repeat and volume, in a
  window you can shrink to a single line. Nine themes, including a see-through
  glass one.
- **Lyrics**: finds time-synced lyrics (lrclib.net, NetEase, Kugou, and a
  YouTube video's own subtitles), with romaji for Japanese. Shows them in the
  window or as a floating lyrics bar. Per-song timing correction, and optional
  automatic sync that listens to the song (whisper.cpp).
- **Floating player**: YouTube or any site in a small always-on-top window,
  with a base ad blocker.
- **Discord**: shows what you are listening to or watching, with the video's
  thumbnail and a link.
- **Screen sharing**: choose which of its windows viewers see.
- Global hotkeys, and an updater that installs new versions in one click.

## Download

Get the latest version from
[Releases](https://github.com/Puirkle/PuirkleMediaController/releases):

| System | File |
| --- | --- |
| Windows 10/11 | `PuirkleMediaController-Setup.exe` (installer, updates itself) or `PuirkleMediaController.zip` (portable) |
| macOS 11+ (Apple Silicon and Intel) | `PuirkleMediaController-macos.zip` |
| Linux (x86_64) | `PuirkleMediaController-linux-x86_64.tar.gz` |

The apps are not code-signed, so the system warns the first time:

- **Windows**: SmartScreen → *More info* → *Run anyway*.
- **macOS**: unzip, move the app to Applications, then right-click it →
  *Open* → *Open*. (Or run `xattr -cr "/Applications/Puirkle Media Controller.app"`.)
- **Linux**: unpack and run `./install-linux.sh` to add it to your app menu,
  or start `./puirkle-media-controller` directly. It needs WebKitGTK 4.1 for
  the floating player (`libwebkit2gtk-4.1-0`, installed with most desktops).

### What works where

| Feature | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Controller, lyrics, lyrics bar, Discord | ✓ | ✓ | ✓ |
| Reads what is playing | any app | any app (Now Playing) | apps with MPRIS (browsers, Spotify, VLC…) |
| Volume | per app | system | per app (PulseAudio / PipeWire) |
| Global hotkeys | ✓ | ✓ (asks for Accessibility permission) | X11 / XWayland only |
| Floating player | ✓ | ✓ | ✓ |
| Hide windows from screen sharing | ✓ | ✓ | not possible on Linux |
| Automatic lyric sync | built in | needs [BlackHole](https://github.com/ExistentialAudio/BlackHole) and `brew install whisper-cpp` | needs `parec` (pulseaudio-utils) and whisper.cpp's `whisper-cli` |
| Updates | one click | opens the download page | opens the download page |

## Build from source

Needs [Rust](https://rustup.rs) (stable).

```sh
cargo build --release
```

The Discord application ID is not part of the source. To build with one, put
it in a file named `discord_id.txt` next to `Cargo.toml`, or set the
`PUIRKLE_DISCORD_ID` environment variable. Without it, Discord status needs an
ID set as `discord_client_id` in the settings file.

See [RELEASING.md](RELEASING.md) for publishing a release.

## License

[MIT](LICENSE)
