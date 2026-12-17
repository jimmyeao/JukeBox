// JukeBox's own playlists: songs from the library (local folders now, other
// owned sources such as Plex later). Spotify playlists live in Spotify.
import { useRef, useState, type PointerEvent as RPointerEvent } from "react";
import { ArrowLeft, CirclePlus, Download, GripVertical, ListMusic, ListPlus, Pencil, Play, Plus, Shuffle, Trash2, Upload, X } from "lucide-react";
import { open, save } from "@tauri-apps/plugin-dialog";
import { api, type Playlist, type Track } from "../lib/api";
import { MenuButton, NameForm } from "./Menu";
import { useLibrary } from "../state/library";
import { useCurrentId } from "../state/player";
import { useLocked } from "../state/party";
import { Cover } from "./Cover";
import { TrackRow } from "./TrackRow";
import { useRun, useToast } from "./Toast";

const songs = (n: number) => `${n.toLocaleString()} ${n === 1 ? "song" : "songs"}`;

/** Up to four different album covers, or one, or a plain tile when empty. */
export function PlaylistArt({ playlist, size = "100%" }: { playlist: Playlist; size?: number | string }) {
  const { track, album } = useLibrary();
  const albums: number[] = [];
  for (const id of playlist.trackIds) {
    const t = track(id);
    if (t && !albums.includes(t.albumId)) albums.push(t.albumId);
    if (albums.length === 4) break;
  }
  const style = { width: size, height: typeof size === "number" ? size : undefined };
  if (albums.length === 0) {
    return (
      <span className="pl-art pl-art-empty" style={style}>
        <ListMusic size={typeof size === "number" ? size / 3 : 48} />
      </span>
    );
  }
  const shown = albums.length < 4 ? albums.slice(0, 1) : albums;
  return (
    <span className={`pl-art${shown.length === 4 ? " grid" : ""}`} style={style}>
      {shown.map((a) => (
        <Cover key={a} album={album(a)} radius={0} />
      ))}
    </span>
  );
}

export function PlaylistTile({ playlist, onOpen }: { playlist: Playlist; onOpen: () => void }) {
  return (
    <button className="album-tile" onClick={onOpen}>
      <PlaylistArt playlist={playlist} />
      <span className="album-tile-title">{playlist.name}</span>
      <span className="album-tile-sub">{songs(playlist.trackIds.length)}</span>
    </button>
  );
}

/** Creates a playlist from a typed name; used in the menu and the Playlists page. */
function NewPlaylistForm({ ids, onDone }: { ids: number[]; onDone: (id: number, name: string) => void }) {
  return <NameForm onSubmit={(name) => api.playlistCreate(name, ids).then((id) => onDone(id, name))} />;
}

/** "Add to playlist" button with a menu of the playlists and a "New playlist" entry. */
export function AddToPlaylist({ ids, label, big = false }: { ids: number[]; label: string; big?: boolean }) {
  const { playlists } = useLibrary();
  const run = useRun();
  const toast = useToast();
  const [creating, setCreating] = useState(false);
  return (
    <MenuButton label={label} title="Add to playlist" icon={<CirclePlus size={20} />} text="Add to playlist" big={big} menuLabel="Add to playlist">
      {(close) => (
        <>
          {creating ? (
            <NewPlaylistForm
              ids={ids}
              onDone={(_, name) => {
                close();
                setCreating(false);
                toast(`Created “${name}”`);
              }}
            />
          ) : (
            <button role="menuitem" className="pl-menu-item new" autoFocus onClick={() => setCreating(true)}>
              <Plus size={18} /> New playlist
            </button>
          )}
          {playlists.map((p: Playlist) => (
            <button
              key={p.id}
              role="menuitem"
              className="pl-menu-item"
              onClick={() => {
                close();
                setCreating(false);
                run(
                  api.playlistAdd(p.id, ids).then((n) =>
                    toast(n === 0 ? `Already in “${p.name}”` : n === 1 ? `Added to “${p.name}”` : `Added ${songs(n)} to “${p.name}”`),
                  ),
                );
              }}
            >
              <span className="pl-menu-name">{p.name}</span>
              <span className="muted">{p.trackIds.length}</span>
            </button>
          ))}
        </>
      )}
    </MenuButton>
  );
}

