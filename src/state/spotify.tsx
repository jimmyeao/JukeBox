// Spotify connection state, its devices and what it's playing. Spotify data
// is held in memory only (its terms forbid storing it).
//
// In-app playback uses Spotify's Web Playback SDK: JukeBox becomes a Spotify
// Connect device called "JukeBox" (Premium; needs Widevine, which WebView2 on
// Windows has). Its audio stays separate from our engine: never mixed,
// crossfaded or visualised (Developer Policy III.6, III.7, III.13).
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, type SpDevice, type SpPlayback, type SpPlaylist, type SpotifyStatus, type SpTrack } from "../lib/api";
import { usePlayer } from "./player";

/** The device id that means "this JukeBox" in the device picker. */
export const IN_APP = "jukebox";

type InApp = { ready: boolean; deviceId: string | null; error: string | null };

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
  /** Chosen device: IN_APP, a Spotify device id, or null for the default. */
  device: string | null;
  setDevice: (id: string | null) => void;
  inApp: InApp;
  /** Plays in JukeBox when it can, else on the chosen or active device. */
  play: (opts: { uris?: string[]; context?: string; position?: number }) => Promise<void>;
  /** Pause, resume, next, previous: in-app directly, elsewhere via the Web API. */
  control: (action: "pause" | "resume" | "next" | "previous") => Promise<void>;
  /**
   * Spotify, playing inside JukeBox, is what's on: the player bar shows it.
   * Set when a Spotify song starts here; cleared when JukeBox's own music starts.
   */
  active: SpPlayback | null;
  /** Position in the in-app Spotify song now, in seconds. */
  position: () => number;
  seek: (secs: number) => Promise<void>;
};

const Ctx = createContext<Sp | null>(null);

/* Minimal types for the SDK (https://sdk.scdn.co/spotify-player.js). */
type SdkTrack = {
  uri: string;
  name: string;
  duration_ms: number;
  artists: { name: string }[];
  album: { name: string; images: { url: string; width?: number }[] };
};
type SdkState = { paused: boolean; position: number; track_window: { current_track: SdkTrack | null } } | null;
type SdkPlayer = {
  connect(): Promise<boolean>;
  disconnect(): void;
  addListener(ev: string, cb: (x: any) => void): void; // eslint-disable-line @typescript-eslint/no-explicit-any
  pause(): Promise<void>;
  resume(): Promise<void>;
  togglePlay(): Promise<void>;
  nextTrack(): Promise<void>;
  previousTrack(): Promise<void>;
  setVolume(v: number): Promise<void>;
  seek(ms: number): Promise<void>;
  activateElement(): Promise<void>;
};
declare global {
  interface Window {
    onSpotifyWebPlaybackSDKReady?: () => void;
    Spotify?: { Player: new (o: { name: string; getOAuthToken: (cb: (t: string) => void) => void; volume: number }) => SdkPlayer };
  }
}

/** The page's one Spotify player, kept on window so dev reloads reuse it. */
type Shared = {
  player: SdkPlayer | null;
  connected: boolean;
  deviceId: string | null;
  on: Record<string, ((x: any) => void) | undefined>; // eslint-disable-line @typescript-eslint/no-explicit-any
};
const shared: Shared = ((window as unknown as { __jbSpotify?: Shared }).__jbSpotify ??= {
  player: null,
  connected: false,
  deviceId: null,
  on: {},
});

let sdkLoading: Promise<void> | null = null;
function loadSdk(): Promise<void> {
  if (window.Spotify) return Promise.resolve();
  sdkLoading ??= new Promise((resolve, reject) => {
    window.onSpotifyWebPlaybackSDKReady = () => resolve();
    const s = document.createElement("script");
    s.src = "https://sdk.scdn.co/spotify-player.js";
    s.async = true;
    s.onerror = () => {
      sdkLoading = null;
      reject("Couldn't load Spotify's player. Check the internet connection.");
    };
    document.head.appendChild(s);
  });
  return sdkLoading;
}

