// 3D engines: geometry and particles rather than one full-screen shader.
import * as THREE from "three/webgpu";
import {
  cos,
  float,
  instancedBufferAttribute,
  length,
  mix,
  sin,
  smoothstep,
  uniform,
  uv,
  vec3,
} from "three/tsl";
import { BG, U, type Engine, type Instance, type Music, type N } from "./core";
import type { AudioFrame } from "../audio";

function base(fov = 70) {
  const scene = new THREE.Scene();
  scene.background = BG;
  const camera = new THREE.PerspectiveCamera(fov, 1, 0.1, 200);
  return { scene, camera };
}

/** Rings rushing towards you; their shape, wobble and count vary. */
export const rings: Engine = {
  id: "rings",
  create(ctx, p) {
    const { scene, camera } = base(p.fov ?? 70);
    const RINGS = p.count ?? 56;
    const GAP = p.gap ?? 1.6;
    const sides = p.sides ?? 64;
    const geo = new THREE.TorusGeometry(2.4, p.thick ?? 0.035, 6, sides);
    const mat = new THREE.MeshBasicMaterial({ color: 0xffffff });
    const mesh = new THREE.InstancedMesh(geo, mat, RINGS);
    mesh.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    scene.add(mesh);
    scene.fog = new THREE.Fog(BG, 6, RINGS * GAP * 0.9);
    const z = Array.from({ length: RINGS }, (_, i) => -i * GAP);
    const m = new THREE.Matrix4();
    const q = new THREE.Quaternion();
    const e = new THREE.Euler();
    const pos = new THREE.Vector3();
    const s = new THREE.Vector3();
    const c = new THREE.Color();
    let travel = 0;
    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        const speed = ((p.speed ?? 4) + a.energy * 16) * ctx.motion;
        travel += speed * dt;
        for (let i = 0; i < RINGS; i++) {
          z[i] += speed * dt;
          if (z[i] > 4) z[i] -= RINGS * GAP;
          const near = 1 - Math.min(1, -z[i] / (RINGS * GAP));
          const lvl = a.bands[i % 32] ?? 0;
          const k = 1 + lvl * 0.25 + mu.pulse * 0.12 * near;
          const w = (z[i] - travel) * 0.06 * (p.wobble ?? 1);
          pos.set(Math.sin(w + t * 0.3) * 1.2 * (p.wobble ?? 1), Math.cos(w * 0.8 + t * 0.2) * 0.8 * (p.wobble ?? 1), z[i]);
          e.set(0, 0, i * (p.twist ?? 0.12) + t * 0.15 * ctx.motion);
          q.setFromEuler(e);
          s.set(k, k, 1);
          m.compose(pos, q, s);
          mesh.setMatrixAt(i, m);
          c.copy(ctx.colors[0]).lerp(ctx.colors[1], (i % 8) / 7);
          c.multiplyScalar(Math.min(1.1, 0.3 + lvl * 0.6 + mu.pulse * 0.2 * near));
          mesh.setColorAt(i, c);
        }
        mesh.instanceMatrix.needsUpdate = true;
        if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
        camera.rotation.z = Math.sin(t * 0.07) * 0.25 + a.mid * 0.05;
      },
      dispose() {
        geo.dispose();
        mat.dispose();
      },
    };
  },
};

/**
 * Instanced glowing sprites, positioned on the GPU. `layout` gives each
 * particle's base data (x, y, z, w); `place` turns it into a position node.
 */
function sprites(
  count: number,
  layout: (i: number, out: Float32Array) => void,
  place: (d: N, swirl: N) => N,
  colour: (d: N) => N,
  size: number,
) {
  const data = new Float32Array(count * 4);
  const tmp = new Float32Array(4);
  for (let i = 0; i < count; i++) {
    layout(i, tmp);
    data.set(tmp, i * 4);
  }
  const attr = new THREE.InstancedBufferAttribute(data, 4);
  const d: N = instancedBufferAttribute(attr);
  const swirl = uniform(0);
  const mat = new THREE.SpriteNodeMaterial({ transparent: true, depthWrite: false, blending: THREE.AdditiveBlending });
  mat.positionNode = place(d, swirl) as never;
  mat.colorNode = colour(d) as never;
  mat.opacityNode = smoothstep(0.5, 0.0, length(uv().sub(0.5))).mul(0.55);
  mat.scaleNode = float(size).mul(d.w.mul(0.8).add(0.4));
  const geo = new THREE.PlaneGeometry(1, 1);
  const mesh = new THREE.InstancedMesh(geo, mat, count);
  mesh.frustumCulled = false;
  return { mesh, swirl, dispose: () => (geo.dispose(), mat.dispose()) };
}

