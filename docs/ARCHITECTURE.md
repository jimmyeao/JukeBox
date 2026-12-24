# JukeBox — Architecture & Decisions

Status: draft v0.2 (2026-12-17). Living document — update when a decision changes.

## 1. Product in one paragraph

A party-machine music player for Windows and macOS. It runs full-screen on a
touchscreen or with a mouse. Guests can browse, search and queue songs, and
can also queue from their phones over the LAN. It plays local and network
(UNC/SMB) libraries gaplessly, including music videos, and has a striking
dark UI. Streaming services and Home Assistant / Music Assistant come later.
It is intended to become a product used by other people, likely open source.

## 2. Requirements (from the brief)

| Area | Must | Nice / later |
|---|---|---|
| Use case | Party machine, touch + mouse | Native Android/iOS remote |
| Sources | Local folders, UNC paths (thousands of tracks) | Spotify, Tidal, Jellyfin/Plex/Subsonic, radio, etc. |
| Playback | Gapless, volume | Crossfade, ReplayGain, EQ, device select, WASAPI exclusive, casting |
| Queue | Guest queue, play-next, auto-DJ when empty | Voting |
| UI | Dark only, album-art driven, search, genres, full-screen Now Playing with embedded lyrics | Visualisers |
| Metadata | Embedded tags first, online lookup if missing | |
| Integration | — | Home Assistant, Music Assistant |
| Ship | MSI (Win) / PKG (mac), self-updating | |
| Licence | Assume open source | |

## 3. Streaming services — the compliance reality

Researched 2026-12. **Re-verify before building any streaming provider.**

### Spotify
- The **Web Playback SDK** (in-app playback) requires Premium and *"must not be
  used in commercial projects without Spotify's prior written approval"*. It
  also needs Widevine DRM, which rules out Tauri's system webviews.
- **Development-mode apps** are limited to 5 allow-listed users, and the app
  owner must have Premium.
- **Extended quota**, needed to have more than 5 users, has been limited since
  2025-05-15 to registered organisations with at least 250k MAU.
- Spotify's consumer terms are for personal, non-commercial listening. A
  jukebox in a bar or venue is not covered.

**Compliant design:** a *controller*, not a player. Use the Web API to browse
the user's playlists and library and to control playback on a Spotify Connect
device. That device is usually the official Spotify app on the same PC, but
can be a speaker. Our UI shows artwork and queue state, while Spotify does the
audio. Because of the 5-user limit, the open-source build uses **bring your
own client ID**: each user registers their own Spotify developer app (PKCE, no
secret), as other open-source Spotify clients do.

### Tidal
- The official Player SDK is the only permitted playback route for third
  parties, and it currently allows **previews only**. Full-length playback for
  third-party apps has no announced date.

**Compliant design:** catalogue and playlist browsing, matching against the
local library, and previews. Full playback is added when Tidal opens it.

### Easier sources (no DRM, open APIs)
Jellyfin, Navidrome/Subsonic, Plex and internet radio give real audio streams
that go through our own engine, so they get gapless playback, volume
normalisation and the visualiser. These are the best second-wave sources.

Not shipped in the product: librespot and Tidal downloaders.

## 4. Stack decision

Since compliant in-app DRM playback of Spotify or Tidal isn't available to a
product like this, we don't need an embedded Chromium with Widevine. That frees
us to pick the best stack for **local-first, look and feel, gapless playback,
Windows MSI plus auto-update, macOS from the same code**:

| Layer | Choice | Why |
|---|---|---|
| Shell | **Tauri 2** | Small installers; the bundler produces **MSI** (WiX) and NSIS; the updater plugin auto-updates MSI; macOS from the same code. Team already knows it (Mixem, BeatDis). |
| UI | **React + TypeScript + Vite** | Rich animated UI. The same components can serve the LAN web remote. |
| Audio engine | **Rust: symphonia (decode) + cpal (output)** | Sample-accurate gapless playback (decoder-level gapless trim plus a pre-roll of the next track into the same output stream), WASAPI/CoreAudio, MPL-2.0/Apache licences fine for open source. |
| Video | WebView `<video>` (MP4/H.264/HEVC/AV1) | Covers most music videos. MKV and odd codecs come later (ffmpeg remux or a libmpv sidecar). |
| Tags | **lofty** | Reads FLAC/MP3/M4A/OGG/Opus/WAV tags, artwork, and USLT/LYRICS frames (embedded lyrics). Team already knows it (Mixem). |
| Library DB | **SQLite (rusqlite) + FTS5** | Instant search over thousands of tracks. Single file in app data. |
| Artwork | Extracted, resized thumbnails (WebP) cached on disk and served through a Tauri custom protocol | Fast album grids without passing blobs over IPC. |
| Remote API | **axum** HTTP + WebSocket inside the core | One API for the LAN web remote, future mobile apps, Home Assistant and Music Assistant. |

