// Mirror of the Rust player (src-tauri/src/player.rs). Rust owns the queue;
// this just renders `player://state` and sends commands.
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { api, errText, on, type PlayerState, type Track } from "../lib/api";
import { useLibrary } from "./library";
import { useToast } from "../components/Toast";

type Player = {
  s: PlayerState;
  current: Track | null;
  /** `index` is the position in Rust's queue (for remove/move). */
  queue: { index: number; track: Track; by: string | null }[];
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
};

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
    return () => {
      live = false;
      u3.then((f) => f());
      u1.then((f) => f());
      u2.then((f) => f());
    };
  }, [toast]);

  const queue = useMemo(() => s.queue
    .map((id, index) => ({ index, track: lib.track(id), by: s.queuedBy[index] ?? null }))
    .filter((x): x is { index: number; track: Track; by: string | null } => !!x.track),
    [s.queue, s.queuedBy, lib]);

  const value = useMemo<Player>(
    () => ({
      s,
      current: s.current != null ? lib.track(s.current) ?? null : null,
      queue,
      nowPlayingOpen,
      setNowPlaying,
      run: (p) => p.catch((e) => toast(errText(e))),
    }),
    [s, lib, queue, nowPlayingOpen, toast],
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
