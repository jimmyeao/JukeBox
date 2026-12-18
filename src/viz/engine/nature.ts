// Nature scenes: a starling murmuration at dusk. Written for JukeBox.
// Every bird is stateless: its place is a function of its seed and time,
// warped by flowing noise, so it runs the same on WebGPU and WebGL2.
import * as THREE from "three/webgpu";
import {
  abs,
  atan,
  clamp,
  cos,
  exp,
  float,
  length,
  mix,
  mx_fractal_noise_float,
  mx_fractal_noise_vec3,
  normalize,
  positionLocal,
  sin,
  smoothstep,
  step,
  uniform,
  uv,
  vec3,
} from "three/tsl";
import { BG, U, type Engine, type N } from "./core";
import { cloud } from "./festive";

/** A murmuration of starlings shape-shifting against a sunset. */
export const murmuration: Engine = {
  id: "murmuration",
  create(ctx, p) {
    const scene = new THREE.Scene();
    scene.background = BG;
    const camera = new THREE.PerspectiveCamera(55, 1, 0.1, 400);
    const objs: THREE.Object3D[] = [];
    const free: (() => void)[] = [];
    const T = uniform(0);
    const centre = uniform(new THREE.Vector3(0, 12, -40));
    const axes = uniform(new THREE.Vector3(9, 3, 5));
    const ripple = uniform(0);
    const tint: N = uniform(ctx.colors[0].clone());

    // Dusk sky: warm at the horizon, rose, then deep blue; the sun's glow
    // low on the left; long thin clouds near the horizon.
    {
      const mat = new THREE.MeshBasicNodeMaterial({ side: THREE.BackSide, fog: false, depthWrite: false });
      const d: N = normalize(positionLocal);
      // Below the horizon: a still lake mirroring the sky, darker.
      const below: N = step(d.y, 0);
      const y: N = clamp(abs(d.y), 0, 1);
      const warm: N = vec3(1, 0.42, 0.16);
      const rose: N = mix(vec3(0.75, 0.25, 0.35), tint, 0.25);
      const deep: N = vec3(0.05, 0.05, 0.17);
      let c: N = mix(warm, rose, smoothstep(0, 0.12, y));
      c = mix(c, deep, smoothstep(0.08, 0.55, y));
      const sunDir: N = normalize(vec3(-0.5, 0.02, -1));
      const sd: N = vec3(d.x, abs(d.y), d.z).sub(sunDir).length();
      c = c
        .add(vec3(1, 0.6, 0.3).mul(exp(sd.mul(-7)).mul(0.6)))
        .add(vec3(1, 0.9, 0.7).mul(smoothstep(0.035, 0.03, sd)));
      const lon: N = atan(d.z, d.x);
      const streak: N = mx_fractal_noise_float(vec3(lon.mul(3), y.mul(40), 0), 3, 2, 0.5);
      const band: N = smoothstep(0.02, 0.06, y).mul(smoothstep(0.22, 0.1, y));
      const clouds: N = smoothstep(0.1, 0.45, streak).mul(band);
      c = mix(c, mix(vec3(0.35, 0.12, 0.2), vec3(1, 0.55, 0.35), smoothstep(0.1, 0.03, y)), clouds.mul(0.7));
      const lake: N = mx_fractal_noise_float(vec3(lon.mul(2), y.mul(300), 3), 2, 2, 0.5);
      const water: N = c.mul(0.32).mul(lake.mul(0.25).add(0.9));
      mat.colorNode = mix(c, water, below).mul(U.energy.mul(0.1).add(0.85));
      const dome = new THREE.Mesh(new THREE.SphereGeometry(300, 48, 24), mat);
      dome.renderOrder = -1;
      scene.add(dome);
      objs.push(dome);
    }

    // The land: two layers of dark silhouette (far hills, near reeds).
    for (const [z, h, dark, freq] of [
      [-200, 14, 0.06, 4],
      [-60, 5, 0.015, 30],
    ] as const) {
      const mat = new THREE.MeshBasicNodeMaterial({ alphaTest: 0.5, fog: false });
      const x: N = uv().x;
      const ridge: N = mx_fractal_noise_float(vec3(x.mul(freq), z, 0), 3, 2, 0.5)
        .mul(0.25)
        .add(0.5);
      const tufts: N = freq > 10 ? abs(sin(x.mul(900))).mul(0.06) : float(0);
      mat.colorNode = vec3(0.07, 0.03, 0.06).mul(dark / 0.06);
      mat.opacityNode = step(uv().y, ridge.add(tufts));
      const m = new THREE.Mesh(new THREE.PlaneGeometry(Math.abs(z) * 4, h * 2), mat);
      m.position.set(0, 0, z);
      scene.add(m);
      objs.push(m);
    }

    // The flock.
    const COUNT = p.birds ?? 22000;
    const birds = cloud(
      COUNT,
      (_, a, b) => {
        // A point in a unit ball, denser toward the middle.
        const u = Math.random() * 2 - 1;
        const th = Math.random() * Math.PI * 2;
        const r = Math.pow(Math.random(), 0.9);
        const s = Math.sqrt(1 - u * u);
        a.set([Math.cos(th) * s * r, u * r, Math.sin(th) * s * r, Math.random()]);
        b.set([Math.random(), Math.random(), 0, 0]);
      },
      (a, b) => {
        let q: N = a.xyz.mul(axes);
        // Twist the shape around the vertical as it drifts.
        const tw: N = T.mul(0.12).add(q.y.mul(sin(T.mul(0.07)).mul(0.25)));
        q = vec3(q.x.mul(cos(tw)).sub(q.z.mul(sin(tw))), q.y, q.x.mul(sin(tw)).add(q.z.mul(cos(tw))));
        // Flowing warp: the flock folds and stretches.
        const warp: N = mx_fractal_noise_vec3(q.mul(0.09).add(vec3(0, 0, T.mul(0.12))), 2, 2, 0.5);
        q = q.add(warp.mul(p.warp ?? 6));
        // A density wave through the flock on each kick.
        q = q.add(vec3(0, 1, 0.4).mul(sin(q.x.mul(0.45).sub(T.mul(4))).mul(ripple)));
        q = q.mul(U.bass.mul(0.12).add(1));
        const pos: N = q.add(centre);
        // Wingbeats: each bird flickers in size at its own rate.
        const flap: N = sin(T.mul(b.x.mul(10).add(14)).add(b.y.mul(6.28)))
          .mul(0.3)
          .add(1);
        const dist: N = length(pos.sub(vec3(0, 1.6, 12)));
        return {
          pos,
          color: vec3(0.03, 0.02, 0.035),
          size: float(0.13)
            .mul(flap)
            .mul(smoothstep(80, 20, dist).mul(0.5).add(0.6)),
          alpha: float(0.95),
        };
      },
      { additive: false },
    );
    scene.add(birds.mesh);
    free.push(birds.dispose);

    let lastBeat = 0;
    let rip = 0;
    const look = new THREE.Vector3(0, 10, -40);

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        const m = ctx.motion;
        // Shape changes faster with energy.
        const s = t * (0.6 + a.energy * 0.8) * m;
        T.value = s;
        centre.value.set(Math.sin(s * 0.05) * 16, 11 + Math.sin(s * 0.09) * 3, -30 + Math.cos(s * 0.04) * 6);
        axes.value.set(11 + Math.sin(s * 0.11) * 5, 4 + Math.sin(s * 0.17 + 1) * 2.2, 7 + Math.sin(s * 0.08 + 2) * 3);
        const beat = mu.bpm > 0 ? mu.beat : 0;
        if ((beat < lastBeat && a.kick > 0.3) || (mu.bpm === 0 && a.kick > 0.85)) rip = 1.6 + mu.section;
        lastBeat = beat;
        rip *= Math.exp(-dt * 2.5);
        ripple.value = rip;
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        camera.position.set(Math.sin(t * 0.03) * 3, 1.6, 12);
        look.lerp(centre.value, Math.min(1, dt * 0.4));
        camera.lookAt(look.x * 0.6, look.y * 0.85, look.z);
      },
      dispose() {
        free.forEach((f) => f());
        for (const o of objs) {
          const mesh = o as THREE.Mesh;
          mesh.geometry?.dispose();
          (mesh.material as THREE.Material).dispose();
        }
      },
    };
  },
};

export const NATURE_ENGINES = [murmuration];
