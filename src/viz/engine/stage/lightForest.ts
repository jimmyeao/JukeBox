import * as THREE from "three/webgpu";
import { abs, exp, float, fract, instancedBufferAttribute, length, mix, mx_fractal_noise_float, normalView, positionViewDirection, pow, positionWorld, reflector, smoothstep, uniform, vec2, vec3 } from "three/tsl";
import { BG, band, type Engine, type N } from "../core";

// ---------- Light forest ----------

/** Walking through a forest of light tubes over a black mirror. */
export const lightForest: Engine = {
  id: "forest",
  create(ctx, p) {
    const scene = new THREE.Scene();
    scene.background = BG;
    scene.fog = new THREE.FogExp2(0x03040a, p.fog ?? 0.055);
    const camera = new THREE.PerspectiveCamera(60, 1, 0.1, 200);
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const waveC = uniform(new THREE.Vector2());
    const waveR = uniform(100);
    const colA: N = uniform(ctx.colors[0].clone());
    const colB: N = uniform(ctx.colors[1].clone());

    // The camera's loop through the forest; tubes keep clear of it.
    const R = 16;
    const path = (u: number, out = new THREE.Vector3()) =>
      out.set(Math.sin(u) * R + Math.sin(u * 3) * 2.5, 1.7, Math.cos(u) * R * 0.8 + Math.cos(u * 2) * 3);
    const pts = Array.from({ length: 400 }, (_, i) => path((i / 400) * Math.PI * 2));

    // Tubes: a jittered field; a third hang from above.
    const tubes: number[] = [];
    const span = 46;
    for (let gx = -span; gx < span; gx += 1.6) {
      for (let gz = -span; gz < span; gz += 1.6) {
        const x = gx + (Math.random() - 0.5) * 1.4;
        const z = gz + (Math.random() - 0.5) * 1.4;
        if (Math.random() < 0.55) continue;
        let clear = true;
        for (const q of pts) if ((q.x - x) ** 2 + (q.z - z) ** 2 < 1.6) { clear = false; break; }
        if (!clear) continue;
        const hang = Math.random() < 0.25;
        const len = hang ? 1.5 + Math.random() * 3 : 1 + Math.pow(Math.random(), 1.5) * 4.5;
        const y0 = hang ? 11 - len : 0;
        tubes.push(x, y0, z, len);
      }
    }
    const COUNT = tubes.length / 4;
    const info = new Float32Array(COUNT * 4);
    for (let i = 0; i < COUNT; i++) info.set([Math.floor(Math.random() * 32), Math.random(), tubes[i * 4 + 1] > 0 ? 1 : 0, 0], i * 4);
    const infoAttr: N = instancedBufferAttribute(new THREE.InstancedBufferAttribute(info, 4));

    // Light of one tube at a world point: its band, pulses climbing it, the kick wave.
    const light = (wp: N, inf: N): N => {
      const lvl: N = band(inf.x).mul(1.2);
      const climb: N = smoothstep(0.85, 1, fract(wp.y.mul(0.25).sub(T.mul(0.6)).add(inf.y.mul(7)))).mul(0.7);
      const d: N = length(wp.xz.sub(waveC));
      const wave: N = exp(abs(d.sub(waveR)).mul(-1.2)).mul(smoothstep(40, 5, waveR)).mul(1.6);
      const c: N = mix(colA, colB, fract(inf.y.mul(3).add(d.mul(0.02))));
      // The kick ring flashes toward white so it reads as one wave of light.
      return c.mul(float(0.08).add(lvl.mul(0.5)).add(climb.mul(lvl.add(0.2)))).add(mix(c, vec3(1, 1, 1), 0.5).mul(wave));
    };

    const coreMat = new THREE.MeshBasicNodeMaterial();
    coreMat.colorNode = light(positionWorld, infoAttr).mul(1.3);
    const haloMat = new THREE.MeshBasicNodeMaterial({
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
    });
    {
      const edge: N = pow(abs(normalView.dot(positionViewDirection)), 6);
      haloMat.colorNode = light(positionWorld, infoAttr);
      haloMat.opacityNode = edge.mul(0.22);
    }
    const unit = new THREE.CylinderGeometry(1, 1, 1, 10, 1, true);
    unit.translate(0, 0.5, 0);
    const cores = new THREE.InstancedMesh(unit, coreMat, COUNT);
    const halos = new THREE.InstancedMesh(unit, haloMat, COUNT);
    const m4 = new THREE.Matrix4();
    for (let i = 0; i < COUNT; i++) {
      const [x, y0, z, len] = tubes.slice(i * 4, i * 4 + 4);
      m4.makeScale(0.045, len, 0.045).setPosition(x, y0, z);
      cores.setMatrixAt(i, m4);
      m4.makeScale(0.22, len, 0.22).setPosition(x, y0, z);
      halos.setMatrixAt(i, m4);
    }
    halos.renderOrder = 2;
    for (const m of [cores, halos]) {
      scene.add(m);
      objs.push(m);
    }

    // Black mirror floor, breathing with a faint ripple.
    const refl: N = reflector({ resolutionScale: p.reflect ?? 0.5 });
    {
      const mat = new THREE.MeshBasicNodeMaterial();
      const wp: N = positionWorld;
      const rip: N = mx_fractal_noise_float(vec3(wp.x.mul(0.5), wp.z.mul(0.5), T.mul(0.2)), 2, 2, 0.5);
      refl.uvNode = refl.uvNode.add(vec2(rip.mul(0.0015), rip.mul(0.0015)));
      mat.colorNode = vec3(0.004, 0.004, 0.008).add(refl.rgb.mul(0.55));
      const m = new THREE.Mesh(new THREE.PlaneGeometry(140, 140), mat);
      m.rotation.x = -Math.PI / 2;
      scene.add(m);
      objs.push(m);
      refl.target.rotateX(-Math.PI / 2);
      scene.add(refl.target);
    }

    let u = 0;
    let wr = 100;
    const pos = new THREE.Vector3();
    const ahead = new THREE.Vector3();
    let lastKick = 0;

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        T.value = t * ctx.motion;
        u += dt * (0.012 + a.energy * 0.02) * (p.speed ?? 1) * ctx.motion;
        path(u, pos);
        path(u + 0.3, ahead);
        // A ring of light spreads from you on each kick (or beat).
        const hit = mu.bpm > 0 ? mu.beat < lastKick : a.kick > 0.85 && wr > 6;
        lastKick = mu.beat;
        if (hit && (a.kick > 0.4 || mu.section > 0.5)) {
          waveC.value.set(pos.x, pos.z);
          wr = 0;
        }
        wr += dt * (14 + a.energy * 10);
        waveR.value = wr;
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        camera.position.set(pos.x, pos.y + Math.sin(t * 0.5) * 0.08, pos.z);
        camera.lookAt(ahead.x, 1.1 + Math.sin(t * 0.13) * 0.5, ahead.z);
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
