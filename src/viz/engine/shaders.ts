// Full-screen shader engines (TSL: compiled to WGSL on WebGPU, GLSL on WebGL2).
// Each takes numeric params; presets.ts turns them into named looks.
import * as THREE from "three/webgpu";
import {
  Break,
  Fn,
  If,
  Loop,
  abs,
  atan,
  clamp,
  cos,
  dot,
  exp,
  float,
  floor,
  fract,
  hash,
  length,
  max,
  min,
  mix,
  mx_fractal_noise_float,
  mx_worley_noise_vec2,
  normalize,
  pow,
  select,
  sin,
  smoothstep,
  step,
  texture,
  vec2,
  vec3,
  PI,
  TWO_PI,
} from "three/tsl";
import { U, band, bgNode, kaleid, rot, shaderScene, type Engine, type N } from "./core";

/** Soft beat lift: at most +15% brightness, so it never reads as flashing. */
const lift = () => U.pulse.mul(0.15).add(0.9);

/** Layered sine interference, optionally folded into a kaleidoscope. */
export const plasma: Engine = {
  id: "plasma",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      let q: N = rot(xy, t.mul(0.03 * (p.spin ?? 1)));
      if (p.sym) q = kaleid(q, p.sym);
      q = q.mul(p.scale ?? 3);
      if (p.warp) q = q.add(vec2(sin(q.y.mul(1.7).add(flow)), cos(q.x.mul(1.3).sub(flow))).mul(p.warp));
      const v = sin(q.x.add(flow))
        .add(sin(q.y.mul(1.3).sub(flow.mul(0.7))))
        .add(sin(length(q).mul(1.7).sub(flow.mul(1.2))))
        .add(sin(q.x.add(q.y).mul(0.8).add(flow.mul(0.5))));
      const bands = sin(v.mul(PI).mul(p.rings ?? 1)).mul(0.5).add(0.5);
      const glow = smoothstep(0.35, 1, bands).mul(0.75).add(0.08);
      return pal(v.mul(0.12).add(t.mul(0.02))).mul(glow).mul(U.bass.mul(0.35).add(0.7)).mul(lift());
    }),
};

/** The classic demo tunnel: polar coordinates, optionally polygonal. */
export const tube: Engine = {
  id: "tube",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      const q = rot(xy, t.mul(0.05 * (p.spin ?? 1)));
      const a = atan(q.y, q.x);
      let r: N = length(q);
      const n = p.sides ?? 0;
      if (n >= 3) {
        const seg = (Math.PI * 2) / n;
        const am = a.add(PI.mul(20)).mod(seg).sub(seg / 2);
        r = r.mul(cos(am)).div(Math.cos(Math.PI / n));
      }
      const z = float(0.35).div(r.max(0.02)).add(flow.mul(p.speed ?? 1.5));
      const w = a.div(TWO_PI).add(z.mul(0.02 * (p.twist ?? 1)));
      const ringLine = smoothstep(0.42, 0.5, abs(fract(z.mul(p.stripes ?? 1)).sub(0.5)));
      const spoke = smoothstep(0.44, 0.5, abs(fract(w.mul(p.spokes ?? 8)).sub(0.5)));
      const grid = max(ringLine, spoke.mul(p.spokeMix ?? 0.6));
      const lvl = band(abs(a).div(PI).mul(31));
      const fog = smoothstep(0.0, 0.55, r);
      return pal(z.mul(0.08).add(w))
        .mul(grid.mul(0.9).add(0.06))
        .mul(lvl.mul(0.7).add(0.45))
        .mul(fog)
        .mul(lift());
    }),
};

/** The album cover, mirrored into a slowly turning mandala that breathes with the bass. */
export const mandala: Engine = {
  id: "mandala",
  create: (ctx, p) => {
    const cover = ctx.cover;
    if (cover) {
      cover.wrapS = cover.wrapT = THREE.MirroredRepeatWrapping;
      cover.needsUpdate = true;
    }
    return shaderScene(ctx, ({ p: xy, t, flow, colA, colB }) => {
      const q = kaleid(rot(xy, t.mul(0.04 * (p.spin ?? 1))), p.segments ?? 8);
      const zoom = float(p.zoom ?? 0.7).mul(U.bass.mul(-0.12).add(1));
      const uvq = q.mul(zoom).add(vec2(flow.mul(0.03), 0)).add(0.5);
      let col: N;
      if (cover) {
        col = texture(cover, uvq).rgb;
      } else {
        // No cover: interference lines in the album colours.
        const w = sin(uvq.x.mul(14).add(t.mul(0.7))).mul(sin(uvq.y.mul(11).sub(t.mul(0.5)))).mul(0.5).add(0.5);
        const f = fract(w.mul(4));
        const line = smoothstep(0.0, 0.08, f).mul(smoothstep(0.2, 0.12, f));
        col = mix(colA, colB, w).mul(line.mul(0.9).add(0.08));
      }
      const vign = smoothstep(1.6, 0.2, length(xy));
      return col.mul(vign).mul(0.85).mul(lift());
    });
  },
};

