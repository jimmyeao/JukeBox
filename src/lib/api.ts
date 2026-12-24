// Typed bridge to the Rust core (src-tauri/src/commands.rs).
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type { Source, FolderListing, Playlist, ScanStatus, LookupStatus, PartyState, PlayerState, Device, SpotifyJob, MaPlayer, MaStatus, UpdateStatus, PlexStatus, PlexLibrary, SpotifyStatus, SpTrack, SpPlaylist, SpDevice, SpPlayback, Page, Snapshot } from "./bindings";
export type * from "./bindings";

export const api = {
  /** Beat grid and sections (analysed once per track, then cached). */
  trackAnalysis: (trackId: number) =>
    invoke<string | null>("track_analysis", { trackId }).then((j) => (j ? JSON.parse(j) : null)),
  snapshot: (after?: number) => invoke<Snapshot>("library_snapshot", { after: after ?? null }),
  sources: () => invoke<Source[]>("list_sources"),
  browseFolder: (path: string) => invoke<FolderListing>("browse_folder", { path }),
  addSource: (path: string) => invoke<void>("add_source", { path }),
  removeSource: (id: number) => invoke<void>("remove_source", { id }),
  rescan: () => invoke<void>("rescan"),
  scanStatus: () => invoke<ScanStatus>("scan_status"),
  lyrics: (trackId: number) => invoke<string | null>("get_lyrics", { trackId }),
  lyricsOnline: () => invoke<boolean>("lyrics_online"),
  vizEnable: (on: boolean) => invoke<void>("viz_enable", { on }),
  /** Visuals from the PC's whole output, for Spotify songs (opt-in). */
  vizSystemAudio: (on: boolean) => invoke<void>("viz_system_audio", { on }),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<void>("update_check"),
  updateInstall: () => invoke<void>("update_install"),
  setLyricsOnline: (on: boolean) => invoke<void>("set_lyrics_online", { on }),

  state: () => invoke<PlayerState>("player_state"),
  play: (ids: number[]) => invoke<void>("player_play", { ids }),
  enqueue: (ids: number[], next = false) => invoke<void>("player_enqueue", { ids, next }),
  remove: (index: number) => invoke<void>("player_remove", { index }),
  move: (from: number, to: number) => invoke<void>("player_move", { from, to }),
  next: () => invoke<void>("player_next"),
  prev: () => invoke<void>("player_prev"),
  toggle: () => invoke<void>("player_toggle"),
  seek: (secs: number) => invoke<void>("player_seek", { secs }),
  volume: (volume: number) => invoke<void>("player_volume", { volume }),
  autoDj: (on: boolean) => invoke<void>("player_auto_dj", { on }),
  level: (on: boolean) => invoke<void>("player_level", { on }),
  saveTempo: (on: boolean) => invoke<void>("player_save_tempo", { on }),
  mix: (on: boolean, style: "blend" | "filter", bpm: number) => invoke<void>("player_mix", { on, style, bpm }),
  /** Shuffle-play; with DJ mixing on, the songs go in BPM order. */
  shuffle: (ids: number[], limit?: number) => invoke<void>("player_shuffle", { ids, limit: limit ?? null }),

  lookup: () => invoke<LookupStatus>("lookup_status"),
  lookupEnable: (on: boolean) => invoke<void>("lookup_enable", { on }),
  lookupRun: () => invoke<void>("lookup_run"),

  playlists: () => invoke<Playlist[]>("playlists"),
  playlistCreate: (name: string, ids: number[] = []) => invoke<number>("playlist_create", { name, ids }),
  playlistRename: (id: number, name: string) => invoke<void>("playlist_rename", { id, name }),
  playlistDelete: (id: number) => invoke<void>("playlist_delete", { id }),
  /** Appends songs not already in the playlist; resolves to how many were added. */
  playlistAdd: (id: number, ids: number[]) => invoke<number>("playlist_add", { id, ids }),
  /** Sets the order of the playlist's available songs (moves and removals). */
  playlistSet: (id: number, ids: number[]) => invoke<void>("playlist_set", { id, ids }),
  playlistExport: (id: number, path: string) => invoke<void>("playlist_export", { id, path }),
  playlistImport: (path: string) => invoke<[number, number]>("playlist_import", { path }),

  /** Moves the music to a device (null: this JukeBox); resolves to how many songs couldn't move. */
  selectOutput: (device: Device | null) => invoke<number>("output_select", { device }),
  /** Spotify songs in the one queue, here or on the selected device. A whole playlist only works on a device. */
  outputSpotify: (uris: string[], playlist: string | null, add: boolean, show: SpTrack | null = null) =>
    invoke<void>("output_spotify", { uris, playlist, add, show }),
  /** For songs JukeBox's own queue hands to the page's Spotify player. */
  spotifyJobPlay: (device: string, uri: string) => invoke<void>("spotify_job_play", { device, uri }),
  /** The page's Spotify player is up (again). */
  spotifyJobReady: () => invoke<void>("spotify_job_ready"),
  spotifyJobReport: (report: { token: number; playing: boolean; position: number; ended: boolean; error: string | null }) =>
    invoke<void>("spotify_job_report", { report }),
  clearOutput: () => invoke<void>("output_clear"),
  ma: {
    status: () => invoke<MaStatus>("ma_status"),
    find: () => invoke<string | null>("ma_find"),
    connect: (url: string, token: string) => invoke<MaStatus>("ma_connect", { url, token }),
    disconnect: () => invoke<void>("ma_disconnect"),
    players: () => invoke<MaPlayer[]>("ma_players"),
    spotify: (on: boolean) => invoke<void>("ma_spotify", { on }),
  },
  plex: {
    status: () => invoke<PlexStatus>("plex_status"),
    /** Opens Plex's sign-in page; resolves once the user approves JukeBox. */
    connect: () => invoke<PlexStatus>("plex_connect"),
    disconnect: () => invoke<void>("plex_disconnect"),
    libraries: () => invoke<PlexLibrary[]>("plex_libraries"),
    addLibrary: (path: string, label: string) => invoke<void>("plex_add_library", { path, label }),
  },
  spotify: {
    status: () => invoke<SpotifyStatus>("spotify_status"),
    connect: (clientId: string) => invoke<SpotifyStatus>("spotify_connect", { clientId }),
    disconnect: () => invoke<void>("spotify_disconnect"),
    /** Access token for the in-app player (Web Playback SDK). */
    token: () => invoke<string>("spotify_token"),
    search: (q: string, offset = 0) => invoke<Page<SpTrack>>("spotify_search", { q, offset }),
    playlists: () => invoke<SpPlaylist[]>("spotify_playlists"),
    playlistItems: (id: string, offset = 0) => invoke<Page<SpTrack>>("spotify_playlist_items", { id, offset }),
    playlistCreate: (name: string, uris: string[] = []) => invoke<SpPlaylist>("spotify_playlist_create", { name, uris }),
    playlistAdd: (id: string, uris: string[]) => invoke<void>("spotify_playlist_add", { id, uris }),
    devices: () => invoke<SpDevice[]>("spotify_devices"),
    play: (opts: { device?: string | null; uris?: string[]; context?: string; position?: number }) =>
      invoke<void>("spotify_play", {
        device: opts.device ?? null,
        uris: opts.uris ?? [],
        context: opts.context ?? null,
        position: opts.position ?? null,
      }),
    /** Moves what Spotify has on to another device; true if it's playing there. */
    transfer: (device: string, playing: boolean) => invoke<boolean>("spotify_transfer", { device, playing }),
    control: (action: "pause" | "resume" | "next" | "previous") => invoke<void>("spotify_control", { action }),
    seek: (position: number) => invoke<void>("spotify_seek", { position }),
    volume: (volume: number) => invoke<void>("spotify_volume", { volume }),
    /** Spotify's own queue: what it plays next. */
    queue: () => invoke<SpTrack[]>("spotify_queue"),
    queueAdd: (uri: string) => invoke<void>("spotify_queue_add", { uri }),
    playback: () => invoke<SpPlayback | null>("spotify_playback"),
  },

  party: () => invoke<PartyState>("party_state"),
  partyStart: (pin?: string) => invoke<void>("party_start", { pin: pin ?? null }),
  partyStop: (pin: string) => invoke<void>("party_stop", { pin }),
  partyUnlock: (pin: string) => invoke<void>("party_unlock", { pin }),
  partyLock: () => invoke<void>("party_lock"),
  partyOptions: (guestLimit: number, idleSecs: number) => invoke<void>("party_options", { guestLimit, idleSecs }),
  partyChangePin: (pin: string) => invoke<void>("party_change_pin", { pin }),
};

