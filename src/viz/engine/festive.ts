// Festive scenes: particle shows built as real 3D scenes. Every particle is
// stateless (its position is a function of its seed and the time, worked out
// on the GPU), so tens of thousands cost little and the same code runs on
// WebGPU and the WebGL2 fallback.
import * as THREE from "three/webgpu";
import {
  abs,
  atan,
  cameraPosition,
  clamp,
  cos,
  exp,
  float,
  fract,
  hash,
  instancedBufferAttribute,
  length,
  max,
  min,
  mix,
  mod,
  mx_fractal_noise_float,
  positionLocal,
  positionWorld,
  reflector,
  pow,
  select,
  sin,
  smoothstep,
  step,
  uniform,
  uniformArray,
  uv,
  vec2,
  vec3,
  PI,
} from "three/tsl";
import { BG, U, band, kaleid, rng, rot, shaderScene, type Engine, type N } from "./core";

// ---------- shared pieces ----------

/** Tree light sets: warm fairy lights, coloured bulbs, icy blue and silver. */
const TREE_PALETTES = [
  ["#ffd9a0", "#ffe7c4", "#ffc078"],
  ["#ff3b3b", "#ffc23b", "#35e07a", "#3b8bff", "#ff5bd8"],
  ["#9fdcff", "#e8f6ff", "#6fa8ff", "#c9d6ff"],
].map((set) => set.map((c) => new THREE.Color(c)));

const FESTIVE = ["#ff3b3b", "#ffc23b", "#35e07a", "#3b8bff", "#ff5bd8", "#fff3d6"].map((c) => new THREE.Color(c));

/** x modulo m, always in [0, m) (WGSL's % keeps the sign, so snow would fall forever). */
const wrap = (x: N, m: number): N => fract(x.div(m)).mul(m);

/** A soft round dot on a sprite (0..1). */
const dot = () => smoothstep(0.5, 0.18, length(uv().sub(0.5)));
/** A lens bokeh disc: flat with a slightly brighter rim. */
const bokeh = () => {
  const r = length(uv().sub(0.5));
  return smoothstep(0.5, 0.44, r).mul(smoothstep(0.25, 0.47, r).mul(0.5).add(0.55));
};

type Cloud = { mesh: THREE.InstancedMesh; dispose(): void };

/**
 * Many sprites with up to two vec4s of data each. `build` turns the data
 * nodes into the sprite's centre, colour, size and opacity.
 */
export function cloud(
  count: number,
  fill: (i: number, a: Float32Array, b: Float32Array) => void,
  build: (a: N, b: N) => { pos: N; color: N; size: N; alpha?: N },
  opts: { additive?: boolean; shape?: () => N } = {},
): Cloud {
  const A = new Float32Array(count * 4);
  const B = new Float32Array(count * 4);
  const ta = new Float32Array(4);
  const tb = new Float32Array(4);
  for (let i = 0; i < count; i++) {
    ta.fill(0);
    tb.fill(0);
    fill(i, ta, tb);
    A.set(ta, i * 4);
    B.set(tb, i * 4);
  }
  const a: N = instancedBufferAttribute(new THREE.InstancedBufferAttribute(A, 4));
  const b: N = instancedBufferAttribute(new THREE.InstancedBufferAttribute(B, 4));
  const o = build(a, b);
  const mat = new THREE.SpriteNodeMaterial({
    transparent: true,
    depthWrite: false,
    blending: opts.additive === false ? THREE.NormalBlending : THREE.AdditiveBlending,
  });
  mat.positionNode = o.pos;
  mat.colorNode = o.color;
  mat.scaleNode = o.size;
  mat.opacityNode = (opts.shape ?? dot)().mul(o.alpha ?? 1);
  const geo = new THREE.PlaneGeometry(1, 1);
  const mesh = new THREE.InstancedMesh(geo, mat, count);
  mesh.frustumCulled = false;
  return { mesh, dispose: () => (geo.dispose(), mat.dispose()) };
}

/** Falling snow in a box, blown sideways by gusts that follow the bass. */
function snow(count: number, box: { w: number; h: number; z0: number; z1: number }, T: N, wind: N, size = 0.07): Cloud {
  return cloud(
    count,
    (_, a, b) => {
      a[0] = (Math.random() - 0.5) * box.w;
      a[1] = Math.random() * box.h;
      a[2] = box.z0 + Math.random() * (box.z1 - box.z0);
      a[3] = Math.random();
      b[0] = Math.random() * 6.28;
    },
    (a, b) => {
      const fall: N = a.w.mul(0.5).add(0.6);
      const y: N = wrap(a.y.sub(T.mul(fall)), box.h);
      const drift: N = wind.mul(a.w.mul(0.6).add(0.4)).add(sin(T.mul(0.7).add(b.x)).mul(0.35));
      const x: N = wrap(a.x.add(drift).add(box.w / 2), box.w).sub(box.w / 2);
      const z: N = a.z.add(cos(T.mul(0.5).add(b.x)).mul(0.25));
      const pos: N = vec3(x, y, z);
      // Flakes right by the lens would be big white blobs: fade them out.
      const near: N = smoothstep(1.2, 4, length(pos.sub(cameraPosition)));
      return {
        pos,
        color: vec3(0.85, 0.9, 1).mul(U.high.mul(0.25).add(0.75)),
        size: float(size).mul(a.w.mul(0.9).add(0.5)),
        alpha: near.mul(0.8),
      };
    },
  );
}

/** A sky dome with a gradient and stars (a dome, so orbiting cameras never see an edge). */
function sky(scene: THREE.Scene, top: THREE.Color, horizon: THREE.Color, _z = -80, flash?: N, stars = true) {
  const geo = new THREE.SphereGeometry(150, 48, 24);
  const mat = new THREE.MeshBasicNodeMaterial({
    fog: false,
    side: THREE.BackSide,
    depthWrite: false,
  });
  const dir: N = positionLocal.normalize();
  const h: N = clamp(dir.y, 0, 1);
  // Stars: one hash per cell of (longitude, height); hashing a vec2 gives streaks.
  const gx: N = atan(dir.z, dir.x).add(PI).mul(300);
  const gy: N = dir.y.mul(190);
  const id: N = gx.floor().add(gy.floor().mul(1913));
  const pt: N = smoothstep(0.3, 0.05, length(vec2(fract(gx), fract(gy)).sub(0.5)));
  const twinkle: N = hash(id.add(7)).mul(0.6).add(0.4);
  const st: N = step(0.975, hash(id))
    .mul(pt)
    .mul(twinkle)
    .mul(smoothstep(0.03, 0.25, h));
  let c: N = mix(vec3(horizon.r, horizon.g, horizon.b), vec3(top.r, top.g, top.b), smoothstep(0, 0.45, h)).add(
    st.mul(stars ? 0.6 : 0),
  );
  if (flash) c = c.add(vec3(0.16, 0.12, 0.2).mul(flash).mul(h.oneMinus()));
  mat.colorNode = c;
  const m = new THREE.Mesh(geo, mat);
  m.renderOrder = -1;
  scene.add(m);
  return () => (geo.dispose(), mat.dispose());
}

