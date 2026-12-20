// Plans a song's show from its analysis (src-tauri/src/analysis.rs): one look
// per section, changing on the downbeat where the section starts (a hard cut
// into a drop, a crossfade elsewhere), and a new look every EVERY bars within
// a section. Also turns the beat grid into beat and bar phases for the shaders.
import { rng, type Music } from "./core";
import type { Preset } from "./presets";

export type Analysis = {
  bpm: number;
  confidence: number;
  beats: number[];
  downbeats: number[];
  sections: { start: number; energy: number }[];
};

export type Cue = {
  /** When the new look is fully in (seconds into the song; on a downbeat). */
  at: number;
  /** Crossfade length before `at`; 0 for a hard cut. */
  fade: number;
  preset: Preset;
  energy: number;
};

/** Bars between changes of look within a section. */
const EVERY = 4;

const tierOf = (e: number): 0 | 1 | 2 => (e < 0.3 ? 0 : e < 0.62 ? 1 : 2);

/** Index of the last element <= x (or -1). */
export function lastAtOrBefore(xs: number[], x: number) {
  let lo = 0;
  let hi = xs.length - 1;
  let ans = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (xs[mid] <= x) {
      ans = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return ans;
}

export function plan(a: Analysis | null, duration: number, seed: number, presets: Preset[], gentle: boolean): Cue[] {
  const rand = rng(seed * 2654435761);
  const bars = a?.downbeats ?? [];
  const barLen = bars.length > 1 ? (bars[bars.length - 1] - bars[0]) / (bars.length - 1) : 2;
  const beatLen = barLen / 4;

  // Where to change, and how energetic each part is.
  let marks: { at: number; energy: number }[] = [];
  if (a && a.sections.length > 0 && bars.length >= 8) {
    const secs = a.sections.filter((s, i, all) => i === 0 || s.start - all[i - 1].start >= barLen * 3.5);
    secs.forEach((s, i) => {
      marks.push({ at: s.start, energy: s.energy });
      // Within a section: a change every EVERY bars, on the bar line (none
      // just before the next section, which brings its own).
      const end = secs[i + 1]?.start ?? duration;
      const first = lastAtOrBefore(bars, s.start + 0.01);
      for (let b = first + EVERY; b < bars.length && bars[b] < end - barLen * 2; b += EVERY) {
        marks.push({ at: bars[b], energy: s.energy });
      }
    });
  } else if (bars.length >= 16) {
    for (let b = 0; b < bars.length; b += EVERY) marks.push({ at: bars[b], energy: 0.5 });
  } else {
    // No beat grid: about as often as 4 bars at 120 BPM.
    for (let t = 0; t < Math.max(duration, 1); t += 8) marks.push({ at: t, energy: 0.5 });
  }
  if (marks.length === 0 || marks[0].at > 0.5) marks.unshift({ at: 0, energy: marks[0]?.energy ?? 0.5 });
  marks[0].at = 0;
  marks = marks.sort((x, y) => x.at - y.at);

  // Pick a look per mark: matching tier, no repeats of recent looks or engines.
  const recent: string[] = [];
  let lastEngine = "";
  return marks.map((m, i) => {
    const want = tierOf(m.energy);
    const ok = (p: Preset, tierGap: number) =>
      Math.abs(p.tier - want) <= tierGap && !recent.includes(p.id) && p.engine !== lastEngine;
    let pool = presets.filter((p) => ok(p, 0));
    if (pool.length === 0) pool = presets.filter((p) => ok(p, 1));
    if (pool.length === 0) pool = presets;
    // In season, seasonal looks come up five times as often as the rest.
    const weight = (x: Preset) => (x.season ? 5 : 1);
    let pick = rand() * pool.reduce((n, x) => n + weight(x), 0);
    const preset = pool.find((x) => (pick -= weight(x)) < 0) ?? pool[pool.length - 1];
    recent.push(preset.id);
    if (recent.length > 12) recent.shift();
    lastEngine = preset.engine;
    const prev = marks[i - 1];
    const lift = prev ? m.energy - prev.energy : 0;
    // A clear lift (the drop) gets a hard cut on the downbeat; calm parts fade over a bar.
    const fade = i === 0 ? 0 : lift >= 0.25 && !gentle ? 0 : want === 0 ? barLen : beatLen * 2;
    return { at: m.at, fade, preset, energy: m.energy };
  });
}

/** Beat and bar phase at time `t`, from the analysed grid. */
export function musicAt(a: Analysis | null, t: number, cueEnergy: number): Music {
  const m: Music = { beat: 0, bar: 0, pulse: 0, section: cueEnergy, bpm: a?.bpm ?? 0 };
  if (!a || a.beats.length < 2) return m;
  const phase = (xs: number[]) => {
    const i = lastAtOrBefore(xs, t);
    if (i < 0 || i >= xs.length - 1) return -1;
    return (t - xs[i]) / (xs[i + 1] - xs[i]);
  };
  const b = phase(a.beats);
  if (b >= 0) {
    m.beat = b;
    m.pulse = Math.pow(1 - b, 3);
  }
  const bar = phase(a.downbeats);
  if (bar >= 0) m.bar = bar;
  return m;
}

/** Which cue is (or is fading) in at time t. */
export function cueAt(cues: Cue[], t: number) {
  let k = 0;
  for (let i = 0; i < cues.length; i++) if (cues[i].at - cues[i].fade <= t) k = i;
  return k;
}
