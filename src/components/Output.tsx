// Choosing where the music plays: this JukeBox, or a player from Music
// Assistant. The whole queue moves there, and every control follows it.
import { useCallback, useEffect, useRef, useState } from "react";
import { Check, MonitorSpeaker, Plug, Speaker, Unplug } from "lucide-react";
import { api, errText, type Device, type MaPlayer, type MaStatus, type SpDevice } from "../lib/api";
import { usePlayer } from "../state/player";
import { IN_APP, useSpotify } from "../state/spotify";
import { MenuButton } from "./Menu";
import { useRun, useToast } from "./Toast";

type Place = { key: string; name: string; on: boolean; pick: () => void };

/** Every place music can play: this JukeBox, Music Assistant's players, and
    Spotify's own (which only play Spotify, in a queue of their own). */
function useSpeakers() {
  const { s } = usePlayer();
  const sp = useSpotify();
  const toast = useToast();
  const [players, setPlayers] = useState<MaPlayer[] | null>(null);
  const [connect, setConnect] = useState<SpDevice[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const spotifyOn = sp.connected;
  const load = useCallback(() => {
    setError(null);
    api.ma
      .players()
      .then(setPlayers)
      .catch((e) => setError(errText(e)));
    if (spotifyOn) api.spotify.devices().then(setConnect).catch(() => setConnect([]));
  }, [spotifyOn]);
  useEffect(load, [load]);

  const picked = !s.output && sp.device !== IN_APP ? sp.device : null;
  const go = (f: () => Promise<unknown>) => () => {
    setBusy(true);
    void f()
      .catch((e) => toast(errText(e)))
      .finally(() => setBusy(false));
  };
  const move = async (d: Device | null) => {
    const from = s.output?.name;
    const left = await api.selectOutput(d);
    if (left === 0) return;
    const n = `${left} ${left === 1 ? "song" : "songs"}`;
    toast(d ? `${n} couldn't move to ${d.name}` : `${n} stayed on ${from}, because this JukeBox can't play ${left === 1 ? "it" : "them"}`);
  };

  const here: Place = {
    key: "here",
    name: "This JukeBox",
    on: !s.output && !connect.some((d) => d.id && d.id === picked),
    pick: go(async () => {
      if (s.output) await move(null);
      else if (picked) await sp.setDevice(IN_APP);
    }),
  };
  const assistant = (players ?? []).map((p): Place => ({
    key: p.id,
    name: p.name,
    on: s.output?.id === p.id,
    pick: go(async () => {
      if (picked) await sp.release();
      await move({ id: p.id, name: p.name });
    }),
  }));
  const spotify = connect.flatMap((d): Place[] => {
    const id = d.id;
    // Without an id, Spotify doesn't let other apps control the device.
    if (!id || id === sp.inApp.deviceId) return [];
    return [
      {
        key: `sp-${id}`,
        name: d.name,
        on: picked === id,
        pick: go(async () => {
          // The queue comes back here, paused: Spotify's players can't play it.
          if (s.playing && (s.output || (s.current ?? 0) < 0)) await api.toggle();
          if (s.output) await move(null);
          await sp.setDevice(id);
        }),
      },
    ];
  });
  return { here, assistant, spotify, loading: !players && !error, error, busy, load };
}

/** The device menu in the player bar. */
export function OutputMenu() {
  const { s } = usePlayer();
  const sp = useSpotify();
  if (!s.outputs) return null;
  const elsewhere = s.output?.name ?? (sp.elsewhere ? sp.active?.device : null);
  const name = elsewhere ?? "This JukeBox";
  return (
    <MenuButton
      label={`Playing on ${name}. Choose a speaker`}
      title={`Playing on ${name}`}
      icon={<Speaker size={22} color={elsewhere ? "var(--accent)" : undefined} />}
      menuLabel="Play on"
    >
      {(close) => <OutputList close={close} />}
    </MenuButton>
  );
}

function OutputList({ close }: { close: () => void }) {
  const { here, assistant, spotify, loading, error } = useSpeakers();
  const row = (x: Place) => (
    <button
      key={x.key}
      role="menuitemradio"
      aria-checked={x.on}
      className="pl-menu-item"
      onClick={() => {
        close();
        x.pick();
      }}
    >
      <span className="pl-menu-name">{x.name}</span>
      {x.on && <Check size={18} aria-hidden />}
    </button>
  );
  return (
    <>
      <p className="pl-menu-head">Play on</p>
      {row(here)}
      {assistant.map(row)}
      {loading && <p className="pl-menu-note">Loading…</p>}
      {error && <p className="pl-menu-note">{error}</p>}
      {spotify.length > 0 && <p className="pl-menu-head">Spotify speakers (Spotify only)</p>}
      {spotify.map(row)}
    </>
  );
}

/** The same choice as chips, on the Spotify page. */
export function OutputChips() {
  const { here, assistant, spotify, error, busy, load } = useSpeakers();
  const chip = (x: Place) => (
    <button key={x.key} className={`chip${x.on ? " on" : ""}`} aria-pressed={x.on} disabled={busy} onClick={x.pick}>
      {x.name}
    </button>
  );
  return (
    <div className="sp-speakers">
      <div className="sp-devices" role="group" aria-label="Play on">
        <Speaker size={20} className="muted" aria-hidden />
        {chip(here)}
        {assistant.map(chip)}
        <button className="chip" onClick={load}>
          Refresh
        </button>
      </div>
      {spotify.length > 0 && (
        <>
          <p className="muted">Spotify speakers. These play Spotify only, in their own queue.</p>
          <div className="sp-devices" role="group" aria-label="Spotify speakers">
            <MonitorSpeaker size={20} className="muted" aria-hidden />
            {spotify.map(chip)}
          </div>
        </>
      )}
      {error && <p className="form-error">{error}</p>}
    </div>
  );
}

/** Music Assistant on the Music sources page. */
export function MusicAssistantSetup() {
  const run = useRun();
  const toast = useToast();
  const [status, setStatus] = useState<MaStatus | null>(null);
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const typed = useRef(false);

  useEffect(() => {
    api.ma
      .status()
      .then((s) => {
        setStatus(s);
        if (s.url) return setUrl(s.url);
        // Fill in the address if a server answers at its usual name.
        void api.ma.find().then((found) => found && !typed.current && setUrl(found));
      })
      .catch((e) => setError(errText(e)));
  }, []);

  const connect = () => {
    setBusy(true);
    setError(null);
    api.ma
      .connect(url, token)
      .then((s) => {
        setStatus(s);
        setToken("");
        toast("Music Assistant connected. Choose a device with the speaker button in the player bar.");
      })
      .catch((e) => setError(errText(e)))
      .finally(() => setBusy(false));
  };

  return (
    <section className="section plex-setup">
      <div className="section-head">
        <h2>Music Assistant</h2>
      </div>
      {!status?.connected ? (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            connect();
          }}
        >
          <p className="lede">
            Play on the speakers in your Music Assistant: Echo, Sonos, Chromecast, AirPlay and more. Songs from your
            library stream from this computer, so it needs to stay on. Make a token in Music Assistant under Settings,
            Profile, Security.
          </p>
          <div className="source-add">
            <input
              value={url}
              placeholder="Address, such as homeassistant.local"
              aria-label="Music Assistant address"
              spellCheck={false}
              onChange={(e) => {
                typed.current = true;
                setUrl(e.target.value);
              }}
            />
            <input
              value={token}
              type="password"
              placeholder="Token"
              aria-label="Music Assistant token"
              autoComplete="off"
              onChange={(e) => setToken(e.target.value)}
            />
            <button className="btn btn-light" type="submit" disabled={busy || !url.trim() || !token.trim()}>
              <Plug size={20} /> {busy ? "Connecting…" : "Connect"}
            </button>
          </div>
        </form>
      ) : (
        <>
          <div className="source-row">
            <div className="track-text">
              <span className="track-title">Connected</span>
              <span className="track-sub">{status.url}. Choose a device with the speaker button in the player bar.</span>
            </div>
            <button
              className="btn btn-ghost"
              onClick={() => run(api.ma.disconnect().then(() => setStatus({ ...status, connected: false })))}
            >
              <Unplug size={18} /> Disconnect
            </button>
          </div>
          <label className="toggle lookup-toggle sp-visuals">
            <input
              type="checkbox"
              checked={status.spotify}
              onChange={(e) => {
                const on = e.target.checked;
                run(api.ma.spotify(on).then(() => setStatus({ ...status, spotify: on })));
              }}
            />
            <span className="toggle-ui" aria-hidden />
            <span>
              <strong>Spotify songs in the queue</strong>
              <span className="track-sub">
                Lets Spotify and your own songs share one queue, here and on Music Assistant devices. Devices get Spotify
                from Music Assistant, so it must be set up there too. Spotify's developer policy says apps mustn't mix its songs with other
                music, so Spotify could switch off your developer app if it objects. Off unless you turn it on.
              </span>
            </span>
          </label>
        </>
      )}
      {error && <p className="form-error">{error}</p>}
    </section>
  );
}