/** Saves what's playing and up next as a new playlist. */
export function SaveQueue({ ids }: { ids: number[] }) {
  const [open, setOpen] = useState(false);
  const toast = useToast();
  if (useLocked() || ids.length === 0) return null;
  return open ? (
    <div className="save-queue">
      <NewPlaylistForm
        ids={ids}
        onDone={(_, name) => {
          setOpen(false);
          toast(`Saved ${songs(ids.length)} as “${name}”`);
        }}
      />
      <button className="icon-btn small" aria-label="Cancel" onClick={() => setOpen(false)}>
        <X size={18} />
      </button>
    </div>
  ) : (
    <button className="btn btn-ghost save-queue-btn" onClick={() => setOpen(true)}>
      <ListMusic size={18} /> Save as playlist
    </button>
  );
}

export function PlaylistsView({ onOpen }: { onOpen: (id: number) => void }) {
  const { playlists } = useLibrary();
  const locked = useLocked();
  const run = useRun();
  const toast = useToast();
  const [creating, setCreating] = useState(false);

  const importM3u = async () => {
    const path = await open({ multiple: false, filters: [{ name: "Playlist", extensions: ["m3u", "m3u8"] }] });
    if (typeof path !== "string") return;
    run(
      api.playlistImport(path).then(([id, missing]) => {
        toast(missing ? `Imported. ${songs(missing)} aren't in your library.` : "Imported");
        onOpen(id);
      }),
    );
  };

  return (
    <>
      <h1 className="page-title">Playlists</h1>
      {!locked && (
        <div className="hero-actions page-actions">
          {creating ? (
            <NewPlaylistForm ids={[]} onDone={(id) => onOpen(id)} />
          ) : (
            <button className="btn btn-light" onClick={() => setCreating(true)}>
              <Plus size={20} /> New playlist
            </button>
          )}
          <button className="btn btn-ghost" onClick={() => void importM3u()}>
            <Upload size={20} /> Import M3U
          </button>
        </div>
      )}
      {playlists.length ? (
        <div className="album-grid">
          {playlists.map((p) => (
            <PlaylistTile key={p.id} playlist={p} onOpen={() => onOpen(p.id)} />
          ))}
        </div>
      ) : (
        <p className="empty">
          No playlists yet. Make one here, or use <CirclePlus size={16} className="inline-icon" aria-label="Add to playlist" /> on
          any song or album.
        </p>
      )}
    </>
  );
}

const shuffle = <T,>(xs: T[]) => {
  const a = [...xs];
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
};

