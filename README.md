# JukeBox

A party-machine music player for Windows (macOS later). It runs full screen
on a touchscreen or with a mouse. Guests browse and queue songs, at the
screen or from their phones, while the host keeps skip, volume and settings
behind a PIN.

- **Library:** local folders and network shares (UNC). Reads tags, cover art
  and embedded or `.lrc` lyrics, and rescans incrementally.
- **Playback:** a gapless Rust engine (symphonia → rubato → cpal), tested
  sample-exact across track joins.
- **Party mode:** a kiosk with a host PIN and a phone remote over Wi-Fi via a
  QR code, with per-guest limits.
- **Design:** a dark "stage lighting" UI that takes its colours from the cover
  of the song that's playing.

Design decisions, compliance notes for Spotify and Tidal, and the roadmap are
in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Develop

Requires Node 20+ and Rust (stable).

```sh
npm install
npm run tauri dev
```

Tests:

```sh
scripts/make-fixtures.sh                      # needs ffmpeg; generates audio fixtures
cd src-tauri && cargo test                    # engine, scanner, party
cargo test live_device -- --ignored           # silent run on the real output device
```

The repo can live on an SMB share. Vite polls for changes because SMB doesn't
deliver file notifications.

## Releasing

Releases are one command, from a clean, up-to-date `master`:

```sh
node scripts/release.mjs 0.2.0 --dry-run   # check first
node scripts/release.mjs 0.2.0
```

The script bumps the version in `package.json`, `src-tauri/Cargo.toml` and
`src-tauri/tauri.conf.json`, runs the tests, commits, tags `v0.2.0` and pushes.
`.github/workflows/release.yml` then builds the MSI, signs the update files
and publishes a GitHub release with the `latest.json` the in-app updater reads.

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

The MSI isn't code-signed yet, so Windows SmartScreen warns on first install.

## Licence

JukeBox is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. See [LICENSE](LICENSE).
