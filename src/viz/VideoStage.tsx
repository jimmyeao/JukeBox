import { useEffect, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { usePlayer } from "../state/player";

/**
 * A music video's picture. The sound comes from JukeBox's own engine (so
 * gapless playback, volume and the queue work as for any song); the video
 * is muted and kept in step with the engine's position: small drifts are
 * corrected by nudging the speed, big ones (seeks) by jumping.
 */
export function VideoStage({ trackId, onFail }: { trackId: number; onFail: () => void }) {
  const v = useRef<HTMLVideoElement>(null);
  const { s } = usePlayer();
  const clock = useRef({ pos: 0, at: 0, playing: false });

  useEffect(() => {
    clock.current = { pos: s.position, at: performance.now(), playing: s.playing };
  }, [s.position, s.playing]);

  useEffect(() => {
    let raf = 0;
    const tick = () => {
      const el = v.current;
      const c = clock.current;
      if (el && el.readyState >= 2) {
        const want = c.pos + (c.playing ? (performance.now() - c.at) / 1000 : 0);
        if (c.playing && el.paused) el.play().catch(() => {});
        if (!c.playing && !el.paused) el.pause();
        const drift = el.currentTime - want;
        if (Math.abs(drift) > 0.35 || !c.playing) {
          if (Math.abs(drift) > 0.05) el.currentTime = Math.max(0, want);
          el.playbackRate = 1;
        } else {
          el.playbackRate = Math.min(1.05, Math.max(0.95, 1 - drift * 0.6));
        }
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [trackId]);

  return (
    <video
      key={trackId}
      ref={v}
      className="stage-video"
      src={convertFileSrc(String(trackId), "media")}
      muted
      playsInline
      preload="auto"
      onError={onFail}
    />
  );
}

/** True after `ms` without pointer or key input (for cinema mode). */
export function useIdle(ms: number, enabled: boolean) {
  const [idle, setIdle] = useState(false);
  useEffect(() => {
    if (!enabled) {
      setIdle(false);
      return;
    }
    let t = setTimeout(() => setIdle(true), ms);
    const wake = () => {
      setIdle(false);
      clearTimeout(t);
      t = setTimeout(() => setIdle(true), ms);
    };
    const evs = ["pointermove", "pointerdown", "keydown", "wheel"] as const;
    evs.forEach((e) => window.addEventListener(e, wake, { passive: true }));
    return () => {
      clearTimeout(t);
      evs.forEach((e) => window.removeEventListener(e, wake));
    };
  }, [ms, enabled, setIdle]);
  return idle;
}

