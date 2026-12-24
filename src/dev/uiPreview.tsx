// Dev only: the real UI in a browser, on a made-up library, through Tauri's
// IPC mock. Open http://localhost:1420/ui-preview.html with `npm run dev`.
// Not part of the app build (only index.html is an entry).
import React from "react";
import ReactDOM from "react-dom/client";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import type { Album, Playlist, PlayerState, Track } from "../lib/api";

const ARTISTS = ["Neon Harbour", "The Velvet Static", "Mira Solé", "Kilowatt Kids", "Low Orbit", "Saffron Days", "Glasshouse", "DJ Paloma"];
const GENRES = ["Dance", "Indie", "Pop", "House", "Soul"];
const now = Math.floor(Date.now() / 1000);
const albums: Album[] = ARTISTS.map((artist, i) => ({
  id: i + 1,
  title: ["Night Swim", "Afterglow", "Paper Moons", "Overdrive", "Satellites", "Golden Hour", "Fragile Things", "Sunset Edits"][i],
  artist,
  year: 2015 + i,
  genre: GENRES[i % GENRES.length],
  art: null,
  colors: null,
  addedAt: now - i * 86400,
  trackCount: 6,
}));
const WORDS = ["Lights", "Fever", "Echoes", "Running", "Midnight", "Electric", "Stay", "Higher", "Ocean", "Signal", "Hearts", "Gravity"];
const tracks: Track[] = albums.flatMap((a, i) =>
  Array.from({ length: 6 }, (_, j) => ({
    id: i * 10 + j + 1,
    title: `${WORDS[(i * 5 + j) % WORDS.length]} ${WORDS[(i + j * 7) % WORDS.length]}`,
    artist: a.artist,
    albumId: a.id,
    genre: a.genre!,
    year: a.year,
    trackNo: j + 1,
    discNo: 1,
    duration: 180 + ((i * 37 + j * 23) % 120),
    hasLyrics: false,
    isVideo: false,
    playCount: 0,
    addedAt: a.addedAt,
  })),
);

let nextId = 3;
const playlists: Playlist[] = [
  { id: 1, name: "Friday warm-up", updatedAt: now, trackIds: [1, 12, 23, 34, 45, 56, 2, 13], missing: 0 },
  { id: 2, name: "Garden party", updatedAt: now, trackIds: [64, 3], missing: 1 },
];
const player: PlayerState = {
  current: 12,
  queue: [23, 34, 45],
  queuedBy: [null, null, null],
  locked: 0,
  playing: false,
  volume: 0.8,
  position: 42,
  autoDj: false,
  audioOk: true,
  mix: false,
  mixStyle: "blend",
  mixBpm: 6,
  tempoLeft: 0,
      scanning: false,
      level: true,
      saveTempo: false,
  outputs: true,
  output: null,
  outputError: null,
  more: 0,
  adding: [],
  mixed: false,
  external: [],
};

const spotifyOn = new URLSearchParams(location.search).get("spotify") !== "0";
const spTrack = (name: string, i: number) => ({
  uri: `spotify:track:${name}-${i}`,
  name,
  artists: ARTISTS[i % ARTISTS.length],
  album: albums[i % albums.length].title,
  image: null,
  duration: 150 + ((i * 41) % 150),
  url: "https://open.spotify.com/",
  explicit: i % 5 === 2,
});
const spPlaylists = [
  { id: "p1", uri: "spotify:playlist:1", name: "Summer 2026", image: null, total: 48, ownerId: "me", url: null },
  { id: "p2", uri: "spotify:playlist:2", name: "Discover Weekly", image: null, total: 30, ownerId: "spotify", url: null },
  { id: "p3", uri: "spotify:playlist:3", name: "Wedding dancefloor", image: null, total: 112, ownerId: "me", url: null },
];
let spPlayback: { playing: boolean; [k: string]: unknown } | null = null;

const changed = () => void emit("playlists://changed");
const playerChanged = () => void emit("player://state", { ...player });
const find = (id: number) => {
  const p = playlists.find((x) => x.id === id);
  if (!p) throw "That playlist no longer exists.";
  return p;
};
const name = (n: string) => {
  if (!n.trim()) throw "Give the playlist a name.";
  return n.trim();
};

