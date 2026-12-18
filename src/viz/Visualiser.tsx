import { useEffect, useRef, useState } from "react";
import * as THREE from "three/webgpu";
import { mix, pass, uniform } from "three/tsl";
import { afterImage } from "three/examples/jsm/tsl/display/AfterImageNode.js";
import { bloom } from "three/examples/jsm/tsl/display/BloomNode.js";
import { api } from "../lib/api";
import { useAudioFrames, type AudioFrame } from "./audio";
import type { Clock } from "./clock";
import { BG, setAudio, type Ctx, type Instance, type N } from "./engine/core";
import { cueAt, musicAt, plan, type Analysis, type Cue } from "./engine/director";
import { ENGINES, PRESETS, presetById, rotation, type Preset } from "./engine/presets";

/**
 * Album colours tamed for the stage: same hue, but mid lightness and real
 * saturation, so pale covers (near white) don't blow out to white and dark
 * ones don't vanish.
 */
export function stageColor(hex: string, fallback = "#3be0f0"): THREE.Color {
  let c = new THREE.Color(hex);
  const hsl = { h: 0, s: 0, l: 0 };
  c.getHSL(hsl, THREE.SRGBColorSpace);
  // Greys and blacks have no real hue (forcing saturation would turn them red): use JukeBox's own.
  if (hsl.s < 0.12) {
    c = new THREE.Color(fallback);
    c.getHSL(hsl, THREE.SRGBColorSpace);
  }
  c.setHSL(hsl.h, Math.max(hsl.s, 0.6), Math.min(Math.max(hsl.l, 0.42), 0.55), THREE.SRGBColorSpace);
  return c;
}

type Live = { inst: Instance; preset: Preset; born: number };

type State = {
  renderer: THREE.WebGPURenderer;
  pipeline: THREE.RenderPipeline;
  shown: Live | null;
  fade: { to: Live; start: number; dur: number } | null;
  /** Looks built and compiled ahead of their cue, so the change doesn't stutter. */
  prepared: Map<string, Live>;
  cues: Cue[];
  cueIdx: number;
  analysis: Analysis | null;
  ctx: Ctx | null;
  aspect: number;
  show(preset: Preset, durMs: number): void;
};

export type VisualiserProps = {
  trackId: number;
  duration: number;
  colors: [string, string];
  coverUrl?: string;
  onFail: () => void;
  /** Bump to change look now (the "Next scene" button). */
  nudge?: number;
  /** Called when a new look starts (for a caption). */
  onPreset?: (p: Preset) => void;
  /** The song's playing position. */
  clock: Clock;
  /** Dev preview: synthetic levels and analysis instead of the engine's. */
  frames?: { current: AudioFrame };
  analysis?: Analysis | null;
  /** Dev preview: hold one look. */
  pin?: string;
  /** Dev preview: use the WebGL2 backend, as PCs without WebGPU do. */
  forceWebGL?: boolean;
  /** React to everything the computer plays (Spotify songs) instead of the engine. */
  systemAudio?: boolean;
  /** System-audio capture failed (usually macOS permission). */
  onAudioError?: (msg: string) => void;
};

/**
 * Full-size visualiser on three.js's WebGPU renderer (WebGL2 where WebGPU
 * isn't available). Looks change with the song's phrasing: see director.ts.
 * Loaded lazily, so three.js only downloads when visuals are first shown.
 */
