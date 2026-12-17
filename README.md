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