mockWindows("main");
mockIPC(
  (cmd, a: any) => {
    switch (cmd) {
      case "library_snapshot":
        return { albums, tracks };
      case "list_sources":
        return [{ id: 1, path: "\\\\nas\\music", trackCount: tracks.length }];
      case "scan_status":
        return { running: false, done: 0, total: 0, phase: "", warning: null };
      case "player_state":
        return { ...player };
      case "player_play":
        player.current = a.ids[0];
        player.queue = a.ids.slice(1);
        player.queuedBy = player.queue.map(() => null);
        player.playing = true;
        return playerChanged();
      case "player_enqueue":
        player.queue = a.next ? [...a.ids, ...player.queue] : [...player.queue, ...a.ids];
        player.queuedBy = player.queue.map(() => null);
        return playerChanged();
      case "ma_status":
        return { connected: true, url: "http://homeassistant.local:8095", spotify: true };
      case "ma_players":
        return [
          { id: "echo", name: "Kitchen Echo", group: false },
          { id: "sonos", name: "Lounge Sonos", group: false },
        ];
      case "output_select":
        player.output = a.device;
        playerChanged();
        return 0;
      case "output_spotify":
        player.external = [{ id: -5, title: "Spotify song", artist: "ABBA", album: "Arrival", image: null, duration: 200, url: "https://open.spotify.com/", uri: "spotify:track:1", spotify: true }];
        player.queue.push(-5);
        player.queuedBy.push(null);
        return playerChanged();
      case "player_mix":
        player.mix = a.on;
        player.mixStyle = a.style;
        player.mixBpm = a.bpm;
        return playerChanged();
      case "player_auto_dj":
        player.autoDj = a.on;
        return playerChanged();
      case "player_shuffle":
        player.current = a.ids[0];
        player.queue = a.ids.slice(1, a.limit ?? undefined);
        player.queuedBy = player.queue.map(() => null);
        player.playing = true;
        return playerChanged();
      case "player_remove":
        player.queue.splice(a.index, 1);
        player.queuedBy.splice(a.index, 1);
        return playerChanged();
      case "party_state":
        return { active: false, locked: false, unlockedSecs: 0, hasPin: false, guestLimit: 3, idleSecs: 90, remoteUrl: null, qrSvg: null };
      case "lookup_status":
        return { enabled: false, running: false, done: 0, total: 0, phase: "", missingGenre: 0, missingArt: 0, foundGenres: 0, foundArt: 0 };
      case "update_status":
        return { configured: false, current: "dev", checking: false, available: null, notes: null, installing: false, progress: 0, error: null, lastChecked: null };
      case "lyrics_online":
        return false;
      case "playlists":
        return playlists.map((p) => ({ ...p, trackIds: [...p.trackIds] }));
      case "playlist_create": {
        const p = { id: nextId++, name: name(a.name), updatedAt: now, trackIds: [...new Set<number>(a.ids)], missing: 0 };
        playlists.push(p);
        playlists.sort((x, y) => x.name.localeCompare(y.name));
        changed();
        return p.id;
      }
      case "playlist_rename":
        find(a.id).name = name(a.name);
        return changed();
      case "playlist_delete":
        playlists.splice(playlists.indexOf(find(a.id)), 1);
        return changed();
      case "playlist_add": {
        const p = find(a.id);
        const add = (a.ids as number[]).filter((t, i, all) => !p.trackIds.includes(t) && all.indexOf(t) === i);
        p.trackIds.push(...add);
        changed();
        return add.length;
      }
      case "playlist_set":
        find(a.id).trackIds = [...a.ids];
        return changed();
      // Spotify, connected (add ?spotify=0 to see the setup screen).
      case "spotify_status":
        return {
          clientId: spotifyOn ? "0123456789abcdef0123456789abcdef" : null,
          connected: spotifyOn,
          user: "Jamie",
          userId: "me",
          redirectUri: "http://127.0.0.1:43821/callback",
        };
      case "spotify_search": {
        const items = Array.from({ length: 10 }, (_, i) => spTrack(`${a.q} ${["(Radio Edit)", "Remix", "Live", ""][i % 4]}`.trim(), a.offset + i));
        return { items, total: 40, next: a.offset + 10 < 40 ? a.offset + 10 : null };
      }
      case "spotify_playlists":
        return spPlaylists;
      case "spotify_playlist_items":
        return { items: Array.from({ length: 12 }, (_, i) => spTrack(WORDS[i % WORDS.length] + " Night", i)), total: 12, next: null };
      case "spotify_playlist_create": {
        const p = { id: `p${spPlaylists.length}`, uri: "spotify:playlist:x", name: a.name, image: null, total: a.uris.length, ownerId: "me", url: null };
        spPlaylists.unshift(p);
        return p;
      }
      case "spotify_playlist_add":
        spPlaylists.find((p) => p.id === a.id)!.total += a.uris.length;
        return null;
      case "spotify_devices":
        return [
          { id: "pc", name: "Living room PC", kind: "Computer", active: true },
          { id: "phone", name: "Jamie's phone", kind: "Smartphone", active: false },
        ];
      case "spotify_play":
        spPlayback = { playing: true, device: "Living room PC", track: spTrack(a.uris[0] ? "Picked song" : "Playlist song", 3), position: 0, volume: 0.5 };
        return null;
      case "spotify_transfer":
        if (spPlayback) spPlayback.device = a.device === "phone" ? "Jamie's phone" : "Living room PC";
        return !!spPlayback?.playing;
      case "spotify_control":
        if (spPlayback) spPlayback.playing = a.action !== "pause";
        return null;
      case "spotify_queue":
        return spPlayback ? [spTrack("Next song", 4), spTrack("Song after", 5)] : [];
      case "spotify_seek":
        if (spPlayback) spPlayback.position = a.position;
        return null;
      case "spotify_volume":
        if (spPlayback) spPlayback.volume = a.volume;
        return null;
      case "spotify_playback":
        return spPlayback;
      default:
        return null;
    }
  },
  { shouldMockEvents: true },
);

const { default: App } = await import("../App");
ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