export function PlaylistDetail({ id, onBack }: { id: number; onBack: () => void }) {
  const lib = useLibrary();
  const playlist = lib.playlist(id);
  const locked = useLocked();
  const current = useCurrentId();
  const run = useRun();
  const toast = useToast();
  const [renaming, setRenaming] = useState(false);
  const [name, setName] = useState("");
  const [confirmDelete, setConfirmDelete] = useState(false);
  // While dragging, the order shown before it's saved.
  const [order, setOrder] = useState<number[] | null>(null);
  const drag = useRef<{ from: number; pointer: number } | null>(null);
  const rows = useRef<(HTMLLIElement | null)[]>([]);

  if (!playlist) return <p className="empty">This playlist has been deleted.</p>;
  const ids = order ?? playlist.trackIds;
  const list = ids.map((t) => lib.track(t)).filter((t): t is Track => !!t);
  const minutes = Math.round(list.reduce((s, t) => s + t.duration, 0) / 60);

  const saveOrder = (next: number[]) => run(api.playlistSet(id, next).finally(() => setOrder(null)));

  const startDrag = (i: number) => (e: RPointerEvent<HTMLButtonElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { from: i, pointer: e.pointerId };
    setOrder(playlist.trackIds);
  };
  const moveDrag = (e: RPointerEvent<HTMLButtonElement>) => {
    const d = drag.current;
    if (!d || !order) return;
    // The row under the finger, or the first/last when dragged past the ends.
    const boxes = rows.current.slice(0, order.length).map((row) => row?.getBoundingClientRect());
    let to = d.from;
    boxes.forEach((r, j) => {
      if (r && e.clientY >= r.top && e.clientY < r.bottom) to = j;
    });
    if (boxes[0] && e.clientY < boxes[0].top) to = 0;
    const last = boxes[boxes.length - 1];
    if (last && e.clientY >= last.bottom) to = boxes.length - 1;
    if (to !== d.from) {
      const next = [...order];
      const [x] = next.splice(d.from, 1);
      next.splice(to, 0, x);
      d.from = to;
      setOrder(next);
    }
  };
  const endDrag = () => {
    if (!drag.current) return;
    drag.current = null;
    if (order && order.join() !== playlist.trackIds.join()) saveOrder(order);
    else setOrder(null);
  };
  const nudge = (i: number, by: number) => {
    const j = i + by;
    if (j < 0 || j >= ids.length) return;
    const next = [...ids];
    [next[i], next[j]] = [next[j], next[i]];
    setOrder(next);
    saveOrder(next);
  };

  const exportM3u = async () => {
    const path = await save({ defaultPath: `${playlist.name}.m3u8`, filters: [{ name: "Playlist", extensions: ["m3u8", "m3u"] }] });
    if (path) run(api.playlistExport(id, path).then(() => toast("Playlist saved")));
  };

  const all = list.map((t) => t.id);
  return (
    <>
      <button className="back" onClick={onBack}>
        <ArrowLeft size={20} /> Playlists
      </button>
      <section className="album-head">
        <PlaylistArt playlist={playlist} size={240} />
        <div>
          {renaming ? (
            <form
              className="pl-new pl-rename"
              onSubmit={(e) => {
                e.preventDefault();
                run(api.playlistRename(id, name).then(() => setRenaming(false)));
              }}
            >
              <input value={name} autoFocus maxLength={100} aria-label="Playlist name" onChange={(e) => setName(e.target.value)} />
              <button className="btn btn-light" type="submit" disabled={!name.trim()}>
                Save
              </button>
              <button className="btn btn-ghost" type="button" onClick={() => setRenaming(false)}>
                Cancel
              </button>
            </form>
          ) : (
            <h1 className="page-title">{playlist.name}</h1>
          )}
          <p className="muted">
            {[songs(list.length), list.length ? `${minutes} min` : null, playlist.missing ? `${songs(playlist.missing)} offline or moved` : null]
              .filter(Boolean)
              .join(", ")}
          </p>
          {!locked && list.length > 0 && (
            <div className="hero-actions">
              <button className="btn btn-light" onClick={() => run(api.play(all))}>
                <Play size={20} fill="currentColor" /> Play
              </button>
              <button className="btn btn-primary" onClick={() => run(api.play(shuffle(all)))}>
                <Shuffle size={20} /> Shuffle
              </button>
              <button
                className="btn btn-primary"
                onClick={() => run(api.enqueue(all).then(() => toast(`Added ${songs(all.length)} to the queue`)))}
              >
                <ListPlus size={20} /> Queue
              </button>
            </div>
          )}
          {!locked && (
            <div className="pl-tools">
              <button
                className="chip"
                onClick={() => {
                  setName(playlist.name);
                  setRenaming(true);
                }}
              >
                <Pencil size={16} /> Rename
              </button>
              <button className="chip" onClick={() => void exportM3u()} disabled={!list.length}>
                <Download size={16} /> Export M3U
              </button>
              {confirmDelete ? (
                <>
                  <button className="chip danger" onClick={() => run(api.playlistDelete(id).then(onBack))}>
                    <Trash2 size={16} /> Delete “{playlist.name}”
                  </button>
                  <button className="chip" onClick={() => setConfirmDelete(false)}>
                    Keep it
                  </button>
                </>
              ) : (
                <button className="chip" onClick={() => setConfirmDelete(true)}>
                  <Trash2 size={16} /> Delete playlist
                </button>
              )}
            </div>
          )}
        </div>
      </section>
      {list.length === 0 ? (
        <p className="empty">
          {playlist.missing
            ? "None of this playlist's songs can be found right now. They come back when their music folder is available again."
            : "This playlist is empty. Use the plus button on any song or album to add it here."}
        </p>
      ) : (
        <ol className="track-list pl-list">
          {list.map((t, i) => (
            <li key={t.id} ref={(el) => void (rows.current[i] = el)} className={`pl-row${order && drag.current?.from === i ? " dragging" : ""}`}>
              {!locked && (
                <button
                  className="icon-btn small grip"
                  aria-label={`Move ${t.title}. Use the arrow keys to move it up or down.`}
                  title="Drag to reorder"
                  onPointerDown={startDrag(i)}
                  onPointerMove={moveDrag}
                  onPointerUp={endDrag}
                  onPointerCancel={endDrag}
                  onKeyDown={(e) => {
                    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
                      e.preventDefault();
                      nudge(i, e.key === "ArrowUp" ? -1 : 1);
                    }
                  }}
                >
                  <GripVertical size={18} />
                </button>
              )}
              <TrackRow track={t} isCurrent={t.id === current} />
              {!locked && (
                <button
                  className="icon-btn small"
                  title="Remove from playlist"
                  aria-label={`Remove ${t.title} from the playlist`}
                  onClick={() => saveOrder(ids.filter((x) => x !== t.id))}
                >
                  <X size={18} />
                </button>
              )}
            </li>
          ))}
        </ol>
      )}
    </>
  );
}