/** Wind that follows the bass in gusts; returns the integrated offset. */
function gusts(strength: number) {
  let v = 0;
  let x = 0;
  return (dt: number, bass: number, motion: number) => {
    const target = (0.25 + bass * bass * 3.5) * strength;
    v += (target - v) * Math.min(1, dt * 1.5);
    x += v * dt * motion;
    return x;
  };
}

function scene3d(fov: number) {
  const scene = new THREE.Scene();
  scene.background = BG;
  const camera = new THREE.PerspectiveCamera(fov, 1, 0.1, 400);
  return { scene, camera };
}

function disposeAll(list: (() => void)[], objs: THREE.Object3D[]) {
  list.forEach((f) => f());
  for (const o of objs)
    o.traverse((x) => {
      const m = x as THREE.Mesh;
      m.geometry?.dispose();
      const mat = m.material as THREE.Material | THREE.Material[] | undefined;
      if (Array.isArray(mat)) mat.forEach((y) => y.dispose());
      else mat?.dispose();
    });
}

// ---------- Winter village ----------

/** Snow over an alpine village at night, strings of coloured bulbs close to the lens. */
export const winter: Engine = {
  id: "winter",
  create(ctx, p) {
    const { scene, camera } = scene3d(50);
    // 0 street level, 1 up on the hillside, 2 whiteout.
    const view = Math.round(p.view ?? 0);
    scene.fog =
      view === 2 ? new THREE.FogExp2(0x5a6688, 0.06) : new THREE.FogExp2(0x0b1030, view === 1 ? 0.014 : 0.025);
    const rand = rng(7);
    const T = uniform(0);
    const wind = uniform(0);
    const free: (() => void)[] = [];
    const objs: THREE.Object3D[] = [];
    free.push(
      view === 2
        ? sky(scene, new THREE.Color(0x46506e), new THREE.Color(0x5a6688), -80, undefined, false)
        : sky(scene, new THREE.Color(0x03051a), new THREE.Color(0x1a2350)),
    );

    // Mountains: a noisy ridge cut out of a far plane.
    {
      const geo = new THREE.PlaneGeometry(260, 60);
      // Opaque with an alpha cut-out (not blended), so the depth test always
      // keeps it behind the village. Fogged by hand: real fog would hide it.
      const mat = new THREE.MeshBasicNodeMaterial({
        fog: false,
        alphaTest: 0.5,
      });
      const x: N = uv().x;
      const ridge: N = mx_fractal_noise_float(vec3(x.mul(9), 0, 0), 4, 2, 0.5)
        .mul(0.22)
        .add(0.55);
      const y: N = uv().y;
      const snowCap: N = smoothstep(ridge.sub(0.12), ridge.sub(0.02), y);
      mat.colorNode = mix(vec3(0.03, 0.04, 0.1), vec3(0.22, 0.25, 0.38), snowCap);
      mat.opacityNode = step(y, ridge);
      const m = new THREE.Mesh(geo, mat);
      m.position.set(0, 14, -90);
      if (view !== 2) {
        scene.add(m);
        objs.push(m);
      } else free.push(() => (geo.dispose(), mat.dispose()));
    }
    // Snowy ground.
    {
      const geo = new THREE.PlaneGeometry(200, 200);
      const mat = new THREE.MeshBasicNodeMaterial();
      mat.colorNode = vec3(0.06, 0.07, 0.12).add(mx_fractal_noise_float(positionWorld.mul(0.4), 2, 2, 0.5).mul(0.015));
      const m = new THREE.Mesh(geo, mat);
      m.rotation.x = -Math.PI / 2;
      scene.add(m);
      objs.push(m);
    }
    // Houses with glowing windows, and pines.
    const wall = new THREE.MeshBasicMaterial({ color: 0x0d1024 });
    const roof = new THREE.MeshBasicMaterial({ color: 0x5a6488 });
    const pine = new THREE.MeshBasicMaterial({ color: 0x06140f });
    const winMat = new THREE.MeshBasicNodeMaterial();
    winMat.colorNode = vec3(1.0, 0.62, 0.25).mul(U.mid.mul(0.35).add(0.85));
    const village = new THREE.Group();
    const winGeo = new THREE.PlaneGeometry(0.35, 0.45);
    for (let i = 0; i < 22; i++) {
      const x = (rand() - 0.5) * 50;
      const z = -12 - rand() * 30;
      const w = 2 + rand() * 2;
      const h = 1.6 + rand() * 1.6;
      const house = new THREE.Group();
      const body = new THREE.Mesh(new THREE.BoxGeometry(w, h, 2.2), wall);
      body.position.y = h / 2;
      house.add(body);
      const r = new THREE.Mesh(new THREE.ConeGeometry(w * 0.78, 1.4, 4), roof);
      r.rotation.y = Math.PI / 4;
      r.scale.z = 1.6 / w;
      r.position.y = h + 0.7;
      house.add(r);
      const n = Math.max(1, Math.floor(w / 1.1));
      for (let k = 0; k < n; k++) {
        if (rand() < 0.3) continue;
        const win = new THREE.Mesh(winGeo, winMat);
        win.position.set(-w / 2 + (k + 0.5) * (w / n), h * 0.55, 1.11);
        house.add(win);
      }
      house.position.set(x, 0, z);
      house.rotation.y = (rand() - 0.5) * 0.4;
      village.add(house);
    }
    for (let i = 0; i < 60; i++) {
      const s = 1.5 + rand() * 3;
      const tree = new THREE.Mesh(new THREE.ConeGeometry(s * 0.35, s, 7), pine);
      tree.position.set((rand() - 0.5) * 80, s / 2, -8 - rand() * 50);
      village.add(tree);
    }
    scene.add(village);
    objs.push(village);
    free.push(() => winGeo.dispose());

    // Strings of bulbs: sagging between posts, some right by the lens (big bokeh).
    const strings =
      view === 1
        ? [
            { z: -14, y: 3.0, sag: 0.7, w: 30 },
            { z: -22, y: 2.8, sag: 0.6, w: 40 },
            { z: -30, y: 2.6, sag: 0.6, w: 46 },
            { z: -38, y: 2.6, sag: 0.5, w: 50 },
          ]
        : view === 2
          ? [
              { z: -7, y: 3.0, sag: 0.7, w: 20 },
              { z: -15, y: 2.7, sag: 0.6, w: 30 },
            ]
          : [
              { z: 2.2, y: 3.4, sag: 0.9, w: 9 },
              { z: -2, y: 3.8, sag: 1.0, w: 14 },
              { z: -9, y: 3.0, sag: 0.7, w: 24 },
              { z: -18, y: 2.6, sag: 0.6, w: 36 },
            ];
    // Bulbs about 0.75 apart on every string, so near ones don't merge.
    const per = strings.map((s) => Math.round(s.w / 0.75));
    const owner: [number, number][] = [];
    per.forEach((n, si) => {
      for (let k = 0; k < n; k++) owner.push([si, k]);
    });
    const chase = p.chase ?? 1;
    const bulbs = cloud(
      owner.length,
      (i, a, b) => {
        const [si, k] = owner[i];
        const s = strings[si];
        const f = k / (per[si] - 1);
        const x = (f - 0.5) * s.w;
        a[0] = x;
        a[1] = s.y - s.sag * (1 - Math.pow(2 * f - 1, 2));
        a[2] = s.z;
        a[3] = k;
        const c = FESTIVE[i % 5];
        b.set([c.r, c.g, c.b, i % 32]);
      },
      (a, b) => {
        const run: N = fract(a.w.div(10).sub(T.mul(0.6 * chase)));
        const lit: N = smoothstep(0.75, 1, run).mul(0.8).add(0.55).add(band(b.w).mul(0.4)).add(U.pulse.mul(0.3));
        const near: N = smoothstep(-4, 2.5, a.z);
        return {
          pos: vec3(a.x, a.y, a.z),
          color: vec3(b.x, b.y, b.z).mul(lit),
          size: mix(float(0.2), float(0.55), near),
          alpha: mix(float(1), float(0.4), near),
        };
      },
      { shape: bokeh },
    );
    scene.add(bulbs.mesh);
    free.push(bulbs.dispose);

    const flakes = snow(
      p.snow ?? 26000,
      view === 1 ? { w: 70, h: 18, z0: -50, z1: 14 } : { w: 60, h: 16, z0: -40, z1: 6 },
      T,
      wind,
      p.flake ?? 0.07,
    );
    scene.add(flakes.mesh);
    free.push(flakes.dispose);
    const gust = gusts(p.wind ?? 1);

    return {
      scene,
      camera,
      update(t, dt, a) {
        T.value = t * ctx.motion;
        wind.value = gust(dt, a.bass, ctx.motion);
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const sway = t * 0.05 * ctx.motion;
        if (view === 1) {
          // Up the hill, drifting slowly along, looking down on the village.
          camera.position.set(Math.sin(sway) * 10, 9, 12);
          camera.lookAt(Math.sin(sway) * 4, 1, -24);
        } else if (view === 2) {
          // Low, buffeted by the wind.
          const shake = (0.02 + a.bass * 0.06) * ctx.motion;
          camera.position.set(Math.sin(sway) * 1.5 + Math.sin(t * 13) * shake, 1.4 + Math.sin(t * 17) * shake, 6);
          camera.lookAt(Math.sin(sway) * 0.8, 2, -10);
        } else {
          camera.position.set(Math.sin(sway) * 2.5, 1.7 + Math.sin(sway * 1.7) * 0.2, 7);
          camera.lookAt(Math.sin(sway) * 1.2, 2.4, -10);
        }
      },
      dispose: () => disposeAll(free, objs),
    };
  },
};

