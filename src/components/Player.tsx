import { lazy, Suspense, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { ChevronDown, ExternalLink, MicVocal, RefreshCw, Sparkles, Lock, LockOpen, Pause, Play, SkipBack, SkipForward, Volume1, Volume2, VolumeX, X } from "lucide-react";
import { api, artUrl, fmt, type SpTrack } from "../lib/api";
import { hashColors, useLibrary } from "../state/library";
import { usePlayer } from "../state/player";
import { albumColors, Cover } from "./Cover";
import { useToast } from "./Toast";
import { useLocked } from "../state/party";
import { useIdle, VideoStage } from "../viz/VideoStage";
import { SaveQueue } from "./Playlists";
import { useSpotify } from "../state/spotify";
import { OutputMenu } from "./Output";
import { openUrl } from "@tauri-apps/plugin-opener";
import { usePlaybackClock } from "../viz/clock";

// three.js loads only when visuals are first shown.
const Visualiser = lazy(() => import("../viz/Visualiser"));
import { useParty } from "../state/party";
import { PartyQr } from "./Party";
import { FitText } from "./FitText";

function Transport({ big = false }: { big?: boolean }) {
  const { s, run } = usePlayer();
  const { locked, unlock } = useParty();
  const sp = useSpotify();
  const sz = big ? 32 : 24;
  if (locked) {
    return (
      <div className={`transport${big ? " big" : ""}`}>
        <button className="lock-pill" onClick={() => unlock()}>
          <Lock size={18} /> Host controls
        </button>
      </div>
    );
  }
  if (sp.active) {
    const playing = sp.active.playing;
    return (
      <div className={`transport${big ? " big" : ""}`}>
        <button className="icon-btn" aria-label="Previous" onClick={() => run(sp.control("previous"))}>
          <SkipBack size={sz} fill="currentColor" />
        </button>
        <button className="play-btn" aria-label={playing ? "Pause" : "Play"} onClick={() => run(sp.control(playing ? "pause" : "resume"))}>
          {playing ? <Pause size={sz + 4} fill="currentColor" /> : <Play size={sz + 4} fill="currentColor" />}
        </button>
        <button className="icon-btn" aria-label="Next" onClick={() => run(sp.control("next"))}>
          <SkipForward size={sz} fill="currentColor" />
        </button>
      </div>
    );
  }
  return (
    <div className={`transport${big ? " big" : ""}`}>
      <button className="icon-btn" aria-label="Previous" onClick={() => run(api.prev())}>
        <SkipBack size={sz} fill="currentColor" />
      </button>
      <button className="play-btn" aria-label={s.playing ? "Pause" : "Play"} onClick={() => run(api.toggle())}>
        {s.playing ? <Pause size={sz + 4} fill="currentColor" /> : <Play size={sz + 4} fill="currentColor" />}
      </button>
      <button className="icon-btn" aria-label="Next" onClick={() => run(api.next())}>
        <SkipForward size={sz} fill="currentColor" />
      </button>
    </div>
  );
}

function Seek() {
  const { s, current, run } = usePlayer();
  const { locked } = useParty();
  const sp = useSpotify();
  const [drag, setDrag] = useState<number | null>(null);
  // Spotify reports its position on changes only: tick the bar ourselves.
  const [, setTick] = useState(0);
  useEffect(() => {
    if (!sp.active?.playing) return;
    const t = window.setInterval(() => setTick((n) => n + 1), 500);
    return () => window.clearInterval(t);
  }, [sp.active?.playing]);
  const duration = sp.active ? sp.active.track!.duration : current?.duration ?? 0;
  const pos = Math.min(drag ?? (sp.active ? sp.position() : s.position), duration || 0);
  const commit = () => {
    if (drag != null) {
      run(sp.active ? sp.seek(drag) : api.seek(drag));
      // Keep showing the target until the engine reports the new position.
      setTimeout(() => setDrag(null), 350);
    }
  };
  return (
    <div className="seek">
      <span className="time">{fmt(pos)}</span>
      <input
        type="range"
        min={0}
        max={Math.max(duration, 1)}
        step={0.5}
        value={pos}
        disabled={(!current && !sp.active) || locked}
        style={{ "--pct": `${duration ? (pos / duration) * 100 : 0}%` } as CSSProperties}
        aria-label="Seek"
        onChange={(e) => setDrag(Number(e.target.value))}
        onPointerUp={commit}
        onKeyUp={commit}
      />
      <span className="time">{fmt(duration)}</span>
    </div>
  );
}

function Volume() {
  const { s, run } = usePlayer();
  const sp = useSpotify();
  const [local, setLocal] = useState<number | null>(null);
  // Spotify on another device: the slider is that device's volume.
  const other = sp.elsewhere ? sp.active : null;
  const fixed = !!other && other.volume == null;
  const v = other ? other.volume ?? 1 : local ?? s.volume;
  const Icon = v === 0 ? VolumeX : v < 0.5 ? Volume1 : Volume2;
  const set = (x: number) => {
    if (other) return sp.setVolume(x);
    setLocal(x);
    run(api.volume(x));
  };
  return (
    <div className="volume">
      <button className="icon-btn" aria-label={v === 0 ? "Unmute" : "Mute"} disabled={fixed} onClick={() => set(v === 0 ? 0.7 : 0)}>
        <Icon size={22} />
      </button>
      <input
        type="range"
        min={0}
        max={100}
        value={Math.round(v * 100)}
        disabled={fixed}
        title={fixed ? "Set the volume on the device itself" : undefined}
        style={{ "--pct": `${v * 100}%` } as CSSProperties}
        aria-label="Volume"
        onChange={(e) => set(Number(e.target.value) / 100)}
        onPointerUp={() => setTimeout(() => setLocal(null), 400)}
      />
    </div>
  );
}

/**
 * Keyboard: Space plays or pauses, Left and Right skip back and forward.
 * Ignored while typing, and for guests when party mode locks the controls.
 */
function useTransportKeys() {
  const { run } = usePlayer();
  const { locked } = useParty();
  const sp = useSpotify();
  const ref = useRef({ run, locked, sp });
  ref.current = { run, locked, sp };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey || e.repeat) return;
      const t = e.target as HTMLElement | null;
      if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName))) return;
      const { run, locked, sp } = ref.current;
      if (locked) return;
      const act =
        e.key === " "
          ? sp.active
            ? sp.control(sp.active.playing ? "pause" : "resume")
            : api.toggle()
          : e.key === "ArrowRight"
            ? sp.active
              ? sp.control("next")
              : api.next()
            : e.key === "ArrowLeft"
              ? sp.active
                ? sp.control("previous")
                : api.prev()
              : null;
      if (!act) return;
      e.preventDefault(); // also stops Space "clicking" whichever button has focus
      run(act);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}

