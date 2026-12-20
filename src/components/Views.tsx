import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { ArrowLeft, ChevronRight, FolderPlus, Globe, ListPlus, Pause, Play, RefreshCw, Shuffle, Trash2 } from "lucide-react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, on, type Album, type FolderListing, type LookupStatus, type SpPlaylist, type Track } from "../lib/api";
import { UNKNOWN, useLibrary, type Genre } from "../state/library";
import { useCurrentId } from "../state/player";
import { useLocked } from "../state/party";
import { PartyView } from "./Party";
import { AddToPlaylist, PlaylistDetail, PlaylistsView } from "./Playlists";
import { PlexSetup } from "./Plex";
import { SpotifyPlaylistView, SpotifyResults, SpotifySetup, SpotifyView } from "./Spotify";
import { albumColors, Cover } from "./Cover";
import { TrackRow } from "./TrackRow";
import { FitText } from "./FitText";
import { useUpdates } from "../state/updates";
import { useParty } from "../state/party";
import { useRun, useToast } from "./Toast";

export type Route =
  | { view: "browse" }
  | { view: "albums"; q?: string }
  | { view: "artists"; q?: string }
  | { view: "genres" }
  | { view: "folders"; path?: string }
  | { view: "songs" }
  | { view: "sources" }
  | { view: "party" }
  | { view: "playlists" }
  | { view: "playlist"; id: number }
  | { view: "spotify" }
  | { view: "spotify-playlist"; playlist: SpPlaylist }
  | { view: "album"; id: number }
  | { view: "genre"; name: string }
  | { view: "artist"; name: string }
  | { view: "search"; q: string };

type Nav = (r: Route) => void;

