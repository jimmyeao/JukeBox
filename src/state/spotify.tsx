// Spotify connection state, its devices and what it's playing. Spotify data
// is held in memory only (its terms forbid storing it).
import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { api, type SpDevice, type SpPlayback, type SpPlaylist, type SpotifyStatus } from "../lib/api";

type Sp = {
  status: SpotifyStatus | null;
  connected: boolean;
  refresh: () => Promise<void>;
  playlists: SpPlaylist[] | null;
  loadPlaylists: () => Promise<SpPlaylist[]>;
  /** Playlists the user may add songs to (their own). */
  editable: SpPlaylist[];
  playback: SpPlayback | null;
  pollSoon: () => void;
  device: string | null;
  setDevice: (id: string | null) => void;
  /** Plays on the chosen device, the active one, or the first available. */
  play: (opts: { uris?: string[]; context?: string; position?: number }) => Promise<void>;
};

const Ctx = createContext<Sp | null>(null);

export function SpotifyProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<SpotifyStatus | null>(null);
  const [playlists, setPlaylists] = useState<SpPlaylist[] | null>(null);
  const [playback, setPlayback] = useState<SpPlayback | null>(null);
  const [device, setDeviceState] = useState<string | null>(() => localStorage.getItem("jb-sp-device"));
  const [tick, setTick] = useState(0);
  const connected = !!status?.connected;

  const refresh = useCallback(() => api.spotify.status().then(setStatus).catch(() => setStatus(null)), []);
  useEffect(() => void refresh(), [refresh]);
  useEffect(() => {
    if (!connected) {
      setPlaylists(null);
      setPlayback(null);
    }
  }, [connected]);

  const loadPlaylists = useCallback(() => api.spotify.playlists().then((p) => (setPlaylists(p), p)), []);

  // What Spotify is playing: every 5 s while the window is visible.
  useEffect(() => {
    if (!connected) return;
    let stop = false;
    const poll = () => {
      if (document.hidden) return;
      api.spotify
        .playback()
        .then((p) => !stop && setPlayback(p))
        .catch(() => {});
    };
    poll();
    const t = window.setInterval(poll, 5000);
    return () => {
      stop = true;
      window.clearInterval(t);
    };
  }, [connected, tick]);
  const pollSoon = useCallback(() => window.setTimeout(() => setTick((n) => n + 1), 700), []);

  const setDevice = useCallback((id: string | null) => {
    setDeviceState(id);
    if (id) localStorage.setItem("jb-sp-device", id);
    else localStorage.removeItem("jb-sp-device");
  }, []);

  const play = useCallback(
    async (opts: { uris?: string[]; context?: string; position?: number }) => {
      const devs: SpDevice[] = await api.spotify.devices();
      if (!devs.length) {
        throw "No Spotify device is available. Open Spotify on this PC, your phone or a speaker, then try again.";
      }
      const id = devs.find((d) => d.id === device)?.id ?? devs.find((d) => d.active)?.id ?? devs[0].id;
      await api.spotify.play({ ...opts, device: id });
      pollSoon();
    },
    [device, pollSoon],
  );

  const value = useMemo<Sp>(
    () => ({
      status,
      connected,
      refresh,
      playlists,
      loadPlaylists,
      editable: (playlists ?? []).filter((p) => p.ownerId === status?.userId),
      playback,
      pollSoon,
      device,
      setDevice,
      play,
    }),
    [status, connected, refresh, playlists, loadPlaylists, playback, pollSoon, device, setDevice, play],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useSpotify() {
  const v = useContext(Ctx);
  if (!v) throw new Error("useSpotify outside SpotifyProvider");
  return v;
}