/** Cover of a song that isn't in the library. */
function ExtArt({ src, size, radius }: { src: string | null; size: number; radius: number }) {
  if (!src) return <Cover size={size} radius={radius} />;
  return <img className="sp-art" src={src} alt="" width={size} height={size} style={{ borderRadius: radius }} />;
}

export function PlayerBar() {
  const { s, current, external, setNowPlaying } = usePlayer();
  const { album } = useLibrary();
  const sp = useSpotify();
  const st = sp.active?.track;
  useTransportKeys();
  return (
    <footer className="player-bar">
      {st ? (
        <button
          className="np-mini"
          onClick={() => setNowPlaying(true)}
          aria-label={`${st.name} by ${st.artists}, from Spotify. Open Now Playing`}
        >
          {st.image ? (
            <img src={st.image} alt="" width={64} height={64} style={{ borderRadius: 10, objectFit: "cover", flexShrink: 0 }} />
          ) : (
            <Cover size={64} radius={10} />
          )}
          <span className="track-text">
            <span className="track-title">{st.name}</span>
            <span className="track-sub">{st.artists}</span>
            <span className="from-spotify">From Spotify{sp.elsewhere && sp.active?.device ? `, on ${sp.active.device}` : ""}</span>
          </span>
        </button>
      ) : current ? (
        <button className="np-mini" onClick={() => setNowPlaying(true)} aria-label="Open Now Playing">
          {external ? <ExtArt src={external.image} size={64} radius={10} /> : <Cover album={album(current.albumId)} size={64} radius={10} />}
          <span className="track-text">
            <span className="track-title">{current.title}</span>
            <span className="track-sub">{current.artist}</span>
            {(external?.spotify || s.output) && (
              <span className="from-spotify">
                {external?.spotify ? `From Spotify${s.output ? `, on ${s.output.name}` : ""}` : `On ${s.output!.name}`}
              </span>
            )}
          </span>
        </button>
      ) : (
        <div className="np-mini idle">
          <span className="track-text">
            <span className="track-title">{s.audioOk ? "Nothing playing" : "No sound output"}</span>
            <span className="track-sub">
              {s.output ? `Tap a song to play it on ${s.output.name}` : s.audioOk ? "Tap a song to start the party" : "Connect speakers or headphones, then restart JukeBox"}
            </span>
          </span>
        </div>
      )}
      <div className="player-center">
        {s.outputError && (
          <span className="scan-hold" role="status">
            {s.outputError}
          </span>
        )}
        {s.scanning && (
          <span className="scan-hold" role="status">
            Updating your library. Music plays when it's done.
          </span>
        )}
        <Transport />
        <Seek />
      </div>
      <BarRight />
    </footer>
  );
}

