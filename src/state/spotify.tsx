// Spotify connection state, its devices and what it's playing. Spotify data
// is held in memory only (its terms forbid storing it).
//
// In-app playback uses Spotify's Web Playback SDK: JukeBox becomes a Spotify
// Connect device called "JukeBox" (Premium; needs Widevine, which WebView2 on
// Windows has). Its audio stays separate from our engine: never mixed,
// crossfaded or visualised (Developer Policy III.6, III.7, III.13).
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, on, errText, type SpDevice, type SpPlayback, type SpPlaylist, type SpotifyStatus, type SpTrack } from "../lib/api";
import { usePlayer } from "./player";
import { useToast } from "../components/Toast";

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
  /** Chooses the device, and moves Spotify's music there if any is on. */
  setDevice: (id: string) => Promise<void>;
  release: () => Promise<void>;
  inApp: InApp;
  /** Plays in JukeBox when it can, else on the chosen or active device. */
  play: (opts: { uris?: string[]; context?: string; position?: number; /** The one song in `uris`. */ track?: SpTrack }) => Promise<void>;
  /** Pause, resume, next, previous: in-app directly, elsewhere via the Web API. */
  control: (action: "pause" | "resume" | "next" | "previous") => Promise<void>;
  /**
   * Spotify is what's on, here or on another device: the player bar shows it.
   * Set when Spotify starts from JukeBox, or plays while JukeBox has no song of
   * its own; cleared when JukeBox's own music starts.
   */
  active: SpPlayback | null;
  /** Something is playing that a tapped Spotify song should queue behind. */
  queues: boolean;
  /** `active` plays on another device, not in JukeBox. */
  elsewhere: boolean;
  /** Spotify's own queue while it's active (never mixed with JukeBox's). */
  upNext: SpTrack[];
  addToQueue: (track: SpTrack) => Promise<void>;
  /** Volume of the other device, 0 to 1. */
  setVolume: (v: number) => void;
  /** Position in the active Spotify song now, in seconds. */
  position: () => number;
  seek: (secs: number) => Promise<void>;
};

const Ctx = createContext<Sp | null>(null);

