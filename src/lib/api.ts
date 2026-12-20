// Typed bridge to the Rust core (src-tauri/src/commands.rs).
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Album = {
  id: number;
  title: string;
  artist: string;
  year: number | null;
  genre: string | null;
  art: string | null;
  colors: [string, string] | null;
  addedAt: number;
  trackCount: number;
};

export type Track = {
  id: number;
  title: string;
  artist: string;
  albumId: number;
  genre: string;
  year: number | null;
  trackNo: number | null;
  discNo: number | null;
  duration: number;
  hasLyrics: boolean;
  isVideo: boolean;
  playCount: number;
  addedAt: number;
};

export type Playlist = {
  id: number;
  name: string;
  updatedAt: number;
  /** Songs available now, in order. */
  trackIds: number[];
  /** Songs whose files can't be found right now (offline share, moved). */
  missing: number;
};

// Spotify: a separate source played through the user's own Spotify app
// (Connect). Its data is fetched live and never stored by JukeBox.
export type SpotifyStatus = {
  clientId: string | null;
  connected: boolean;
  user: string | null;
  userId: string | null;
  redirectUri: string;
  /** Signed in before in-app playback: sign in again to allow it. */
  needsReconnect: boolean;
};
export type SpTrack = {
  uri: string;
  name: string;
  artists: string;
  album: string;
  image: string | null;
  duration: number;
  /** Link back to Spotify, shown with its songs. */
  url: string | null;
  explicit: boolean;
};
export type SpPlaylist = { id: string; uri: string; name: string; image: string | null; total: number; ownerId: string; url: string | null };
export type SpDevice = { id: string | null; name: string; kind: string; active: boolean };
export type SpPlayback = { playing: boolean; device: string | null; track: SpTrack | null; position: number };
export type Page<T> = { items: T[]; total: number; next: number | null };

export type Source = { id: number; path: string; trackCount: number; label: string | null };
export type Folder = { name: string; path: string; count: number; sampleId: number };
export type FolderListing = { folders: Folder[]; trackIds: number[]; allIds: number[] };
export type PlexStatus = { connected: boolean; user: string | null };
export type PlexLibrary = { server: string; serverId: string; key: string; title: string; path: string; reachable: boolean };
export type ScanStatus = { running: boolean; done: number; total: number; phase: string };

export type PlayerState = {
  current: number | null;
  queue: number[];
  /** Guest name per queue entry (null for host picks and Auto-DJ). */
  queuedBy: (string | null)[];
  locked: number;
  playing: boolean;
  volume: number;
  position: number;
  autoDj: boolean;
  mix: boolean;
  mixStyle: "blend" | "filter";
  /** Songs further apart than this many BPM fade instead of beat-matching. */
  mixBpm: number;
  /** Songs whose tempo the background pass hasn't measured yet. */
  tempoLeft: number;
  audioOk: boolean;
  /** A library scan is running; playback waits for it. */
  scanning: boolean;
  /** Songs are levelled to the same loudness. */
  level: boolean;
  /** Measured tempos are saved into the music files. */
  saveTempo: boolean;
};

export type UpdateStatus = {
  configured: boolean;
  current: string;
  checking: boolean;
  available: string | null;
  notes: string | null;
  installing: boolean;
  progress: number;
  error: string | null;
  lastChecked: number | null;
};

export type PartyState = {
  active: boolean;
  /** Host controls locked (party on, PIN not recently entered). */
  locked: boolean;
  unlockedSecs: number;
  hasPin: boolean;
  guestLimit: number;
  idleSecs: number;
  remoteUrl: string | null;
  qrSvg: string | null;
};

export type LookupStatus = {
  enabled: boolean;
  running: boolean;
  done: number;
  total: number;
  phase: string;
  missingGenre: number;
  missingArt: number;
  foundGenres: number;
  foundArt: number;
};

export const api = {
  /** Beat grid and sections (analysed once per track, then cached). */
  trackAnalysis: (trackId: number) =>
    invoke<string | null>("track_analysis", { trackId }).then((j) => (j ? JSON.parse(j) : null)),
  snapshot: () => invoke<{ albums: Album[]; tracks: Track[] }>("library_snapshot"),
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
    control: (action: "pause" | "resume" | "next" | "previous") => invoke<void>("spotify_control", { action }),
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
  playerError: (f: (e: { trackId: number; message: string }) => void) =>
    listen<{ trackId: number; message: string }>("player://error", (e) => f(e.payload)),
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