### Licensing notes
Tauri, symphonia, cpal, lofty, rusqlite and axum are MIT, Apache or MPL, so
the project can use any OSI licence. If a libmpv sidecar is added later, it
must be an LGPL build.

## 5. Component view

```
┌──────────────────────── Tauri app ─────────────────────────┐
│  React UI (WebView2 / WKWebView)                           │
│   Browse · Albums · Artists · Genres · Search · Queue      │
│   Now Playing (full-screen, lyrics) · Party/Kiosk mode     │
│        │ invoke() / events             ▲ asset:// artwork  │
│  ──────┼───────────────────────────────┼────────────────── │
│  Rust core                                                  │
│   ├─ library   scanner (local + UNC), watcher/poller,       │
│   │            lofty tags, SQLite+FTS5, art cache           │
│   ├─ player    queue, gapless engine (symphonia→cpal),      │
│   │            volume, (later) ReplayGain/crossfade         │
│   ├─ sources   trait Source { browse, search, resolve }     │
│   │            local ✓ · jellyfin/subsonic · spotify-ctl …  │
│   ├─ metadata  MusicBrainz + Cover Art Archive (missing     │
│   │            tags only, 1 req/s, cached)                  │
│   └─ remote    axum REST + WS: state, queue, search          │
└──────────────────────────────┬──────────────────────────────┘
                               │ LAN
           phones (web remote, QR code) · Home Assistant · MA
```

### Key interfaces (sketch)
- `Source`: `id`, `capabilities` (`playback` | `control-only` | `preview`),
  `search()`, `browse()`, `resolve(track) -> PlaybackTarget`.
- `PlaybackTarget`: `LocalStream(path/url)` goes to our engine,
  `ExternalControl(provider, uri)` goes to a provider controller (Spotify
  Connect), and `Video(url)` goes to the UI video surface. The queue can mix
  all three. Gapless playback applies between consecutive local streams.

## 6. Party mode

As built:
- `party.rs` holds the party state and the host PIN (hashed, with a 60 s
  lockout after 5 wrong tries). Host-only Tauri commands call
  `require_host()`, so the lock is enforced in Rust as well as hidden in the UI.
  The PIN unlocks host controls for 2 minutes.
- `remote.rs` runs an axum server on 0.0.0.0:47800 (up to :47809), started
  when a party starts or the app restarts mid-party. It serves
  `src-tauri/remote/index.html` (vanilla JS, embedded) and a guest-only API:
  Each link starts with a fresh random session path. Middleware checks the
  active session for the page, artwork, and all API routes. Ending the
  party invalidates the link even though the listener remains available.
  Relative to that path the routes are `/api/state`, `/api/search`, `POST /api/queue` and `/art/<hash>`.
- Queue items record the guest (per-device id) and name. Guests have a
  per-phone limit, and duplicates are refused. The touchscreen in guest mode
  can add one song at a time to the end of the queue.

Original plan:

- **Host vs guest:** guests can search and queue; the host (with a PIN) can
  skip, reorder, delete and change settings.
- **Kiosk:** full-screen with no window chrome. It returns to Now Playing after
  N seconds idle.
- **Phone queueing:** a QR code on screen opens the LAN web remote. Limits per
  guest and voting come later.
- **Auto-DJ:** when the queue runs dry, pick from the same genre or artist
  neighbourhood and avoid recent repeats.

## 7. Phasing

1. **Look and feel shell**: layout, design system, Browse, Albums, Now Playing
   and Queue. *(done)*
2. **Local library**: folder and UNC sources, scanner, SQLite, art cache,
   search. *(done; search runs in memory, FTS5 when libraries outgrow it)*
3. **Audio engine**: gapless symphonia+cpal, volume, queue. *(done; media keys
   still to do)*