/** Voronoi cells with glowing walls; the cells swell with the bass. */
export const cells: Engine = {
  id: "cells",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      let q: N = xy;
      if (p.sym) q = kaleid(q, p.sym);
      q = q.mul(p.scale ?? 3).add(vec2(flow.mul(p.drift ?? 0.3), t.mul(0.05)));
      const f: N = mx_worley_noise_vec2(vec3(q, t.mul(0.15).add(U.bass.mul(0.3))));
      const edge = f.y.sub(f.x);
      const wall = smoothstep(0.12, 0.0, edge).mul(p.walls ?? 1);
      const body = smoothstep(0.0, 1.0, f.x).oneMinus().mul(0.35);
      return pal(f.x.mul(0.6).add(t.mul(0.03)))
        .mul(body.add(wall.mul(0.9)))
        .mul(U.mid.mul(0.4).add(0.75))
        .mul(lift());
    }),
};

/** Interfering ripples from wandering centres. */
export const ripples: Engine = {
  id: "ripples",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      let q: N = xy;
      if (p.sym) q = kaleid(q, p.sym);
      const n = p.centres ?? 3;
      let v: N = float(0);
      for (let k = 0; k < n; k++) {
        const c = vec2(sin(t.mul(0.21).add(k * 2.1)), cos(t.mul(0.17).add(k * 1.7))).mul(0.65);
        v = v.add(sin(length(q.sub(c)).mul(p.freq ?? 14).sub(flow.mul(4))));
      }
      v = v.div(n);
      const lines = smoothstep(0.55, 1.0, abs(v));
      return pal(v.mul(0.25).add(t.mul(0.04))).mul(lines.mul(0.95).add(0.05)).mul(U.bass.mul(0.3).add(0.75)).mul(lift());
    }),
};

/** A Julia set whose constant drifts with the music. */
export const julia: Engine = {
  id: "julia",
  create: (ctx, p) => {
    const iters = p.iters ?? 48;
    return shaderScene(ctx, ({ p: xy, t, pal }) =>
      Fn(() => {
        const z = rot(xy, t.mul(0.02)).mul(p.zoom ?? 1.4).toVar();
        const c = vec2(
          float(p.cx ?? -0.74).add(sin(t.mul(0.11)).mul(0.04)).add(U.bass.mul(0.015)),
          float(p.cy ?? 0.16).add(cos(t.mul(0.09)).mul(0.04)),
        );
        const n = float(0).toVar();
        Loop(iters, () => {
          If(dot(z, z).greaterThan(16), () => {
            Break();
          });
          z.assign(vec2(z.x.mul(z.x).sub(z.y.mul(z.y)), z.x.mul(z.y).mul(2)).add(c));
          n.addAssign(1);
        });
        const k = n.div(iters);
        const inside = step(iters - 0.5, n);
        return pal(k.mul(2.5).add(t.mul(0.03)))
          .mul(pow(k, 0.6))
          .mul(inside.oneMinus())
          .mul(U.mid.mul(0.3).add(0.85))
          .mul(lift());
      })(),
    );
  },
};

/** Flying through layers of stars. */
export const stars: Engine = {
  id: "stars",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      const layers = p.layers ?? 4;
      let col: N = vec3(0);
      const q = rot(xy, t.mul(0.02 * (p.spin ?? 1)));
      for (let i = 0; i < layers; i++) {
        const depth = fract(flow.mul(0.12 * (p.speed ?? 1)).add(i / layers));
        const scale = mix(float(p.density ?? 22), float(0.6), depth);
        const uvs = q.mul(scale).add(vec2(i * 13.1, i * 7.7));
        const cell: N = floor(uvs);
        const f = fract(uvs).sub(0.5);
        const rnd = hash(cell.x.add(cell.y.mul(157)).add(5000));
        const off = vec2(rnd, fract(rnd.mul(17.3))).sub(0.5).mul(0.7);
        const d = length(f.sub(off));
        const size = depth.mul(0.09).add(0.01).mul(U.high.mul(0.6).add(0.7));
        const fade = smoothstep(0.0, 0.25, depth).mul(smoothstep(1.0, 0.85, depth));
        const glow = smoothstep(size, 0.0, d).mul(fade);
        col = col.add(pal(rnd.add(t.mul(0.02))).mul(glow).mul(1.3));
      }
      return col.add(bgNode.mul(0.5)).mul(lift());
    }),
};

