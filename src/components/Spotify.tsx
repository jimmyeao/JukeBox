// Spotify screens. Songs play in the user's own Spotify app (Spotify Connect)
// and are saved to their Spotify playlists; JukeBox never stores them. Every
// Spotify song is shown with a link back to Spotify, as its terms require.
import { useEffect, useState } from "react";
import { ArrowLeft, CirclePlus, Copy, ExternalLink, MonitorSpeaker, Pause, Play, Plus, SkipForward, Unplug } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, errText, fmt, type SpPlaylist, type SpTrack } from "../lib/api";
import { IN_APP, useSpotify } from "../state/spotify";
import { useLocked } from "../state/party";
import { MenuButton, NameForm } from "./Menu";
import { OutputChips } from "./Output";
import { usePlayer } from "../state/player";
import { SPOTIFY_VISUALS } from "./Player";
import { useRun, useToast } from "./Toast";

const songs = (n: number) => `${n.toLocaleString()} ${n === 1 ? "song" : "songs"}`;
const open = (url: string | null) => url && void openUrl(url);

function Art({ src, size, radius = 8 }: { src: string | null; size: number | string; radius?: number }) {
  const style = { width: size, height: typeof size === "number" ? size : undefined, borderRadius: radius };
  return src ? (
    <img className="sp-art" src={src} alt="" loading="lazy" draggable={false} style={style} />
  ) : (
    <span className="sp-art sp-art-empty" style={style} />
  );
}

/** "Add to Spotify playlist" menu: the user's own Spotify playlists, or a new one. */
export function AddToSpotifyPlaylist({ uris, label, big = false }: { uris: string[]; label: string; big?: boolean }) {
  const sp = useSpotify();
  const run = useRun();
  const toast = useToast();
  const [creating, setCreating] = useState(false);
  const [loading, setLoading] = useState(false);
  useEffect(() => {
    if (sp.playlists === null && !loading) {
      setLoading(true);
      sp.loadPlaylists()
        .catch(() => {})
        .finally(() => setLoading(false));
    }
  }, [sp, loading]);
  return (
    <MenuButton label={label} title="Add to a Spotify playlist" icon={<CirclePlus size={20} />} text="Add to playlist" big={big} menuLabel="Add to a Spotify playlist">
      {(close) => (
        <>
          <p className="pl-menu-head">Your Spotify playlists</p>
          {creating ? (
            <NameForm
              onSubmit={(name) =>
                api.spotify.playlistCreate(name, uris).then(() => {
                  close();
                  setCreating(false);
                  toast(`Created “${name}” on Spotify`);
                  void sp.loadPlaylists();
                })
              }
            />
          ) : (
            <button role="menuitem" className="pl-menu-item new" autoFocus onClick={() => setCreating(true)}>
              <Plus size={18} /> New playlist
            </button>
          )}
          {sp.playlists === null && <p className="pl-menu-note">Loading…</p>}
          {sp.editable.map((p) => (
            <button
              key={p.id}
              role="menuitem"
              className="pl-menu-item"
              onClick={() => {
                close();
                setCreating(false);
                run(
                  api.spotify.playlistAdd(p.id, uris).then(() => {
                    toast(uris.length === 1 ? `Added to “${p.name}” on Spotify` : `Added ${songs(uris.length)} to “${p.name}”`);
                    void sp.loadPlaylists();
                  }),
                );
              }}
            >
              <span className="pl-menu-name">{p.name}</span>
              <span className="muted">{p.total}</span>
            </button>
          ))}
        </>
      )}
    </MenuButton>
  );
}

export function SpotifyTrackRow({ track: t, onPlay }: { track: SpTrack; onPlay: () => void }) {
  const sp = useSpotify();
  const run = useRun();
  const toast = useToast();
  const playing = sp.playback?.track?.uri === t.uri;
  // As with JukeBox's own songs, a tap adds just this song to what's on; if
  // nothing is, it plays.
  const queues = sp.queues;
  const tap = () =>
    queues ? run(sp.addToQueue(t).then(() => toast(`Added “${t.name}” to the queue`))) : onPlay();
  return (
    <div className={`track-row sp-row${playing ? " is-current" : ""}`}>
      <button className="track-main" onClick={tap} aria-label={queues ? `Add ${t.name} to the queue` : `Play ${t.name} on Spotify`}>
        <Art src={t.image} size={48} />
        <span className="track-text">
          <span className="track-title">
            {t.name}
            {t.explicit && <span className="explicit" aria-label="Explicit">E</span>}
          </span>
          <span className="track-sub">{t.artists}</span>
        </span>
        <span className="track-album">{t.album}</span>
        <span className="track-dur">{fmt(t.duration)}</span>
      </button>
      <AddToSpotifyPlaylist uris={[t.uri]} label={`Add ${t.name} to a Spotify playlist`} />
      <button className="icon-btn" title="Open in Spotify" aria-label={`Open ${t.name} in Spotify`} onClick={() => open(t.url)}>
        <ExternalLink size={20} />
      </button>
      <button className="icon-btn" title="Play now on Spotify" aria-label={`Play ${t.name} on Spotify`} onClick={onPlay}>
        <Play size={20} />
      </button>
    </div>
  );
}

