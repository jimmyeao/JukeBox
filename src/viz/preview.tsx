// Development-only page (npm run dev, then /viz-preview.html): every look on a
// synthetic 124 BPM song with 16-bar sections, no Tauri needed. Not in the app build.
//   ?preset=<id>   hold one look      ?pal=0..4   colours      ?cover=<url>
//   ?loud=1        every band near full (worst case for brightness)
//   ?webgl=1       the WebGL2 backend, as on PCs without WebGPU
import { useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import Visualiser from "./Visualiser";
import { SILENT, type AudioFrame } from "./audio";
import { PRESETS, type Preset } from "./engine/presets";
import type { Analysis } from "./engine/director";

const PALETTES: [string, string][] = [
  ["#3be0f0", "#8b5cf6"],
  ["#ff3ea5", "#ffb547"],
  ["#5df2a3", "#2c6cf6"],
  ["#ebe5dc", "#bad7eb"], // a pale cover: must not blow out
  ["#1a1a1a", "#2b2b2b"], // a near-black cover: must still show colour
];
const BPM = 124;
const BEAT = 60 / BPM;
const ENERGY = [0.1, 0.45, 0.95, 0.2, 0.5, 1.0, 0.3, 0.9];

/** Kick on every beat, bass wobble, hi-hats on the off-beats; louder in loud sections. */
function fake(t: number): AudioFrame {
  const beat = t / BEAT;
  const sec = ENERGY[Math.floor(beat / 64) % ENERGY.length];
  const kick = Math.exp(-(beat % 1) * 6) * (sec > 0.25 ? 1 : 0.2);
  const hat = Math.exp(-((beat + 0.5) % 1) * 10) * sec;
  const bass = 0.3 + 0.5 * kick * sec + 0.1 * Math.sin(t * 2);
  const mid = 0.35 + 0.25 * Math.sin(t * 0.9) + 0.15 * Math.sin(t * 5.3);
  const high = 0.2 + 0.5 * hat;
  const bands = Array.from({ length: 32 }, (_, i) => {
    const low = 1 - i / 31;
    return Math.min(1, Math.max(0, low * bass * 0.9 + (1 - low) * (0.5 * mid + 0.5 * high) * (0.6 + 0.4 * Math.sin(t * 3 + i))));
  });
  return { bass, mid, high, energy: 0.3 + 0.5 * sec, kick, beat: beat % 1, bar: (beat / 4) % 1, bpm: BPM, bands };
}

function Preview() {
  const params = new URLSearchParams(location.search);
  const [pin, setPin] = useState<string | undefined>(params.get("preset") ?? undefined);
  const [pal, setPal] = useState(Number(params.get("pal") ?? 0));
  const [now, setNow] = useState<Preset | null>(null);
  const [hud, setHud] = useState("");
  const frames = useRef<AudioFrame>(SILENT);
  const t0 = useRef(performance.now());
  const clock = useMemo(() => ({ now: () => (performance.now() - t0.current) / 1000 }), []);
  const analysis = useMemo<Analysis>(() => {
    const beats = Array.from({ length: 4 * 16 * 40 }, (_, i) => i * BEAT);
    return {
      bpm: BPM,
      confidence: 5,
      beats,
      downbeats: beats.filter((_, i) => i % 4 === 0),
      sections: Array.from({ length: 40 }, (_, i) => ({ start: i * 64 * BEAT, energy: ENERGY[i % ENERGY.length] })),
    };
  }, []);
  useEffect(() => {
    let raf = 0;
    const tick = () => {
      const t = clock.now();
      const f = fake(t);
      if (params.get("loud")) f.bands = f.bands.map((b) => Math.min(1, 0.75 + b * 0.4));
      frames.current = f;
      const bar = Math.floor(t / BEAT / 4);
      setHud(`bar ${bar + 1} · section ${Math.floor(bar / 16) + 1} · energy ${ENERGY[Math.floor(bar / 16) % ENERGY.length]}`);
      raf = requestAnimationFrame(tick);
    };
    tick();
    return () => cancelAnimationFrame(raf);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const idx = PRESETS.findIndex((p) => p.id === (pin ?? now?.id));
  const step = (d: number) => setPin(PRESETS[(idx + d + PRESETS.length) % PRESETS.length].id);
  return (
    <div style={{ position: "relative", height: "100%" }}>
      <div style={{ position: "absolute", inset: 0 }}>
        <Visualiser
          trackId={1}
          duration={3600}
          colors={PALETTES[pal % PALETTES.length]}
          coverUrl={params.get("cover") ?? undefined}
          frames={frames}
          analysis={analysis}
          clock={clock}
          pin={pin}
          forceWebGL={!!params.get("webgl")}
          onPreset={setNow}
          onFail={() => console.error("[viz-preview] renderer failed")}
        />
      </div>
      <div id="hud" style={{ position: "absolute", top: 12, left: 12, display: "flex", gap: 8, alignItems: "center", fontSize: 14 }}>
        <button onClick={() => step(-1)}>◀</button>
        <button onClick={() => step(1)}>▶</button>
        <button onClick={() => setPin(undefined)} style={{ fontWeight: pin ? 400 : 800 }}>
          auto
        </button>
        <button onClick={() => setPal((p) => p + 1)}>colours</button>
        <span>
          {idx + 1}/{PRESETS.length} {now?.name} ({now?.engine}, tier {now?.tier}) · {hud}
        </span>
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Preview />);