const sdkTrack = (t: SdkTrack): SpTrack => ({
  uri: t.uri,
  name: t.name,
  artists: t.artists.map((a) => a.name).join(", "),
  album: t.album.name,
  image: (t.album.images.find((i) => (i.width ?? 0) <= 320) ?? t.album.images[0])?.url ?? null,
  duration: t.duration_ms / 1000,
  url: t.uri.startsWith("spotify:track:") ? `https://open.spotify.com/track/${t.uri.slice(14)}` : null,
  explicit: false,
});

export function SpotifyProvider({ children }: { children: ReactNode }) {
  const { s: local } = usePlayer();
  const [status, setStatus] = useState<SpotifyStatus | null>(null);
  const [playlists, setPlaylists] = useState<SpPlaylist[] | null>(null);
  const [remote, setRemote] = useState<SpPlayback | null>(null);
  const [mine, setMine] = useState<SpPlayback | null>(null);
  const [device, setDeviceState] = useState<string | null>(() => localStorage.getItem("jb-sp-device"));
  const [inApp, setInApp] = useState<InApp>({ ready: false, deviceId: null, error: null });
  const [tick, setTick] = useState(0);
  const [source, setSource] = useState<"local" | "spotify">("local");
  const at = useRef({ pos: 0, when: 0, playing: false });
  const player = useRef<SdkPlayer | null>(null);
  const connected = !!status?.connected;
  const canStream = connected && !status?.needsReconnect;

  const refresh = useCallback(() => api.spotify.status().then(setStatus).catch(() => setStatus(null)), []);
  useEffect(() => void refresh(), [refresh]);
  useEffect(() => {
    if (!connected) {
      setPlaylists(null);
      setRemote(null);
    }
  }, [connected]);

  const loadPlaylists = useCallback(() => api.spotify.playlists().then((p) => (setPlaylists(p), p)), []);

  // The in-app player: a Spotify Connect device inside JukeBox. Exactly one
  // per page, ever: two players share Spotify's device id in this web view,
  // so both would play the same song (an echo). Re-renders, sign-outs and
  // dev reloads reuse it and only swap the handlers below.
  useEffect(() => {
    const fail = (why: string) => (e: { message: string }) =>
      setInApp({ ready: false, deviceId: null, error: `${why} (${e.message})` });
    shared.on = {
      ready: ({ device_id }) => setInApp({ ready: true, deviceId: device_id, error: null }),
      not_ready: () => setInApp((x) => ({ ...x, ready: false })),
      initialization_error: fail("This PC can't play Spotify in JukeBox: its web view lacks the copy protection Spotify needs"),
      authentication_error: fail("Spotify sign-in for playback failed. Disconnect and connect again"),
      account_error: fail("Playing Spotify in JukeBox needs Spotify Premium"),
      playback_error: (e: { message: string }) => setInApp((x) => ({ ...x, error: `Spotify couldn't play that (${e.message})` })),
      player_state_changed: (st: SdkState) => {
        const t = st?.track_window.current_track;
        at.current = { pos: (st?.position ?? 0) / 1000, when: performance.now(), playing: !!st && !st.paused };
        if (st && !st.paused) setSource("spotify");
        setMine(t ? { playing: !st!.paused, device: "JukeBox", track: sdkTrack(t), position: st!.position / 1000 } : null);
      },
      tokenError: (e: unknown) => setInApp((x) => ({ ...x, error: String(e) })),
    };
    if (shared.deviceId) setInApp({ ready: true, deviceId: shared.deviceId, error: null });
  }, []);

  useEffect(() => {
    if (!canStream) {
      // Signed out: take the device away, but keep the one player for later.
      if (shared.connected) {
        shared.player?.disconnect();
        shared.connected = false;
        shared.deviceId = null;
      }
      setInApp({ ready: false, deviceId: null, error: null });
      setMine(null);
      player.current = null;
      return;
    }
    let live = true;
    loadSdk()
      .then(() => {
        if (!live || !window.Spotify) return;
        if (!shared.player) {
          const p = new window.Spotify.Player({
            name: "JukeBox",
            volume: 0.7,
            getOAuthToken: (cb) => {
              api.spotify.token().then(cb).catch((e) => shared.on.tokenError?.(e));
            },
          });
          for (const ev of ["ready", "not_ready", "initialization_error", "authentication_error", "account_error", "playback_error", "player_state_changed"]) {
            p.addListener(ev, (x) => {
              if (ev === "ready") shared.deviceId = x.device_id;
              if (ev === "not_ready") shared.deviceId = null;
              shared.on[ev]?.(x);
            });
          }
          shared.player = p;
          window.addEventListener("beforeunload", () => p.disconnect());
        }
        player.current = shared.player;
        if (!shared.connected) {
          shared.connected = true;
          void shared.player.connect();
        }
      })
      .catch((e) => setInApp({ ready: false, deviceId: null, error: String(e) }));
    return () => {
      live = false;
    };
  }, [canStream]);

  // One volume control: JukeBox's slider sets Spotify's in-app volume too.
  useEffect(() => {
    void player.current?.setVolume(Math.max(0, Math.min(1, local.volume)));
  }, [local.volume, inApp.ready]);

  // Never two songs at once: when JukeBox's own music starts, Spotify pauses
  // and the player bar goes back to it.
  useEffect(() => {
    if (!local.playing) return;
    setSource("local");
    void player.current?.pause();
  }, [local.playing]);

  // What Spotify plays on other devices: every 5 s while the window is visible.
  useEffect(() => {
    if (!connected) return;
    let stop = false;
    const poll = () => {
      if (document.hidden) return;
      api.spotify
        .playback()
        .then((p) => !stop && setRemote(p))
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

  const useInApp = inApp.ready && (device === null || device === IN_APP);

  const play = useCallback(
    async (opts: { uris?: string[]; context?: string; position?: number }) => {
      if (useInApp && inApp.deviceId) {
        // Counts as the user's gesture, so the web view lets audio start.
        await player.current?.activateElement().catch(() => {});
        await api.spotify.play({ ...opts, device: inApp.deviceId });
        setSource("spotify");
        return;
      }
      if (device === IN_APP || (device === null && canStream)) {
        throw inApp.error ?? "JukeBox's Spotify player is still starting. Try again in a moment.";
      }
      const devs: SpDevice[] = await api.spotify.devices();
      if (!devs.length) {
        throw "No Spotify device is available. Open Spotify on this computer, your phone or a speaker, then try again.";
      }
      const id = devs.find((d) => d.id === device)?.id ?? devs.find((d) => d.active)?.id ?? devs[0].id;
      await api.spotify.play({ ...opts, device: id });
      pollSoon();
    },
    [useInApp, inApp.deviceId, inApp.error, device, canStream, pollSoon],
  );

  // In-app playback wins over the poll, which lags by up to 5 s.
  const playback = mine?.track ? mine : remote?.device === "JukeBox" ? mine : remote;

  const control = useCallback(
    async (action: "pause" | "resume" | "next" | "previous") => {
      const p = player.current;
      if (p && mine?.track) {
        await { pause: () => p.pause(), resume: () => p.resume(), next: () => p.nextTrack(), previous: () => p.previousTrack() }[action]();
        return;
      }
      await api.spotify.control(action);
      pollSoon();
    },
    [mine?.track, pollSoon],
  );

  const active = source === "spotify" && mine?.track ? mine : null;
  const position = useCallback(() => {
    const a = at.current;
    return a.pos + (a.playing ? (performance.now() - a.when) / 1000 : 0);
  }, []);
  const seek = useCallback(async (secs: number) => {
    await player.current?.seek(Math.round(secs * 1000));
  }, []);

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
      inApp,
      play,
      control,
      active,
      position,
      seek,
    }),
    [status, connected, refresh, playlists, loadPlaylists, playback, pollSoon, device, setDevice, inApp, play, control, active, position, seek],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useSpotify() {
  const v = useContext(Ctx);
  if (!v) throw new Error("useSpotify outside SpotifyProvider");
  return v;
}