/** A spiral galaxy: arms swirl with the mids, pulse outward on the beat. */
export const galaxy: Engine = {
  id: "galaxy",
  create(ctx, p) {
    const { scene, camera } = base(60);
    const R = 7;
    const arms = p.arms ?? 3;
    const colA: N = uniform(ctx.colors[0].clone());
    const colB: N = uniform(ctx.colors[1].clone());
    const g = () => (Math.random() + Math.random() + Math.random() - 1.5) / 1.5;
    const sp = sprites(
      p.count ?? 40000,
      (_, o) => {
        const r = Math.pow(Math.random(), 1.6) * R;
        o[0] = r;
        o[1] = (Math.floor(Math.random() * arms) / arms) * Math.PI * 2 + r * (p.curl ?? 0.55) + g() * 0.35;
        o[2] = g() * 0.5 * (1 - r / R);
        o[3] = Math.random();
      },
      (d, swirl) => {
        const r: N = d.x;
        const ang: N = d.y.add(swirl.div(r.add(0.6)));
        const push: N = U.pulse.mul(0.1).mul(r.div(R).oneMinus()).add(1);
        return (vec3 as N)(cos(ang).mul(r), d.z, sin(ang).mul(r)).mul(push);
      },
      (d) => mix(colA, colB, d.x.div(R)).mul(sin(d.w.mul(40).add(U.high.mul(6))).mul(0.25).add(0.75)),
      p.size ?? 0.07,
    );
    sp.mesh.rotation.x = p.tilt ?? 0.35;
    scene.add(sp.mesh);
    let swirl = 0;
    return {
      scene,
      camera,
      update(t, dt, a) {
        swirl += dt * (0.12 + a.mid * 0.5) * ctx.motion * (p.spin ?? 1);
        sp.swirl.value = swirl;
        sp.mesh.rotation.y = t * 0.03 * ctx.motion;
        camera.position.set(0, (p.height ?? 4.5) + Math.sin(t * 0.05) * 1.5, p.dist ?? 15);
        camera.lookAt(0, 0, 0);
      },
      dispose: sp.dispose,
    };
  },
};

/** A shape made of particles (sphere, torus, helix) whose points spike with their band. */
export const orb: Engine = {
  id: "orb",
  create(ctx, p) {
    const { scene, camera } = base(55);
    const colA: N = uniform(ctx.colors[0].clone());
    const colB: N = uniform(ctx.colors[1].clone());
    const count = p.count ?? 24000;
    const shape = p.shape ?? 0;
    const golden = Math.PI * (3 - Math.sqrt(5));
    const sp = sprites(
      count,
      (i, o) => {
        const f = i / count;
        let x: number, y: number, z: number, w: number;
        if (shape === 1) {
          const u = Math.random() * Math.PI * 2;
          const v = Math.random() * Math.PI * 2;
          x = (2 + 0.7 * Math.cos(v)) * Math.cos(u);
          y = 0.7 * Math.sin(v);
          z = (2 + 0.7 * Math.cos(v)) * Math.sin(u);
          w = Math.abs(u / Math.PI - 1); // round the ring
        } else if (shape === 2) {
          const k = f * Math.PI * 14;
          const side = i % 2 ? Math.PI : 0;
          x = Math.cos(k + side) * 1.4 + (Math.random() - 0.5) * 0.2;
          z = Math.sin(k + side) * 1.4 + (Math.random() - 0.5) * 0.2;
          y = (f - 0.5) * 6;
          w = f; // up the helix
        } else {
          const yy = 1 - 2 * f;
          const r = Math.sqrt(1 - yy * yy);
          x = Math.cos(golden * i) * r * 2.4;
          y = yy * 2.4;
          z = Math.sin(golden * i) * r * 2.4;
          w = Math.abs(yy); // equator (bass) to poles (treble)
        }
        o[0] = x;
        o[1] = y;
        o[2] = z;
        o[3] = w;
      },
      (d) => {
        // Push each point outwards by the level of "its" band.
        const dir = vec3(d.x, d.y, d.z);
        const b: N = U.bands.element(d.w.mul(31).toInt());
        return dir.mul(b.mul(p.spikes ?? 0.45).add(1).add(U.pulse.mul(0.05)));
      },
      (d) => mix(colA, colB, d.w).mul((U.bands.element(d.w.mul(31).toInt()) as N).mul(0.8).add(0.35)),
      p.size ?? 0.05,
    );
    scene.add(sp.mesh);
    return {
      scene,
      camera,
      update(t) {
        sp.mesh.rotation.y = t * 0.15 * ctx.motion * (p.spin ?? 1);
        sp.mesh.rotation.x = Math.sin(t * 0.07) * 0.4;
        camera.position.set(0, 0, p.dist ?? 7.5);
        camera.lookAt(0, 0, 0);
      },
      dispose: sp.dispose,
    };
  },
};