/** Right of the player bar: volume for the host, the QR code for guests. */
function BarRight() {
  const { party, locked } = useParty();
  if (locked) {
    return (
      <div className="bar-qr">
        <PartyQr size={76} caption={false} />
        <span className="track-sub">
          Scan to add
          <br />
          songs from your phone
        </span>
      </div>
    );
  }
  return (
    <div className="bar-right">
      {party.active && <RelockButton />}
      <OutputMenu />
      <Volume />
    </div>
  );
}

function RelockButton() {
  const { party } = useParty();
  const [left, setLeft] = useState(party.unlockedSecs);
  useEffect(() => {
    const end = Date.now() + party.unlockedSecs * 1000;
    setLeft(party.unlockedSecs);
    const t = setInterval(() => setLeft(Math.max(0, Math.round((end - Date.now()) / 1000))), 1000);
    return () => clearInterval(t);
  }, [party.unlockedSecs]);
  return (
    <button className="lock-pill on" onClick={() => api.partyLock()} title="Lock host controls now">
      <LockOpen size={18} /> Lock{left > 0 ? ` ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}` : ""}
    </button>
  );
}

export function QueueRail() {
  const { s, current, queue, ext, run } = usePlayer();
  const { album } = useLibrary();
  const { party, locked } = useParty();
  const sp = useSpotify();
  return (
    <aside className="queue-rail" aria-label="Up next">
      <h2>{sp.active ? "Up next on Spotify" : s.output ? `Up next on ${s.output.name}` : "Up next"}</h2>
      {sp.active && (
        <>
          {sp.upNext.length === 0 && <p className="empty">Nothing is queued on Spotify. Tap any Spotify song to add it.</p>}
          <ol className="queue-list">
            {sp.upNext.map((t, i) => (
              <li key={`${t.uri}-${i}`} className="queue-item">
                {t.image ? (
                  <img className="sp-art" src={t.image} alt="" width={44} height={44} style={{ borderRadius: 8 }} />
                ) : (
                  <Cover size={44} radius={8} />
                )}
                <span className="track-text">
                  <span className="track-title">{t.name}</span>
                  <span className="track-sub">{t.artists}</span>
                </span>
                {t.url && (
                  <button className="icon-btn small" aria-label={`Open ${t.name} in Spotify`} title="Open in Spotify" onClick={() => void openUrl(t.url!)}>
                    <ExternalLink size={16} />
                  </button>
                )}
              </li>
            ))}
          </ol>
          {queue.length > 0 && <h2 className="queue-own">JukeBox queue</h2>}
        </>
      )}
      {!sp.active && queue.length === 0 && (
        <p className="empty">
          {s.autoDj
            ? `The queue is empty. Tap any song to add it, or Auto-DJ will pick more ${current?.genre ?? "music"}.`
            : "The queue is empty. Tap any song to add it."}
        </p>
      )}
      <ol className="queue-list">
        {queue.map(({ index, track: t, by }) => (
          <li key={`${t.id}-${index}`} className="queue-item">
            {t.id < 0 ? <ExtArt src={ext(t.id)?.image ?? null} size={44} radius={8} /> : <Cover album={album(t.albumId)} size={44} radius={8} />}
            <span className="track-text">
              <span className="track-title">{t.title}</span>
              <span className="track-sub">{t.artist}</span>
              {by && <span className="queued-by">for {by}</span>}
            </span>
            {ext(t.id)?.url && (
              <button className="icon-btn small" aria-label={`Open ${t.title} in Spotify`} title="Open in Spotify" onClick={() => void openUrl(ext(t.id)!.url!)}>
                <ExternalLink size={16} />
              </button>
            )}
            {s.adding.includes(index) ? (
              <span className="starting">Adding…</span>
            ) : locked ? null : index < s.locked ? (
              <span className="starting">Starting</span>
            ) : (
              <button className="icon-btn small" aria-label={`Remove ${t.title}`} onClick={() => run(api.remove(index))}>
                <X size={18} />
              </button>
            )}
          </li>
        ))}
      </ol>
      {s.more > 0 && <p className="empty">and {s.more.toLocaleString()} more</p>}
      {s.output && !locked && queue.length > 0 && (
        <button className="btn btn-ghost" onClick={() => run(api.clearOutput())}>
          <X size={18} /> Clear queue
        </button>
      )}
      {(!sp.active || queue.length > 0) && <SaveQueue ids={[...(current ? [current.id] : []), ...queue.map((q) => q.track.id)].filter((id) => id > 0)} />}
      {party.active && (
        <div className="rail-qr">
          <PartyQr size={150} />
        </div>
      )}
      {!locked && (
      <label className="toggle">
        <input type="checkbox" checked={s.autoDj} onChange={(e) => run(api.autoDj(e.target.checked))} />
        <span className="toggle-ui" aria-hidden />
        <span>
          <strong>Auto-DJ</strong>
          <span className="track-sub">Keeps the music going when the queue runs out</span>
        </span>
      </label>
      )}
      {/* These work on sound JukeBox makes itself, not on another device's. */}
      {!locked && !s.output && (
        <>
          <label className="toggle">
            <input type="checkbox" checked={s.level} onChange={(e) => run(api.level(e.target.checked))} />
            <span className="toggle-ui" aria-hidden />
            <span>
              <strong>Even out volume</strong>
              <span className="track-sub">Plays every song at the same loudness, so quiet ones aren't lost and loud ones don't blast</span>
            </span>
          </label>
          <label className="toggle">
            <input type="checkbox" checked={s.saveTempo} onChange={(e) => run(api.saveTempo(e.target.checked))} />
            <span className="toggle-ui" aria-hidden />
            <span>
              <strong>Save tempos to music files</strong>
              <span className="track-sub">Writes each song's measured BPM into its MP3 or FLAC file while nothing is playing, so other computers don't have to measure it again</span>
            </span>
          </label>
          <label className="toggle">
            <input type="checkbox" checked={s.mix} onChange={(e) => run(api.mix(e.target.checked, s.mixStyle, s.mixBpm))} />
            <span className="toggle-ui" aria-hidden />
            <span>
              <strong>DJ mixing</strong>
              <span className="track-sub">Blends each song into the next, beats matched and key kept. Shuffle plays in BPM order.</span>
              {s.mix && s.tempoLeft > 0 && (
                <span className="track-sub">Measuring song tempos: {s.tempoLeft.toLocaleString()} to go</span>
              )}
            </span>
          </label>
          {s.mix && (
            <div className="segmented" role="radiogroup" aria-label="Mix style">
              {(
                [
                  ["blend", "Blend", "Fade across, swapping the bass on the beat"],
                  ["filter", "Filter", "Sweep the outgoing song away with a filter"],
                ] as const
              ).map(([v, label, hint]) => (
                <button
                  key={v}
                  role="radio"
                  aria-checked={s.mixStyle === v}
                  className={s.mixStyle === v ? "on" : ""}
                  title={hint}
                  onClick={() => run(api.mix(true, v, s.mixBpm))}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
          {s.mix && (
            <>
              <p className="segmented-label" id="mix-bpm-label">
                Beat-match songs up to this far apart; others fade
              </p>
              <div className="segmented" role="radiogroup" aria-labelledby="mix-bpm-label">
                {[3, 6, 10].map((b) => (
                  <button
                    key={b}
                    role="radio"
                    aria-checked={s.mixBpm === b}
                    className={s.mixBpm === b ? "on" : ""}
                    onClick={() => run(api.mix(true, s.mixStyle, b))}
                  >
                    ±{b} BPM
                  </button>
                ))}
              </div>
            </>
          )}
        </>
      )}
    </aside>
  );
}

type Lyrics = { lines: { t: number | null; text: string }[]; synced: boolean };

/** Whether a timed line is still being sung at `pos`. LRC times only when a
 *  line starts, so through an instrumental break the last line would stay up
 *  until the next one: it's taken down once it's had time to be sung (about
 *  half a second a word, at least 2.5 s and at most 10 s). */
function sung(line: { t: number | null; text: string }, pos: number) {
  const words = line.text.split(/\s+/).filter(Boolean).length;
  return pos < (line.t ?? 0) + Math.min(10, 2.5 + 0.5 * words);
}

function parseLyrics(raw: string): Lyrics {
  const lines: { t: number | null; text: string }[] = [];
  let timed = 0;
  for (const line of raw.replace(/\r/g, "").split("\n")) {
    const stamps = [...line.matchAll(/\[(\d{1,2}):(\d{2})(?:[.:](\d{1,3}))?\]/g)];
    const text = line.replace(/\[[^\]]*\]/g, "").trim();
    if (stamps.length) {
      timed++;
      for (const m of stamps) {
        const frac = m[3] ? Number(m[3]) / 10 ** m[3].length : 0;
        lines.push({ t: Number(m[1]) * 60 + Number(m[2]) + frac, text });
      }
    } else if (!/^\[[a-z]+:/i.test(line)) {
      lines.push({ t: null, text });
    }
  }
  if (timed >= 3) {
    return { synced: true, lines: lines.filter((l) => l.t != null).sort((a, b) => a.t! - b.t!) };
  }
  return { synced: false, lines };
}

/** Versions without vocals often carry the vocal version's lyrics tag. */
const INSTRUMENTAL = /\b(instrumental|karaoke|backing track)\b|\(inst\.?\)/i;

/** Setting: visuals for Spotify songs, from the computer's sound (off by default). */
export const SPOTIFY_VISUALS = "jb-sp-visuals";

/**
 * Now Playing for a Spotify song: cover, title, controls
 * and a link back to Spotify. Visuals only if the host turned on "Visuals for
 * Spotify songs" (they react to everything the computer plays; see loopback.rs).
 */
function SpotifyNowPlayingView({ track: t, onClose }: { track: SpTrack; onClose: () => void }) {
  const sp = useSpotify();
  const { s } = usePlayer();
  const locked = useLocked();
  const toast = useToast();
  // Visuals hear this computer, not another device.
  const allowed = localStorage.getItem(SPOTIFY_VISUALS) === "on" && !sp.elsewhere && !s.output;
  const [visualsOn, setVisualsOn] = useState(() => localStorage.getItem("jb-visuals") !== "off");
  const [vizFailed, setVizFailed] = useState(false);
  const [nudge, setNudge] = useState(0);
  const stage = allowed && visualsOn && !vizFailed;
  const idle = useIdle(4000, stage);
  const big = t.image?.replace(/ab67616d0000(1e02|4851)/, "ab67616d0000b273") ?? null;
  // Visuals take a numeric id per song; Spotify songs get a negative one.
  const vizId = useMemo(() => {
    let h = 0;
    for (const c of t.uri) h = (h * 31 + c.charCodeAt(0)) | 0;
    return -Math.abs(h) - 1;
  }, [t.uri]);
  const clock = useMemo(() => ({ now: sp.position }), [sp.position]);
  const toggleVisuals = () =>
    setVisualsOn((v) => {
      localStorage.setItem("jb-visuals", v ? "off" : "on");
      return !v;
    });
  const link = t.url && (
    <button className="btn btn-ghost np-spotify-link" onClick={() => void openUrl(t.url!)}>
      <ExternalLink size={18} /> Open in Spotify
    </button>
  );
  const tools = allowed && !locked && (
    <div className="np-tools">
      {stage && (
        <button className="lyrics-btn" onClick={() => setNudge((n) => n + 1)} title="Show a different scene now">
          <RefreshCw size={20} /> Next scene
        </button>
      )}
      <button className={`lyrics-btn${visualsOn ? " on" : ""}`} aria-pressed={visualsOn} onClick={toggleVisuals}>
        <Sparkles size={20} /> Visuals
      </button>
    </div>
  );

  if (stage) {
    return (
      <div className={`now-playing stage${idle ? " idle" : ""}`} role="dialog" aria-label="Now Playing">
        <div className="stage-layer">
          <Suspense fallback={null}>
            <Visualiser
              trackId={vizId}
              duration={t.duration}
              nudge={nudge}
              clock={clock}
              analysis={null}
              systemAudio
              colors={hashColors(`${t.artists}${t.album}`)}
              coverUrl={big ?? undefined}
              onAudioError={toast}
              onFail={() => {
                setVizFailed(true);
                toast("Visuals aren't available on this graphics card, so JukeBox shows the album cover.");
              }}
            />
          </Suspense>
        </div>
        <div className="stage-ui">
          <div className="stage-top">
            <button className="icon-btn np-close" aria-label="Close Now Playing" onClick={onClose}>
              <ChevronDown size={32} />
            </button>
            {tools}
          </div>
          <div className="stage-bottom">
            <div className="stage-info">
              <div className="stage-thumb">
                {big ? <img src={big} alt="" style={{ width: "100%", borderRadius: 12, display: "block" }} /> : <Cover radius={12} />}
              </div>
              <div className="stage-text">
                <FitText as="h2" className="stage-title" text={t.name} min={20} max={40} lines={1} />
                <p className="np-artist">
                  {t.artists}
                  {t.album && <span className="muted">, {t.album}</span>}
                </p>
              </div>
              {link}
            </div>
            <Seek />
            <div className="stage-controls">
              <Transport big />
              <Volume />
            </div>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="now-playing" role="dialog" aria-label="Now Playing">
      <button className="icon-btn np-close" aria-label="Close Now Playing" onClick={onClose}>
        <ChevronDown size={32} />
      </button>
      {tools}
      <div className="np-body no-lyrics">
        <div className="np-left">
          <div className="np-art">
            {big ? (
              <img src={big} alt={`${t.album} by ${t.artists}`} style={{ width: "100%", borderRadius: 24, display: "block", aspectRatio: "1", objectFit: "cover" }} />
            ) : (
              <Cover radius={24} />
            )}
          </div>
          <FitText className="np-title" text={t.name} min={22} max={52} lines={2} />
          <p className="np-artist">
            {t.artists}
            {t.album && <span className="muted">, {t.album}</span>}
          </p>
          <Seek />
          <Transport big />
          <Volume />
          {link}
        </div>
      </div>
    </div>
  );
}

export function NowPlaying() {
  const { s, current, external, queue, nowPlayingOpen, setNowPlaying } = usePlayer();
  const sp = useSpotify();
  const { album } = useLibrary();
  const [lyrics, setLyrics] = useState<Lyrics | null>(null);
  const [showLyrics, setShowLyrics] = useState(() => localStorage.getItem("jb-lyrics") !== "off");
  const toggleLyrics = () =>
    setShowLyrics((v) => {
      localStorage.setItem("jb-lyrics", v ? "off" : "on");
      return !v;
    });
  const activeRef = useRef<HTMLParagraphElement>(null);

  const id = current?.id;
  useEffect(() => {
    setLyrics(null);
    if (id == null || id < 0 || !current || INSTRUMENTAL.test(current.title)) return;
    let live = true;
    // With online lyrics on, songs without their own lyrics may still get timed ones.
    const want = current.hasLyrics ? Promise.resolve(true) : api.lyricsOnline();
    want
      .then((ok) => (ok ? api.lyrics(id) : null))
      .then((raw) => live && raw && setLyrics(parseLyrics(raw)))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [id, current?.hasLyrics, current?.title]);

  const active = useMemo(() => {
    // Only timed (LRC) lyrics are highlighted: guessing timing for plain lyrics
    // runs ahead in intros and instrumental breaks.
    if (!lyrics?.synced) return -1;
    let a = -1;
    lyrics.lines.forEach((l, i) => {
      if (l.t! <= s.position) a = i;
    });
    return a;
  }, [lyrics, s.position]);
  const lyricsOn = !!lyrics && showLyrics;

  // Stage: a music video's picture, or visuals for songs without one.
  const locked = useLocked();
  const toast = useToast();
  const [visualsOn, setVisualsOn] = useState(() => {
    const v = localStorage.getItem("jb-visuals");
    return v ? v === "on" : !matchMedia("(prefers-reduced-motion: reduce)").matches;
  });
  const toggleVisuals = () =>
    setVisualsOn((v) => {
      localStorage.setItem("jb-visuals", v ? "off" : "on");
      return !v;
    });
  const [videoFailed, setVideoFailed] = useState<number | null>(null);
  const [vizFailed, setVizFailed] = useState(false);
  const [nudge, setNudge] = useState(0);
  const clock = usePlaybackClock();
  const mode: "video" | "visuals" | "classic" = !current || s.output // visuals and videos follow sound made here
    ? "classic"
    : current.isVideo && videoFailed !== current.id
      ? "video"
      : visualsOn && !vizFailed
        ? "visuals"
        : "classic";
  const idle = useIdle(4000, nowPlayingOpen && mode !== "classic");

  useEffect(() => {
    activeRef.current?.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [active]);

  useEffect(() => {
    if (!nowPlayingOpen) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setNowPlaying(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [nowPlayingOpen, setNowPlaying]);

  if (!nowPlayingOpen) return null;
  if (sp.active?.track) return <SpotifyNowPlayingView track={sp.active.track} onClose={() => setNowPlaying(false)} />;
  if (external) {
    const track: SpTrack = {
      uri: String(external.id),
      name: external.title,
      artists: external.artist,
      album: external.album,
      image: external.image,
      duration: external.duration,
      url: external.url,
      explicit: false,
    };
    return <SpotifyNowPlayingView track={track} onClose={() => setNowPlaying(false)} />;
  }
  const al = current ? album(current.albumId) : undefined;
  const next = queue[0]?.track;

  const tools = (
    <div className="np-tools">
      {mode === "visuals" && !locked && (
        <button className="lyrics-btn" onClick={() => setNudge((n) => n + 1)} title="Show a different scene now">
          <RefreshCw size={20} /> Next scene
        </button>
      )}
      {current && !current.isVideo && !s.output && !locked && (
        <button
          className={`lyrics-btn${visualsOn ? " on" : ""}`}
          aria-pressed={visualsOn}
          onClick={toggleVisuals}
          title={visualsOn ? "Show the album cover instead" : "Show visuals"}
        >
          <Sparkles size={20} /> Visuals
        </button>
      )}
      {lyrics && (
        <button
          className={`lyrics-btn${showLyrics ? " on" : ""}`}
          aria-pressed={showLyrics}
          onClick={toggleLyrics}
          title={showLyrics ? "Hide lyrics" : "Show lyrics"}
        >
          <MicVocal size={20} /> Lyrics
        </button>
      )}
    </div>
  );

  if (mode !== "classic" && current) {
    // Full-screen picture with controls that fade out after a few seconds.
    const line = lyrics?.synced && showLyrics && active >= 0 && sung(lyrics.lines[active], s.position) ? lyrics.lines[active].text : "";
    return (
      <div className={`now-playing stage${idle ? " idle" : ""}`} role="dialog" aria-label="Now Playing">
        <div className="stage-layer">
          {mode === "video" ? (
            <VideoStage
              trackId={current.id}
              onFail={() => {
                setVideoFailed(current.id);
                toast("This video's picture can't be shown, so JukeBox is playing its sound only.");
              }}
            />
          ) : (
            <Suspense fallback={null}>
              <Visualiser
                trackId={current.id}
                duration={current.duration}
                nudge={nudge}
                clock={clock.current}
                colors={albumColors(al)}
                coverUrl={al?.art ? artUrl(al.art) : undefined}
                onFail={() => {
                  setVizFailed(true);
                  toast("Visuals aren't available on this graphics card, so JukeBox shows the album cover.");
                }}
              />
            </Suspense>
          )}
        </div>
        {line && (
          <p className="stage-lyric" key={active}>
            {line}
          </p>
        )}
        <div className="stage-ui">
          <div className="stage-top">
            <button className="icon-btn np-close" aria-label="Close Now Playing" onClick={() => setNowPlaying(false)}>
              <ChevronDown size={32} />
            </button>
            {tools}
          </div>
          <div className="stage-bottom">
            <div className="stage-info">
              <div className="stage-thumb">
                <Cover album={al} radius={12} />
              </div>
              <div className="stage-text">
                <FitText as="h2" className="stage-title" text={current.title} min={20} max={40} lines={1} />
                <p className="np-artist">
                  {current.artist}
                  {al && <span className="muted">, {al.title}</span>}
                </p>
              </div>
            </div>
            <Seek />
            <div className="stage-controls">
              <Transport big />
              <Volume />
            </div>
          </div>
        </div>
        <div className="np-qr">
          <PartyQr size={150} />
        </div>
      </div>
    );
  }

  return (
    <div className="now-playing" role="dialog" aria-label="Now Playing">
      <button className="icon-btn np-close" aria-label="Close Now Playing" onClick={() => setNowPlaying(false)}>
        <ChevronDown size={32} />
      </button>
      {tools}
      <div className={`np-body${lyricsOn ? "" : " no-lyrics"}`}>
        <div className="np-left">
          <div className="np-art">
            <Cover album={al} radius={24} />
          </div>
          <FitText className="np-title" text={current?.title ?? "Nothing playing"} min={22} max={52} lines={2} />
          <p className="np-artist">
            {current?.artist}
            {al && <span className="muted">, {al.title}</span>}
          </p>
          <Seek />
          <Transport big />
          <Volume />
        </div>
        {lyricsOn && (
          <div className={`lyrics${lyrics.synced ? "" : " plain"}`} aria-label="Lyrics">
            {!lyrics.synced && (
              <p className="lyrics-note">
                These lyrics aren't timed to the song. Turn on timed lyrics in Music folders to look them up.
              </p>
            )}
            {lyrics.lines.map((l, i) =>
              l.text ? (
                <p key={i} ref={i === active ? activeRef : undefined} className={i === active ? "on" : i < active ? "past" : ""}>
                  {l.text}
                </p>
              ) : (
                <div key={i} className="lyric-gap" />
              ),
            )}
          </div>
        )}
      </div>
      <div className="np-qr">
        <PartyQr size={150} />
      </div>
      {next && (
        <div className="np-next">
          Next: <strong>{next.title}</strong> by {next.artist}
        </div>
      )}
    </div>
  );
}
