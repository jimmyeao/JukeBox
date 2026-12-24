import { useEffect, useState } from "react";
import { FolderPlus, Globe, RefreshCw, Trash2 } from "lucide-react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, on, type LookupStatus } from "../lib/api";
import { useLibrary, useScan } from "../state/library";
import { PlexSetup } from "./Plex";
import { SpotifySetup } from "./Spotify";
import { MusicAssistantSetup } from "./Output";
import { useUpdates } from "../state/updates";
import { useParty } from "../state/party";
import { useRun, useToast } from "./Toast";
import { plural } from "../lib/format";

export function ScanBar() {
  const scan = useScan();
  if (!scan.running) return scan.warning ? <p role="status" className="form-error">{scan.warning}</p> : null;
  const pct = scan.total ? (scan.done / scan.total) * 100 : 0;
  return (
    <div className="scan-bar" role="status">
      <div className="scan-text">
        <span>{scan.phase}</span>
        {scan.total > 0 && <span className="muted">{scan.done.toLocaleString()} of {scan.total.toLocaleString()}</span>}
      </div>
      <div className="scan-track">
        <div className={`scan-fill${scan.total ? "" : " indeterminate"}`} style={{ width: scan.total ? `${pct}%` : undefined }} />
      </div>
    </div>
  );
}

/** Opt-in: fill missing genres and artwork from MusicBrainz. */
function MissingDetails() {
  const run = useRun();
  const [s, setS] = useState<LookupStatus | null>(null);
  const [timed, setTimed] = useState(false);
  useEffect(() => {
    api.lyricsOnline().then(setTimed);
    api.lookup().then(setS);
    const u = on.lookup(setS);
    return () => {
      u.then((f) => f());
    };
  }, []);
  if (!s) return null;
  const nothingMissing = s.missingGenre === 0 && s.missingArt === 0;
  const pct = s.total ? (s.done / s.total) * 100 : 0;
  return (
    <section className="section lookup">
      <div className="section-head">
        <h2>Missing details</h2>
      </div>
      <p className="lede">
        {nothingMissing
          ? "Every song has a genre and every album has artwork."
          : `${plural(s.missingGenre, "song")} without a genre and ${plural(s.missingArt, "album")} without artwork.`}{" "}
        JukeBox can fill these gaps from MusicBrainz and the Cover Art Archive. It sends artist and album names,
        never touches your files, and never replaces tags you already have.
      </p>
      <label className="toggle lookup-toggle">
        <input type="checkbox" checked={s.enabled} onChange={(e) => run(api.lookupEnable(e.target.checked))} />
        <span className="toggle-ui" aria-hidden />
        <span>
          <strong>Fill in missing genres and artwork online</strong>
          <span className="track-sub">Runs now and after every scan. It takes a second or two per artist or album.</span>
        </span>
      </label>
      <label className="toggle lookup-toggle">
        <input
          type="checkbox"
          checked={timed}
          onChange={(e) => {
            const on = e.target.checked;
            run(api.setLyricsOnline(on).then(() => setTimed(on)));
          }}
        />
        <span className="toggle-ui" aria-hidden />
        <span>
          <strong>Find timed lyrics online</strong>
          <span className="track-sub">
            For songs without lyrics that follow the music, JukeBox asks LRCLIB, a free community lyrics database, as each
            song plays. It sends the artist, title and length, and only uses lyrics made for the same version of the song.
          </span>
        </span>
      </label>
      {s.running ? (
        <div className="scan-bar" role="status">
          <div className="scan-text">
            <span>{s.phase}</span>
            <span className="muted">
              {s.done.toLocaleString()} of {s.total.toLocaleString()}
            </span>
          </div>
          <div className="scan-track">
            <div className="scan-fill" style={{ width: `${pct}%` }} />
          </div>
          <p className="muted small found">
            Found so far: genres for {plural(s.foundGenres, "song")}, artwork for {plural(s.foundArt, "album")}.
          </p>
        </div>
      ) : (
        s.enabled &&
        !nothingMissing && (
          <div className="hero-actions">
            <button className="btn btn-ghost" onClick={() => run(api.lookupRun())}>
              <Globe size={18} /> Look up again
            </button>
            {s.phase === "Done" && (
              <span className="muted small lookup-result">
                Last run found genres for {plural(s.foundGenres, "song")} and artwork for {plural(s.foundArt, "album")}.
                What's left isn't in MusicBrainz yet, so it will be checked again in 30 days.
              </span>
            )}
            {s.phase.startsWith("Stopped") && <span className="form-error small">{s.phase}</span>}
          </div>
        )
      )}
    </section>
  );
}

