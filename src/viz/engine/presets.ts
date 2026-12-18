// Named looks: an engine plus parameters, an energy tier and optional effects.
// Tier: 0 calm (intros, breakdowns), 1 steady, 2 intense (drops).
import type { Engine, Params } from "./core";
import { SHADER_ENGINES } from "./shaders";
import { OBJECT_ENGINES } from "./objects";
import { FESTIVE_ENGINES } from "./festive";

export type Preset = {
  id: string;
  name: string;
  engine: string;
  tier: 0 | 1 | 2;
  params: Params;
  /** 0..0.9: how long the previous frames linger (motion trails). */
  trails: number;
  /** Glow strength (default 0.6). */
  bloom: number;
  /** Seasonal looks join the rotation only in their season (see inSeason). */
  season?: Season;
};

export type Season = "xmas" | "halloween";

/** Christmas: 1 December to 6 January. Halloween: 20 to 31 October. */
export function inSeason(p: Preset, now = new Date()) {
  if (!p.season) return true;
  const m = now.getMonth();
  const d = now.getDate();
  if (p.season === "xmas") return m === 11 || (m === 0 && d <= 6);
  return m === 9 && d >= 20;
}

/** Looks for the rotation today. */
export const rotation = (now = new Date()) => PRESETS.filter((p) => inSeason(p, now));

export const ENGINES: Record<string, Engine> = Object.fromEntries(
  [...SHADER_ENGINES, ...OBJECT_ENGINES, ...FESTIVE_ENGINES].map((e) => [e.id, e]),
);

type Row = [name: string, engine: string, tier: 0 | 1 | 2, params?: Params, fx?: { trails?: number; bloom?: number; season?: Season }];