// ---------- Fireworks ----------

/** Fireworks over a harbour skyline, reflected in the water; kicks launch shells. */
export const fireworks: Engine = {
  id: "fireworks",
  create(ctx, p) {
    const { scene, camera } = scene3d(p.view === 1 ? 72 : 55);
    const free: (() => void)[] = [];
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const flash = uniform(0);
    free.push(sky(scene, new THREE.Color(0x02030f), new THREE.Color(0x141a3c), -90, flash));
    const rand = rng(11);

    // 0 harbour (skyline and reflecting water); 1 a field at night, looking up.
    const field = (p.view ?? 0) === 1;
    if (field) {
      // A treeline silhouette along the bottom, lit faintly by the bursts.
      const geo = new THREE.PlaneGeometry(220, 40);
      const mat = new THREE.MeshBasicNodeMaterial({ alphaTest: 0.5 });
      const x: N = uv().x;
      const crowns: N = mx_fractal_noise_float(vec3(x.mul(60), 0, 0), 3, 2, 0.5).mul(0.08);
      const ridge: N = mx_fractal_noise_float(vec3(x.mul(5), 3, 0), 2, 2, 0.5).mul(0.12).add(0.5).add(crowns);
      mat.colorNode = vec3(0.01, 0.012, 0.025).add(vec3(0.06, 0.04, 0.02).mul(flash));
      mat.opacityNode = step(uv().y, ridge);
      const m = new THREE.Mesh(geo, mat);
      m.position.set(0, -1, -30);
      scene.add(m);
      objs.push(m);
    } else {
      // Skyline: boxes with lit windows from a world-space pattern.
      const city = new THREE.Group();
      const bmat = new THREE.MeshBasicNodeMaterial();
      const wp: N = positionWorld;
      const cell: N = vec2(wp.x.add(wp.z.mul(0.3)).mul(3), wp.y.mul(3.2));
      const inWin: N = step(0.3, fract(cell.x))
        .mul(step(0.75, fract(cell.x)).oneMinus())
        .mul(step(0.35, fract(cell.y)))
        .mul(step(0.8, fract(cell.y)).oneMinus());
      const lit: N = step(0.55, hash(cell.x.floor().add(500).add(cell.y.floor().mul(613))));
      bmat.colorNode = vec3(0.012, 0.015, 0.035).add(vec3(1, 0.68, 0.32).mul(inWin.mul(lit).mul(0.9)));
      for (let i = 0; i < 46; i++) {
        const w = 1.5 + rand() * 2.5;
        const h = 2 + Math.pow(rand(), 2) * 12;
        const m = new THREE.Mesh(new THREE.BoxGeometry(w, h, 2 + rand() * 2), bmat);
        m.position.set(-46 + i * 2 + rand(), h / 2, -26 - rand() * 6);
        city.add(m);
      }
      scene.add(city);
      objs.push(city);

      // Water: a real reflection, rippled.
      const water = new THREE.Mesh(new THREE.PlaneGeometry(200, 120), new THREE.MeshBasicNodeMaterial());
      {
        const r: N = reflector({ resolutionScale: 0.35 });
        const ripple: N = mx_fractal_noise_float(
          vec3(positionWorld.x.mul(0.35), positionWorld.z.mul(1.6), T.mul(0.35)),
          3,
          2,
          0.5,
        );
        r.uvNode = r.uvNode.add(vec2(ripple.mul(0.012), ripple.mul(0.03)));
        (water.material as THREE.MeshBasicNodeMaterial).colorNode = r.rgb.mul(0.55).add(vec3(0.01, 0.015, 0.04));
        r.target.rotateX(-Math.PI / 2);
        r.target.position.set(0, 0, -20);
        scene.add(r.target);
      }
      water.rotation.x = -Math.PI / 2;
      water.position.set(0, 0, -20);
      scene.add(water);
      objs.push(water);
    }

    // Shells: each spark knows its shell; the shell's launch time and
    // place live in small uniform arrays the CPU fills on kicks.
    const SHELLS = 18;
    const SPARKS = p.sparks ?? 900;
    const shellA = Array.from({ length: SHELLS }, () => new THREE.Vector4(-100, 0, 10, 0));
    const shellC = Array.from({ length: SHELLS }, () => new THREE.Vector4(1, 1, 1, 1));
    const SA: N = uniformArray(shellA, "vec4");
    const SC: N = uniformArray(shellC, "vec4");
    const RISE = 1.1;
    const sparks = cloud(
      SHELLS * SPARKS,
      (i, a, b) => {
        const u = Math.random() * 2 - 1;
        const th = Math.random() * Math.PI * 2;
        const r = Math.sqrt(1 - u * u);
        const sp = 0.85 + Math.random() * 0.3;
        a.set([Math.cos(th) * r * sp, u * sp, Math.sin(th) * r * sp, Math.floor(i / SPARKS)]);
        b.set([Math.random(), Math.random(), 0, 0]);
      },
      (a, b) => {
        const k: N = a.w.toInt();
        const sh: N = SA.element(k);
        const sc: N = SC.element(k);
        const type: N = sh.w;
        const age: N = T.sub(sh.x);
        const top: N = vec3(sh.y, sh.z, -18);
        // Rising: a few sparks form the rocket's tail.
        const rise: N = clamp(age.div(RISE), 0, 1);
        const riseEase: N = rise.mul(rise.mul(-1).add(2));
        const tail: N = b.x.mul(0.6);
        const rocket: N = vec3(sh.y, sh.z.mul(riseEase).sub(tail.mul(1.5).mul(rise.oneMinus().add(0.2))), -18);
        // Burst: ring shells flatten, willows hang and linger.
        const ta: N = clamp(age.sub(RISE), 0, 5);
        const ring: N = step(0.5, type).mul(step(type, 1.5));
        const willow: N = step(1.5, type);
        const dir: N = vec3(a.x, mix(a.y, a.y.mul(0.08), ring), a.z);
        const drag: N = mix(float(1.6), float(2.6), willow);
        const speed: N = sc.w.mul(9.5);
        const out: N = speed.mul(exp(ta.mul(drag).negate()).oneMinus()).div(drag);
        const fallG: N = mix(float(1.1), float(2.2), willow);
        const pos: N = top.add(dir.mul(out)).sub(vec3(0, ta.mul(ta).mul(fallG).mul(0.5), 0));
        const life: N = mix(float(2.2), float(3.6), willow).mul(b.y.mul(0.4).add(0.8));
        const fade: N = clamp(ta.div(life).oneMinus(), 0, 1);
        const twinkle: N = select(type.greaterThan(2.5), step(0.5, fract(T.mul(14).add(b.x.mul(9)))), float(1));
        const rising: N = step(age, RISE).mul(step(0, age));
        const showRocket: N = rising.mul(step(b.x, 0.03));
        const burst: N = step(RISE, age).mul(fade).mul(twinkle);
        const hot: N = smoothstep(0.4, 0, ta).mul(0.8);
        const col: N = mix(vec3(sc.x, sc.y, sc.z), vec3(1, 0.95, 0.8), hot);
        return {
          pos: select(rising.greaterThan(0.5), rocket, pos),
          color: select(rising.greaterThan(0.5), vec3(1, 0.75, 0.4), col).mul(showRocket.add(burst).mul(1.4)),
          // Spent or unlaunched: size 0, so nothing is drawn.
          size: select(
            rising.greaterThan(0.5),
            float(0.14).mul(showRocket),
            mix(float(0.14), float(0.3), fade).mul(p.size ?? 1).mul(step(0.001, burst)),
          ),
        };
      },
    );
    scene.add(sparks.mesh);
    free.push(sparks.dispose);

    const palette = [...FESTIVE, ctx.colors[0], ctx.colors[1]];
    let next = 0;
    let lastLaunch = -10;
    let lastKick = 0;
    const launch = (now: number, delay = 0) => {
      const s = shellA[next];
      const c = shellC[next];
      next = (next + 1) % SHELLS;
      const kind = p.willow ? (Math.random() < 0.8 ? 2 : 3) : [0, 0, 1, 2, 3][Math.floor(Math.random() * 5)];
      if (field) s.set(now + delay, (Math.random() - 0.5) * 44, 12 + Math.random() * 10, kind);
      else s.set(now + delay, (Math.random() - 0.5) * 34, 9 + Math.random() * 7, kind);
      const col =
        kind === 2 || p.willow
          ? new THREE.Color(1, 0.62 + Math.random() * 0.15, 0.22 + Math.random() * 0.1)
          : palette[Math.floor(Math.random() * palette.length)];
      c.set(col.r, col.g, col.b, 0.8 + Math.random() * 0.5);
    };
    let flashV = 0;
    const burstTimes: number[] = [];

    return {
      scene,
      camera,
      update(t, dt, a, m) {
        const now = t;
        T.value = now;
        // Timed by the clock, not by adding up frames, so slow machines still get shells.
        const since = now - lastLaunch;
        // Kicks launch; drops launch volleys; quiet parts still get the odd shell.
        const kick = a.kick > 0.9 && lastKick < 0.9;
        lastKick = a.kick;
        const gap = 2.6 - m.section * 1.6;
        if ((kick && since > 0.35) || since > gap) {
          const volley = m.section > 0.7 && kick ? (p.finale ? 4 : 2) : 1;
          for (let i = 0; i < volley; i++) {
            launch(now, i * 0.12);
            burstTimes.push(now + i * 0.12 + RISE);
          }
          lastLaunch = now;
        }
        while (burstTimes.length && burstTimes[0] <= now) {
          burstTimes.shift();
          flashV = Math.min(1, flashV + 0.35);
        }
        flashV *= Math.exp(-dt * 4);
        flash.value = flashV * ctx.motion;
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const s = t * 0.04 * ctx.motion;
        if (field) {
          // Lying back in the grass: steep, wide, slowly turning.
          camera.position.set(0, 0.5, 6);
          camera.lookAt(Math.sin(s) * 8, 11, -18);
        } else {
          camera.position.set(Math.sin(s) * 3, 2.2, 14);
          camera.lookAt(0, 7.5, -18);
        }
      },
      dispose: () => disposeAll(free, objs),
    };
  },
};