/* Minimal types for the SDK (https://sdk.scdn.co/spotify-player.js). */
type SdkTrack = {
  uri: string;
  linked_from?: { uri: string | null };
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
  const toast = useToast();
  // With a Music Assistant device selected, it plays Spotify songs too, in the
  // same queue as everything else, and Spotify's own players stand down.
  const cast = !!local.output;
  const [status, setStatus] = useState<SpotifyStatus | null>(null);
  const [playlists, setPlaylists] = useState<SpPlaylist[] | null>(null);
  const [remote, setRemote] = useState<SpPlayback | null>(null);
  const [mine, setMine] = useState<SpPlayback | null>(null);
  const [picked, setDeviceState] = useState<string | null>(() => localStorage.getItem("jb-sp-device"));
  // One of Spotify's own speakers, or this page's player.
  const device = picked;
  const [inApp, setInApp] = useState<InApp>({ ready: false, deviceId: null, error: null });
  const [tick, setTick] = useState(0);
  const [source, setSource] = useState<"local" | "spotify">("local");
  const [upNext, setUpNext] = useState<SpTrack[]>([]);
  const at = useRef({ pos: 0, when: 0, playing: false });
  const remoteAt = useRef({ pos: 0, when: 0, playing: false });
  const player = useRef<SdkPlayer | null>(null);
  const movedAt = useRef(-Infinity);
  // The song JukeBox's own queue has given this page to play. `id` is the uri
  // Spotify plays it under, which can differ from the one asked for.
  const job = useRef<{ token: number; uri: string; from: number; sent: boolean; id: string | null; began: number } | null>(null);
  // Just after such a song is taken away it may still start late: hush it.
  const hush = useRef(0);
  // Pausing with nothing loaded makes Spotify's player report an error.
  const pauseMine = useCallback(() => {
    if (at.current.playing) void player.current?.pause();
  }, []);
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
    const report = (r: { playing?: boolean; position?: number; ended?: boolean; error?: string }) => {
      const j = job.current;
      if (!j) return;
      if (r.ended || r.error) job.current = null;
      void api.spotifyJobReport({ token: j.token, playing: false, position: 0, ended: false, error: null, ...r });
    };
    const followJob = (st: SdkState) => {
      const j = job.current!;
      const t = st?.track_window.current_track;
      if (!st || !t) return;
      if (!j.id) {
        // Until the request went through, this can still be about an older song.
        const asked = t.uri === j.uri || t.linked_from?.uri === j.uri;
        if (st.paused || !(asked || j.sent)) return;
        j.id = t.uri;
        j.began = performance.now();
        if (j.from > 3) void player.current?.seek(Math.round(j.from * 1000));
      }
      if (t.uri !== j.id) {
        // Spotify went on to a song of its own choice.
        void player.current?.pause();
        return report({ ended: true });
      }
      // At its end a song rewinds and pauses; it can also do so while loading.
      if (st.paused && st.position === 0 && performance.now() - j.began > 3000) return report({ ended: true });
      report({ playing: !st.paused, position: j.from > 3 && st.position < 1000 && !st.paused ? j.from : st.position / 1000 });
    };
    const un = on.spotifyJob((d) => {
      const p = player.current;
      if (d.action === "play") {
        const j = { token: d.token, uri: d.uri, from: d.position, sent: false, id: null, began: 0 };
        job.current = j;
        setSource("local");
        const go = async () => {
          if (!p || !shared.deviceId) throw "JukeBox's Spotify player isn't ready. Check Spotify in Music sources, then press play.";
          await p.activateElement().catch(() => {});
          await api.spotifyJobPlay(shared.deviceId, d.uri);
          j.sent = true;
        };
        go().catch((e) => job.current === j && report({ error: errText(e) }));
        return;
      }
      const j = job.current;
      if (!j || j.token !== d.token) return;
      if (d.action === "forget") job.current = null;
      if (d.action === "stop") {
        job.current = null;
        hush.current = performance.now() + 4000;
        void p?.pause();
      }
      if (d.action === "pause") void p?.pause();
      if (d.action === "resume") void p?.resume();
      if (d.action === "seek") {
        j.from = 0;
        void p?.seek(Math.round(d.position * 1000));
      }
    });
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
        if (job.current) followJob(st);
        else if (st && !st.paused && performance.now() < hush.current) {
          void player.current?.pause();
          return;
        }
        at.current = { pos: (st?.position ?? 0) / 1000, when: performance.now(), playing: !!st && !st.paused };
        if (st && !st.paused) {
          if (!job.current) setSource("spotify");
          // It plays, so an earlier playback error no longer holds.
          setInApp((x) => (x.error ? { ...x, error: null } : x));
        }
        setMine(t ? { playing: !st!.paused, device: "JukeBox", track: sdkTrack(t), position: st!.position / 1000, volume: null } : null);
      },
      autoplay_failed: () => {
        if (job.current) report({ error: "Press play to start Spotify: after a reload it needs a tap first." });
      },
      tokenError: (e: unknown) => setInApp((x) => ({ ...x, error: String(e) })),
    };
    if (shared.deviceId) setInApp({ ready: true, deviceId: shared.deviceId, error: null });
    return () => void un.then((f) => f());
  }, []);
  const upAndRunning = inApp.ready;
  useEffect(() => {
    if (upAndRunning) void api.spotifyJobReady().catch(() => {});
  }, [upAndRunning]);
  // The web view only lets sound start after a tap: use the first one, since
  // the queue may reach a Spotify song with nobody near the screen.
  useEffect(() => {
    const tap = () => void player.current?.activateElement().catch(() => {});
    window.addEventListener("pointerdown", tap);
    return () => window.removeEventListener("pointerdown", tap);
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
          for (const ev of ["ready", "not_ready", "initialization_error", "authentication_error", "account_error", "playback_error", "autoplay_failed", "player_state_changed"]) {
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
  // On another device it pauses too, if the player bar was controlling it.
  const drivingOther = useRef(false);
  useEffect(() => {
    if (!local.playing) return;
    setSource("local");
    if (!job.current) pauseMine();
    if (!drivingOther.current) return;
    movedAt.current = -Infinity;
    api.spotify
      .control("pause")
      .then(() => setRemote((r) => r && { ...r, playing: false }))
      .catch((e) => toast(errText(e)));
  }, [local.playing, pauseMine, toast]);

  useEffect(() => {
    if (!cast) return;
    setSource("local");
    pauseMine();
  }, [cast, pauseMine]);

  // What Spotify plays on other devices: every 5 s while the window is visible.
  useEffect(() => {
    if (!connected || cast) return;
    let stop = false;
    const poll = () => {
      if (document.hidden) return;
      api.spotify
        .playback()
        .then((p) => {
          if (stop) return;
          remoteAt.current = { pos: p?.position ?? 0, when: performance.now(), playing: !!p?.playing };
          setRemote(p);
        })
        .catch(() => {});
    };
    poll();
    const t = window.setInterval(poll, 5000);
    return () => {
      stop = true;
      window.clearInterval(t);
    };
  }, [connected, cast, tick]);
  // Twice: speakers can take a couple of seconds to act.
  const pollSoon = useCallback(() => {
    for (const ms of [700, 2500]) window.setTimeout(() => setTick((n) => n + 1), ms);
  }, []);

  // Moves run one at a time. Just after one, Spotify may report the music as
  // paused or gone, so `movedAt` remembers that it was playing.
  const moves = useRef<Promise<unknown>>(Promise.resolve());
  const minePlaying = !!mine?.playing;
  const setDevice = useCallback(
    async (id: string) => {
      setDeviceState(id);
      localStorage.setItem("jb-sp-device", id);
      setInApp((x) => (x.ready && x.error ? { ...x, error: null } : x));
      const target = id === IN_APP ? inApp.deviceId : id;
      if (!target) return;
      // Counts as the user's gesture, so the web view lets audio start.
      if (id === IN_APP) void player.current?.activateElement().catch(() => {});
      const move = moves.current.then(async () => {
        const playing = await api.spotify.transfer(target, minePlaying || performance.now() - movedAt.current < 10_000);
        movedAt.current = playing ? performance.now() : -Infinity;
        if (playing) setSource("spotify");
        pollSoon();
      });
      moves.current = move.catch(() => {});
      await move;
    },
    [inApp.deviceId, minePlaying, pollSoon],
  );

  /** Leaves Spotify's own speaker, because the music plays elsewhere now. */
  const release = useCallback(async () => {
    setDeviceState(IN_APP);
    localStorage.setItem("jb-sp-device", IN_APP);
    movedAt.current = -Infinity;
    setSource("local");
    if (!remote?.playing || remote.device === "JukeBox") return;
    await api.spotify.control("pause");
    setRemote((r) => r && { ...r, playing: false });
  }, [remote]);

  // Spotify's own speakers only play Spotify, in a queue of their own.
  const onSpeaker = !cast && device !== null && device !== IN_APP;
  const useInApp = inApp.ready && (device === null || device === IN_APP);

  const play = useCallback(
    async (opts: { uris?: string[]; context?: string; position?: number; track?: SpTrack }) => {
      if (cast || (local.mixed && opts.track && !onSpeaker)) {
        await api.outputSpotify(opts.uris ?? [], opts.context ?? null, false, opts.track ?? null);
        return;
      }
      if (useInApp && inApp.deviceId) {
        // Counts as the user's gesture, so the web view lets audio start.
        hush.current = 0;
        await player.current?.activateElement().catch(() => {});
        await api.spotify.play({ uris: opts.uris, context: opts.context, position: opts.position, device: inApp.deviceId });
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
      await api.spotify.play({ uris: opts.uris, context: opts.context, position: opts.position, device: id });
      setSource("spotify");
      pollSoon();
    },
    [cast, local.mixed, onSpeaker, useInApp, inApp.deviceId, inApp.error, device, canStream, pollSoon],
  );

  // In-app playback wins over the poll, which lags by up to 5 s.
  const other = cast || remote?.device === "JukeBox" ? null : remote;
  // Playing a song for JukeBox's queue: the normal controls show that.
  const driven = !cast && local.playing && local.current != null && local.current < 0;
  const playback = cast || driven ? null : mine?.track ? mine : other;

  // Another device plays and JukeBox has no song of its own: show that one.
  const idle = local.current == null && !local.playing;
  const otherPlaying = !!other?.playing;
  useEffect(() => {
    if (idle && otherPlaying) setSource("spotify");
  }, [idle, otherPlaying]);

  const active = source === "spotify" && playback?.track ? playback : null;
  const elsewhere = !!active && active !== mine;
  // (A device's queue starts by itself if nothing is on.)
  const shares = cast || (local.mixed && !active && !onSpeaker);
  const queues = shares || !!active?.playing;
  useEffect(() => {
    drivingOther.current = elsewhere && !!active?.playing;
  }, [elsewhere, active?.playing]);
  const position = useCallback(() => {
    const a = (elsewhere ? remoteAt : at).current;
    return a.pos + (a.playing ? (performance.now() - a.when) / 1000 : 0);
  }, [elsewhere]);

  const control = useCallback(
    async (action: "pause" | "resume" | "next" | "previous") => {
      const p = player.current;
      if (action === "pause") movedAt.current = -Infinity;
      if (p && mine?.track) {
        await { pause: () => p.pause(), resume: () => p.resume(), next: () => p.nextTrack(), previous: () => p.previousTrack() }[action]();
        return;
      }
      await api.spotify.control(action);
      if (action === "pause" || action === "resume") {
        const playing = action === "resume";
        const a = remoteAt.current;
        const now = performance.now();
        remoteAt.current = { pos: a.pos + (a.playing ? (now - a.when) / 1000 : 0), when: now, playing };
        setRemote((r) => r && { ...r, playing });
      }
      pollSoon();
    },
    [mine?.track, pollSoon],
  );

  const seek = useCallback(
    async (secs: number) => {
      if (!elsewhere) {
        await player.current?.seek(Math.round(secs * 1000));
        return;
      }
      remoteAt.current = { ...remoteAt.current, pos: secs, when: performance.now() };
      await api.spotify.seek(secs);
      pollSoon();
    },
    [elsewhere, pollSoon],
  );

  // Dragging the slider sends only where it settles: Spotify limits requests.
  const volumeTimer = useRef(0);
  const setVolume = useCallback((v: number) => {
    setRemote((r) => r && { ...r, volume: v });
    window.clearTimeout(volumeTimer.current);
    volumeTimer.current = window.setTimeout(() => void api.spotify.volume(v).catch((e) => toast(errText(e))), 200);
  }, [toast]);

  const activeUri = active?.track?.uri;
  useEffect(() => {
    if (!activeUri) {
      setUpNext([]);
      return;
    }
    let live = true;
    api.spotify
      .queue()
      .then((q) => live && setUpNext(q))
      .catch((e) => console.warn("Spotify queue:", errText(e)));
    return () => {
      live = false;
    };
  }, [activeUri, tick]);
  const addToQueue = useCallback(
    async (t: SpTrack) => {
      if (shares) return api.outputSpotify([t.uri], null, true, t);
      await api.spotify.queueAdd(t.uri);
      pollSoon();
    },
    [shares, pollSoon],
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
      release,
      inApp,
      play,
      control,
      active,
      queues,
      elsewhere,
      upNext,
      addToQueue,
      setVolume,
      position,
      seek,
    }),
    [status, connected, refresh, playlists, loadPlaylists, playback, pollSoon, device, setDevice, release, inApp, play, control, active, queues, elsewhere, upNext, addToQueue, setVolume, position, seek],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useSpotify() {
  const v = useContext(Ctx);
  if (!v) throw new Error("useSpotify outside SpotifyProvider");
  return v;
}
