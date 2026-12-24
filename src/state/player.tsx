// Mirror of the Rust player (src-tauri/src/player.rs). Rust owns the queue;
// this just renders `player://state` and sends commands.
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { api, errText, on, type ExtTrack, type PlayerState, type Track } from "../lib/api";
import { useLibrary } from "./library";
import { useToast } from "../components/Toast";

type Player = {
  s: PlayerState;
  current: Track | null;
  /** `index` is the position in Rust's queue (for remove/move). */
  queue: { index: number; track: Track; by: string | null }[];
  /** The current song's details when it isn't in the library (e.g. Spotify). */
  external: ExtTrack | null;
  /** The same for any song in the queue. */
  ext: (id: number) => ExtTrack | null;
  nowPlayingOpen: boolean;
  setNowPlaying: (open: boolean) => void;
  run: (p: Promise<unknown>) => void;
};

const initial: PlayerState = {
  current: null,
  queue: [],
  queuedBy: [],
  locked: 0,
  playing: false,
  volume: 0.7,
  position: 0,
  autoDj: true,
  mix: false,
  mixStyle: "blend",
  mixBpm: 6,
  tempoLeft: 0,
  scanning: false,
  level: true,
  saveTempo: false,
  audioOk: true,
  outputs: false,
  output: null,
  outputError: null,
  more: 0,
  adding: [],
  mixed: false,
  external: [],
};

const asTrack = (t: ExtTrack): Track => ({
  id: t.id,
  title: t.title,
  artist: t.artist,
  albumId: 0,
  genre: "music",
  year: null,
  trackNo: null,
  discNo: null,
  duration: t.duration,
  hasLyrics: false,
  isVideo: false,
  playCount: 0,
  addedAt: 0,
});

const Ctx = createContext<Player | null>(null);
// Changes only when the track changes, so long lists can highlight the
// current row without re-rendering on every position tick.
const CurrentCtx = createContext<number | null>(null);

export function PlayerProvider({ children }: { children: ReactNode }) {
  const lib = useLibrary();
  const toast = useToast();
  const [s, setS] = useState<PlayerState>(initial);
  const [nowPlayingOpen, setNowPlaying] = useState(false);

  useEffect(() => {
    let live = true;
    let received = false;
    const u1 = on.playerState((state) => { received = true; setS(state); });
    const u3 = on.position((id, position) =>
      setS((prev) => prev.current === id ? { ...prev, position } : prev));
    // Subscribe first so a change while loading cannot be missed or overwritten.
    Promise.all([u1, u3]).then(() => api.state()).then((state) => {
      if (live && !received) setS(state);
    }).catch((error) => { if (live) toast(errText(error)); });
    const u2 = on.playerError(({ message }) => toast(`Couldn't play that song: ${message}`));
    const u4 = on.outputError(toast);
    return () => {
      live = false;
      u4.then((f) => f());
      u3.then((f) => f());
      u1.then((f) => f());
      u2.then((f) => f());
    };
  }, [toast]);

  // Position ticks keep the same `external` array, so songs keep their identity.
  const others = useMemo(() => new Map(s.external.map((t) => [t.id, { t, track: asTrack(t) }])), [s.external]);
  const queue = useMemo(() => s.queue
    .map((id, index) => ({ index, track: id < 0 ? others.get(id)?.track : lib.track(id), by: s.queuedBy[index] ?? null }))
    .filter((x): x is { index: number; track: Track; by: string | null } => !!x.track),
    [s.queue, s.queuedBy, lib, others]);

  const value = useMemo<Player>(
    () => ({
      s,
      current: s.current == null ? null : (s.current < 0 ? others.get(s.current)?.track : lib.track(s.current)) ?? null,
      external: (s.current != null && others.get(s.current)?.t) || null,
      ext: (id) => others.get(id)?.t ?? null,
      queue,
      nowPlayingOpen,
      setNowPlaying,
      run: (p) => p.catch((e) => toast(errText(e))),
    }),
    [s, lib, others, queue, nowPlayingOpen, toast],
  );
  return (
    <Ctx.Provider value={value}>
      <CurrentCtx.Provider value={s.current}>{children}</CurrentCtx.Provider>
    </Ctx.Provider>
  );
}

export const useCurrentId = () => useContext(CurrentCtx);

export function usePlayer() {
  const v = useContext(Ctx);
  if (!v) throw new Error("usePlayer outside PlayerProvider");
  return v;
}