/** "On Spotify" section of the search page. */
export function SpotifyResults({ q }: { q: string }) {
  const sp = useSpotify();
  const run = useRun();
  const locked = useLocked();
  const [items, setItems] = useState<SpTrack[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!sp.connected || locked) return;
    let live = true;
    setError(null);
    // Wait for typing to pause: Spotify rate-limits each app.
    const t = window.setTimeout(() => {
      setBusy(true);
      api.spotify
        .search(q)
        .then((p) => {
          if (!live) return;
          setItems(p.items);
          setNext(p.next);
        })
        .catch((e) => live && setError(errText(e)))
        .finally(() => live && setBusy(false));
    }, 450);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
  }, [q, sp.connected, locked]);

  if (!sp.connected || locked) return null;
  const more = () => {
    if (next == null) return;
    setBusy(true);
    api.spotify
      .search(q, next)
      .then((p) => {
        setItems((x) => [...x, ...p.items]);
        setNext(p.next);
      })
      .catch((e) => setError(errText(e)))
      .finally(() => setBusy(false));
  };
  return (
    <section className="section">
      <div className="section-head">
        <h2>On Spotify</h2>
      </div>
      {error && <p className="form-error">{error}</p>}
      {!error && !busy && items.length === 0 && <p className="empty">No songs on Spotify match.</p>}
      <div className="track-list">
        {items.map((t, i) => (
          <SpotifyTrackRow key={`${t.uri}-${i}`} track={t} onPlay={() => run(sp.play({ uris: [t.uri], track: t }))} />
        ))}
      </div>
      {next != null && (
        <button className="btn btn-ghost sp-more" onClick={more} disabled={busy}>
          {busy ? "Loading…" : "More from Spotify"}
        </button>
      )}
    </section>
  );
}

/** Which Spotify Connect device plays: this computer, a phone, a speaker. */
function DevicePicker() {
  const sp = useSpotify();
  const run = useRun();
  const [devices, setDevices] = useState<Awaited<ReturnType<typeof api.spotify.devices>> | null>(null);
  const load = () => api.spotify.devices().then(setDevices).catch(() => setDevices([]));
  useEffect(() => void load(), []);
  return (
    <div className="sp-devices" role="group" aria-label="Play on">
      <MonitorSpeaker size={20} className="muted" aria-hidden />
      {sp.inApp.ready && (
        <button
          className={`chip${sp.device === null || sp.device === IN_APP ? " on" : ""}`}
          aria-pressed={sp.device === null || sp.device === IN_APP}
          onClick={() => run(sp.setDevice(IN_APP))}
        >
          This JukeBox
        </button>
      )}
      {devices?.filter((d) => d.id !== sp.inApp.deviceId).map((d) => {
        const id = d.id;
        // Without an id, Spotify doesn't let other apps control the device.
        if (!id) return null;
        const on = id === sp.device;
        return (
          <button key={id} className={`chip${on ? " on" : ""}`} aria-pressed={on} onClick={() => run(sp.setDevice(id))}>
            {d.name}
          </button>
        );
      })}
      <button className="chip" onClick={() => void load()}>
        Refresh
      </button>
    </div>
  );
}

