import * as THREE from "three/webgpu";
import { abs, cameraPosition, exp, float, fract, length, mix, mx_fractal_noise_float, normalWorld, pow, atan, reflect, normalize, positionWorld, reflector, smoothstep, step, uniform, uv, vec2, vec3 } from "three/tsl";
import { BG, U, band, type Engine, type N } from "../core";

// ---------- Gimbal rings ----------

/** Nested chrome rings turning like a gyroscope around a glowing core. */
export const gimbal: Engine = {
  id: "gimbal",
  create(ctx, p) {
    const scene = new THREE.Scene();
    scene.background = BG;
    scene.fog = new THREE.FogExp2(0x04050d, 0.018);
    const camera = new THREE.PerspectiveCamera(50, 1, 0.1, 200);
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const colA: N = uniform(ctx.colors[0].clone());
    const colB: N = uniform(ctx.colors[1].clone());

    // Chrome: a fake studio reflected in the surface. A soft box overhead,
    // a neon horizon in the album's colours, a dark floor, and a rim.
    const chrome = new THREE.MeshBasicNodeMaterial();
    {
      const v: N = normalize(positionWorld.sub(cameraPosition));
      const r: N = reflect(v, normalWorld);
      const ang: N = atan(r.z, r.x);
      const softbox: N = smoothstep(0.55, 0.8, r.y).mul(0.9);
      const strips: N = smoothstep(0.06, 0, abs(r.y.sub(0.12))).mul(
        smoothstep(0.6, 1, abs(fract(ang.mul(1.27).add(T.mul(0.05))).sub(0.5)).mul(2)),
      );
      const horizon: N = exp(abs(r.y).mul(-9)).mul(mix(colA, colB, fract(ang.mul(0.159).add(0.5))));
      const fres: N = pow(float(1).sub(abs(v.dot(normalWorld))), 3);
      const env: N = vec3(0.02, 0.022, 0.03)
        .add(vec3(0.85, 0.88, 0.95).mul(softbox))
        .add(vec3(1, 1, 1).mul(strips.mul(0.8)))
        .add(horizon.mul(0.9))
        .add(colB.mul(U.pulse.mul(0.15)));
      chrome.colorNode = env.mul(fres.mul(0.5).add(0.55));
    }

    const RINGS = 5;
    const gimbals: THREE.Group[] = [];
    let parent: THREE.Object3D = scene;
    const neonMats: THREE.MeshBasicNodeMaterial[] = [];
    for (let i = 0; i < RINGS; i++) {
      const rad = 4.6 - i * 0.72;
      const g = new THREE.Group();
      const ring = new THREE.Mesh(new THREE.TorusGeometry(rad, 0.13, 20, 160), chrome);
      g.add(ring);
      // Neon strip on the inner edge: lit by its own part of the spectrum, with chasing dashes.
      const nm = new THREE.MeshBasicNodeMaterial();
      const lvl: N = band(float(4 + i * 5)).mul(1.4);
      const dash: N = step(0.5, fract(uv().x.mul(24 + i * 6).sub(T.mul(0.4 + i * 0.15).mul(i % 2 ? 1 : -1))));
      const c: N = mix(colA, colB, i / (RINGS - 1));
      nm.colorNode = c.mul(float(0.25).add(lvl).add(dash.mul(lvl.add(0.2)).mul(0.8)).add(U.pulse.mul(0.3)));
      neonMats.push(nm);
      const strip = new THREE.Mesh(new THREE.TorusGeometry(rad - 0.16, 0.035, 8, 200), nm);
      g.add(strip);
      parent.add(g);
      gimbals.push(g);
      if (i === 0) objs.push(g);
      parent = g;
    }

    // The core: a glowing sphere with a halo sprite.
    {
      const mat = new THREE.MeshBasicNodeMaterial();
      const fres: N = pow(float(1).sub(abs(normalize(positionWorld.sub(cameraPosition)).dot(normalWorld))), 2);
      mat.colorNode = mix(mix(colA, vec3(1, 1, 1), 0.35), colA, fres).mul(U.pulse.mul(0.5).add(0.45)).mul(U.energy.mul(0.4).add(0.6));
      const core = new THREE.Mesh(new THREE.SphereGeometry(0.75, 40, 24), mat);
      scene.add(core);
      objs.push(core);
      const hm = new THREE.SpriteNodeMaterial({ transparent: true, depthWrite: false, blending: THREE.AdditiveBlending });
      const d: N = length(uv().sub(0.5)).mul(2);
      hm.colorNode = colA.mul(U.pulse.mul(0.5).add(0.5));
      hm.opacityNode = exp(d.mul(-4)).mul(0.6).mul(smoothstep(1, 0.6, d));
      const halo = new THREE.Sprite(hm);
      halo.scale.set(7, 7, 1);
      scene.add(halo);
      objs.push(halo);
    }

    // Black mirror below.
    const refl: N = reflector({ resolutionScale: p.reflect ?? 0.5 });
    {
      const mat = new THREE.MeshBasicNodeMaterial();
      const wp: N = positionWorld;
      const rip: N = mx_fractal_noise_float(vec3(wp.x.mul(0.4), wp.z.mul(0.4), T.mul(0.15)), 2, 2, 0.5);
      refl.uvNode = refl.uvNode.add(vec2(rip.mul(0.002), rip.mul(0.002)));
      mat.colorNode = vec3(0.005, 0.005, 0.009).add(refl.rgb.mul(0.5));
      const m = new THREE.Mesh(new THREE.PlaneGeometry(160, 160), mat);
      m.rotation.x = -Math.PI / 2;
      m.position.y = -5.6;
      scene.add(m);
      objs.push(m);
      refl.target.rotateX(-Math.PI / 2);
      refl.target.position.y = -5.6;
      scene.add(refl.target);
    }

    const axes = ["x", "y", "x", "y", "z"] as const;
    const speeds = [0.21, 0.33, 0.27, 0.41, 0.5];
    const angle = new Array(RINGS).fill(0);
    const flip = new Array(RINGS).fill(0);
    let lastBar = 0;
    let bars = 0;
    let orbit = 0;

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        T.value = t * ctx.motion;
        // On each bar, one ring makes a quick extra half turn.
        if (mu.bar < lastBar) {
          bars++;
          flip[bars % RINGS] += Math.PI;
        }
        lastBar = mu.bar;
        for (let i = 0; i < RINGS; i++) {
          const step = Math.min(flip[i], dt * 4);
          flip[i] -= step;
          angle[i] += (dt * speeds[i] * (0.5 + a.energy * 1.5) + step) * ctx.motion;
          const g = gimbals[i];
          g.rotation.set(0, 0, 0);
          g.rotation[axes[i]] = angle[i];
        }
        orbit += dt * 0.06 * ctx.motion;
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        camera.position.set(Math.sin(orbit) * 13, 1.2 + Math.sin(t * 0.09) * 1.2, Math.cos(orbit) * 13);
        camera.lookAt(0, -0.6, 0);
      },
      dispose() {
        for (const o of objs)
          o.traverse((x) => {
            const mesh = x as THREE.Mesh;
            mesh.geometry?.dispose();
            (mesh.material as THREE.Material | undefined)?.dispose?.();
          });
      },
    };
  },
};