4. **Party mode**: kiosk, host PIN, LAN web remote with QR code. *(done;
   see §6)*
5. **Metadata lookup**: MusicBrainz and Cover Art Archive for missing tags.
   *(done: opt-in, gaps only. Genres are looked up per artist, trying the full
   credit and then the main artist. Artwork per album via the release group.
   Hits and misses are cached in `mb_artist`/`mb_album`, and misses are
   re-checked after 30 days. At most 1 request a second with a generic
   User-Agent. Songs with no artist tag need audio fingerprinting (AcoustID),
   which is not built.)*
6. **Videos and visuals**: local music videos in the queue, and visuals that
   follow the music's phrasing. *(done; see §8c)*
6b. **DJ mixing**: transitions placed on phrase boundaries from the song
   analysis (next).
6b2. **Playlists**: *(done; see §8d)*
6c. **Visuals settings**: hide or favourite looks, change rate, captions.
7. **Packaging**: MSI, updater *(done)*, Certum signing in the draft queue.
8. **Sources wave 2 (promised to the user; don't drop)**: Plex, Jellyfin and
   Subsonic/Navidrome (the user's own servers: streamed through our engine, so
   gapless, mixing and visuals all work), internet radio, then Spotify
   (controller of the official app via Connect, bring your own client ID) and
   Tidal (previews).
9. **Integrations**: Home Assistant and Music Assistant; macOS build (signed and notarized PKG).

## 8. Audio engine notes (as built)

- A decoder thread runs symphonia (`enable_gapless` trims encoder delay and
  padding), then a rubato FFT resampler that stays continuous across tracks
  of the same rate, then an rtrb ring buffer (about 1 s). The cpal callback
  drains it.
- The callback counts frames actually played. The decoder records a
  *boundary* (output frame where each track starts), and the UI's current
  track and position come from those boundaries, not from the decoder.
- At end of stream (or at the end of a cue-defined segment) the decoder asks
  the queue owner (`player.rs`) for the next track. Rust owns the queue, so the
  LAN remote and Home Assistant will use the same queue.
- Skip, seek and play-now flush the ring buffer. Tracks that were decoded
  ahead but never heard go back to the front of the queue.
- Tests (`cargo test`, fixtures from `scripts/make-fixtures.sh`) check that
  FLAC and MP3 split at a sample boundary play back sample-exact, that cue
  segments from one long WAV reassemble sample-exactly, and that the resampled
  join is continuous. `cargo test live_device -- --ignored` runs the real
  device silently.

### Cue-sheet tracks

The scanner recognises single-file cue sheets. `cue.rs` parses `FILE`, `TRACK`,
`TITLE`, `PERFORMER`, `REM GENRE`/`DATE` and `INDEX 01` times (75 fps CD
frames), and the library stores each cue track as a virtual path of the form
`<audio>#cue=<track>-<start ms>-<end ms>`. That keeps paths unique without a
database migration and carries the exact playback range with the track. A valid
cue replaces the underlying long file in the library; removing or invalidating
the cue brings the long file back on the next scan. The engine strips the
virtual suffix, opens the real file, seeks to `start`, and counts source-rate
frames so it advances at `end`. Multi-file cue sheets are deliberately outside
this first implementation.

## 8b. Packaging, updates and media keys (as built)

- **Installer:** WiX MSI (`bundle.targets: ["msi"]`, en-US: WiX has no en-GB). Tauri's WiX upgrade code is derived from the identifier
  `com.jukebox.app`, which also names the app data folder. **Don't change the identifier after the first release**:
  upgrades would install side by side and lose the library.
- **Self-update:** tauri-plugin-updater with `requireSignedVersion` (prevents downgrade replays). The MSI installs in
  passive mode. Logic is in Rust (`updates.rs`): a quiet check 30 s after start, then every 6 h. Installing is
  host-only and refused during a party, because it restarts the app. Without a pubkey and endpoint the build reports
  "doesn't check for updates" instead of failing.
- **Release:** `node scripts/release.mjs X.Y.Z` bumps, tests, tags and pushes. `release.yml` stages a draft
  with the signed and notarized macOS artifacts. The Windows queue signs `jukebox.exe` and rebuilds
  the MSI from the reviewed WiX recipe before signing the installer. The existing Tauri key must
  sign that final MSI with the tagged version before the combined update feed can be generated.
  Publication stays disabled pending approval and a verified updater handoff.
- **Media keys:** `media.rs` uses souvlaki on the main window's HWND (SMTC), so media keys, the volume flyout and the
  lock screen control JukeBox. It's subject to the party lock.

## 8c. Music videos and visuals (as built)

- **Videos:** the engine plays a video's sound like any song, so gapless playback, volume and the queue still apply.
  Now Playing shows the picture in a muted `<video>` served by `media://localhost/<track id>` (`mediasrv.rs`: byte
  ranges, library files only). `VideoStage` keeps it in step with the engine: drift under 0.35 s is corrected by
  adjusting the playback rate (±5%); larger drift jumps. If WebView2 can't decode the container or codec, it falls
  back to visuals or the cover, with a toast.
- **Visuals:** shown for songs without video, toggled with the Visuals button (saved per device; off by default
  under reduced motion). three.js `WebGPURenderer` with TSL shaders (WebGPU, automatic WebGL2 fallback), lazy-loaded.
  `src/viz/engine/`: 16 engines (`shaders.ts`: full-screen TSL shaders such as plasma, polar tunnel, cover mandala,
  Voronoi cells, Julia sets, ray-marched fields, domain-warped smoke, retro horizon; `objects.ts`: ring tunnels,
  galaxy and particle shapes as instanced sprites, spectrogram city) and 102 named presets (`presets.ts`), each an
  engine plus parameters, an energy tier (calm, steady, intense), motion trails and glow. Album colours are tamed
  (`stageColor`) so pale or grey covers can't blow out to white or turn red. Effects chain: two scene passes
  crossfaded, after-image trails, bloom, ACES tone mapping.
- **Phrasing:** `analysis.rs` analyses each song once (about 0.3 s, cached in the `analysis` table, keyed by
  version and duration, invalidated on a change of file size or modification time): log-band onset envelope; tempo by weighted autocorrelation; beats by dynamic programming
  (Ellis 2007); downbeats where bass and harmonic change line up; sections by Foote novelty on bar features,
  snapped to the song's own 8-bar phrase grid, each with an energy relative to the song's median loudness.
  `director.ts` plans the show: one look per section, matched to its energy tier, no repeats of recent looks or
  engines; a hard cut on the downbeat into a lift (the drop), a crossfade that finishes on the downbeat elsewhere
  (one bar into calm parts); a new look every 4 bars within a section. The next look is built and its shaders
  compiled four seconds ahead, so changes don't stutter. Shaders also get the beat and bar phase, for pulses locked
  to the grid (at most +15% brightness: no flashing).
- **Cinema mode:** in video and visuals modes, the controls fade out after 4 s without input. Timed lyrics show as
  a large subtitle.
- **Dev:** `/viz-preview.html` runs every look on a synthetic 124 BPM song with 16-bar sections, in a browser
  (`src/viz/preview.tsx`, not in the app build): step through presets, or watch the director in auto mode.
  `JB_ANALYSE="a.mp3|b.flac" cargo test --release analyses_files -- --ignored --nocapture` prints real songs'
  analysis.
- **Flashing:** scenes avoid full-screen brightness flashes on kicks (WCAG 2.3.1). Kicks change scale and position,
  not the brightness of the whole screen.

## 8d. Playlists (as built)

- JukeBox's own playlists, for songs from owned sources (local folders now;
  Plex, Jellyfin and Subsonic later). Spotify songs go in the user's Spotify
  playlists instead (see §3): its terms forbid keeping Spotify tracks in our
  database or mixing them with other audio.
