import * as THREE from "three";
import type { SceneDef } from "./types";

/** A 3D spectrogram: the newest spectrum rises at the front and rolls back like a city. */
export const skyline: SceneDef = {
  id: "skyline",
  name: "Skyline",
  create({ scene, camera, colors, motion }) {
    const COLS = 32;
    const ROWS = 44;
    const W = 0.62;
    const geo = new THREE.BoxGeometry(W * 0.82, 1, W * 0.82);
    geo.translate(0, 0.5, 0); // grow up from the floor
    const mat = new THREE.MeshLambertMaterial({ color: 0xffffff });
    // Soft light from above-front so the tops and sides of each block read differently.
    const amb = new THREE.AmbientLight(0xffffff, 0.55);
    const sun = new THREE.DirectionalLight(0xffffff, 1.4);
    sun.position.set(-3, 8, 6);
    scene.add(amb, sun);
    const bars = new THREE.InstancedMesh(geo, mat, COLS * ROWS);
    bars.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    scene.add(bars);
    scene.fog = new THREE.Fog(0x050616, 8, ROWS * W * 1.1);

    const hist: Float32Array[] = Array.from({ length: ROWS }, () => new Float32Array(COLS));
    const m = new THREE.Matrix4();
    const c = new THREE.Color();
    let acc = 0;

    return {
      bloom: 0.4,
      update(t, dt, a) {
        // Push a new row about 20 times a second.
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
            const h = 0.06 + Math.pow(v, 1.4) * 5 + (r === 0 ? a.kick * 0.5 : 0);
            m.makeScale(1, h, 1);
            m.setPosition((i - COLS / 2 + 0.5) * W, 0, -r * W);
            bars.setMatrixAt(k, m);
            c.copy(colors[0]).lerp(colors[1], i / (COLS - 1));
            // Brighter when loud; alternate rows slightly so the grid reads as streets.
            c.multiplyScalar((0.35 + v * 0.65) * (0.3 + 0.7 * fade) * (r % 2 ? 0.85 : 1));
            bars.setColorAt(k, c);
            k++;
          }
        }
        bars.instanceMatrix.needsUpdate = true;
        if (bars.instanceColor) bars.instanceColor.needsUpdate = true;
        // Slow orbit over the front of the city.
        const ang = Math.sin(t * 0.06 * motion) * 0.6;
        camera.position.set(Math.sin(ang) * 6, 3.4 + Math.sin(t * 0.09) * 0.8, 4.5 + Math.cos(ang) * 1.5);
        camera.lookAt(0, 1.2, -ROWS * W * 0.35);
      },
      dispose() {
        scene.remove(bars, amb, sun);
        scene.fog = null;
        geo.dispose();
        mat.dispose();
      },
    };
  },
};
