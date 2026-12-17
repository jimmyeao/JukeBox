// Development-only page (npm run dev, then /viz-preview.html): every scene
// with synthetic music, no Tauri needed. Not part of the app build.
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import Visualiser from "./Visualiser";
import { SILENT, type AudioFrame } from "./audio";
import { SCENE_IDS } from "./sceneList";

const PALETTES: [string, string][] = [
  ["#3be0f0", "#8b5cf6"],
  ["#ff3ea5", "#ffb547"],
  ["#5df2a3", "#2c6cf6"],
  ["#ebe5dc", "#bad7eb"], // a pale cover (Duran Duran, Best of Pop & Wave): must not blow out
  ["#1a1a1a", "#2b2b2b"], // a near-black cover: must still show colour
];

/** 124 BPM: a kick on every beat, a bass wobble, hi-hats on the off-beats. */
function fake(t: number): AudioFrame {
  const beat = (t * 124) / 60;
  const ph = beat % 1;
  const kick = Math.exp(-ph * 6);
  const hat = Math.exp(-((beat + 0.5) % 1) * 10);
  const bass = 0.45 + 0.4 * kick + 0.1 * Math.sin(t * 2);
  const mid = 0.45 + 0.25 * Math.sin(t * 0.9) + 0.15 * Math.sin(t * 5.3);
  const high = 0.3 + 0.5 * hat;
  const bands = Array.from({ length: 32 }, (_, i) => {
    const lowness = 1 - i / 31;
    return Math.min(1, Math.max(0, lowness * bass * 0.9 + (1 - lowness) * (0.5 * mid + 0.5 * high) * (0.6 + 0.4 * Math.sin(t * 3 + i))));
  });
  return { bass, mid, high, energy: 0.5 + 0.3 * kick, kick, bands };
}

function Preview() {
  const params = new URLSearchParams(location.search);
  const [scene, setScene] = useState(params.get("scene") ?? SCENE_IDS[0]);
  const [pal, setPal] = useState(Number(params.get("pal") ?? 0));
  const frames = useRef<AudioFrame>(SILENT);
  useEffect(() => {
    let raf = 0;
    const t0 = performance.now();
    const tick = () => {
      const f = fake((performance.now() - t0) / 1000);
      // ?loud=1: every band near full, like a loud master normalised to its own peak.
      if (params.get("loud")) f.bands = f.bands.map((b) => Math.min(1, 0.75 + b * 0.4));
      frames.current = f;
      raf = requestAnimationFrame(tick);
    };
    tick();
    return () => cancelAnimationFrame(raf);
  }, []);
  return (
    <div style={{ position: "relative", height: "100%" }}>
      <div style={{ position: "absolute", inset: 0 }}>
        <Visualiser
          sceneId={scene}
          colors={PALETTES[pal % PALETTES.length]}
          coverUrl={params.get("cover") ?? undefined}
          frames={frames} onFail={() => console.error("[viz-preview] WebGL failed")} />
      </div>
      <div style={{ position: "absolute", top: 12, left: 12, display: "flex", gap: 8 }}>
        {SCENE_IDS.map((id) => (
          <button key={id} onClick={() => setScene(id)} style={{ fontWeight: id === scene ? 800 : 400 }}>
            {id}
          </button>
        ))}
        <button onClick={() => setPal((p) => p + 1)}>colours</button>
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Preview />);