export const on = {
  playerState: (f: (s: PlayerState) => void): Promise<UnlistenFn> =>
    listen<PlayerState>("player://state", (e) => f(e.payload)),
  position: (f: (track: number | null, position: number) => void) =>
    listen<[number | null, number]>("player://position", (e) => f(...e.payload)),
  playerError: (f: (e: { trackId: number; message: string }) => void) =>
    listen<{ trackId: number; message: string }>("player://error", (e) => f(e.payload)),
  spotifyJob: (f: (job: SpotifyJob) => void) => listen<SpotifyJob>("spotify://job", (e) => f(e.payload)),
  outputError: (f: (message: string) => void) => listen<string>("output://error", (e) => f(e.payload)),
  libraryChanged: (f: () => void) => listen("library://changed", () => f()),
  scan: (f: (s: ScanStatus) => void) => listen<ScanStatus>("library://scan", (e) => f(e.payload)),
  update: (f: (s: UpdateStatus) => void) => listen<UpdateStatus>("update://status", (e) => f(e.payload)),
  lookup: (f: (s: LookupStatus) => void) => listen<LookupStatus>("lookup://status", (e) => f(e.payload)),
  playlists: (f: () => void) => listen("playlists://changed", () => f()),
  party: (f: (s: PartyState) => void) => listen<PartyState>("party://state", (e) => f(e.payload)),
};

export const artUrl = (hash: string) => convertFileSrc(`${hash}.jpg`, "art");

export const fmt = (s: number) => {
  const t = Math.max(0, Math.floor(s));
  return `${Math.floor(t / 60)}:${String(t % 60).padStart(2, "0")}`;
};

/** Show a Rust error string, or anything else thrown. */
export const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
