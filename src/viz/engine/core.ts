// Shared pieces for every visual engine: audio and music uniforms (updated
// once a frame for all scenes), the types engines implement, and helpers
// for full-screen shader scenes.
import * as THREE from "three/webgpu";
import {
  abs,
  atan,
  cos,
  float,
  length,
  mix,
  mod,
  screenUV,
  sin,
  uniform,
  uniformArray,
  vec2,
  vec3,
  PI,
  TWO_PI,
} from "three/tsl";
import type { AudioFrame } from "../audio";

/** TSL node. Loosely typed on purpose: TSL's generic types fight arithmetic chains. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type N = any;

export const BG = new THREE.Color(0x050616);

/** Audio and music state, shared by all scenes. */
export const U = {
  bass: uniform(0),
  mid: uniform(0),
  high: uniform(0),
  energy: uniform(0),
  /** Live kick detector: 1 on a hit, decaying. */
  kick: uniform(0),
  /** 1 on every beat of the analysed beat grid, decaying over the beat. */
  pulse: uniform(0),
  /** 0..1 through the current beat and bar. */
  beat: uniform(0),
  bar: uniform(0),
  /** The current section's energy, 0 (breakdown) to 1 (drop). */
  section: uniform(0.5),
  aspect: uniform(1),
  bands: uniformArray(new Array(32).fill(0), "float") as N,
};

/** Where the music is, from the beat grid (see director.ts). */
export type Music = { beat: number; bar: number; pulse: number; section: number; bpm: number };

export function setAudio(a: AudioFrame, m: Music, aspect: number) {
  U.bass.value = a.bass;
  U.mid.value = a.mid;
  U.high.value = a.high;
  U.energy.value = a.energy;
  U.kick.value = a.kick;
  U.pulse.value = m.pulse;
  U.beat.value = m.beat;
  U.bar.value = m.bar;
  U.section.value = m.section;
  U.aspect.value = aspect;
  const arr = U.bands.array as number[];
  for (let i = 0; i < 32; i++) arr[i] = a.bands[i] ?? 0;
}

export type Ctx = {
  /** The album's two colours, already tamed for the stage. */
  colors: [THREE.Color, THREE.Color];
  cover: THREE.Texture | null;
  /** 1, or lower when the system asks for reduced motion. */
  motion: number;
  aspect(): number;
};

export type Instance = {
  scene: THREE.Scene;
  camera: THREE.Camera;
  /** `t`: seconds since the scene started; `dt`: since the last frame. */
  update(t: number, dt: number, a: AudioFrame, m: Music): void;
  dispose(): void;
};

export type Params = Record<string, number>;
export type Engine = { id: string; create(ctx: Ctx, p: Params): Instance };

/** Inputs a full-screen shader gets. */
export type Shade = {
  /** Centred coordinates: y from -1 to 1, x scaled by the aspect ratio. */
  p: N;
  /** Seconds since the scene started (slowed under reduced motion). */
  t: N;
  /** Music-driven time: runs faster when the music is louder. */
  flow: N;
  colA: N;
  colB: N;
  /** A colour between the album's two, cycling as x goes 0 → 1. */
  pal(x: N): N;
};

/**
 * A full-screen shader scene: `shade` returns the colour for every pixel.
 * Keep output at or below about 1.2: tone mapping and bloom do the rest.
 */
export function shaderScene(ctx: Ctx, shade: (s: Shade) => N, extra?: (t: number, dt: number) => void): Instance {
  const scene = new THREE.Scene();
  scene.background = BG;
  const camera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 2);
  camera.position.z = 1;
  const t = uniform(0);
  const flow = uniform(0);
  const colA = uniform(ctx.colors[0].clone());
  const colB = uniform(ctx.colors[1].clone());
  const p = screenUV.sub(0.5).mul(vec2(U.aspect, -1)).mul(2);
  const pal = (x: N) => mix(colA, colB, sin(float(x).mul(TWO_PI)).mul(0.5).add(0.5));
  const mat = new THREE.MeshBasicNodeMaterial();
  mat.colorNode = shade({ p, t, flow, colA, colB, pal });
  const geo = new THREE.PlaneGeometry(2, 2);
  const mesh = new THREE.Mesh(geo, mat);
  mesh.position.z = -0.5;
  mesh.frustumCulled = false;
  scene.add(mesh);
  let fl = 0;
  return {
    scene,
    camera,
    update(time, dt, a) {
      t.value = time * ctx.motion;
      fl += dt * (0.35 + a.energy * 1.1) * ctx.motion;
      flow.value = fl;
      extra?.(time, dt);
    },
    dispose() {
      geo.dispose();
      mat.dispose();
    },
  };
}

/** Folds the plane into `n` mirrored wedges around the centre. */
export function kaleid(p: N, n: number): N {
  const seg = (Math.PI * 2) / n;
  const a = atan(p.y, p.x).add(PI.mul(20)); // keep positive: mod truncates on some backends
  const am = abs(mod(a, seg).sub(seg / 2));
  return vec2(cos(am), sin(am)).mul(length(p));
}

/** Rotates a 2D point. */
export function rot(p: N, a: N): N {
  const c = cos(a);
  const s = sin(a);
  return vec2(p.x.mul(c).sub(p.y.mul(s)), p.x.mul(s).add(p.y.mul(c)));
}

/** A band level by index (0..31), from a float node. */
export function band(i: N): N {
  return U.bands.element(float(i).clamp(0, 31).toInt());
}

/** The background colour as a node, for shaders that fade to it. */
export const bgNode = vec3(BG.r, BG.g, BG.b);

/** Deterministic random numbers, for seeded choices. */
export function rng(seed: number) {
  let a = seed >>> 0 || 1;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
