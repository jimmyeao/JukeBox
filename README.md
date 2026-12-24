# JukeBox

A party-machine music player for Windows and macOS. It runs full screen
on a touchscreen or with a mouse. Guests browse and queue songs, at the
screen or from their phones, while the host keeps skip, volume and settings
behind a PIN.

☕ [Buy me a coffee](https://buymeacoffee.com/jimmyeao)

- **Library:** local folders and network shares (UNC). Reads tags, cover art
  and embedded or `.lrc` lyrics, and rescans incrementally. Single-file cue
  sheets (`.cue`) turn long mixes into individual tracks at their cue indexes.
- **Playback:** a gapless Rust engine (symphonia → rubato → cpal), tested
  sample-exact across track joins.
- **Party mode:** a kiosk with a host PIN and a phone remote over Wi-Fi via a
  QR code, with per-guest limits.
- **Videos and visuals:** local music videos, plus a three.js visualiser whose
  scene changes follow the song's beats, bars and musical phrases.
- **Music Assistant:** play on the speakers it knows (Echo, Sonos, Chromecast,
  AirPlay and more). The queue moves to the speaker you choose, and Spotify
  songs can share it with your own if you turn that on.
- **Spotify and Plex:** browse Spotify, control Spotify Connect devices (or play
  in the app where supported), and build one library from local folders and
  Plex servers.
- **Design:** a dark "stage lighting" UI that takes its colours from the cover
  of the song that's playing.

Design decisions, compliance notes for Spotify and Tidal, and the roadmap are
in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Screenshots

| Browse | Spotify playlist |
| --- | --- |
| ![Browsing the library](docs/screenshots/browse.jpg) | ![A Spotify playlist](docs/screenshots/spotify-playlist.jpg) |

| Party mode | Party-mode visuals |
| --- | --- |
| ![Party mode with phone remote QR code](docs/screenshots/party-mode.jpg) | ![Spotify visuals in party mode](docs/screenshots/party-visuals.jpg) |

## Library safety

Tempo tagging is opt-in. Enable **Save tempos to music files** in the player
to write BPM tags to eligible MP3 and FLAC files while playback is idle.
An explicit preference from a previous installation is retained.
By default, analysis stays in the library database.

On first launch with an older database, JukeBox upgrades the library in a
transaction and clears the old beat-analysis cache. It keeps song IDs, play
counts and playlists. Beat grids are rebuilt when needed. Allow extra disk
space for the database upgrade. If a folder scan is incomplete, JukeBox
keeps the indexed tracks for that source and displays a warning in Sources.

Each party gets a new QR link. Scan it again after ending a party or
restarting JukeBox. Share it only with guests on a trusted local network.

## Cue sheets

Place a `.cue` file beside the long audio file it describes. When the cue uses
one audio file and has two or more tracks, JukeBox replaces the long mix in the
library with the cue's individual tracks: titles, artists, track numbers,
genre/year and durations come from the cue where available, while artwork and
other tags come from the audio file. Playback seeks to each `INDEX 01` point
and stops exactly at the next one, so consecutive cue tracks still hand off
gaplessly through the normal engine.

UTF-8, Windows-1252 and UTF-16 cue files are read. Multi-file cue sheets (often
used for CD rips) are not split yet; their audio files remain ordinary library
tracks.

## Spotify visuals and system audio

Visuals for ordinary library songs analyse JukeBox's own playback. Spotify's
audio is DRM-protected, so visuals for Spotify songs are a separate opt-in:
turn on **Music sources → Spotify → Visuals for Spotify songs**. JukeBox then
listens to the computer's output — everything that is playing, not only
Spotify — and analyses it locally in memory. Windows uses WASAPI loopback;
macOS uses ScreenCaptureKit.

The first time this runs on macOS, approve the Screen Recording/System Audio
prompt. If you miss it, enable JukeBox in **System Settings → Privacy &
Security → Screen Recording**, then reopen the visualiser. No video is saved:
the screen stream is only the smallest possible capture needed to receive
system audio.

This feature is off by default because Spotify's Developer Policy says apps
must not analyse Spotify audio. The setting explains that risk in the app;
only enable it if you accept it. Playback itself still needs Spotify Premium
and either an available Spotify Connect device or a browser/webview supported
by Spotify's Web Playback SDK.

## Develop

CI uses Node 22 and stable Rust. The offline playback tests also need FFmpeg and Bash (Git Bash on Windows).

```sh
npm install
npm run tauri dev
```

Tests:

```sh
npm test                                     # frontend provider tests
npm run build                                # type check and production bundle
bash scripts/make-fixtures.sh                 # required before cargo test
cd src-tauri
cargo fmt --check
cargo clippy --locked --all-targets
cargo test --locked --lib                    # engine, scanner, party
cargo test live_device -- --ignored           # silent run on the real output device
```

The frontend imports payload types from **src/lib/bindings.ts**. After a Rust
payload change, run **cargo test --lib generate_bindings -- --ignored** in
**src-tauri** and include the regenerated file in your change. The regular
test suite checks it against the Rust declarations.

The repo can live on an SMB share. Vite polls for changes because SMB doesn't
deliver file notifications.

## Releasing

Start an approved release from a clean, up-to-date `master`. The second command pushes a tag.

```sh
node scripts/release.mjs 0.2.0 --dry-run   # check first
node scripts/release.mjs 0.2.0
```

The script bumps the version in `package.json`, `src-tauri/Cargo.toml` and
`src-tauri/tauri.conf.json`, runs the tests, commits, tags `v0.2.0` and pushes.
Only an owner push of an exact `vX.Y.Z` tag in this repository queues signing.
The release workflow builds both platforms and creates one **draft** with the
notarized Mac package, universal updater archive and its signature. It never
publishes. Leave the draft and its hidden queue marker intact.

### Windows release signing

The hosted Windows job lets Tauri set the MSI bundle type in `jukebox.exe`.
It discards the temporary MSI and uploads only the EXE, application icon,
two ONNX models and `installer/windows/jukebox.wxs`. The reviewed WiX recipe
keeps the existing upgrade code, install location and passive updater launch
properties. Changes to the recipe, resources or workflow need a fresh review
before the signing queue will accept them.

On an approved draft the Windows signer timestamps the EXE, verifies it,
builds the x64 MSI, checks its embedded files, and signs and verifies the MSI.
Retry the same draft after a disconnect. Never substitute an unsigned installer
or overwrite an existing asset.

**Publication is disabled pending the updater handoff.** The existing Tauri
key holder must sign the final Authenticode-signed MSI with
`tauri signer sign --app-version X.Y.Z JukeBox_X.Y.Z_x64_en-US.msi` for the
tagged version. A signature made earlier is invalid. Only after verifying
that detached `.msi.sig` and the macOS archive signature can the queue stage
a combined `latest.json` with both Windows and all four macOS platform entries.
Keep the draft private until a separately approved release process validates
all six assets and upgrade behavior. Installed apps continue reading the last
published feed.

### Tauri updater keys

One-time setup:

1. Make an updater signing key. Keep the private key and its password
   somewhere safe: losing them means existing installs can't be updated.
   `npx tauri signer generate -w ~/.tauri/jukebox.key`
2. Put the public key (`~/.tauri/jukebox.key.pub`) in
   `src-tauri/tauri.conf.json` under `plugins.updater.pubkey`, and the feed
   `https://github.com/<owner>/<repo>/releases/latest/download/latest.json`
   under `plugins.updater.endpoints`.
3. Add the repository secrets `TAURI_SIGNING_PRIVATE_KEY` (the private key's
   contents) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.

Until then the app says "This build doesn't check for updates". To build an
installer locally without the signing key:

```sh
npx tauri build --bundles msi --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

The local development MSI is unsigned and must stay out of releases.

### macOS signing and notarization

Release builds on macOS are universal (`arm64` + `x86_64`) installer `.pkg`
artifacts. The app is signed with the hardened runtime and notarized when the
Apple secrets are configured; the installer package is signed with the
Developer ID Installer certificate and separately notarized and stapled. The
workflow uses an App Store Connect API key for notarization rather than an
Apple ID password:

- `APPLE_CERTIFICATE` — base64 of the **Developer ID Application** `.p12`.
- `APPLE_CERTIFICATE_PASSWORD` — that `.p12`'s export password.
- `APPLE_SIGNING_IDENTITY` — for example
  `Developer ID Application: Name (TEAMID)`.
- `APPLE_API_KEY` — the App Store Connect key ID.
- `APPLE_API_ISSUER` — the issuer UUID.
- `APPLE_API_PRIVATE_KEY` — the contents of `AuthKey_<key id>.p8` (the workflow
  writes it to the path Tauri expects).
- `APPLE_INSTALLER_CERTIFICATE` — base64 of the **Developer ID Installer** `.p12`.
- `APPLE_INSTALLER_CERTIFICATE_PASSWORD` — that `.p12`'s export password.
- `APPLE_INSTALLER_SIGNING_IDENTITY` — for example
  `Developer ID Installer: Name (TEAMID)`.

`APPLE_TEAM_ID` is retained for compatibility with the older Apple-ID
notarization flow, but is not needed by the API-key flow. Signed and notarized release
builds keep a stable code-signing identity, so macOS Keychain should not
reprompt for Spotify/Plex tokens on every update the way ad-hoc development
builds do.

## Third-party models

AutoMix checks beats with [Beat This!](https://github.com/CPJKU/beat_this)
(Foscarin, Schlüter and Widmer, ISMIR 2024), using the ONNX models from
[beat-this-rs](https://github.com/danigb/beat-this-rs). Both are MIT licensed.
The release builds bundle the models; for a local build, run
`scripts/fetch-models.sh` once.

## Licence

JukeBox is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. See [LICENSE](LICENSE).