// ---------- Christmas tree ----------

/** A tree of light: glittering needles, garlands of bulbs, a star that flashes on the beat. */
export const tree: Engine = {
  id: "tree",
  create(ctx, p) {
    const { scene, camera } = scene3d(50);
    const free: (() => void)[] = [];
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const wind = uniform(0);
    free.push(sky(scene, new THREE.Color(0x02030f), new THREE.Color(0x0c1238)));
    const H = 7;
    const R = 2.6;
    const radiusAt = (y: number) => R * (1 - y / H);
    // 0 classic fir with warm fairy lights and presents; 1 a tree made only of
    // coloured light strings (a town-square tree); 2 a frosted silver fir.
    const style = Math.round(p.style ?? 0) as 0 | 1 | 2;

    // Ground.
    {
      const geo = new THREE.CircleGeometry(40, 48);
      const mat = new THREE.MeshBasicNodeMaterial();
      const d: N = length(positionWorld.xz);
      mat.colorNode = mix(vec3(0.2, 0.22, 0.34), vec3(0.02, 0.025, 0.06), smoothstep(2, 18, d)).add(
        vec3(1, 0.7, 0.4).mul(smoothstep(4, 0, d).mul(0.12)),
      );
      const m = new THREE.Mesh(geo, mat);
      m.rotation.x = -Math.PI / 2;
      scene.add(m);
      objs.push(m);
    }
    // Presents (classic tree only).
    if (style === 0) {
      const g = new THREE.Group();
      const rand = rng(5);
      for (let i = 0; i < 9; i++) {
        const s = 0.4 + rand() * 0.5;
        const c = FESTIVE[i % 5].clone().multiplyScalar(0.35);
        const box = new THREE.Mesh(new THREE.BoxGeometry(s, s * 0.8, s), new THREE.MeshBasicMaterial({ color: c }));
        const a = rand() * Math.PI * 2;
        const r = 1.1 + rand() * 1.4;
        box.position.set(Math.cos(a) * r, s * 0.4, Math.sin(a) * r);
        box.rotation.y = rand() * 3;
        const rib = new THREE.Mesh(
          new THREE.BoxGeometry(s * 1.02, s * 0.82, s * 0.16),
          new THREE.MeshBasicMaterial({ color: 0x8a6a2a }),
        );
        box.add(rib);
        g.add(box);
      }
      scene.add(g);
      objs.push(g);
    }

    // Needles: a glittering cone (green, or frosted silver); none on the light-string tree.
    const needles = cloud(
      style === 1 ? 1 : (p.needles ?? 14000),
      (_, a) => {
        // Near the surface only: through the middle, thousands would add up to white.
        const y = Math.pow(Math.random(), 0.8) * H * 0.96;
        const r = radiusAt(y) * (0.82 + 0.18 * Math.random());
        const th = Math.random() * Math.PI * 2;
        a.set([Math.cos(th) * r, y + 0.35, Math.sin(th) * r, Math.random()]);
      },
      (a) => {
        const glint: N = smoothstep(0.95, 1, fract(a.w.mul(37).add(T.mul(0.4)))).mul(U.high.mul(0.5).add(0.2));
        return {
          pos: a.xyz,
          color: (style === 2 ? vec3(0.09, 0.11, 0.15) : vec3(0.02, 0.13, 0.06)).add(vec3(0.6, 0.8, 0.6).mul(glint)),
          size: float(style === 1 ? 0 : 0.08),
          alpha: float(0.55),
        };
      },
    );
    scene.add(needles.mesh);
    free.push(needles.dispose);

    // Garlands of bulbs spiralling up.
    const BULBS = p.bulbs ?? 520;
    // The light-string tree: many strings running from the top to the ground.
    const turns = style === 1 ? 0 : 7;
    const STRINGS = 28;
    const bulbs = cloud(
      BULBS,
      (i, a, b) => {
        let f = i / BULBS;
        let th = f * turns * Math.PI * 2 + (i % 2) * Math.PI;
        if (style === 1) {
          // String k of STRINGS, bulb j down it, with a slight twist.
          const per = Math.floor(BULBS / STRINGS);
          const k = Math.floor(i / per);
          f = (i % per) / per;
          th = (k / STRINGS) * Math.PI * 2 + f * 0.6;
        }
        const y = f * H * 0.93;
        const r = radiusAt(y) + 0.05;
        a.set([Math.cos(th) * r, y + 0.35, Math.sin(th) * r, f]);
        const pal = TREE_PALETTES[style];
        const c = style === 1 ? pal[Math.floor(i / Math.floor(BULBS / STRINGS)) % pal.length] : pal[i % pal.length];
        b.set([c.r, c.g, c.b, (i * 7) % 32]);
      },
      (a, b) => {
        // 0 warm fairy lights: slow twinkle. 1 coloured bulbs: chasing runs.
        // 2 icy: quick sparkle that follows the treble.
        const twinkle: N = sin(T.mul(1.3).add(a.w.mul(91)))
          .mul(0.5)
          .add(0.5);
        const chase: N = smoothstep(0.8, 1, fract(a.w.mul(8).sub(T.mul(0.4 * (p.chase ?? 1)))));
        const flick: N = step(0.82, fract(a.w.mul(53).add(T.mul(2.5)))).mul(U.high.add(0.3));
        const on: N =
          style === 0
            ? twinkle.mul(0.45).add(0.3).add(U.pulse.mul(0.15))
            : style === 1
              ? chase.mul(0.9).add(0.25).add(band(b.w).mul(0.35))
              : flick.mul(0.9).add(0.22).add(band(b.w).mul(0.25));
        // Kept low: hundreds of overlapping bulbs add up fast.
        return {
          pos: a.xyz,
          color: vec3(b.x, b.y, b.z).mul(min(on, 1.2).mul(0.55)),
          size: float(p.bulbSize ?? 0.2),
        };
      },
    );
    scene.add(bulbs.mesh);
    free.push(bulbs.dispose);

    // Tinsel: fine gold sparkle on a second spiral.
    const tinsel = cloud(
      style === 1 ? 1 : 3000,
      (i, a) => {
        const f = i / 3000;
        const y = f * H * 0.9;
        const th = -f * 5 * Math.PI * 2;
        const r = radiusAt(y) + 0.08;
        a.set([Math.cos(th) * r, y + 0.2 + Math.sin(f * 400) * 0.04, Math.sin(th) * r, Math.random()]);
      },
      (a) => {
        const sp: N = smoothstep(0.7, 1, fract(a.w.mul(13).add(T.mul(1.5)))).mul(U.high.mul(1.5).add(0.3));
        const tc: N = style === 2 ? vec3(0.85, 0.92, 1) : vec3(1, 0.75, 0.3);
        return {
          pos: a.xyz,
          color: tc.mul(sp.mul(style === 2 ? 0.9 : 0.5).add(0.06)),
          size: float(style === 1 ? 0 : 0.06),
        };
      },
    );
    scene.add(tinsel.mesh);
    free.push(tinsel.dispose);

    // The star: a five-pointed sprite plus rays, flashing on the beat.
    {
      const mat = new THREE.SpriteNodeMaterial({
        transparent: true,
        depthWrite: false,
        blending: THREE.AdditiveBlending,
      });
      const q: N = uv().sub(0.5).mul(2);
      const ang: N = atan(q.y, q.x).add(PI.mul(0.5));
      const spike: N = pow(abs(cos(ang.mul(2.5))), 6)
        .mul(0.55)
        .add(0.25);
      const body: N = smoothstep(spike, spike.sub(0.08), length(q));
      const rays: N = pow(abs(cos(ang.mul(4).add(T.mul(0.3)))), 30)
        .mul(smoothstep(1, 0.2, length(q)))
        .mul(U.pulse.mul(0.8).add(0.2));
      const sc: N = style === 2 ? vec3(0.8, 0.9, 1) : style === 1 ? vec3(1, 0.4, 0.75) : vec3(1, 0.85, 0.45);
      mat.colorNode = sc.mul(body.mul(1.6).add(rays)).mul(U.pulse.mul(0.6).add(0.8));
      mat.opacityNode = clamp(body.add(rays), 0, 1);
      const star = new THREE.Sprite(mat);
      star.scale.set(1.3, 1.3, 1);
      star.position.set(0, H + 0.6, 0);
      scene.add(star);
      objs.push(star);
    }

    const flakes = snow(14000, { w: 40, h: 14, z0: -20, z1: 12 }, T, wind, 0.06);
    scene.add(flakes.mesh);
    free.push(flakes.dispose);
    const gust = gusts(0.5);
    let orbit = 0;

    return {
      scene,
      camera,
      update(t, dt, a) {
        T.value = t * ctx.motion;
        wind.value = gust(dt, a.bass, ctx.motion);
        orbit += dt * (p.spin ?? 0.12) * (0.6 + a.energy) * ctx.motion;
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        if (style === 1) {
          // From below, close, looking up the strings.
          camera.position.set(Math.sin(orbit) * 6.5, 0.9, Math.cos(orbit) * 6.5);
          camera.lookAt(0, 4.4, 0);
        } else {
          const d = style === 2 ? 9 : 10.5;
          camera.position.set(Math.sin(orbit) * d, 3 + Math.sin(t * 0.1) * 0.6, Math.cos(orbit) * d);
          camera.lookAt(0, 3.6, 0);
        }
      },
      dispose: () => disposeAll(free, objs),
    };
  },
};

