import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, on, type Album, type Playlist, type ScanStatus, type Source, type Track } from "../lib/api";
import { credits, knownArtists } from "../lib/credits";

/** An artist on the Artists page: collaborations and guest spots filed under
 *  the main artist. */
export type Artist = { name: string; cover?: Album; songs: number };

/** Fewer songs than this is a single or an EP, not an album. */
export const MIN_ALBUM_TRACKS = 4;

export type Genre = { name: string; count: number; colors: [string, string] };

type Lib = {
  ready: boolean;
  albums: Album[];
  /** Albums with enough songs to be an album (singles and EPs left out:
   *  their songs are still under Songs and the artist). */
  fullAlbums: Album[];
  /** Main artists, A to Z. */
  artists: Artist[];
  /** Everyone credited on a song, main artist first. */
  creditsOf: (t: Track) => string[];
  tracks: Track[];
  sources: Source[];
  playlists: Playlist[];
  playlist: (id: number) => Playlist | undefined;
  scan: ScanStatus;
  album: (id: number) => Album | undefined;
  track: (id: number) => Track | undefined;
  tracksForAlbum: (id: number) => Track[];
  genres: Genre[];
  refresh: () => void;
};

// Stage-lamp colours for genre tiles; cycles for genres beyond the palette.
const PALETTE: [string, string][] = [
  ["#3BE0F0", "#6D3BF5"],
  ["#FF3EA5", "#FF9A3E"],
  ["#F5C842", "#E2335F"],
  ["#E2335F", "#3A1C71"],
  ["#F2A65A", "#2C6E8F"],
  ["#FF7A59", "#8B5CF6"],
  ["#20E3B2", "#2A2C63"],
  ["#C9B8FF", "#6D3BF5"],
];

export function hashColors(s: string): [string, string] {
  let h = 0;
  for (const c of s) h = (h * 31 + c.charCodeAt(0)) | 0;
  return PALETTE[Math.abs(h) % PALETTE.length];
}

export const UNKNOWN = "Unknown genre";

const Ctx = createContext<Lib | null>(null);

export function LibraryProvider({ children }: { children: ReactNode }) {
  const [ready, setReady] = useState(false);
  const [albums, setAlbums] = useState<Album[]>([]);
  const [tracks, setTracks] = useState<Track[]>([]);
  const [sources, setSources] = useState<Source[]>([]);
  const [playlists, setPlaylists] = useState<Playlist[]>([]);
  const [scan, setScan] = useState<ScanStatus>({ running: false, done: 0, total: 0, phase: "" });
  const pending = useRef<number | null>(null);

  const refresh = useCallback(() => {
    // Playlists hold track ids, which a scan can change: reload them together.
    Promise.all([api.snapshot(), api.sources(), api.playlists()]).then(([snap, src, pls]) => {
      setAlbums(snap.albums);
      setTracks(snap.tracks);
      setSources(src);
      setPlaylists(pls);
      setReady(true);
    });
  }, []);

  useEffect(() => {
    refresh();
    api.scanStatus().then(setScan);
    // Scans emit "changed" after every batch; coalesce reloads.
    const u1 = on.libraryChanged(() => {
      if (pending.current) return;
      pending.current = window.setTimeout(() => {
        pending.current = null;
        refresh();
      }, 600);
    });
    const u2 = on.scan(setScan);
    const u3 = on.playlists(() => api.playlists().then(setPlaylists));
    return () => {
      u1.then((f) => f());
      u2.then((f) => f());
      u3.then((f) => f());
    };
  }, [refresh]);

  const value = useMemo<Lib>(() => {
    const albumMap = new Map(albums.map((a) => [a.id, a]));
    const trackMap = new Map(tracks.map((t) => [t.id, t]));
    const playlistMap = new Map(playlists.map((p) => [p.id, p]));
    const byAlbum = new Map<number, Track[]>();
    const genreCount = new Map<string, number>();
    for (const t of tracks) {
      (byAlbum.get(t.albumId) ?? byAlbum.set(t.albumId, []).get(t.albumId)!).push(t);
      genreCount.set(t.genre, (genreCount.get(t.genre) ?? 0) + 1);
    }
    for (const list of byAlbum.values()) {
      list.sort((a, b) => (a.discNo ?? 0) - (b.discNo ?? 0) || (a.trackNo ?? 0) - (b.trackNo ?? 0) || a.title.localeCompare(b.title));
    }
    const genres = [...genreCount.entries()]
      // Biggest first; "Unknown genre" always last.
      .sort((a, b) => Number(a[0] === UNKNOWN) - Number(b[0] === UNKNOWN) || b[1] - a[1])
      .map(([name, count]) => ({ name, count, colors: hashColors(name) }));
    const fullAlbums = albums.filter((a) => (byAlbum.get(a.id)?.length ?? 0) >= MIN_ALBUM_TRACKS);

    const known = knownArtists(tracks.map((t) => t.artist));
    const creditMemo = new Map<string, string[]>();
    const creditsOf = (t: Track) => {
      let c = creditMemo.get(t.artist);
      if (!c) creditMemo.set(t.artist, (c = t.artist ? credits(t.artist, known) : []));
      return c;
    };
    // Pictured by their own release with art, the biggest; a compilation only
    // if there's nothing else.
    const best = new Map<string, { cover?: Album; score: number; songs: number }>();
    for (const t of tracks) {
      const main = creditsOf(t)[0];
      if (!main) continue;
      const al = albumMap.get(t.albumId);
      const own = al ? credits(al.artist, known)[0] === main : false;
      const score = al?.art ? (own ? 1_000_000 : 0) + (byAlbum.get(al.id)?.length ?? 0) + 1 : 0;
      const b = best.get(main) ?? best.set(main, { score: -1, songs: 0 }).get(main)!;
      b.songs++;
      if (score > b.score) {
        b.score = score;
        b.cover = al;
      }
    }
    const artists: Artist[] = [...best.entries()]
      .map(([name, b]) => ({ name, cover: b.cover, songs: b.songs }))
      .sort((a, b) => a.name.localeCompare(b.name));

    return {
      ready,
      albums,
      fullAlbums,
      artists,
      creditsOf,
      tracks,
      sources,
      playlists,
      playlist: (id) => playlistMap.get(id),
      scan,
      album: (id) => albumMap.get(id),
      track: (id) => trackMap.get(id),
      tracksForAlbum: (id) => byAlbum.get(id) ?? [],
      genres,
      refresh,
    };
  }, [ready, albums, tracks, sources, playlists, scan, refresh]);

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useLibrary() {
  const v = useContext(Ctx);
  if (!v) throw new Error("useLibrary outside LibraryProvider");
  return v;
}