export default function Visualiser(props: VisualiserProps) {
  const manualPin = useRef<string | undefined>(undefined);
  const [label, setLabel] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const live = useAudioFrames(!props.frames, !!props.systemAudio, props.systemAudio ? props.trackId : 0, props.onAudioError);
  const pr = useRef(props);
  pr.current = props;
  const st = useRef<State | null>(null);
  const gentle = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const clockNow = () => pr.current.clock.now();

  // Renderer, effects chain and render loop: once.
  useEffect(() => {
    const el = box.current!;
    let dead = false;
    let ro: ResizeObserver | null = null;
    const renderer = new THREE.WebGPURenderer({
      antialias: false,
      powerPreference: "high-performance",
      forceWebGL: !!pr.current.forceWebGL,
    });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 1.5));
    // Bright areas roll off smoothly instead of clipping to white.
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.onDeviceLost = () => pr.current.onFail();

    (async () => {
      try {
        await renderer.init();
      } catch {
        if (!dead) pr.current.onFail();
        return;
      }
      if (dead) return renderer.dispose();
      el.appendChild(renderer.domElement);
      const empty = new THREE.Scene();
      empty.background = BG;
      const emptyCam = new THREE.PerspectiveCamera();
      // Two scene passes, crossfaded; then motion trails; then glow.
      const passA = pass(empty, emptyCam);
      const passB = pass(empty, emptyCam);
      const mixU = uniform(0);
      const damp = uniform(0);
      const trailed: N = afterImage(mix(passA, passB, mixU), damp);
      const glow = bloom(trailed, 0.6, 0.2, 0.6);
      const pipeline = new THREE.RenderPipeline(renderer);
      pipeline.outputNode = trailed.add(glow);

      const build = (preset: Preset): Live | null => {
        if (!s.ctx) return null;
        const pre = s.prepared.get(preset.id);
        if (pre) {
          s.prepared.delete(preset.id);
          return pre;
        }
        return { inst: ENGINES[preset.engine].create(s.ctx, preset.params), preset, born: performance.now() };
      };
      const prepare = (preset: Preset) => {
        if (s.prepared.has(preset.id) || !s.ctx) return;
        const l = build(preset);
        if (!l) return;
        s.prepared.set(preset.id, l);
        renderer.compileAsync(l.inst.scene, l.inst.camera).catch(() => {});
      };
      const setLook = (l: Live) => {
        passA.scene = l.inst.scene;
        passA.camera = l.inst.camera;
        passB.scene = empty;
        passB.camera = emptyCam;
        mixU.value = 0;
        damp.value = l.preset.trails;
        glow.strength.value = l.preset.bloom;
      };
      const settle = () => {
        if (!s.fade) return;
        s.shown?.inst.dispose();
        s.shown = s.fade.to;
        s.fade = null;
        setLook(s.shown);
      };
      const s: State = {
        renderer,
        pipeline,
        shown: null,
        fade: null,
        prepared: new Map(),
        cues: [],
        cueIdx: -1,
        analysis: null,
        ctx: null,
        aspect: 1,
        show(preset, durMs) {
          settle();
          const to = build(preset);
          if (!to) return;
          to.born = performance.now();
          pr.current.onPreset?.(preset);
          if (!s.shown || durMs <= 0) {
            s.shown?.inst.dispose();
            s.shown = to;
            setLook(to);
            return;
          }
          s.fade = { to, start: performance.now(), dur: durMs };
          passB.scene = to.inst.scene;
          passB.camera = to.inst.camera;
        },
      };
      st.current = s;

      const resize = () => {
        const w = Math.max(1, el.clientWidth);
        const h = Math.max(1, el.clientHeight);
        renderer.setSize(w, h);
        s.aspect = w / h;
      };
      resize();
      ro = new ResizeObserver(resize);
      ro.observe(el);

      let last = performance.now();
      renderer.setAnimationLoop(() => {
        const now = performance.now();
        const dt = Math.min(0.1, (now - last) / 1000);
        last = now;
        const P = pr.current;
        const T = clockNow();
        const a = P.frames ? P.frames.current : live.current;

        // The director: change on cue, prepare the next look ahead of time.
        if (s.ctx) {
          const pin = P.pin ?? manualPin.current;
          const pinned = pin ? presetById(pin) : undefined;
          if (pinned) {
            if (s.shown?.preset.id !== pinned.id && s.fade?.to.preset.id !== pinned.id) s.show(pinned, 600);
          } else if (s.cues.length) {
            const k = cueAt(s.cues, T);
            if (k !== s.cueIdx || (!s.shown && !s.fade)) {
              const cue = s.cues[k];
              const forward = k === s.cueIdx + 1;
              // On cue: finish exactly on the downbeat. A new song: crossfade. A seek: quickly.
              let dur =
                s.cueIdx === -1 && s.shown ? 1200 : forward ? (cue.fade === 0 ? 0 : Math.max(0, cue.at - T) * 1000) : 400;
              let wait = false;
              if (!s.analysis && forward && s.shown && a.bpm > 0) {
                const beatLen = 60 / a.bpm;
                const zero = T - a.beat * beatLen;
                const after = Math.max(cue.at, T);
                const target = zero + Math.ceil((after - zero) / beatLen) * beatLen;
                const start = target - Math.min(Math.max(cue.fade, beatLen), beatLen * 2);
                wait = T < start;
                dur = Math.max(0, (target - T) * 1000);
              }
              if (!wait) {
                s.cueIdx = k;
                s.show(cue.preset, dur);
              }
            }
            const nx = s.cues[s.cueIdx + 1];
            if (nx && T > nx.at - nx.fade - 4) prepare(nx.preset);
          }
        }

        // Crossfade progress, blending trails and glow too.
        if (s.fade) {
          const p = Math.min(1, (now - s.fade.start) / s.fade.dur);
          mixU.value = p * p * (3 - 2 * p);
          const from = s.shown?.preset;
          damp.value = (from?.trails ?? 0) * (1 - p) + s.fade.to.preset.trails * p;
          glow.strength.value = (from?.bloom ?? 0.6) * (1 - p) + s.fade.to.preset.bloom * p;
          if (p >= 1) settle();
        }

        const cue = s.cues[s.cueIdx];
        const music = musicAt(s.analysis, T, cue?.energy ?? 0.5);
        if (!s.analysis) {
          music.beat = a.beat;
          music.bar = a.bar;
          music.bpm = a.bpm;
          music.pulse = a.bpm > 0 ? Math.max(Math.pow(1 - a.beat, 3), a.kick * 0.85) : a.kick;
        }
        setAudio(a, music, s.aspect);
        for (const l of [s.shown, s.fade?.to]) {
          if (!l) continue;
          const cam = l.inst.camera as THREE.PerspectiveCamera;
          if (cam.isPerspectiveCamera && cam.aspect !== s.aspect) {
            cam.aspect = s.aspect;
            cam.updateProjectionMatrix();
          }
          l.inst.update((now - l.born) / 1000, dt, a, music);
        }
        pipeline.render();
      });
    })();

    return () => {
      dead = true;
      ro?.disconnect();
      const s = st.current;
      renderer.setAnimationLoop(null);
      if (s) {
        s.shown?.inst.dispose();
        s.fade?.to.inst.dispose();
        s.prepared.forEach((l) => l.inst.dispose());
        s.pipeline.dispose();
      }
      renderer.dispose();
      renderer.domElement.remove();
      st.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // A new song (or new colours/cover): load the cover, then plan the show.
  const { trackId, duration, coverUrl, colors } = props;
  useEffect(() => {
    let alive = true;
    let tex: THREE.Texture | null = null;
    const wait = setInterval(() => {
      const s = st.current;
      if (!s) return; // renderer still starting
      clearInterval(wait);
      s.prepared.forEach((l) => l.inst.dispose());
      s.prepared.clear();
      s.ctx = null;
      const start = (cover: THREE.Texture | null) => {
        if (!alive) return;
        s.ctx = {
          colors: [stageColor(colors[0], "#3be0f0"), stageColor(colors[1], "#8b5cf6")],
          cover,
          motion: gentle ? 0.35 : 1,
          aspect: () => s.aspect,
        };
        const setPlan = (a: Analysis | null) => {
          s.analysis = a;
          s.cues = plan(a, duration, trackId, rotation(), gentle);
        };
        setPlan(pr.current.analysis ?? null);
        s.cueIdx = -1;
        if (pr.current.analysis === undefined) {
          api
            .trackAnalysis(trackId)
            .then((a) => {
              if (!alive || !a) return;
              // Keep what's showing; follow the new plan from its next cue.
              setPlan(a);
              if (s.shown || s.fade) s.cueIdx = cueAt(s.cues, clockNow());
            })
            .catch(() => {});
        }
      };
      if (coverUrl) {
        new THREE.TextureLoader().setCrossOrigin("anonymous").load(
          coverUrl,
          (t) => {
            t.colorSpace = THREE.SRGBColorSpace;
            tex = t;
            start(t);
          },
          undefined,
          () => start(null),
        );
      } else start(null);
    }, 30);
    return () => {
      alive = false;
      clearInterval(wait);
      // The old song's look may still be on screen; free its cover once it's gone.
      if (tex) setTimeout(() => tex?.dispose(), 4000);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [trackId, colors[0], colors[1], coverUrl, props.analysis]);

  // "Next scene": a different look now, at a similar energy (and back to automatic).
  useEffect(() => {
    if (!props.nudge) return;
    const s = st.current;
    if (!s) return;
    manualPin.current = undefined;
    const cur = s.shown?.preset;
    const tier = s.cues[s.cueIdx]?.preset.tier ?? 1;
    const pool = rotation().filter((p) => p.id !== cur?.id && p.engine !== cur?.engine && Math.abs(p.tier - tier) <= 1);
    s.show(pool[Math.floor(Math.random() * pool.length)], 800);
  }, [props.nudge]);

  // Page Down / Page Up: step through every look in order (seasonal ones too)
  // and hold it, for reviewing. "Next scene" returns to automatic.
  useEffect(() => {
    if (props.frames) return; // the dev preview has its own arrows
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "PageDown" && e.key !== "PageUp") return;
      const s = st.current;
      if (!s) return;
      e.preventDefault();
      const cur = manualPin.current ?? s.fade?.to.preset.id ?? s.shown?.preset.id;
      const i = PRESETS.findIndex((p) => p.id === cur);
      const d = e.key === "PageDown" ? 1 : -1;
      const next = PRESETS[(i + d + PRESETS.length) % PRESETS.length];
      manualPin.current = next.id;
      setLabel(`${PRESETS.indexOf(next) + 1} of ${PRESETS.length}: ${next.name}`);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [props.frames]);
  useEffect(() => {
    if (!label) return;
    const t = setTimeout(() => setLabel(null), 2500);
    return () => clearTimeout(t);
  }, [label]);

  return (
    <>
      <div ref={box} className="viz" style={{ width: "100%", height: "100%", overflow: "hidden" }} aria-hidden />
      {label && (
        <div className="viz-label" role="status">
          {label}
        </div>
      )}
    </>
  );
}