// ---------- Drone show ----------

type ShapeFn = (g: CanvasRenderingContext2D, s: number) => void;

/** Festive figures, drawn on a canvas and turned into drone positions. */
const SHAPES: Record<string, ShapeFn> = {
  tree(g, s) {
    g.fillStyle = "#2fe06a";
    for (let k = 0; k < 3; k++) {
      const top = s * (0.12 + k * 0.17);
      const half = s * (0.16 + k * 0.1);
      g.beginPath();
      g.moveTo(s / 2, top);
      g.lineTo(s / 2 + half, top + s * 0.3);
      g.lineTo(s / 2 - half, top + s * 0.3);
      g.fill();
    }
    g.fillStyle = "#8a5a2a";
    g.fillRect(s * 0.46, s * 0.81, s * 0.08, s * 0.1);
    g.fillStyle = "#ffd23b";
    star(g, s / 2, s * 0.1, s * 0.07);
    g.fillStyle = "#ff3b3b";
    for (const [x, y] of [
      [0.45, 0.3],
      [0.56, 0.45],
      [0.4, 0.55],
      [0.6, 0.65],
      [0.47, 0.72],
      [0.36, 0.75],
    ])
      circle(g, s * x, s * y, s * 0.022);
  },
  star(g, s) {
    g.fillStyle = "#ffd23b";
    star(g, s / 2, s / 2, s * 0.4);
  },
  snowman(g, s) {
    g.fillStyle = "#eef4ff";
    circle(g, s / 2, s * 0.7, s * 0.2);
    circle(g, s / 2, s * 0.42, s * 0.14);
    circle(g, s / 2, s * 0.22, s * 0.1);
    g.fillStyle = "#3b4bff";
    g.fillRect(s * 0.4, s * 0.06, s * 0.2, s * 0.08);
    g.fillRect(s * 0.36, s * 0.13, s * 0.28, s * 0.02);
    g.fillStyle = "#ff7a1a";
    g.beginPath();
    g.moveTo(s * 0.5, s * 0.22);
    g.lineTo(s * 0.62, s * 0.24);
    g.lineTo(s * 0.5, s * 0.25);
    g.fill();
    g.fillStyle = "#ff3b3b";
    g.fillRect(s * 0.38, s * 0.31, s * 0.24, s * 0.03);
  },
  snowflake(g, s) {
    g.strokeStyle = "#9fe6ff";
    g.lineWidth = s * 0.025;
    g.lineCap = "round";
    g.translate(s / 2, s / 2);
    for (let k = 0; k < 6; k++) {
      g.rotate(Math.PI / 3);
      g.beginPath();
      g.moveTo(0, 0);
      g.lineTo(s * 0.42, 0);
      for (const d of [0.18, 0.3]) {
        g.moveTo(s * d, 0);
        g.lineTo(s * (d + 0.09), s * 0.08);
        g.moveTo(s * d, 0);
        g.lineTo(s * (d + 0.09), -s * 0.08);
      }
      g.stroke();
    }
    g.setTransform(1, 0, 0, 1, 0, 0);
  },
  bell(g, s) {
    g.fillStyle = "#ffc23b";
    g.beginPath();
    g.moveTo(s * 0.5, s * 0.15);
    g.bezierCurveTo(s * 0.3, s * 0.15, s * 0.3, s * 0.45, s * 0.25, s * 0.68);
    g.lineTo(s * 0.75, s * 0.68);
    g.bezierCurveTo(s * 0.7, s * 0.45, s * 0.7, s * 0.15, s * 0.5, s * 0.15);
    g.fill();
    circle(g, s * 0.5, s * 0.75, s * 0.06);
    g.fillStyle = "#ff3b3b";
    g.fillRect(s * 0.38, s * 0.08, s * 0.24, s * 0.06);
  },
  present(g, s) {
    g.fillStyle = "#ff3b3b";
    g.fillRect(s * 0.22, s * 0.38, s * 0.56, s * 0.42);
    g.fillRect(s * 0.18, s * 0.3, s * 0.64, s * 0.1);
    g.fillStyle = "#ffd23b";
    g.fillRect(s * 0.46, s * 0.3, s * 0.08, s * 0.5);
    g.beginPath();
    g.ellipse(s * 0.42, s * 0.24, s * 0.08, s * 0.05, -0.5, 0, Math.PI * 2);
    g.ellipse(s * 0.58, s * 0.24, s * 0.08, s * 0.05, 0.5, 0, Math.PI * 2);
    g.fill();
  },
};
function circle(g: CanvasRenderingContext2D, x: number, y: number, r: number) {
  g.beginPath();
  g.arc(x, y, r, 0, Math.PI * 2);
  g.fill();
}
function star(g: CanvasRenderingContext2D, x: number, y: number, r: number) {
  g.beginPath();
  for (let k = 0; k < 10; k++) {
    const a = (k / 10) * Math.PI * 2 - Math.PI / 2;
    const rr = k % 2 ? r * 0.42 : r;
    g.lineTo(x + Math.cos(a) * rr, y + Math.sin(a) * rr);
  }
  g.fill();
}