- Stored by file path (`playlists`, `playlist_items` in db.rs), not track id,
  so a song keeps its place through a rescan or while its NAS is offline; it is
  hidden and counted as "offline or moved" until it returns.
- Add from any song, album or hero (plus-circle menu), save the queue from the
  Up next rail, drag (or arrow keys on the grip) to reorder, rename, delete
  with a confirm step, export and import M3U. All edits are host-only.
- Dev: `ui-preview.html` runs the real UI in a browser on a made-up library
  through Tauri's IPC mock (`src/dev/uiPreview.tsx`); not in the app build.

## 8e. Spotify (as built)

A separate source, kept within Spotify's Developer Policy and Terms (read
2026-12-17): its audio never enters our engine (no mixing, visuals or mixed
queues: Policy III.5–7), and its data is fetched live and kept in memory only
(Terms IV.3: no databases of Spotify Content, which includes playlists).

- Sign-in (scopes include `streaming` for the SDK; older sign-ins are asked
  to reconnect): OAuth PKCE in the browser with the user's own Client ID (Personal
  tier: the owner plus 5 users, non-commercial, owner needs Premium). Redirect
  `http://127.0.0.1:43821/callback`, caught by a one-shot loopback listener.
  Refresh token in the OS credential store (`keyring`), Client ID in settings.
