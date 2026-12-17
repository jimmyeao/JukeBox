import { useEffect, useRef } from "react";
import { usePlayer } from "../state/player";

export type Clock = { now(): number };

/**
 * The song's playing position, smooth between the player's updates: the last
 * reported position plus the time since, while playing.
 */
export function usePlaybackClock() {
  const { s } = usePlayer();
  const base = useRef({ pos: 0, at: 0, playing: false });
  useEffect(() => {
    base.current = { pos: s.position, at: performance.now(), playing: s.playing };
  }, [s.position, s.playing]);
  const clock = useRef<Clock>({
    now() {
      const b = base.current;
      return b.pos + (b.playing ? (performance.now() - b.at) / 1000 : 0);
    },
  });
  return clock;
}
