import { useEffect, useState } from "react";
import { AudioLines, Disc3, Folder, FolderOpen, Home, ListMusic, Maximize, Mic2, Minimize, Music, PartyPopper, Search, Shapes } from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "@fontsource-variable/unbounded";
import "@fontsource-variable/manrope";
import "./App.css";
import { LibraryProvider, useLibrary, useScan } from "./state/library";
import { PlayerProvider, usePlayer } from "./state/player";
import { PartyProvider, useParty } from "./state/party";
import { useUpdates } from "./state/updates";
import { ToastProvider } from "./components/Toast";
import { SpotifyProvider, useSpotify } from "./state/spotify";
import { SpotifyNowPlaying } from "./components/Spotify";
import { NowPlaying, PlayerBar, QueueRail } from "./components/Player";
import { View, type Route } from "./components/Views";
import { albumColors } from "./components/Cover";

const navItems = [
  { view: "browse", label: "Browse", icon: Home },
  { view: "albums", label: "Albums", icon: Disc3 },
  { view: "artists", label: "Artists", icon: Mic2 },
  { view: "songs", label: "Songs", icon: Music },
  { view: "genres", label: "Genres", icon: Shapes },
  { view: "folders", label: "Folders", icon: Folder },
  { view: "playlists", label: "Playlists", icon: ListMusic },
] as const;

function Shell() {
  const { current } = usePlayer();
  const { album } = useLibrary();
  const scan = useScan();
  const { party, locked } = useParty();
  const updates = useUpdates();
  const spotify = useSpotify();
  const [route, setRoute] = useState<Route>({ view: "browse" });
  const [q, setQ] = useState("");

  // Idle at a party: reset to Browse behind the Now Playing screen.
  useEffect(() => {
    const reset = () => {
      setRoute({ view: "browse" });
      setQ("");
    };
    window.addEventListener("jukebox:idle", reset);
    return () => window.removeEventListener("jukebox:idle", reset);
  }, []);
  // Guests can't stay on host-only screens.
  useEffect(() => {
    if (locked && route.view === "sources") setRoute({ view: "browse" });
  }, [locked, route.view]);

  // Stage lighting: the current album's colours wash over the whole UI.
  const al = current ? album(current.albumId) : undefined;
  useEffect(() => {
    const [a, b] = al ? albumColors(al) : ["#3BE0F0", "#6D3BF5"];
    const root = document.documentElement.style;
    root.setProperty("--amb-a", a);
    root.setProperty("--amb-b", b);
  }, [al]);

  const nav = (r: Route) => {
    setRoute(r);
    if (r.view !== "search") setQ("");
    document.querySelector(".main")?.scrollTo({ top: 0 });
  };

  const filtering = route.view === "artists" || route.view === "albums" ? route.view : null;

  const top =
    route.view === "album" ? "albums" : route.view === "genre" ? "genres" : route.view === "artist" ? "artists" : route.view === "playlist" ? "playlists" : route.view === "spotify-playlist" ? "spotify" : route.view;

  return (
    <div className="app">
      <div className="ambient" aria-hidden />
      <nav className="sidebar" aria-label="Library">
        <div className="logo" aria-label="JukeBox">
          <span className="logo-mark" />
          JukeBox
        </div>
        {navItems.map(({ view, label, icon: Icon }) => (
          <button
            key={view}
            className={`nav-item${top === view ? " active" : ""}`}
            aria-current={top === view ? "page" : undefined}
            onClick={() => nav({ view } as Route)}
          >
            <Icon size={22} />
            <span>{label}</span>
          </button>
        ))}
        {spotify.connected && (
          <button
            className={`nav-item${top === "spotify" ? " active" : ""}`}
            aria-current={top === "spotify" ? "page" : undefined}
            onClick={() => nav({ view: "spotify" })}
          >
            <AudioLines size={22} />
            <span>Spotify</span>
          </button>
        )}
        <div className="nav-spacer" />
        {updates?.available && !locked && (
          <button className="update-pill" onClick={() => nav({ view: "sources" })}>
            Update ready: {updates.available}
          </button>
        )}
        <button
          className={`nav-item party-nav${top === "party" ? " active" : ""}${party.active ? " live" : ""}`}
          aria-current={top === "party" ? "page" : undefined}
          onClick={() => nav({ view: "party" })}
        >
          <PartyPopper size={22} />
          <span>{party.active ? "Party's on" : "Party mode"}</span>
        </button>
        {!locked && (
          <button
            className={`nav-item${top === "sources" ? " active" : ""}`}
            aria-current={top === "sources" ? "page" : undefined}
            onClick={() => nav({ view: "sources" })}
          >
            <FolderOpen size={22} />
            <span>{scan.running ? "Scanning…" : "Music sources"}</span>
          </button>
        )}
      </nav>
      <main className="main">
        <div className="topbar">
          {!locked && <FullscreenButton />}
          <label className="search">
            <Search size={22} />
            <input
              value={q}
              placeholder={filtering === "artists" ? "Find an artist" : filtering === "albums" ? "Find an album" : "Search songs, artists, albums"}
              aria-label="Search"
              onChange={(e) => {
                const v = e.target.value;
                setQ(v);
                // On Artists or Albums the box narrows that list as you type.
                if (filtering) setRoute({ view: filtering, q: v.trim() });
                else setRoute(v.trim() ? { view: "search", q: v.trim() } : { view: "browse" });
              }}
            />
          </label>
        </div>
        <View route={route} nav={nav} />
      </main>
      <QueueRail />
      <SpotifyNowPlaying />
      <PlayerBar />
      <NowPlaying />
    </div>
  );
}

/** Full screen on and off (also F11). Remembered for next time. */
function FullscreenButton() {
  const [full, setFull] = useState(false);
  useEffect(() => {
    const w = getCurrentWindow();
    if (localStorage.getItem("fullscreen") === "1") w.setFullscreen(true).catch(() => {});
    // Party mode and F11 change it too: follow the window.
    const sync = () => w.isFullscreen().then(setFull).catch(() => {});
    sync();
    const u = w.onResized(sync);
    const key = (e: KeyboardEvent) => {
      if (e.key !== "F11") return;
      e.preventDefault();
      w.isFullscreen().then((f) => {
        localStorage.setItem("fullscreen", f ? "0" : "1");
        w.setFullscreen(!f).catch(() => {});
      });
    };
    window.addEventListener("keydown", key);
    return () => {
      u.then((f) => f());
      window.removeEventListener("keydown", key);
    };
  }, []);
  const toggle = () => {
    localStorage.setItem("fullscreen", full ? "0" : "1");
    getCurrentWindow().setFullscreen(!full).catch(() => {});
  };
  return (
    <button
      className="icon-btn fullscreen-btn"
      onClick={toggle}
      aria-label={full ? "Leave full screen" : "Full screen"}
      title={full ? "Leave full screen (F11)" : "Full screen (F11)"}
    >
      {full ? <Minimize size={22} /> : <Maximize size={22} />}
    </button>
  );
}

function WithParty({ children }: { children: React.ReactNode }) {
  const { setNowPlaying } = usePlayer();
  return (
    <PartyProvider
      onIdle={() => {
        window.dispatchEvent(new Event("jukebox:idle"));
        setNowPlaying(true);
      }}
    >
      {children}
    </PartyProvider>
  );
}

export default function App() {
  return (
    <ToastProvider>
      <LibraryProvider>
        <PlayerProvider>
          <WithParty>
            <SpotifyProvider>
              <Shell />
            </SpotifyProvider>
          </WithParty>
        </PlayerProvider>
      </LibraryProvider>
    </ToastProvider>
  );
}