/** `n` points (xyz, rgb) spread over a drawn figure, edges favoured. */
function sampleShape(draw: ShapeFn, n: number): Float32Array {
  const S = 160;
  const cv = document.createElement("canvas");
  cv.width = cv.height = S;
  const g = cv.getContext("2d")!;
  draw(g, S);
  const px = g.getImageData(0, 0, S, S).data;
  const solid: number[] = [];
  const edge: number[] = [];
  const on = (x: number, y: number) => x >= 0 && y >= 0 && x < S && y < S && px[(y * S + x) * 4 + 3] > 128;
  for (let y = 0; y < S; y++)
    for (let x = 0; x < S; x++) {
      if (!on(x, y)) continue;
      const i = y * S + x;
      (on(x + 2, y) && on(x - 2, y) && on(x, y + 2) && on(x, y - 2) ? solid : edge).push(i);
    }
  const out = new Float32Array(n * 6);
  const all = solid.length + edge.length;
  if (!all) return out;
  for (let k = 0; k < n; k++) {
    const pool = Math.random() < 0.45 && edge.length ? edge : solid.length ? solid : edge;
    const i = pool[Math.floor(Math.random() * pool.length)];
    const x = i % S;
    const y = Math.floor(i / S);
    out.set(
      [
        (x / S - 0.5) * 16 + (Math.random() - 0.5) * 0.08,
        (0.5 - y / S) * 16 + 8,
        (Math.random() - 0.5) * 0.8,
        px[i * 4] / 255,
        px[i * 4 + 1] / 255,
        px[i * 4 + 2] / 255,
      ],
      k * 6,
    );
  }
  return out;
}

