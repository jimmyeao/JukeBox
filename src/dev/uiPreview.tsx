// Dev only: the real UI in a browser, on a made-up library, through Tauri's
// IPC mock. Open http://localhost:1420/ui-preview.html with `npm run dev`.
// Not part of the app build (only index.html is an entry).
import React from "react";
import ReactDOM from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";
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
};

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

mockIPC(
  (cmd, a: any) => {
    switch (cmd) {
      case "library_snapshot":
        return { albums, tracks };
      case "list_sources":
        return [{ id: 1, path: "\\\\nas\\music", trackCount: tracks.length }];
      case "scan_status":
        return { running: false, done: 0, total: 0, phase: "" };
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
