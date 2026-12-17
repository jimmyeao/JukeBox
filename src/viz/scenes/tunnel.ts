import * as THREE from "three";
import type { SceneDef } from "./types";

/** Neon rings rushing past: speed follows the energy, rings jump on kicks. */
export const tunnel: SceneDef = {
  id: "tunnel",
  name: "Neon tunnel",
  create({ scene, camera, colors, motion }) {
    const RINGS = 56;
    const GAP = 1.6;
    const geo = new THREE.TorusGeometry(5, 0.05, 6, 120);
    const mat = new THREE.MeshBasicMaterial({ color: 0xffffff, transparent: true, opacity: 0.95 });
    const rings = new THREE.InstancedMesh(geo, mat, RINGS);
    rings.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    scene.add(rings);
    scene.fog = new THREE.Fog(0x050616, 20, RINGS * GAP * 0.9);
    camera.position.set(0, 0, 4);
    camera.lookAt(0, 0, -10);

    const z = Array.from({ length: RINGS }, (_, i) => -i * GAP);
    const m = new THREE.Matrix4();
    const q = new THREE.Quaternion();
    const e = new THREE.Euler();
    const p = new THREE.Vector3();
    const s = new THREE.Vector3();
    const c = new THREE.Color();
    let travel = 0;

    return {
      bloom: 0.8,
      update(t, dt, a) {
        const speed = (4 + a.energy * 18) * motion;
        travel += speed * dt;
        for (let i = 0; i < RINGS; i++) {
          z[i] += speed * dt;
          if (z[i] > 4) z[i] -= RINGS * GAP;
          const near = 1 - Math.min(1, -z[i] / (RINGS * GAP));
          const band = a.bands[i % 32] ?? 0;
          const k = 1 + a.kick * 0.22 * near + band * 0.25;
          // A gentle snake: each ring offset by a slow wave along the tunnel.
          const w = (z[i] - travel) * 0.06;
          p.set(Math.sin(w + t * 0.3) * 1.2, Math.cos(w * 0.8 + t * 0.2) * 0.8, z[i]);
          e.set(0, 0, i * 0.12 + t * 0.15 * motion);
          q.setFromEuler(e);
          s.set(k, k, 1);
          m.compose(p, q, s);
          rings.setMatrixAt(i, m);
          c.copy(colors[0]).lerp(colors[1], (i % 8) / 7);
          c.multiplyScalar(Math.min(1.1, 0.3 + band * 0.6 + a.kick * 0.3 * near));
          rings.setColorAt(i, c);
        }
        rings.instanceMatrix.needsUpdate = true;
        if (rings.instanceColor) rings.instanceColor.needsUpdate = true;
        camera.rotation.z = Math.sin(t * 0.07) * 0.25 + a.mid * 0.05;
      },
      dispose() {
        scene.remove(rings);
        scene.fog = null;
        geo.dispose();
        mat.dispose();
      },
    };
  },
};
