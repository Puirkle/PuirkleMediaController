# Publishing a new version

The app's updater checks the latest GitHub release of
`Puirkle/PuirkleMediaController` and installs the file named exactly
`PuirkleMediaController-Setup.exe` from it. Nothing is published until you do
the steps below.

## Once: create the repository

The repository must be public, or other people's apps cannot download from it.
It can hold only release files, with no source code.

```powershell
gh repo create Puirkle/PuirkleMediaController --public --description "Puirkle Media Controller releases"
```

## Each release

1. Raise `version` in `Cargo.toml` (for example `0.3.0` -> `0.3.1`). The
   updater only offers a release whose tag is higher than the running version.
2. Build the app, then the installer (the installer embeds the app):

   ```powershell
   $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; $env:RUSTFLAGS = "-C target-feature=+crt-static"
   ```
   ```powershell
   cargo build --release --bin puirkle-media-controller; cargo build --release --bin setup
   ```
3. Copy `target\release\setup.exe` to `PuirkleMediaController-Setup.exe` and
   rebuild the portable zip (see `dist\`).
4. Publish, with the tag matching the version:

   ```powershell
   gh release create v0.3.1 PuirkleMediaController-Setup.exe PuirkleMediaController.zip --repo Puirkle/PuirkleMediaController --title "v0.3.1" --notes "What changed"
   ```

Running apps notice it within six hours (or at once with Settings -> Updates ->
Check now). GitHub records a SHA-256 for every uploaded file and the updater
refuses an installer that does not match it.

To check what the updater sees:

```powershell
.\target\release\puirkle-media-controller.exe --check-update
```
