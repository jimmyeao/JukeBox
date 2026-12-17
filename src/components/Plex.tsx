import { useEffect, useState } from "react";
import { Check, LogIn, Plus, Server, Unplug } from "lucide-react";
import { api, errText, type PlexLibrary, type PlexStatus } from "../lib/api";
import { useLibrary } from "../state/library";
import { useRun, useToast } from "./Toast";

/**
 * Plex on the Music sources page: sign in with Plex's own page, then add
 * music libraries. Plex songs then behave like songs from a folder.
 */
export function PlexSetup() {
  const lib = useLibrary();
  const run = useRun();
  const toast = useToast();
  const [status, setStatus] = useState<PlexStatus | null>(null);
  const [libs, setLibs] = useState<PlexLibrary[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = () =>
    api.plex
      .status()
      .then((s) => {
        setStatus(s);
        if (s.connected) {
          setLibs(null);
          api.plex.libraries().then(setLibs).catch((e) => setError(errText(e)));
        }
      })
      .catch(() => setStatus({ connected: false, user: null }));
  useEffect(() => {
    refresh();
  }, []);

  const connect = () => {
    setBusy(true);
    setError(null);
    api.plex
      .connect()
      .then(() => refresh())
      .then(() => toast("Plex connected. Pick the music libraries to add."))
      .catch((e) => setError(errText(e)))
      .finally(() => setBusy(false));
  };

  const added = new Set(lib.sources.map((s) => s.path));

  return (
    <section className="section plex-setup">
      <div className="section-head">
        <h2>Plex</h2>
      </div>
      {!status?.connected ? (
        <>
          <p className="lede">
            Play the music on your Plex server. Plex songs join your library like any folder, with playlists, visuals
            and gapless playback. Your browser opens Plex's sign-in page; JukeBox never sees your password.
          </p>
          <div className="source-add">
            <button className="btn btn-light" onClick={connect} disabled={busy || !status}>
              <LogIn size={20} /> {busy ? "Waiting for you to approve JukeBox in your browser…" : "Sign in to Plex"}
            </button>
          </div>
        </>
      ) : (
        <>
          <div className="source-row">
            <div className="track-text">
              <span className="track-title">Connected{status.user ? ` as ${status.user}` : ""}</span>
              <span className="track-sub">Add a music library below. Removing it later doesn't touch your server.</span>
            </div>
            <button
              className="btn btn-ghost"
              onClick={() =>
                run(
                  api.plex.disconnect().then(() => {
                    setLibs(null);
                    setStatus({ connected: false, user: null });
                    toast("Plex disconnected. Plex songs stay in your library but won't play until you sign in again.");
                  }),
                )
              }
            >
              <Unplug size={18} /> Disconnect
            </button>
          </div>
          <div className="source-list plex-libs">
            {libs === null && !error && <p className="empty">Looking for your Plex servers…</p>}
            {libs?.length === 0 && <p className="empty">No music libraries on your Plex servers.</p>}
            {libs?.map((l) =>
              l.reachable ? (
                <div key={l.path} className="source-row">
                  <Server size={20} aria-hidden />
                  <div className="track-text">
                    <span className="track-title">{l.title}</span>
                    <span className="track-sub">{l.server}</span>
                  </div>
                  {added.has(l.path) ? (
                    <span className="chip">
                      <Check size={16} /> In your library
                    </span>
                  ) : (
                    <button
                      className="btn btn-primary"
                      onClick={() =>
                        run(
                          api.plex
                            .addLibrary(l.path, `${l.title} on ${l.server} (Plex)`)
                            .then(() => toast(`Adding ${l.title} from ${l.server}. Songs appear as they're read.`)),
                        )
                      }
                    >
                      <Plus size={18} /> Add
                    </button>
                  )}
                </div>
              ) : (
                <div key={l.serverId} className="source-row">
                  <Server size={20} aria-hidden />
                  <div className="track-text">
                    <span className="track-title">{l.server}</span>
                    <span className="track-sub">Can't reach this server. Check that it's on, then come back here.</span>
                  </div>
                </div>
              ),
            )}
          </div>
        </>
      )}
      {error && <p className="form-error">{error}</p>}
    </section>
  );
}