- Search: the search page adds "On Spotify" (10 results a request, the tier's
  limit; "More from Spotify" pages on).
- Play in the app: Spotify's Web Playback SDK makes JukeBox a Connect device
  ("JukeBox"), the default. Needs Premium and Widevine (WebView2 on Windows
  has it; WKWebView on macOS doesn't). The SDK is for non-commercial apps only
  without Spotify's written approval, so JukeBox must stay free. JukeBox's
  volume slider drives it; local music and Spotify pause each other.
- Or play on another Spotify Connect device (phone, speaker);
  JukeBox's own playback pauses first. Premium needed. The player bar controls it
  (pause, skip, seek, volume), and picking a device moves the music there. If
  JukeBox's own song has the bar, a small card shows what Spotify plays.
- Queue: while Spotify is on, "Up next" shows Spotify's own queue, kept apart
  from JukeBox's. Tapping a Spotify song adds to it; the Web API can't remove.
- Playlists: browse yours, play from any song, create, and add songs (only to
  playlists you own: Spotify's rule). Uses `/playlists/{id}/items` (2026 API).
- Every Spotify song links back to Spotify (Policy II.4.2). Host-only.
- Now Playing for Spotify songs: large cover, controls, link back.
- Visuals for Spotify songs: the user's decision (2026-12-17), opt-in and off
  by default. Spotify's audio is DRM-protected in the web view, so visuals
  react to system-output loopback (`loopback.rs`): WASAPI on Windows,
  ScreenCaptureKit on macOS. The analyser tracks bass onsets live, estimates
  tempo and beat phase, and quantizes look changes so pulses and transitions
  land on the beat. macOS needs the Screen Recording/System Audio permission. The
  setting says plainly that Policy III.13 forbids analysing Spotify audio and
  that Spotify could switch off the user's developer app.
- Not built: Spotify songs in JukeBox playlists or the queue, crossfades on
  Spotify audio, playing Spotify in a business.

## 8f. Music Assistant (as built)

- `ma.rs` (client), `castsrv.rs` (song streaming), `player/output.rs` (device
  selection). Written against server 2.11 (API schema 133), over `POST /api`
  with a long-lived token kept in the OS credential store; state is polled
  every second while a device is selected.
- One queue, one device. With "This JukeBox" selected the engine plays our own
  queue. With another device selected, Music Assistant owns the queue, and
  every `Player` command (UI, media keys, phones, Auto-DJ) goes there.
  Choosing a device moves the song and queue across.
- Library songs are sent as Music Assistant tracks with our own tags and cover
  and a URL on `castsrv` (ports 47810-47819, under a random path). Plex songs
  are relayed, so its token never leaves this computer; cue-sheet songs are
  decoded to WAV. This computer must stay on.
- Songs that aren't ours (Spotify, played by Music Assistant's own source) are
  `PlayerState.external`, with negative ids.
- The same setting lets JukeBox's own queue hold Spotify songs
  (`player/external.rs`): the engine runs dry at one, the page plays it in the
  Web Playback SDK and reports its end, and the engine carries on. So a queue
  moves between this JukeBox and devices whole.
- Spotify songs go to Music Assistant with full details; given only a link it
  looks them up, which took up to 37 s.
- Spotify songs in that shared queue: opt-in, off by default, because of
  Policy III.5-7 (mixed queues). The setting says so.
- Music Assistant's Autoplay is switched off on the selected device's queue, and
  on again when JukeBox leaves it: Auto-DJ does that job, near the end of the
  last song, so an emptied queue stays empty until then.
- DJ mixing, levelling, visuals and music videos need sound made here, so they
  are off while another device plays.
- Spotify's own (Connect) speakers stay on offer beside Music Assistant's; they
  play Spotify only, in Spotify's queue. Without Music Assistant they are the
  only other speakers.
- Echo speakers need Music Assistant's Alexa provider (its own custom skill).

## 9. Open questions
- Does a "product" include venue use? If so, streaming services are out for
  venues, and only local or properly licensed music can be played there.
- Code-signing identity and update hosting (GitHub Releases?).
- Product name (JukeBox is a placeholder).

## 8f. Plex

Plex is the user's own music on their own server, so Plex songs are full
JukeBox songs: library, search, genres, playlists, analysis, visuals, gapless.

- Sign-in: Plex PIN flow (`plex.rs`). The browser opens app.plex.tv, the user
  approves JukeBox, we poll for the token. Token in the OS credential store
  (`com.jukebox.app.plex`); a random client id in setting `plex_client_id`.
- Servers and addresses come from plex.tv `/api/v2/resources`; local
  addresses are tried first, then remote, then relay. The working one is
  cached in memory and forgotten after a failure.
- A Plex music library is a source with path `plex://<server id>/<section>`
  and a display label in setting `label:<path>`. Songs are stored with path
  `plex://<server id><part key>`, so playlists keep working by path.
- Sync reads albums (genre, year, artwork) and tracks in pages of 1,000; a
  song is re-read only when Plex's `updatedAt` or the file size changes. If
  the server is off, the sync is skipped and the songs stay (offline).
- Playback: `stream.rs` opens `plex://` paths as an HTTP source read in
  512 KB Range requests (seekable, known length), so the engine and the
  analyser decode them like files. Original file, never transcoded.
- Not yet: Plex videos, lyrics from Plex (online lyrics still work).

## 8g. Festive and 3D particle scenes

`src/viz/engine/festive.ts`: real 3D scenes built from stateless GPU
particles (each sprite's position is a function of its seed and the time,
worked out in the vertex stage), so tens of thousands cost little and the same
code runs on WebGPU and WebGL2. Written for JukeBox (ideas from Trippin's
scene list, no Trippin code).

- Engines: `winter` (alpine village, bokeh bulb strings, gusting snow),
  `fireworks` (harbour skyline, reflector water; kicks launch shells, drops
  launch volleys; shell state is two small uniform arrays), `tree` (particle
  fir, garlands, tinsel, beat star), `drones` (figures drawn on a canvas and
  sampled into drone positions; the swarm re-forms every 4 bars), `flakes`
  (six-armed snowflakes that grow with the music).
- Seasons: presets may carry `season` ("xmas": 1 Dec to 6 Jan; "halloween":
  20 to 31 Oct). `rotation()` drops out-of-season looks; in season the
  director picks seasonal looks five times as often. Fireworks are all year.
- Gotcha: WGSL `%` keeps the sign, so `mod()` of a falling value goes
  negative forever. Use `wrap()` (fract-based) for anything that cycles.
- Gotcha: `hash(vec2)` gives diagonal streaks; hash one combined float.

## 8h. Stage and nature scenes

`src/viz/engine/stage.ts` and `nature.ts`: lit 3D sets in the spirit of
Trippin's Unity shows (written for JukeBox, no Trippin code).

- Engines: `neonhall` (steel hall of neon portals over wet concrete),
  `lasers` (beam patterns through haze over a crowd), `heads` (moving-head
  spots, LED wall), `forest` (light tubes over a black mirror), `gimbal`
  (nested chrome rings), `synthwave` (3D road, wireframe hills; Sunset and
  Night Drive), `murmuration` (stateless starling flock at dusk).
- Many lights for free: surfaces compute their distance to each light
  (portal index from world z, or spot hits in a small uniform array) and
  shade themselves, instead of real three.js lights.
- Chrome without an environment map: reflect the view vector and shade a
  fake studio (soft box, strips, neon horizon) from it.
- Floors use `reflector()`; scroll patterns in world space and move the
  mesh with the camera so nothing seems to move but you.
- Pattern changes follow the beat grid: every 8 bars, with drops forcing
  the biggest pattern.

Keys: Page Down / Page Up step through every look in order (seasonal ones
too) and pin it; Next scene returns to automatic. Space plays or pauses,
Left and Right change track (not while typing, not for guests in party mode).