/** The spectrum as a ring: bars or a glowing line. */
export const halo: Engine = {
  id: "halo",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, pal }) => {
      const q = rot(xy, t.mul(0.05 * (p.spin ?? 1)));
      const a = atan(q.y, q.x);
      const r = length(q);
      const x = abs(a).div(PI); // mirrored 0..1: bass at the right, highs at the left
      const nb = p.bars ?? 48;
      const pos = x.mul(31);
      const lvl = mix(band(floor(pos)), band(floor(pos).add(1)), fract(pos));
      const inner = float(p.inner ?? 0.35).mul(U.bass.mul(0.15).add(1));
      let shape: N;
      if ((p.style ?? 0) === 0) {
        const gap = smoothstep(0.08, 0.16, fract(x.mul(nb))).mul(smoothstep(0.92, 0.84, fract(x.mul(nb))));
        const lvlStep = band(floor(x.mul(nb)).div(nb).mul(31));
        const reach = inner.add(lvlStep.mul(0.6));
        shape = step(inner, r).mul(step(r, reach)).mul(gap).mul(0.85);
      } else {
        const d = abs(r.sub(inner.add(lvl.mul(0.45))));
        shape = float(0.006).div(d.add(0.006)).mul(0.8);
      }
      const core = smoothstep(inner, 0.0, r).mul(U.bass.mul(0.25).add(0.05));
      return pal(x.add(t.mul(0.03))).mul(shape.add(core)).mul(lift());
    }),
};

/** Ray-marched infinite field of shapes: spheres, boxes or rings. */
export const field: Engine = {
  id: "field",
  create: (ctx, p) => {
    const sp = p.spacing ?? 2.2;
    const shape = p.shape ?? 0;
    return shaderScene(ctx, ({ p: xy, t, flow, pal }) =>
      Fn(() => {
        const ro = vec3(sin(t.mul(0.1)).mul(0.4), cos(t.mul(0.08)).mul(0.4), flow.mul(p.speed ?? 2.5));
        const rd = normalize(vec3(rot(xy, t.mul(0.04 * (p.roll ?? 1))), 1.6));
        const dist = float(0).toVar();
        const steps = float(0).toVar();
        const pos = vec3(0).toVar();
        const size = float(p.size ?? 0.38).mul(U.bass.mul(0.25).add(1));
        Loop(64, () => {
          pos.assign(ro.add(rd.mul(dist)));
          const tw = rot(pos.xy, pos.z.mul(0.06 * (p.twist ?? 0)));
          const c = vec3(tw, pos.z).add(sp * 500).mod(sp).sub(sp / 2);
          let d: N;
          if (shape === 1) {
            const b = abs(c).sub(size);
            d = length(max(b, 0)).add(min(max(b.x, max(b.y, b.z)), 0));
          } else if (shape === 2) {
            d = length(vec2(length(c.xy).sub(size), c.z)).sub(size.mul(0.28));
          } else {
            d = length(c).sub(size);
          }
          If(d.lessThan(0.002).or(dist.greaterThan(40)), () => {
            Break();
          });
          dist.addAssign(d.mul(0.85));
          steps.addAssign(1);
        });
        const fog = exp(dist.mul(-0.07));
        const shade = steps.div(64).oneMinus();
        const id = hash(floor(pos.z.div(sp)).add(1000));
        return pal(id.mul(0.5).add(pos.z.mul(0.02)))
          .mul(fog)
          .mul(shade.mul(1.1))
          .mul(lift());
      })(),
    );
  },
};

/** Domain-warped noise, like oil or smoke, optionally with contour lines. */
export const smoke: Engine = {
  id: "smoke",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      let q: N = xy;
      if (p.sym) q = kaleid(q, p.sym);
      q = q.mul(p.scale ?? 1.6);
      const w = vec2(
        mx_fractal_noise_float(vec3(q, t.mul(0.08)), 3, 2, 0.5),
        mx_fractal_noise_float(vec3(q.add(5.2), t.mul(0.08)), 3, 2, 0.5),
      );
      const v = mx_fractal_noise_float(vec3(q.add(w.mul(float(p.warp ?? 1.5).mul(U.bass.mul(0.4).add(1)))), flow.mul(0.12)), 4, 2, 0.5);
      let lum: N = smoothstep(-0.4, 0.7, v).mul(0.6).add(0.05);
      if (p.lines) {
        // Distance to the nearest contour, in fractions of a step: lines where it's small.
        const d = float(0.5).sub(abs(fract(v.mul(p.lines)).sub(0.5)));
        const c = smoothstep(0.07, 0.0, d);
        lum = lum.mul(0.35).add(c.mul(0.8));
      }
      return pal(v.mul(0.7).add(t.mul(0.02))).mul(lum).mul(lift());
    }),
};

