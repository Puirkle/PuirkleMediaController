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
[Releases](https://github.com/Puirkle/PuirkleMediaController/releases).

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
