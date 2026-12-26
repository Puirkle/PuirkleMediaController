# Publishing a new version

Releases are built by GitHub Actions (`.github/workflows/build.yml`) for
Windows, macOS and Linux. Every push to `main` builds and tests all three;
pushing a version tag also publishes a release with every file attached.

1. Raise `version` in `Cargo.toml` (for example `0.4.0` -> `0.4.1`) and commit.
   The app's updater only offers a release whose tag is higher than the
   running version.
2. Tag and push:

   ```sh
   git tag v0.4.1
   git push origin main v0.4.1
   ```

3. When the run finishes, the release has:
   `PuirkleMediaController-Setup.exe` and `PuirkleMediaController.zip`
   (Windows), `PuirkleMediaController-macos.zip`, and
   `PuirkleMediaController-linux-x86_64.tar.gz`. Edit its notes on GitHub if
   you like.

The Windows updater installs the file named exactly
`PuirkleMediaController-Setup.exe` and checks it against the SHA-256 GitHub
records for it. On macOS and Linux, "Update" opens the release page.

The built-in Discord application ID comes from the repository secret
`PUIRKLE_DISCORD_ID` (Settings -> Secrets and variables -> Actions). Local
builds read it from a git-ignored `discord_id.txt`.

To check what the updater sees:

```sh
puirkle-media-controller --check-update
```