/** A retro sunset: striped sun, mountains from the spectrum, a racing grid. */
export const horizon: Engine = {
  id: "horizon",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, colA: a0, colB: b0 }) =>
      Fn(() => {
        const [colA, colB] = p.swap ? [b0, a0] : [a0, b0];
        const y = xy.y.sub(p.level ?? -0.05);
        const col = vec3(0).toVar();
        If(y.greaterThan(0), () => {
          const sunC = vec2(0, 0.38);
          const d = length(xy.sub(sunC).sub(vec2(p.sunX ?? 0, p.level ?? -0.05)));
          const sr = float(p.sun ?? 0.42).mul(U.bass.mul(0.06).add(1));
          const stripes = select(y.lessThan(0.38), step(0.35, fract(y.mul(18).sub(t.mul(0.4)))), float(1));
          const sun = smoothstep(sr, sr.sub(0.01), d).mul(stripes);
          const sunCol = mix(colB, colA, clamp(y.div(0.8), 0, 1));
          const sky = colA.mul(exp(y.mul(-4)).mul(0.22));
          // Mountains: a silhouette shaped by the spectrum, mirrored from the centre.
          const bx = abs(xy.x).mul(14);
          const h = mx_fractal_noise_float(vec3(xy.x.mul(3), 1, 0), 3, 2, 0.5)
            .mul(0.08)
            .add(0.06)
            .add(band(bx.min(31)).mul(p.peaks ?? 0.16));
          const mountain = step(y, h);
          const rim = smoothstep(0.012, 0.0, abs(y.sub(h))).mul(0.8);
          col.assign(mix(sky.add(sunCol.mul(sun).mul(0.95)), bgNode.mul(0.7), mountain).add(colB.mul(rim)));
        }).Else(() => {
          const z = float(0.5).div(y.negate().max(0.001));
          const gx = abs(fract(xy.x.mul(z).mul(p.grid ?? 2)).sub(0.5));
          const gz = abs(fract(z.add(flow.mul(p.speed ?? 3)).mul(p.grid ?? 2).mul(0.5)).sub(0.5));
          const w = z.mul(0.025);
          // gx, gz are 0.5 on a grid line: distance to the line is 0.5 - g.
          const line = max(smoothstep(w, 0.0, float(0.5).sub(gx)), smoothstep(w, 0.0, float(0.5).sub(gz)));
          const near = exp(z.mul(-0.12));
          col.assign(colA.mul(line).mul(near).mul(U.pulse.mul(0.2).add(0.85)).add(colB.mul(exp(y.mul(8)).mul(0.18))));
        });
        return col;
      })(),
    ),
};

/** Merging blobs, one per few bands. */
export const blobs: Engine = {
  id: "blobs",
  create: (ctx, p) =>
    shaderScene(ctx, ({ p: xy, t, flow, pal }) => {
      const n = p.count ?? 7;
      let v: N = float(0);
      for (let k = 0; k < n; k++) {
        // Keep them on screen at any aspect ratio.
        const c = vec2(sin(flow.mul(0.6 + k * 0.13).add(k * 1.9)).mul(U.aspect).mul(0.7), cos(flow.mul(0.5 + k * 0.11).add(k * 2.7)).mul(0.65));
        const r = band((k * 31) / Math.max(1, n - 1)).mul(0.18).add(0.16);
        v = v.add(r.mul(r).div(dot(xy.sub(c), xy.sub(c)).add(0.0005)));
      }
      const th = p.threshold ?? 1;
      const inside = smoothstep(th, th * 1.3, v);
      const rim = smoothstep(th * 0.6, th, v).sub(inside).max(0);
      return pal(v.mul(0.08).add(t.mul(0.03)))
        .mul(inside.mul(p.fill ?? 0.55).add(rim.mul(1.1)))
        .mul(lift());
    }),
};

export const SHADER_ENGINES = [plasma, tube, mandala, cells, ripples, julia, stars, halo, field, smoke, horizon, blobs];