/** A 3D spectrogram: the newest spectrum rises at the front and rolls back like a city. */
export const skyline: Engine = {
  id: "skyline",
  create(ctx, p) {
    const { scene, camera } = base(70);
    const COLS = 32;
    const ROWS = 44;
    const W = 0.62;
    const ring = p.layout === 1;
    const geo = new THREE.BoxGeometry(W * 0.82, 1, W * 0.82);
    geo.translate(0, 0.5, 0);
    const mat = new THREE.MeshLambertMaterial({ color: 0xffffff });
    const amb = new THREE.AmbientLight(0xffffff, 0.55);
    const sun = new THREE.DirectionalLight(0xffffff, 1.4);
    sun.position.set(-3, 8, 6);
    const bars = new THREE.InstancedMesh(geo, mat, COLS * ROWS);
    bars.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    scene.add(bars, amb, sun);
    scene.fog = new THREE.Fog(BG, 8, ROWS * W * 1.1);
    const hist: number[][] = Array.from({ length: ROWS }, () => new Array(COLS).fill(0));
    const m = new THREE.Matrix4();
    const c = new THREE.Color();
    let acc = 0;
    return {
      scene,
      camera,
      update(t: number, dt: number, a: AudioFrame, mu: Music) {
        acc += dt;
        if (acc > 0.05) {
          acc = 0;
          const row = hist.pop()!;
          for (let i = 0; i < COLS; i++) row[i] = a.bands[i] ?? 0;
          hist.unshift(row);
        }
        let k = 0;
        for (let r = 0; r < ROWS; r++) {
          const fade = 1 - r / ROWS;
          for (let i = 0; i < COLS; i++) {
            const v = hist[r][i];
            const h = 0.06 + Math.pow(v, 1.4) * 5 * (p.height ?? 1) + (r === 0 ? mu.pulse * 0.4 : 0);
            if (ring) {
              const ang = (i / COLS) * Math.PI * 2;
              const rad = 3 + r * W;
              m.makeRotationY(-ang);
              m.scale(new THREE.Vector3(1, h, 1));
              m.setPosition(Math.cos(ang) * rad, 0, Math.sin(ang) * rad);
            } else {
              m.makeScale(1, h, 1);
              m.setPosition((i - COLS / 2 + 0.5) * W, 0, -r * W);
            }
            bars.setMatrixAt(k, m);
            c.copy(ctx.colors[0]).lerp(ctx.colors[1], i / (COLS - 1));
            c.multiplyScalar((0.35 + v * 0.65) * (0.3 + 0.7 * fade) * (r % 2 ? 0.85 : 1));
            bars.setColorAt(k, c);
            k++;
          }
        }
        bars.instanceMatrix.needsUpdate = true;
        if (bars.instanceColor) bars.instanceColor.needsUpdate = true;
        if (ring) {
          camera.position.set(Math.sin(t * 0.05) * 2, 9 + Math.sin(t * 0.07) * 1.5, 0.01);
          camera.lookAt(0, 0, 0);
          camera.rotation.z = t * 0.04 * ctx.motion;
        } else {
          const ang = Math.sin(t * 0.06 * ctx.motion) * 0.6;
          camera.position.set(Math.sin(ang) * 6, 3.4 + Math.sin(t * 0.09) * 0.8, 4.5 + Math.cos(ang) * 1.5);
          camera.lookAt(0, 1.2, -ROWS * W * 0.35);
        }
      },
      dispose() {
        geo.dispose();
        mat.dispose();
      },
    } satisfies Instance;
  },
};

export const OBJECT_ENGINES = [rings, galaxy, orb, skyline];
