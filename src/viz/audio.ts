import { useEffect, useRef } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/api";

/** Levels for the audio being heard, from the Rust analyser (viz.rs). */
export type AudioFrame = {
  bass: number;
  mid: number;
  high: number;
  energy: number;
  /** 1 on a kick drum, decaying to 0. */
  kick: number;
  /** 32 log-spaced bands, 40 Hz to 16 kHz. */
  bands: number[];
};

export const SILENT: AudioFrame = { bass: 0, mid: 0, high: 0, energy: 0, kick: 0, bands: new Array(32).fill(0) };

/**
 * Turns the analyser on while mounted. Returns a ref that's updated about
 * 60 times a second, so the render loop can read it without React re-rendering.
 */
export function useAudioFrames(enabled = true, system = false) {
  const ref = useRef<AudioFrame>(SILENT);
  useEffect(() => {
    if (!enabled) return;
    // `system`: everything the PC plays (Spotify songs), not JukeBox's engine.
    const on = (x: boolean) => (system ? api.vizSystemAudio(x) : api.vizEnable(x));
    on(true).catch(() => {});
    const un = listen<AudioFrame>("viz://frame", (e) => {
      ref.current = e.payload;
    });
    return () => {
      on(false).catch(() => {});
      un.then((f) => f());
    };
  }, [enabled, system]);
  return ref;
}
