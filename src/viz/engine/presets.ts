// Named looks: an engine plus parameters, an energy tier and optional effects.
// Tier: 0 calm (intros, breakdowns), 1 steady, 2 intense (drops).
import type { Engine, Params } from "./core";
import { SHADER_ENGINES } from "./shaders";
import { OBJECT_ENGINES } from "./objects";
import { FESTIVE_ENGINES } from "./festive";
import { STAGE_ENGINES } from "./stage";
import { NATURE_ENGINES } from "./nature";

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
  [...SHADER_ENGINES, ...OBJECT_ENGINES, ...FESTIVE_ENGINES, ...STAGE_ENGINES, ...NATURE_ENGINES].map((e) => [e.id, e]),
);

type Row = [name: string, engine: string, tier: 0 | 1 | 2, params?: Params, fx?: { trails?: number; bloom?: number; season?: Season }];

const ROWS: Row[] = [
  // Plasma
  ["Lava Lamp", "plasma", 0, { scale: 2, rings: 1, warp: 0.6 }],
  ["Rose Window", "plasma", 1, { scale: 3, sym: 8, rings: 2 }],
  ["Moiré", "plasma", 2, { scale: 7, rings: 5 }],
  ["Aurora", "plasma", 0, { scale: 1.2, rings: 0.6, warp: 1.5, spin: 0 }, { trails: 0.6 }],
  // Polar tunnels
  ["Hyperdrive", "tube", 2, { stripes: 2, spokes: 12, speed: 3 }],
  ["Square Run", "tube", 2, { sides: 4, stripes: 1, spokes: 4, speed: 2 }],
  ["Spiral Drain", "tube", 1, { stripes: 1, spokes: 6, twist: 6, spokeMix: 1 }],
  // The album cover
  ["Cover Mandala", "mandala", 0, { segments: 8, zoom: 0.7 }],
  ["Cover Mirror", "mandala", 0, { segments: 2, zoom: 0.9, spin: 0.5 }],
  ["Cover Tiles", "mandala", 2, { segments: 4, zoom: 2.2, spin: 1 }],
  // Cells
  ["Honeycomb", "cells", 1, { scale: 5, walls: 1.2, drift: 0.1 }],
  ["Stained Glass", "cells", 0, { scale: 2, sym: 6 }],
  ["Bubbles", "cells", 0, { scale: 2.5, walls: 0.6, drift: 0.6 }],
  // Ripples
  ["Interference", "ripples", 1, { centres: 4, freq: 18 }],
  ["Echo Rings", "ripples", 0, { centres: 1, freq: 8 }, { trails: 0.7 }],
  // Julia sets
  ["Seahorse Valley", "julia", 0, { cx: -0.74, cy: 0.16, zoom: 1.4 }],
  ["Dendrite", "julia", 1, { cx: 0, cy: 1, zoom: 1.6 }],
  // Stars
  ["Starfield", "stars", 1, { layers: 4, density: 22, speed: 1 }],
  ["Light Speed", "stars", 2, { layers: 5, density: 30, speed: 3 }, { trails: 0.75 }],
  // Spectrum rings
  ["Halo Bars", "halo", 2, { style: 0, bars: 48, inner: 0.35 }],
  ["Halo Echo", "halo", 1, { style: 1, inner: 0.3 }, { trails: 0.85 }],
  // Ray-marched fields
  ["Sphere Field", "field", 1, { shape: 0 }],
  ["Twisted Boxes", "field", 2, { shape: 1, twist: 2, size: 0.32 }],
  ["Torus Run", "field", 2, { shape: 2, size: 0.6, spacing: 2.6, speed: 4, roll: 3 }],
  // Smoke
  ["Marble", "smoke", 1, { scale: 2.5, warp: 2.5, lines: 6 }],
  ["Topographic", "smoke", 0, { scale: 1.4, warp: 1, lines: 10 }],
  ["Ink", "smoke", 0, { scale: 1, warp: 3 }, { trails: 0.4 }],
  // Retro horizon
  ["Sunset Drive", "synthwave", 1, {}, { bloom: 0.5 }],
  ["Night Drive", "synthwave", 2, { night: 1, speed: 22 }, { bloom: 0.5 }],
  // Blobs
  ["Lava", "blobs", 0, { count: 5, threshold: 1, fill: 0.7 }],
  ["Outline Blobs", "blobs", 1, { count: 7, fill: 0.1 }],
  // Ring tunnels
  ["Neon Tunnel", "rings", 2, { sides: 64 }],
  ["Thick Rings", "rings", 1, { sides: 8, thick: 0.12, count: 30, gap: 2.5 }],
  // Galaxies
  ["Galaxy", "galaxy", 0, {}],
  ["Edge On", "galaxy", 0, { tilt: 0.04, height: 0.5, dist: 12 }],
  // Particle shapes
  ["Spike Ball", "orb", 2, { shape: 0, spikes: 1, size: 0.04 }],
  ["Ring World", "orb", 1, { shape: 1 }],
  ["Double Helix", "orb", 1, { shape: 2, dist: 8 }],
  // Spectrograms
  ["City", "skyline", 1, { layout: 0 }],
  ["Spectrum Ring", "skyline", 1, { layout: 1 }],
  // Stages
  ["Neon Hall", "neonhall", 1, {}, { bloom: 0.42 }],
  ["Laser Show", "lasers", 2, {}, { bloom: 0.55 }],
  ["Moving Heads", "heads", 1, {}, { bloom: 0.5 }],
  ["Light Forest", "forest", 0, {}, { bloom: 0.55 }],
  ["Gimbal Rings", "gimbal", 0, {}, { bloom: 0.45 }],
  ["Murmuration", "murmuration", 0, {}, { bloom: 0.25 }],
  ["Neon Rush", "neonhall", 2, { shape: 1, speed: 7, gap: 4 }, { bloom: 0.5 }],
  // Fireworks (all year: they suit a drop)
  ["Harbour Fireworks", "fireworks", 2, {}],
  ["Golden Willows", "fireworks", 1, { willow: 1, view: 1, size: 1.8, sparks: 1200 }],
  // Christmas
  ["Alpine Village", "winter", 0, {}, { season: "xmas" }],
  ["Snow Gusts", "winter", 1, { view: 1, wind: 2, chase: 2 }, { season: "xmas" }],
  ["Blizzard", "winter", 2, { view: 2, wind: 6, snow: 50000, flake: 0.06, chase: 3 }, { bloom: 0.4, season: "xmas" }],
  ["Christmas Tree", "tree", 0, { style: 0 }, { bloom: 0.35, season: "xmas" }],
  ["Tree Lights", "tree", 1, { style: 1, chase: 3, spin: 0.25, bulbs: 1400, bulbSize: 0.17 }, { bloom: 0.4, season: "xmas" }],
  ["Sparkling Tree", "tree", 2, { style: 2, spin: 0.45, bulbs: 700, bulbSize: 0.16 }, { bloom: 0.4, season: "xmas" }],
  ["Drone Show", "drones", 1, {}, { season: "xmas" }],
  ["Giant Snowflake", "flakes", 0, {}, { season: "xmas" }],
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