/** A drone show over a snowy village: the swarm flies from figure to figure. */
export const drones: Engine = {
  id: "drones",
  create(ctx, p) {
    const { scene, camera } = scene3d(50);
    scene.fog = new THREE.FogExp2(0x0b1030, 0.018);
    const free: (() => void)[] = [];
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const wind = uniform(0);
    const morph = uniform(1);
    free.push(sky(scene, new THREE.Color(0x01020c), new THREE.Color(0x10173c)));
    // Hills and a few lit houses below.
    {
      const geo = new THREE.PlaneGeometry(200, 30);
      const mat = new THREE.MeshBasicNodeMaterial({ transparent: true });
      const ridge: N = mx_fractal_noise_float(vec3(uv().x.mul(6), 1, 0), 3, 2, 0.5)
        .mul(0.15)
        .add(0.45);
      mat.colorNode = vec3(0.12, 0.14, 0.24).add(
        vec3(1, 0.6, 0.25).mul(
          step(0.985, hash(uv().x.mul(400).floor().add(uv().y.mul(60).floor().mul(401)))).mul(
            step(uv().y, ridge.sub(0.06)),
          ),
        ),
      );
      mat.opacityNode = step(uv().y, ridge);
      const m = new THREE.Mesh(geo, mat);
      m.position.set(0, 0, -30);
      scene.add(m);
      objs.push(m);
    }

    const N_ = p.count ?? 2400;
    const names = Object.keys(SHAPES);
    const shapes = names.map((k) => sampleShape(SHAPES[k], N_));
    const from = new Float32Array(N_ * 4);
    const to = new Float32Array(N_ * 4);
    const fromC = new Float32Array(N_ * 4);
    const toC = new Float32Array(N_ * 4);
    const fa = new THREE.InstancedBufferAttribute(from, 4);
    const ta = new THREE.InstancedBufferAttribute(to, 4);
    const fca = new THREE.InstancedBufferAttribute(fromC, 4);
    const tca = new THREE.InstancedBufferAttribute(toC, 4);
    for (const x of [fa, ta, fca, tca]) x.setUsage(THREE.DynamicDrawUsage);
    let cur = 0;
    const setShape = (i: number, first: boolean) => {
      const s = shapes[i];
      for (let k = 0; k < N_; k++) {
        if (first) {
          from.set([s[k * 6], s[k * 6 + 1], s[k * 6 + 2], Math.random()], k * 4);
          fromC.set([s[k * 6 + 3], s[k * 6 + 4], s[k * 6 + 5], 0], k * 4);
        } else {
          // Start from where each drone is now (the old target).
          from.set([to[k * 4], to[k * 4 + 1], to[k * 4 + 2], from[k * 4 + 3]], k * 4);
          fromC.set([toC[k * 4], toC[k * 4 + 1], toC[k * 4 + 2], 0], k * 4);
        }
        to.set([s[k * 6], s[k * 6 + 1], s[k * 6 + 2], 0], k * 4);
        toC.set([s[k * 6 + 3], s[k * 6 + 4], s[k * 6 + 5], 0], k * 4);
      }
      for (const x of [fa, ta, fca, tca]) x.needsUpdate = true;
    };
    setShape(0, true);
    const A: N = instancedBufferAttribute(fa);
    const B: N = instancedBufferAttribute(ta);
    const AC: N = instancedBufferAttribute(fca);
    const BC: N = instancedBufferAttribute(tca);
    const mat = new THREE.SpriteNodeMaterial({
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
    });
    const seed: N = A.w;
    const k: N = smoothstep(0, 1, clamp(morph.sub(seed.mul(0.35)).div(0.65), 0, 1));
    const arc: N = sin(k.mul(PI)).mul(seed.sub(0.5).mul(5));
    const hover: N = vec3(sin(T.mul(1.3).add(seed.mul(40))), cos(T.mul(1.1).add(seed.mul(30))), 0).mul(0.04);
    mat.positionNode = mix(A.xyz, B.xyz, k)
      .add(vec3(0, 0, arc))
      .add(hover);
    const twinkle: N = smoothstep(0.9, 1, fract(seed.mul(53).add(T.mul(0.8)))).mul(U.high.add(0.2));
    mat.colorNode = mix(AC.xyz, BC.xyz, k)
      .mul(p.glow ?? 0.85)
      .mul(U.pulse.mul(0.35).add(0.85))
      .add(vec3(1).mul(twinkle));
    mat.opacityNode = dot();
    mat.scaleNode = float(p.size ?? 0.16);
    const geo = new THREE.PlaneGeometry(1, 1);
    const swarm = new THREE.InstancedMesh(geo, mat, N_);
    swarm.frustumCulled = false;
    scene.add(swarm);
    free.push(() => (geo.dispose(), mat.dispose()));

    const flakes = snow(9000, { w: 50, h: 18, z0: -25, z1: 6 }, T, wind, 0.05);
    scene.add(flakes.mesh);
    free.push(flakes.dispose);
    const gust = gusts(0.6);
    const hold = p.hold ?? 7;
    let since = 0;
    let bars = 0;
    let lastBar = 0;
    const order = names.map((_, i) => i);

    return {
      scene,
      camera,
      update(t, dt, a, m) {
        T.value = t * ctx.motion;
        wind.value = gust(dt, a.bass, ctx.motion);
        since += dt;
        // Change figure every 4 bars (or `hold` seconds without a beat grid).
        if (m.bar < lastBar) bars++;
        lastBar = m.bar;
        const due = m.bpm > 0 ? bars >= 4 && since > 3.5 : since > hold;
        if (due) {
          cur = (cur + 1) % order.length;
          setShape(order[cur], false);
          morph.value = 0;
          since = 0;
          bars = 0;
        }
        morph.value = Math.min(1, morph.value + dt / 2.4);
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const s = t * 0.06 * ctx.motion;
        camera.position.set(Math.sin(s) * 4, 2.5, 20);
        camera.lookAt(0, 8.5, 0);
      },
      dispose: () => disposeAll(free, objs),
    };
  },
};