export function SpotifyView({ onOpen }: { onOpen: (p: SpPlaylist) => void }) {
  const sp = useSpotify();
  const { s } = usePlayer();
  const locked = useLocked();
  const toast = useToast();
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  useEffect(() => {
    if (sp.connected) sp.loadPlaylists().catch((e) => setError(errText(e)));
  }, [sp.connected]); // eslint-disable-line react-hooks/exhaustive-deps

  if (!sp.connected) return <p className="empty">Connect Spotify in Music sources to search it and use your Spotify playlists.</p>;
  return (
    <>
      <h1 className="page-title">Spotify</h1>
      <p className="lede">
        Spotify songs play here in JukeBox, or on another of your Spotify devices if you pick one. Search finds Spotify
        songs too, and you can save them to your Spotify playlists.
      </p>
      {!locked && (s.outputs ? <OutputChips /> : <DevicePicker />)}
      {sp.status?.needsReconnect && (
        <p className="form-error">To play Spotify songs inside JukeBox, disconnect Spotify in Music sources and connect again.</p>
      )}
      {/* A song that failed in JukeBox doesn't matter while another device plays. */}
      {sp.inApp.error && !s.output && (!sp.inApp.ready || sp.device === null || sp.device === IN_APP) && <p className="form-error">{sp.inApp.error}</p>}
      <section className="section">
        <div className="section-head">
          <h2>Your Spotify playlists</h2>
        </div>
        {!locked && (
          <div className="hero-actions page-actions">
            {creating ? (
              <NameForm
                onSubmit={(name) =>
                  api.spotify.playlistCreate(name).then((p) => {
                    setCreating(false);
                    toast(`Created “${p.name}” on Spotify`);
                    return sp.loadPlaylists();
                  })
                }
              />
            ) : (
              <button className="btn btn-light" onClick={() => setCreating(true)}>
                <Plus size={20} /> New playlist
              </button>
            )}
          </div>
        )}
        {error && <p className="form-error">{error}</p>}
        {sp.playlists === null && !error && <p className="empty">Loading your playlists…</p>}
        <div className="album-grid">
          {sp.playlists?.map((p) => (
            <button key={p.id} className="album-tile" onClick={() => onOpen(p)}>
              <Art src={p.image} size="100%" radius={14} />
              <span className="album-tile-title">{p.name}</span>
              <span className="album-tile-sub">{songs(p.total)}</span>
            </button>
          ))}
        </div>
      </section>
    </>
  );
}

export function SpotifyPlaylistView({ playlist: p, onBack }: { playlist: SpPlaylist; onBack: () => void }) {
  const sp = useSpotify();
  const run = useRun();
  const locked = useLocked();
  const [items, setItems] = useState<SpTrack[]>([]);
  const [next, setNext] = useState<number | null>(0);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const load = (offset: number) => {
    setBusy(true);
    api.spotify
      .playlistItems(p.id, offset)
      .then((page) => {
        setItems((x) => (offset === 0 ? page.items : [...x, ...page.items]));
        setNext(page.next);
      })
      .catch((e) => setError(errText(e)))
      .finally(() => setBusy(false));
  };
  useEffect(() => load(0), [p.id]); // eslint-disable-line react-hooks/exhaustive-deps
  const minutes = Math.round(items.reduce((s, t) => s + t.duration, 0) / 60);

  return (
    <>
      <button className="back" onClick={onBack}>
        <ArrowLeft size={20} /> Spotify
      </button>
      <section className="album-head">
        <Art src={p.image} size={240} radius={18} />
        <div>
          <h1 className="page-title">{p.name}</h1>
          <p className="muted">{[songs(p.total), next == null && items.length ? `${minutes} min` : null].filter(Boolean).join(", ")}</p>
          <div className="hero-actions">
            {!locked && p.total > 0 && (
              <button className="btn btn-light" onClick={() => run(sp.play({ context: p.uri, position: 0 }))}>
                <Play size={20} fill="currentColor" /> Play on Spotify
              </button>
            )}
            <button className="btn btn-ghost" onClick={() => open(p.url)}>
              <ExternalLink size={20} /> Open in Spotify
            </button>
          </div>
        </div>
      </section>
      {error && <p className="form-error">{error}</p>}
      <div className="track-list">
        {items.map((t, i) => (
          <SpotifyTrackRow key={`${t.uri}-${i}`} track={t} onPlay={() => run(sp.play({ uris: [t.uri], track: t }))} />
        ))}
      </div>
      {next != null && next > 0 && (
        <button className="btn btn-ghost sp-more" onClick={() => load(next)} disabled={busy}>
          {busy ? "Loading…" : "Load more"}
        </button>
      )}
    </>
  );
}

/** Small card showing what Spotify is playing, with its controls. */
export function SpotifyNowPlaying() {
  const sp = useSpotify();
  const run = useRun();
  const locked = useLocked();
  const pb = sp.playback;
  const inApp = pb?.device === "JukeBox";
  // The player bar shows Spotify unless JukeBox's own song has it. This card is
  // for that case, while Spotify plays on another device (a phone, a speaker).
  if (!pb?.track || !pb.playing || inApp || sp.active) return null;
  const t = pb.track;
  const act = (a: "pause" | "resume" | "next") => run(sp.control(a));
  return (
    <div className="sp-now" role="region" aria-label="Playing on Spotify">
      <Art src={t.image} size={44} />
      <button className="sp-now-text" onClick={() => open(t.url)} title="Open in Spotify">
        <span className="track-title">{t.name}</span>
        <span className="track-sub">
          {t.artists}
          {pb.device && !inApp ? ` · on ${pb.device}` : ""}
        </span>
      </button>
      {!locked && (
        <>
          {pb.playing ? (
            <button className="icon-btn small" aria-label="Pause Spotify" onClick={() => act("pause")}>
              <Pause size={18} />
            </button>
          ) : (
            <button className="icon-btn small" aria-label="Play Spotify" onClick={() => act("resume")}>
              <Play size={18} />
            </button>
          )}
          <button className="icon-btn small" aria-label="Next song on Spotify" onClick={() => act("next")}>
            <SkipForward size={18} />
          </button>
        </>
      )}
    </div>
  );
}