/** Version, update checks and installing. Installing restarts JukeBox, so
 *  it's refused (here and in Rust) while a party is on. */
export function AboutUpdates() {
  const u = useUpdates();
  const run = useRun();
  const { party } = useParty();
  const [confirm, setConfirm] = useState(false);
  if (!u) return null;
  const checked = u.lastChecked ? new Date(u.lastChecked * 1000).toLocaleString() : null;
  return (
    <section className="section updates" aria-live="polite">
      <div className="section-head">
        <h2>About and updates</h2>
      </div>
      <p className="lede">
        JukeBox {u.current}.{" "}
        {!u.configured
          ? "This build doesn't check for updates."
          : u.installing
            ? `Downloading JukeBox ${u.available}…`
            : u.available
              ? `JukeBox ${u.available} is ready to install.`
              : u.checking
                ? "Checking for updates…"
                : checked
                  ? `You have the latest version (checked ${checked}).`
                  : "JukeBox checks for updates in the background."}
      </p>
      {u.installing && (
        <div className="scan-track" role="progressbar" aria-valuenow={Math.round(u.progress * 100)} aria-valuemin={0} aria-valuemax={100}>
          <div className="scan-fill" style={{ width: `${u.progress * 100}%` }} />
        </div>
      )}
      {u.notes && u.available && !u.installing && <p className="update-notes">{u.notes}</p>}
      {u.error && <p className="form-error small">{u.error}</p>}
      {u.configured && !u.installing && (
        <div className="hero-actions">
          {u.available ? (
            party.active ? (
              <span className="muted small">End the party to update. Installing restarts JukeBox.</span>
            ) : confirm ? (
              <>
                <button className="btn btn-primary" onClick={() => run(api.updateInstall())}>
                  Restart and update
                </button>
                <button className="btn btn-ghost" onClick={() => setConfirm(false)}>
                  Not now
                </button>
                <span className="muted small update-warn">The music stops while JukeBox restarts.</span>
              </>
            ) : (
              <button className="btn btn-primary" onClick={() => setConfirm(true)}>
                Update to {u.available}
              </button>
            )
          ) : (
            <button className="btn btn-ghost" disabled={u.checking} onClick={() => run(api.updateCheck())}>
              <RefreshCw size={18} /> Check for updates
            </button>
          )}
        </div>
      )}
    </section>
  );
}

export function Sources() {
  const scan = useScan();
  const lib = useLibrary();
  const run = useRun();
  const toast = useToast();
  const [path, setPath] = useState("");
  const add = (p: string) =>
    run(api.addSource(p).then(() => {
      setPath("");
      toast("Folder added. Scanning for music…");
      lib.refresh();
    }));
  return (
    <>
      <h1 className="page-title">Music sources</h1>
      <p className="lede">
        JukeBox plays music from these folders, network shares and Plex libraries. It checks them for changes every time it starts,
        or when you rescan.
      </p>
      <ScanBar />
      <div className="source-list">
        {lib.sources.map((s) => (
          <div key={s.id} className="source-row">
            <div className="track-text">
              <span className="track-title">{s.label ?? s.path}</span>
              <span className="track-sub">{plural(s.trackCount, "song")}</span>
            </div>
            <button
              className="btn btn-ghost"
              onClick={() => run(api.removeSource(s.id).then(() => toast(`Removed ${s.label ?? s.path} from your library. Your files weren't touched.`)))}
            >
              <Trash2 size={18} /> Remove
            </button>
          </div>
        ))}
        {!lib.sources.length && <p className="empty">No folders yet. Add one below.</p>}
      </div>
      <div className="source-add">
        <button
          className="btn btn-light"
          onClick={async () => {
            const picked = await open({ directory: true, multiple: false, title: "Choose a music folder" });
            if (typeof picked === "string") add(picked);
          }}
        >
          <FolderPlus size={20} /> Choose a folder
        </button>
        <form
          className="path-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (path.trim()) add(path.trim());
          }}
        >
          <input
            value={path}
            onChange={(e) => setPath(e.target.value)}
            placeholder="Or type a network path, like \\server\music"
            aria-label="Folder or network path"
          />
          <button className="btn btn-primary" type="submit" disabled={!path.trim()}>
            Add
          </button>
        </form>
        {lib.sources.length > 0 && (
          <button className="btn btn-ghost" onClick={() => run(api.rescan())} disabled={scan.running}>
            <RefreshCw size={18} /> Rescan
          </button>
        )}
      </div>
      <PlexSetup />
      <SpotifySetup />
      <MusicAssistantSetup />
      {lib.sources.length > 0 && <MissingDetails />}
      <AboutUpdates />
    </>
  );
}