const ROWS: Row[] = [
  // Plasma
  ["Lava Lamp", "plasma", 0, { scale: 2, rings: 1, warp: 0.6 }],
  ["Oil Slick", "plasma", 1, { scale: 3.5, rings: 3, warp: 1.2 }],
  ["Rose Window", "plasma", 1, { scale: 3, sym: 8, rings: 2 }],
  ["Neon Lace", "plasma", 2, { scale: 5, sym: 12, rings: 4, warp: 0.4 }],
  ["Ripple Silk", "plasma", 0, { scale: 1.5, rings: 2 }],
  ["Hex Bloom", "plasma", 1, { scale: 4, sym: 6, rings: 1.5, warp: 0.8 }],
  ["Moiré", "plasma", 2, { scale: 7, rings: 5 }],
  ["Aurora", "plasma", 0, { scale: 1.2, rings: 0.6, warp: 1.5, spin: 0 }, { trails: 0.6 }],
  // Polar tunnels
  ["Hyperdrive", "tube", 2, { stripes: 2, spokes: 12, speed: 3 }],
  ["Square Run", "tube", 2, { sides: 4, stripes: 1, spokes: 4, speed: 2 }],
  ["Hex Tunnel", "tube", 1, { sides: 6, stripes: 1.5, spokes: 6, twist: 2 }],
  ["Spiral Drain", "tube", 1, { stripes: 1, spokes: 6, twist: 6, spokeMix: 1 }],
  ["Triangle Dive", "tube", 2, { sides: 3, stripes: 2, spokes: 3, speed: 2.5 }],
  ["Slow Tube", "tube", 0, { stripes: 0.5, spokes: 16, speed: 0.6, spokeMix: 0.3 }],
  ["Octagon", "tube", 1, { sides: 8, stripes: 1, spokes: 8, twist: 1 }],
  ["Warp Grid", "tube", 2, { stripes: 3, spokes: 24, speed: 4, spokeMix: 1 }],
  // The album cover
  ["Cover Mandala", "mandala", 0, { segments: 8, zoom: 0.7 }],
  ["Cover Prism", "mandala", 1, { segments: 6, zoom: 1.2, spin: 2 }],
  ["Cover Star", "mandala", 1, { segments: 12, zoom: 0.5 }],
  ["Cover Mirror", "mandala", 0, { segments: 2, zoom: 0.9, spin: 0.5 }],
  ["Cover Snowflake", "mandala", 0, { segments: 6, zoom: 0.35 }],
  ["Cover Spin", "mandala", 2, { segments: 10, zoom: 1, spin: 4 }],
  ["Cover Tiles", "mandala", 2, { segments: 4, zoom: 2.2, spin: 1 }],
  // Cells
  ["Cells", "cells", 1, { scale: 3 }],
  ["Honeycomb", "cells", 1, { scale: 5, walls: 1.2, drift: 0.1 }],
  ["Stained Glass", "cells", 0, { scale: 2, sym: 6 }],
  ["Crystal", "cells", 2, { scale: 4, sym: 8, drift: 0.5 }],
  ["Bubbles", "cells", 0, { scale: 2.5, walls: 0.6, drift: 0.6 }],
  ["Mosaic", "cells", 2, { scale: 7 }],
  ["Cell Bloom", "cells", 0, { scale: 1.5, walls: 1.4, drift: 0.2 }, { trails: 0.5 }],
  // Ripples
  ["Pond", "ripples", 0, { centres: 2, freq: 10 }],
  ["Interference", "ripples", 1, { centres: 4, freq: 18 }],
  ["Ripple Star", "ripples", 1, { centres: 3, freq: 14, sym: 6 }],
  ["Fine Waves", "ripples", 2, { centres: 5, freq: 28 }],
  ["Twin Drops", "ripples", 2, { centres: 2, freq: 22, sym: 2 }],
  ["Echo Rings", "ripples", 0, { centres: 1, freq: 8 }, { trails: 0.7 }],
  // Julia sets
  ["Seahorse Valley", "julia", 0, { cx: -0.74, cy: 0.16, zoom: 1.4 }],
  ["Dendrite", "julia", 1, { cx: 0, cy: 1, zoom: 1.6 }],
  ["Spiral Julia", "julia", 1, { cx: -0.8, cy: 0.156, zoom: 1.2 }],
  ["Rabbit", "julia", 0, { cx: -0.123, cy: 0.745, zoom: 1.5 }],
  ["Dragon", "julia", 1, { cx: -0.4, cy: 0.6, zoom: 1.4 }],
  ["Fractal Lace", "julia", 0, { cx: -0.70176, cy: -0.3842, zoom: 1.3, iters: 64 }],
  // Stars
  ["Starfield", "stars", 1, { layers: 4, density: 22, speed: 1 }],
  ["Light Speed", "stars", 2, { layers: 5, density: 30, speed: 3 }, { trails: 0.75 }],
  ["Drift", "stars", 0, { layers: 3, density: 14, speed: 0.4 }],
  ["Snowstorm", "stars", 2, { layers: 5, density: 40, speed: 1.5, spin: 3 }],
  ["Deep Field", "stars", 0, { layers: 6, density: 18, speed: 0.7 }, { trails: 0.5 }],
  ["Comet Rain", "stars", 2, { layers: 3, density: 10, speed: 2 }, { trails: 0.85 }],
  // Spectrum rings
  ["Halo Bars", "halo", 2, { style: 0, bars: 48, inner: 0.35 }],
  ["Halo Line", "halo", 1, { style: 1, inner: 0.4 }],
  ["Sunburst", "halo", 2, { style: 0, bars: 96, inner: 0.25 }],
  ["Halo Echo", "halo", 1, { style: 1, inner: 0.3 }, { trails: 0.85 }],
  ["Wide Ring", "halo", 1, { style: 0, bars: 32, inner: 0.55, spin: 0.3 }],
  ["Spinning Halo", "halo", 2, { style: 1, inner: 0.5, spin: 4 }, { trails: 0.7 }],
  ["Quiet Halo", "halo", 0, { style: 1, inner: 0.6, spin: 0.2 }],
  // Ray-marched fields
  ["Sphere Field", "field", 1, { shape: 0 }],
  ["Box Field", "field", 2, { shape: 1, size: 0.3 }],
  ["Ring Field", "field", 1, { shape: 2, size: 0.5 }],
  ["Twisted Boxes", "field", 2, { shape: 1, twist: 2, size: 0.32 }],
  ["Bubble Sea", "field", 0, { shape: 0, size: 0.25, spacing: 1.4, speed: 1.2 }],
  ["Torus Run", "field", 2, { shape: 2, size: 0.6, spacing: 2.6, speed: 4, roll: 3 }],
  ["Slow Orbs", "field", 0, { shape: 0, size: 0.5, spacing: 3, speed: 0.8 }],
  ["Cube Swarm", "field", 2, { shape: 1, size: 0.16, spacing: 1, speed: 3, roll: 2 }],
  // Smoke
  ["Smoke", "smoke", 0, { scale: 1.6, warp: 1.5 }],
  ["Marble", "smoke", 1, { scale: 2.5, warp: 2.5, lines: 6 }],
  ["Topographic", "smoke", 0, { scale: 1.4, warp: 1, lines: 10 }],
  ["Ink", "smoke", 0, { scale: 1, warp: 3 }, { trails: 0.4 }],
  ["Smoke Mandala", "smoke", 1, { scale: 2, warp: 1.5, sym: 6 }],
  ["Contour Star", "smoke", 2, { scale: 2, warp: 1.2, lines: 8, sym: 8 }],
  ["Nebula", "smoke", 0, { scale: 0.8, warp: 2 }],
  // Retro horizon
  ["Sunset Drive", "horizon", 1, { grid: 2, speed: 3 }],
  ["Night Drive", "horizon", 2, { grid: 3, speed: 5, sun: 0.3, swap: 1, sunX: 0.9 }],
  ["Low Sun", "horizon", 0, { level: -0.2, sun: 0.55, speed: 1.5 }],
  ["Big Mountains", "horizon", 1, { peaks: 0.34, speed: 2, sunX: -0.8, sun: 0.3 }],
  ["Fast Grid", "horizon", 2, { grid: 4, speed: 7, peaks: 0.05, level: 0.15, sun: 0.25, swap: 1 }],
  ["Dusk", "horizon", 0, { grid: 1.5, speed: 1, sun: 0.7, peaks: 0.2, level: -0.35, swap: 1 }],
  // Blobs
  ["Lava", "blobs", 0, { count: 5, threshold: 1, fill: 0.7 }],
  ["Bubble Party", "blobs", 2, { count: 10, threshold: 1.2, fill: 0.4 }],
  ["Outline Blobs", "blobs", 1, { count: 7, fill: 0.1 }],
  ["Twin Blobs", "blobs", 0, { count: 3, threshold: 0.8 }],
  ["Blob Crowd", "blobs", 2, { count: 14, threshold: 1.6, fill: 0.5 }],
  // Ring tunnels
  ["Neon Tunnel", "rings", 2, { sides: 64 }],
  ["Square Rings", "rings", 2, { sides: 4, twist: 0.2 }],
  ["Triangle Rings", "rings", 2, { sides: 3, twist: 0.3 }],
  ["Hex Rings", "rings", 1, { sides: 6, twist: 0.05, wobble: 0.5 }],
  ["Calm Rings", "rings", 0, { sides: 64, speed: 1, wobble: 0.4 }, { trails: 0.5 }],
  ["Wild Ride", "rings", 2, { sides: 5, wobble: 2, twist: 0.5, speed: 8 }],
  ["Thick Rings", "rings", 1, { sides: 8, thick: 0.12, count: 30, gap: 2.5 }],
  // Galaxies
  ["Galaxy", "galaxy", 0, {}],
  ["Twin Spiral", "galaxy", 1, { arms: 2, curl: 0.9 }],
  ["Starburst Galaxy", "galaxy", 1, { arms: 5, curl: 0.3, spin: 2 }],
  ["Edge On", "galaxy", 0, { tilt: 0.04, height: 0.5, dist: 12 }],
  ["Whirlpool", "galaxy", 2, { arms: 4, curl: 1.2, spin: 3, height: 9, dist: 11 }],
  // Particle shapes
  ["Pulse Sphere", "orb", 1, { shape: 0 }],
  ["Spike Ball", "orb", 2, { shape: 0, spikes: 1, size: 0.04 }],
  ["Ring World", "orb", 1, { shape: 1 }],
  ["Double Helix", "orb", 1, { shape: 2, dist: 8 }],
  ["Torus Storm", "orb", 2, { shape: 1, spikes: 0.9, spin: 3 }],
  ["Soft Sphere", "orb", 0, { shape: 0, spikes: 0.25, size: 0.07, spin: 0.4 }],
  // Spectrograms
  ["City", "skyline", 1, { layout: 0 }],
  ["Tall City", "skyline", 2, { layout: 0, height: 1.6 }],
  ["Spectrum Ring", "skyline", 1, { layout: 1 }],
  // Fireworks (all year: they suit a drop)
  ["Harbour Fireworks", "fireworks", 2, {}],
  ["Fireworks Finale", "fireworks", 2, { finale: 1, sparks: 1100 }, { bloom: 0.75 }],
  ["Golden Willows", "fireworks", 1, { willow: 1 }],
  // Christmas
  ["Alpine Village", "winter", 0, {}, { season: "xmas" }],
  ["Snow Gusts", "winter", 1, { wind: 2, chase: 2 }, { season: "xmas" }],
  ["Blizzard", "winter", 2, { wind: 4, snow: 48000, chase: 3 }, { season: "xmas" }],
  ["Christmas Tree", "tree", 0, {}, { bloom: 0.45, season: "xmas" }],
  ["Tree Lights", "tree", 1, { chase: 3, spin: 0.25 }, { bloom: 0.45, season: "xmas" }],
  ["Sparkling Tree", "tree", 2, { chase: 6, spin: 0.45, bulbs: 800, bulbSize: 0.17 }, { bloom: 0.55, season: "xmas" }],
  ["Drone Show", "drones", 1, {}, { season: "xmas" }],
  ["Drone Finale", "drones", 2, { count: 3600, hold: 5 }, { bloom: 0.8, season: "xmas" }],
  ["Giant Snowflake", "flakes", 0, {}, { season: "xmas" }],
  ["Snowflake Trio", "flakes", 1, { count: 3 }, { season: "xmas" }],
];

const slug = (s: string) =>
  s
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-");

export const PRESETS: Preset[] = ROWS.map(([name, engine, tier, params = {}, fx = {}]) => ({
  season: fx.season,
  id: slug(name),
  name,
  engine,
  tier,
  params,
  trails: fx.trails ?? 0,
  bloom: fx.bloom ?? 0.6,
}));

export const presetById = (id: string) => PRESETS.find((p) => p.id === id);