/** Opt-in: visuals for Spotify songs, from everything the PC plays. */
function SpotifyVisualsToggle() {
  const [on, setOn] = useState(() => localStorage.getItem(SPOTIFY_VISUALS) === "on");
  return (
    <label className="toggle lookup-toggle sp-visuals">
      <input
        type="checkbox"
        checked={on}
        onChange={(e) => {
          localStorage.setItem(SPOTIFY_VISUALS, e.target.checked ? "on" : "off");
          setOn(e.target.checked);
        }}
      />
      <span className="toggle-ui" aria-hidden />
      <span>
        <strong>Visuals for Spotify songs</strong>
        <span className="track-sub">
          The visuals react to everything this computer plays, Spotify included. Spotify's developer policy says apps mustn't
          analyse Spotify's audio, so Spotify could switch off your developer app if it objects. Off unless you turn it on.
        </span>
      </span>
    </label>
  );
}

/** Spotify setup on the Music sources page. */
export function SpotifySetup() {
  const sp = useSpotify();
  const run = useRun();
  const toast = useToast();
  const [clientId, setClientId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setClientId((c) => c || sp.status?.clientId || ""), [sp.status?.clientId]);
  const redirect = sp.status?.redirectUri ?? "http://127.0.0.1:43821/callback";

  if (sp.connected) {
    return (
      <section className="section sp-setup">
        <div className="section-head">
          <h2>Spotify</h2>
        </div>
        <div className="source-row">
          <div className="track-text">
            <span className="track-title">Connected as {sp.status?.user}</span>
            <span className="track-sub">
              {sp.status?.needsReconnect
                ? "To play Spotify songs inside JukeBox, disconnect and connect again: Spotify needs one more permission."
                : sp.inApp.ready
                  ? "Spotify songs play right here in JukeBox."
                  : sp.inApp.error ?? "Starting JukeBox's Spotify player…"}
            </span>
          </div>
          <button className="btn btn-ghost" onClick={() => run(api.spotify.disconnect().then(() => sp.refresh()).then(() => toast("Spotify disconnected")))}>
            <Unplug size={18} /> Disconnect
          </button>
        </div>
        <SpotifyVisualsToggle />
      </section>
    );
  }
  const connect = () => {
    setBusy(true);
    setError(null);
    api.spotify
      .connect(clientId.trim())
      .then(() => sp.refresh())
      .then(() => toast("Spotify connected"))
      .catch((e) => setError(errText(e)))
      .finally(() => setBusy(false));
  };
  return (
    <section className="section sp-setup">
      <div className="section-head">
        <h2>Spotify</h2>
      </div>
      <p className="lede">
        Search Spotify, play its songs here in JukeBox and save them to your Spotify playlists. Playing needs Spotify
        Premium, and you need your own free Spotify developer app:
      </p>
      <ol className="sp-steps">
        <li>
          Go to{" "}
          <button className="link" onClick={() => open("https://developer.spotify.com/dashboard")}>
            developer.spotify.com/dashboard
          </button>{" "}
          and create an app. Choose Web API.
        </li>
        <li>
          Add this Redirect URI to the app:{" "}
          <code className="sp-code">{redirect}</code>{" "}
          <button
            className="chip"
            onClick={() => run(navigator.clipboard.writeText(redirect).then(() => toast("Copied")))}
          >
            <Copy size={16} /> Copy
          </button>
        </li>
        <li>Copy the app's Client ID, paste it here, and sign in to Spotify in the browser window that opens.</li>
      </ol>
      <form
        className="path-form sp-connect"
        onSubmit={(e) => {
          e.preventDefault();
          connect();
        }}
      >
        <input value={clientId} onChange={(e) => setClientId(e.target.value)} placeholder="Client ID" aria-label="Spotify Client ID" spellCheck={false} />
        <button className="btn btn-light" type="submit" disabled={!clientId.trim() || busy}>
          {busy ? "Waiting for Spotify…" : "Connect Spotify"}
        </button>
      </form>
      {error && <p className="form-error">{error}</p>}
      <p className="muted sp-note">
        Up to five other people can use your app with their own Spotify accounts: add them under User Management in the
        app's settings. JukeBox doesn't store Spotify songs: Spotify playlists stay in Spotify.
      </p>
    </section>
  );
}