/** Text for matching: lower case, no accents, one kind of quote and dash. */
const fold = (s: string) =>
  s
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[\u2018\u2019\u201a\u201b\u2032\u00b4`]/g, "'")
    .replace(/[\u201c\u201d\u201e\u2033]/g, '"')
    .replace(/[\u2010-\u2015\u2212]/g, "-")
    .toLowerCase();
const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;
const shuffle = <T,>(xs: T[]) => {
  const a = [...xs];
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
};

/** Renders long lists in pages as you scroll, so 10k songs stay smooth. */
function Progressive<T>({ items, page = 120, render, className }: { items: T[]; page?: number; render: (x: T) => ReactNode; className: string }) {
  const [n, setN] = useState(page);
  const sentinel = useRef<HTMLDivElement>(null);
  // Start again from the top only for a different list: views rebuild their
  // arrays on every render, and resetting on each new copy shrank the list
  // under the reader, so the page jumped about once past the first page.
  const first = items[0] as { id?: unknown } | undefined;
  const listKey = `${items.length}:${String(typeof first === "object" && first !== null ? first.id : first)}`;
  useEffect(() => setN(page), [listKey, page]);
  useEffect(() => {
    const el = sentinel.current;
    if (!el) return;
    const io = new IntersectionObserver((e) => e[0].isIntersecting && setN((x) => x + page), { rootMargin: "800px" });
    io.observe(el);
    return () => io.disconnect();
  }, [page, listKey, n]);
  return (
    <>
      <div className={className}>{items.slice(0, n).map(render)}</div>
      {n < items.length && <div ref={sentinel} style={{ height: 1 }} />}
    </>
  );
}

function TrackList({ tracks, showArt = true }: { tracks: Track[]; showArt?: boolean }) {
  const current = useCurrentId();
  return (
    <Progressive
      items={tracks}
      className="track-list"
      render={(t) => <TrackRow key={t.id} track={t} showArt={showArt} isCurrent={t.id === current} />}
    />
  );
}

function AlbumTile({ album, nav }: { album: Album; nav: Nav }) {
  return (
    <button className="album-tile" onClick={() => nav({ view: "album", id: album.id })}>
      <Cover album={album} />
      <span className="album-tile-title">{album.title}</span>
      <span className="album-tile-sub">{album.artist}</span>
    </button>
  );
}

function GenreTile({ g, nav }: { g: Genre; nav: Nav }) {
  return (
    <button
      className="genre-tile"
      style={{ "--g1": g.colors[0], "--g2": g.colors[1] } as CSSProperties}
      onClick={() => nav({ view: "genre", name: g.name })}
    >
      <span className="genre-name" title={g.name}>{g.name}</span>
      <span className="genre-count">{plural(g.count, "song")}</span>
    </button>
  );
}

function PlayButtons({ ids, queueLabel = "Queue album", what = "this album" }: { ids: number[]; queueLabel?: string; what?: string }) {
  const run = useRun();
  const toast = useToast();
  if (useLocked()) return <p className="muted guest-hint">Tap a song to add it to the queue.</p>;
  return (
    <div className="hero-actions">
      <button className="btn btn-light" onClick={() => run(api.play(ids))}>
        <Play size={20} fill="currentColor" /> Play now
      </button>
      <button
        className="btn btn-primary"
        onClick={() => run(api.enqueue(ids).then(() => toast(`Added ${plural(ids.length, "song")} to the queue`)))}
      >
        <ListPlus size={20} /> {queueLabel}
      </button>
      <AddToPlaylist ids={ids} label={`Add ${what} to a playlist`} big />
    </div>
  );
}

function Welcome({ nav }: { nav: Nav }) {
  const { scan } = useLibrary();
  return (
    <section className="welcome">
      <h1 className="hero-title">Bring the music.</h1>
      <p className="hero-sub">
        Point JukeBox at the folders where your music lives: on this computer or on a network share. It reads your tags,
        artwork and lyrics, and the party can start queueing.
      </p>
      {scan.running ? (
        <ScanBar />
      ) : (
        <div className="hero-actions">
          <button className="btn btn-light" onClick={() => nav({ view: "sources" })}>
            <FolderPlus size={20} /> Add a music folder
          </button>
        </div>
      )}
    </section>
  );
}

const HERO_SECS = 8;

/** The newest albums, one at a time. Moves on every few seconds; pauses while
 *  touched, hovered or focused, has a pause button (WCAG 2.2.2), and stays
 *  still when the system asks for reduced motion. */
function NewArrivals({ albums, nav }: { albums: Album[]; nav: Nav }) {
  const lib = useLibrary();
  const [i, setI] = useState(0);
  const [paused, setPaused] = useState(() => matchMedia("(prefers-reduced-motion: reduce)").matches);
  const [held, setHeld] = useState(false);
  const n = albums.length;
  const idx = n ? i % n : 0;

  useEffect(() => {
    if (paused || held || n < 2) return;
    const t = setTimeout(() => {
      if (!document.hidden) setI((v) => (v + 1) % n);
    }, HERO_SECS * 1000);
    return () => clearTimeout(t);
  }, [i, paused, held, n]);

  const a = albums[idx];
  if (!a) return null;
  const tracks = lib.tracksForAlbum(a.id);
  const [c1, c2] = albumColors(a);
  return (
    <section
      className="hero"
      style={{ "--h1": c1, "--h2": c2 } as CSSProperties}
      aria-roledescription="carousel"
      aria-label="New in your library"
      onPointerEnter={() => setHeld(true)}
      onPointerLeave={() => setHeld(false)}
      onFocus={() => setHeld(true)}
      onBlur={(e) => !e.currentTarget.contains(e.relatedTarget as Node) && setHeld(false)}
    >
      <button key={`art-${a.id}`} className="hero-art hero-in" onClick={() => nav({ view: "album", id: a.id })} aria-label={`Open ${a.title}`}>
        <Cover album={a} radius={18} />
      </button>
      <div key={`copy-${a.id}`} className="hero-copy hero-in" aria-live={paused ? "polite" : "off"}>
        <p className="hero-kicker">New in your library</p>
        <FitText className="hero-title" text={a.title} min={30} max={76} lines={2} />
        <p className="hero-sub">
          {a.artist}
          {a.year ? `, ${a.year}` : ""}. {plural(tracks.length, "song")}.
        </p>
        <PlayButtons ids={tracks.map((t) => t.id)} />
      </div>
      {n > 1 && (
        <div className="hero-nav">
          <button
            className="hero-pause"
            onClick={() => setPaused((p) => !p)}
            aria-label={paused ? "Play slideshow" : "Pause slideshow"}
          >
            {paused ? <Play size={16} /> : <Pause size={16} />}
          </button>
          {albums.map((x, j) => (
            <button
              key={x.id}
              className={`hero-dot${j === idx ? " on" : ""}`}
              aria-label={`${x.title}, ${j + 1} of ${n}`}
              aria-current={j === idx ? "true" : undefined}
              onClick={() => setI(j)}
            >
              <span />
            </button>
          ))}
        </div>
      )}
    </section>
  );
}

function Browse({ nav }: { nav: Nav }) {
  const lib = useLibrary();
  const newest = useMemo(() => [...lib.fullAlbums].sort((a, b) => b.addedAt - a.addedAt || b.id - a.id), [lib.fullAlbums]);
  const picks = useMemo(() => {
    const played = lib.tracks.filter((t) => t.playCount > 0).sort((a, b) => b.playCount - a.playCount);
    return played.length >= 5
      ? { title: "Most played", list: played.slice(0, 7) }
      : { title: "Shuffle picks", list: shuffle(lib.tracks.filter((t) => !t.isVideo)).slice(0, 7) };
  }, [lib.tracks]);

  if (!lib.ready) return null;
  if (!lib.tracks.length) return <Welcome nav={nav} />;

  return (
    <>
      <NewArrivals albums={newest.slice(0, 10)} nav={nav} />

      <section className="section">
        <div className="section-head">
          <h2>Genres & mood</h2>
          <button className="link" onClick={() => nav({ view: "genres" })}>All genres</button>
        </div>
        <div className="genre-strip">
          {lib.genres.filter((g) => g.name !== UNKNOWN).slice(0, 12).map((g) => (
            <GenreTile key={g.name} g={g} nav={nav} />
          ))}
        </div>
      </section>

      <div className="split">
        <section className="section">
          <div className="section-head">
            <h2>Recently added</h2>
            <button className="link" onClick={() => nav({ view: "albums" })}>All albums</button>
          </div>
          <div className="album-grid compact">
            {newest.slice(0, 6).map((a) => (
              <AlbumTile key={a.id} album={a} nav={nav} />
            ))}
          </div>
        </section>
        <section className="section">
          <div className="section-head">
            <h2>{picks.title}</h2>
          </div>
          <TrackList tracks={picks.list} />
        </section>
      </div>
    </>
  );
}

function AlbumDetail({ id, nav }: { id: number; nav: Nav }) {
  const lib = useLibrary();
  const album = lib.album(id);
  if (!album) return <p className="empty">This album is no longer in your library.</p>;
  const list = lib.tracksForAlbum(id);
  const minutes = Math.round(list.reduce((s, t) => s + t.duration, 0) / 60);
  return (
    <>
      <button className="back" onClick={() => nav({ view: "albums" })}>
        <ArrowLeft size={20} /> Albums
      </button>
      <section className="album-head">
        <Cover album={album} size={240} radius={18} />
        <div>
          <h1 className="page-title">{album.title}</h1>
          <button className="link big" onClick={() => nav({ view: "artist", name: album.artist })}>
            {album.artist}
          </button>
          <p className="muted">
            {[album.year, album.genre, plural(list.length, "song"), `${minutes} min`].filter(Boolean).join(", ")}
          </p>
          <PlayButtons ids={list.map((t) => t.id)} />
        </div>
      </section>
      <TrackList tracks={list} showArt={false} />
    </>
  );
}

function TrackPage({ title, list, actions }: { title: string; list: Track[]; actions?: ReactNode }) {
  return (
    <>
      <h1 className="page-title">{title}</h1>
      {actions}
      {list.length ? (
        <TrackList tracks={list} />
      ) : (
        <p className="empty">No songs match. Try an artist, album or song name.</p>
      )}
    </>
  );
}

function ShuffleButton({ tracks }: { tracks: Track[] }) {
  const run = useRun();
  if (useLocked()) return null;
  return (
    <div className="hero-actions page-actions">
      <button className="btn btn-light" onClick={() => run(api.shuffle(tracks.map((t) => t.id), 100))}>
        <Shuffle size={20} /> Shuffle play
      </button>
    </div>
  );
}

function ScanBar() {
  const { scan } = useLibrary();
  if (!scan.running) return null;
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
function AboutUpdates() {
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

function Sources() {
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
          <button className="btn btn-ghost" onClick={() => run(api.rescan())} disabled={lib.scan.running}>
            <RefreshCw size={18} /> Rescan
          </button>
        )}
      </div>
      <PlexSetup />
      <SpotifySetup />
      {lib.sources.length > 0 && <MissingDetails />}
      <AboutUpdates />
    </>
  );
}

/** Folder sources (not Plex): the roots of the folder tree. */
/** Music folders, and Plex libraries (browsed by their folders on the server, as "<source>::"). */
function folderRoots(sources: { path: string; label: string | null; trackCount: number }[]) {
  return sources.flatMap((s) => {
    if (s.path.startsWith("plex://")) return [{ path: `${s.path}::`, name: s.label ?? "Plex", trackCount: s.trackCount }];
    if (s.label || /^[a-z]+:\/\//i.test(s.path)) return [];
    return [{ path: s.path, name: lastPart(s.path), trackCount: s.trackCount }];
  });
}
const lastPart = (p: string) => p.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || p;

function FolderTile({ name, count, sampleId, onOpen }: { name: string; count: number; sampleId?: number; onOpen: () => void }) {
  const lib = useLibrary();
  const t = sampleId != null ? lib.track(sampleId) : undefined;
  return (
    <button className="album-tile folder-tile" onClick={onOpen}>
      <Cover album={t ? lib.album(t.albumId) : undefined} />
      <span className="album-tile-title" title={name}>{name}</span>
      <span className="album-tile-sub">{plural(count, "song")}</span>
    </button>
  );
}

function Folders({ path, nav }: { path?: string; nav: Nav }) {
  const lib = useLibrary();
  const roots = folderRoots(lib.sources);
  const [listing, setListing] = useState<FolderListing | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setListing(null);
    setError(null);
    if (!path) return;
    let live = true;
    api
      .browseFolder(path)
      .then((l) => live && setListing(l))
      .catch((e) => live && setError(String(e)));
    return () => {
      live = false;
    };
    // Re-read after a scan changes the library.
  }, [path, lib.tracks]);

  if (!path) {
    return (
      <>
        <h1 className="page-title">Folders</h1>
        {roots.length ? (
          <div className="album-grid">
            {roots.map((r) => (
              <FolderTile key={r.path} name={r.name} count={r.trackCount} onOpen={() => nav({ view: "folders", path: r.path })} />
            ))}
          </div>
        ) : (
          <p className="empty">No music folders yet. Add one in Sources.</p>
        )}
      </>
    );
  }

  // Breadcrumbs from the source root down to here.
  const norm = (p: string) => p.replace(/[\\/]+$/, "").toLowerCase();
  const root = roots.find((r) => norm(path).startsWith(norm(r.path)));
  const crumbs: { name: string; path?: string }[] = [{ name: "Folders" }];
  if (root?.path.endsWith("::")) {
    // A Plex library: "<source>::a/b/c", relative to its top folder.
    crumbs.push({ name: root.name, path: root.path });
    let acc = "";
    for (const part of path.slice(root.path.length).split("/").filter(Boolean)) {
      acc = acc ? `${acc}/${part}` : part;
      crumbs.push({ name: part, path: `${root.path}${acc}` });
    }
  } else if (root) {
    const base = root.path.replace(/[\\/]+$/, "");
    crumbs.push({ name: lastPart(base), path: base });
    const rest = path.slice(base.length).split(/[\\/]/).filter(Boolean);
    let acc = base;
    const sep = base.includes("\\") || !base.includes("/") ? "\\" : "/";
    for (const part of rest) {
      acc = `${acc}${sep}${part}`;
      crumbs.push({ name: part, path: acc });
    }
  }
  const here = crumbs[crumbs.length - 1].name;
  const tracks = (listing?.trackIds ?? []).map((id) => lib.track(id)).filter((t): t is Track => !!t);
  return (
    <>
      <nav className="crumbs" aria-label="Folder path">
        {crumbs.slice(0, -1).map((c, i) => (
          <span key={i}>
            <button className="link" onClick={() => nav({ view: "folders", path: c.path })}>
              {c.name}
            </button>
            <ChevronRight size={16} aria-hidden />
          </span>
        ))}
      </nav>
      <h1 className="page-title">{here}</h1>
      {error && <p className="empty">This folder can't be read: {error}</p>}
      {listing && (
        <>
          <p className="muted">
            {[listing.folders.length ? plural(listing.folders.length, "folder") : null, plural(listing.allIds.length, "song")]
              .filter(Boolean)
              .join(", ")}
          </p>
          {listing.allIds.length > 0 && <PlayButtons ids={listing.allIds} queueLabel="Queue folder" what="this folder" />}
          {listing.folders.length > 0 && (
            <div className="album-grid">
              {listing.folders.map((f) => (
                <FolderTile key={f.path} name={f.name} count={f.count} sampleId={f.sampleId} onOpen={() => nav({ view: "folders", path: f.path })} />
              ))}
            </div>
          )}
          {tracks.length > 0 && <TrackList tracks={tracks} />}
          {!listing.allIds.length && <p className="empty">No songs in this folder.</p>}
        </>
      )}
    </>
  );
}

export function View({ route, nav }: { route: Route; nav: Nav }) {
  const lib = useLibrary();
  switch (route.view) {
    case "browse":
      return <Browse nav={nav} />;
    case "sources":
      return <Sources />;
    case "party":
      return <PartyView nav={nav} />;
    case "playlists":
      return <PlaylistsView onOpen={(id) => nav({ view: "playlist", id })} />;
    case "playlist":
      return <PlaylistDetail id={route.id} onBack={() => nav({ view: "playlists" })} />;
    case "spotify":
      return <SpotifyView onOpen={(playlist) => nav({ view: "spotify-playlist", playlist })} />;
    case "spotify-playlist":
      return <SpotifyPlaylistView playlist={route.playlist} onBack={() => nav({ view: "spotify" })} />;
    case "albums": {
      const words = fold(route.q ?? "").split(/\s+/).filter(Boolean);
      const sorted = lib.fullAlbums
        .filter((a) => {
          const hay = fold(`${a.title} ${a.artist}`);
          return words.every((w) => hay.includes(w));
        })
        .sort((a, b) => a.artist.localeCompare(b.artist) || a.title.localeCompare(b.title));
      return (
        <>
          <h1 className="page-title">Albums</h1>
          {sorted.length ? (
            <Progressive key={route.q ?? ""} items={sorted} page={60} className="album-grid" render={(a) => <AlbumTile key={a.id} album={a} nav={nav} />} />
          ) : (
            <p className="empty">{words.length ? "No albums match. Try another word, or clear the search to see them all." : "No albums yet. Songs from singles and EPs are under Songs."}</p>
          )}
        </>
      );
    }
    case "album":
      return <AlbumDetail id={route.id} nav={nav} />;
    case "folders":
      return <Folders path={route.path} nav={nav} />;
    case "genres":
      return (
        <>
          <h1 className="page-title">Genres</h1>
          <div className="genre-grid">
            {lib.genres.map((g) => (
              <GenreTile key={g.name} g={g} nav={nav} />
            ))}
          </div>
        </>
      );
    case "genre": {
      const list = lib.tracks.filter((t) => t.genre === route.name);
      return <TrackPage title={route.name} list={list} actions={<ShuffleButton tracks={list} />} />;
    }
    case "artists": {
      // Every artist with a song, pictured by one of their releases (one with art if any).
      const artists = new Map<string, Album | undefined>();
      for (const t of lib.tracks) {
        if (!t.artist) continue;
        const have = artists.get(t.artist);
        if (have?.art) continue;
        const al = lib.album(t.albumId);
        if (!have || al?.art) artists.set(t.artist, al ?? have);
      }
      const words = fold(route.q ?? "").split(/\s+/).filter(Boolean);
      const names = [...artists.keys()]
        .filter((n) => {
          const hay = fold(n);
          return words.every((w) => hay.includes(w));
        })
        .sort((a, b) => a.localeCompare(b));
      return (
        <>
          <h1 className="page-title">Artists</h1>
          {!names.length && <p className="empty">No artists match. Try another word, or clear the search to see them all.</p>}
          <Progressive
            key={route.q ?? ""}
            items={names}
            page={60}
            className="artist-grid"
            render={(name) => (
              <button key={name} className="artist-tile" onClick={() => nav({ view: "artist", name })}>
                <span className="artist-disc">
                  <Cover album={artists.get(name)} radius={999} />
                </span>
                <span className="album-tile-title">{name}</span>
              </button>
            )}
          />
        </>
      );
    }
    case "artist": {
      const mine = lib.albums.filter((a) => a.artist === route.name);
      const albumIds = new Set(mine.map((a) => a.id));
      const albums = lib.fullAlbums.filter((a) => a.artist === route.name).sort((a, b) => (b.year ?? 0) - (a.year ?? 0));
      const list = lib.tracks.filter((t) => t.artist === route.name || albumIds.has(t.albumId));
      return (
        <>
          <h1 className="page-title">{route.name}</h1>
          <ShuffleButton tracks={list} />
          {albums.length > 0 && (
            <section className="section">
              <div className="album-grid">
                {albums.map((a) => (
                  <AlbumTile key={a.id} album={a} nav={nav} />
                ))}
              </div>
            </section>
          )}
          <section className="section">
            <div className="section-head">
              <h2>Songs</h2>
            </div>
            <TrackList tracks={list} />
          </section>
        </>
      );
    }
    case "songs":
      return <TrackPage title="Songs" list={lib.tracks} actions={<ShuffleButton tracks={lib.tracks} />} />;
    case "search": {
      // Every word, anywhere in the song's details; accents, curly quotes
      // and dash types ignored (Plex's tags are full of them).
      const words = fold(route.q).split(/\s+/).filter(Boolean);
      const matches = (fields: string[]) => {
        const hay = fold(fields.join(" "));
        return words.every((w) => hay.includes(w));
      };
      const albums = lib.fullAlbums.filter((a) => matches([a.title, a.artist]));
      const list = lib.tracks.filter((t) => {
        const al = lib.album(t.albumId);
        return matches([t.title, t.artist, al?.title ?? "", al?.artist ?? "", t.genre]);
      });
      return (
        <>
          <h1 className="page-title">Results for “{route.q}”</h1>
          {albums.length > 0 && (
            <section className="section first">
              <div className="section-head">
                <h2>Albums</h2>
              </div>
              <div className="album-grid">
                {albums.slice(0, 12).map((a) => (
                  <AlbumTile key={a.id} album={a} nav={nav} />
                ))}
              </div>
            </section>
          )}
          <section className="section">
            <div className="section-head">
              <h2>Songs</h2>
            </div>
            {list.length ? <TrackList tracks={list} /> : <p className="empty">No songs match. Try an artist, album or song name.</p>}
          </section>
          <SpotifyResults q={route.q} />
        </>
      );
    }
  }
}