// ---------- Giant snowflakes ----------

/** Snowflakes of light that grow branch by branch with the music. */
export const flakes: Engine = {
  id: "flakes",
  create(ctx, p) {
    const count = p.count ?? 1;
    const grow = uniform(0);
    let g = 0.3;
    const one = (q: N, size: number, spin: N, step_ = 0.17): N => {
      const r0: N = rot(q, spin).div(size);
      const k: N = kaleid(r0, 6); // six arms
      const len: N = grow.mul(0.85).add(0.15);
      // Main arm along x.
      const arm: N = abs(k.y).add(max(k.x.sub(len), 0));
      // Side branches every 0.17 along the arm, at 60 degrees, shorter further out.
      const xr: N = mod(k.x, step_);
      const base_: N = k.x.sub(xr);
      const bl: N = min(len.sub(base_), float(0.24)).mul(base_.oneMinus()).mul(1.1);
      const along: N = xr.mul(0.5).add(k.y.mul(0.866));
      const perp: N = abs(xr.mul(0.866).sub(k.y.mul(0.5)));
      const branch: N = perp
        .add(max(along.sub(bl), 0))
        .add(max(along.negate(), 0))
        .add(step(len, base_).mul(9));
      // Hexagonal plate in the centre.
      const plate: N = abs(max(abs(r0.x).mul(0.866).add(abs(r0.y).mul(0.5)), abs(r0.y)).sub(0.12));
      const d: N = min(min(arm, branch), plate);
      const w = 0.012;
      // Sharp lines from everything; the soft halo only from the arms and plate
      // (from the branches too, it fills a hard-edged hexagon).
      const halo: N = min(arm, plate);
      return exp(d.div(w).negate())
        .add(exp(halo.div(w * 5).negate()).mul(0.35))
        .mul(smoothstep(1.2, 0.4, length(r0)));
    };
    return shaderScene(
      ctx,
      (s) => {
        let c: N = float(0);
        const places: [number, number, number][] =
          count === 1
            ? [[0, 0, 1.15]]
            : [
                [-0.8, 0.1, 0.72],
                [0.75, -0.3, 0.6],
                [0.15, 0.55, 0.42],
              ];
        const spacing = [0.17, 0.23, 0.13];
        places.forEach(([x, y, size], i) => {
          c = c.add(one(s.p.sub(vec2(x, y)), size, s.t.mul(0.05 * (i % 2 ? -1 : 1)).add(i), spacing[i]));
        });
        // Fine sparkle, falling.
        const g2: N = s.p.mul(28).add(vec2(0, s.t.mul(2)));
        const sparkle: N = step(0.992, hash(g2.x.floor().add(g2.y.floor().mul(577)))).mul(
          smoothstep(0.5, 0, length(fract(g2).sub(0.5))),
        );
        const ice: N = mix(vec3(0.55, 0.85, 1), s.colA, 0.25);
        const sky_: N = mix(vec3(0.01, 0.02, 0.07), s.colB.mul(0.08), length(s.p).mul(0.5).oneMinus().clamp(0, 1));
        return sky_
          .add(ice.mul(c).mul(U.pulse.mul(0.25).add(0.9)))
          .add(vec3(0.8, 0.9, 1).mul(sparkle).mul(U.high.add(0.3)));
      },
      (_t, dt) => {
        // Grow over about 20 s, faster when the music is busy; then hold.
        g = Math.min(1, g + dt * (0.04 + U.energy.value * 0.08) * ctx.motion);
        grow.value = g;
      },
    );
  },
};

export const FESTIVE_ENGINES = [winter, fireworks, tree, drones, flakes];
