import * as THREE from "three/webgpu";
import { cameraPosition, length, mx_fractal_noise_float, positionWorld, reflector, smoothstep, uniform, uv, vec2, vec3 } from "three/tsl";
import { BG, U, type Engine, type N } from "../core";

// ---------- Laser show ----------

/** Lasers through haze over a crowd: fans, a tunnel, crossfire and a sheet of light. */
export const lasers: Engine = {
  id: "lasers",
  create(ctx, p) {
    const scene = new THREE.Scene();
    scene.background = BG;
    scene.fog = new THREE.FogExp2(0x04050c, 0.02);
    const camera = new THREE.PerspectiveCamera(64, 1, 0.1, 200);
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const strobe = uniform(1);
    const green = new THREE.Color(0.1, 1, 0.25);
    const palette = [green, ctx.colors[0], ctx.colors[1], new THREE.Color(1, 0.1, 0.3), new THREE.Color(0.2, 0.4, 1)];

    // Beams: unit-length cylinders along +Y, scaled and aimed each frame.
    const MAX = 170;
    const beamGeo = new THREE.CylinderGeometry(1, 1, 1, 6, 1, true);
    beamGeo.translate(0, 0.5, 0);
    const beamMat = new THREE.MeshBasicNodeMaterial({
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
    });
    {
      // Haze: brighter where the drifting smoke is thicker; fades along the beam.
      const wp: N = positionWorld;
      const smoke: N = mx_fractal_noise_float(vec3(wp.x.mul(0.18), wp.y.mul(0.25), wp.z.mul(0.18).add(T.mul(0.15))), 3, 2, 0.5);
      const thick: N = smoothstep(-0.25, 0.45, smoke).mul(0.75).add(0.25);
      const along: N = uv().y;
      beamMat.colorNode = vec3(1, 1, 1).mul(thick).mul(strobe).mul(1.4);
      // Fade beams that pass close to the camera, or they fill the screen.
      const nearCam: N = smoothstep(1.5, 6, length(wp.sub(cameraPosition)));
      beamMat.opacityNode = along.oneMinus().mul(0.7).add(0.3).mul(nearCam);
    }
    const beams = new THREE.InstancedMesh(beamGeo, beamMat, MAX);
    beams.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    beams.instanceColor = new THREE.InstancedBufferAttribute(new Float32Array(MAX * 3), 3);
    beams.instanceColor.setUsage(THREE.DynamicDrawUsage);
    beams.frustumCulled = false;
    scene.add(beams);
    objs.push(beams);

    // Glossy black floor.
    const refl: N = reflector({ resolutionScale: p.reflect ?? 0.5 });
    {
      const floorMat = new THREE.MeshBasicNodeMaterial();
      const wp: N = positionWorld;
      const grain: N = mx_fractal_noise_float(vec3(wp.x.mul(2), wp.z.mul(2), 0), 2, 2, 0.5);
      refl.uvNode = refl.uvNode.add(vec2(grain.mul(0.004), grain.mul(0.004)));
      floorMat.colorNode = vec3(0.008, 0.008, 0.012).add(refl.rgb.mul(0.3));
      const floorMesh = new THREE.Mesh(new THREE.PlaneGeometry(80, 80), floorMat);
      floorMesh.rotation.x = -Math.PI / 2;
      floorMesh.position.z = -15;
      scene.add(floorMesh);
      objs.push(floorMesh);
      refl.target.rotateX(-Math.PI / 2);
      refl.target.position.z = -15;
      scene.add(refl.target);
    }

    // Stage: a dark truss with the emitters on it, and a back wall.
    const EMIT = 10;
    const emitters: THREE.Vector3[] = [];
    {
      const steel = new THREE.MeshBasicMaterial({ color: 0x0b0c12 });
      const truss = new THREE.Mesh(new THREE.BoxGeometry(26, 0.35, 0.35), steel);
      truss.position.set(0, 6.2, -22);
      scene.add(truss);
      objs.push(truss);
      const headMat = new THREE.MeshBasicNodeMaterial();
      headMat.colorNode = vec3(0.05, 0.06, 0.08).add(vec3(0.3, 1, 0.4).mul(U.pulse.mul(0.4)));
      for (let i = 0; i < EMIT; i++) {
        const x = -11.25 + i * 2.5;
        emitters.push(new THREE.Vector3(x, 5.9, -21.8));
        const head = new THREE.Mesh(new THREE.BoxGeometry(0.5, 0.35, 0.5), headMat);
        head.position.set(x, 5.9, -21.8);
        scene.add(head);
        objs.push(head);
      }
      const wall = new THREE.Mesh(new THREE.PlaneGeometry(60, 20), new THREE.MeshBasicMaterial({ color: 0x030308 }));
      wall.position.set(0, 8, -26);
      scene.add(wall);
      objs.push(wall);
    }

    // The crowd: dark silhouettes that bob on the beat.
    const PEOPLE = p.crowd ?? 260;
    const crowdMat = new THREE.MeshBasicMaterial({ color: 0x020203 });
    const bodyGeo = new THREE.CapsuleGeometry(0.24, 0.55, 4, 8);
    const headGeo = new THREE.SphereGeometry(0.15, 10, 8);
    const bodies = new THREE.InstancedMesh(bodyGeo, crowdMat, PEOPLE);
    const heads = new THREE.InstancedMesh(headGeo, crowdMat, PEOPLE);
    for (const m of [bodies, heads]) {
      m.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
      scene.add(m);
      objs.push(m);
    }
    const crowd = Array.from({ length: PEOPLE }, () => ({
      x: (Math.random() - 0.5) * 22,
      z: -1 - Math.random() * 16,
      h: 0.9 + Math.random() * 0.25,
      ph: Math.random(),
      amt: 0.04 + Math.random() * 0.08,
    }));

    // ----- Patterns -----
    const m4 = new THREE.Matrix4();
    const q = new THREE.Quaternion();
    const up = new THREE.Vector3(0, 1, 0);
    const dir = new THREE.Vector3();
    const sc = new THREE.Vector3();
    const col = new THREE.Color();
    let n = 0;
    const beam = (from: THREE.Vector3, d: THREE.Vector3, c: THREE.Color, width = 0.018, len = 70) => {
      if (n >= MAX) return;
      d.normalize();
      // Stop at the floor.
      if (d.y < -0.001) len = Math.min(len, from.y / -d.y);
      q.setFromUnitVectors(up, d);
      sc.set(width, len, width);
      m4.compose(from, q, sc);
      beams.setMatrixAt(n, m4);
      beams.setColorAt(n, c);
      n++;
    };
    const centre = new THREE.Vector3(0, 5.9, -21.8);
    let pattern = 0;
    let bars = 0;
    let lastBar = 0;
    let since = 0;
    let lastSection = 0.5;
    let hue = 0;

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        T.value = t * ctx.motion;
        since += dt;
        // New pattern every 8 bars (or 12 s without a beat grid); drops go big.
        if (mu.bar < lastBar) bars++;
        lastBar = mu.bar;
        const drop = mu.section > 0.7 && lastSection <= 0.7;
        lastSection = mu.section;
        if (drop) {
          pattern = Math.random() < 0.5 ? 1 : 3;
          bars = 0;
          since = 0;
          hue++;
        } else if ((mu.bpm > 0 && bars >= 8) || (mu.bpm === 0 && since > 12)) {
          pattern = (pattern + 1 + Math.floor(Math.random() * 3)) % 4;
          bars = 0;
          since = 0;
          hue++;
        }
        // Kicks strobe in loud parts; otherwise steady.
        strobe.value = mu.section > 0.6 ? 0.35 + a.kick * 0.9 + mu.pulse * 0.3 : 0.75 + mu.pulse * 0.35;

        n = 0;
        const s = t * ctx.motion;
        const c1 = palette[hue % palette.length];
        const c2 = palette[(hue + 2) % palette.length];
        if (pattern === 0) {
          // Fans from every emitter, sweeping over the crowd.
          for (let e = 0; e < EMIT; e++) {
            const base = Math.sin(s * 0.6 + e * 0.5) * 0.5;
            for (let b = 0; b < 12; b++) {
              const ang = base + (b / 11 - 0.5) * 1.1;
              dir.set(Math.sin(ang), -0.1 - Math.sin(s * 0.4 + e) * 0.05, Math.cos(ang));
              beam(emitters[e], dir, e % 2 ? c1 : c2);
            }
          }
        } else if (pattern === 1) {
          // Tunnel: a rotating cone of beams from the centre, around the camera.
          const N_ = 48;
          for (let b = 0; b < N_; b++) {
            const ang = (b / N_) * Math.PI * 2 + s * 0.5;
            const r = 2.2 + Math.sin(s * 0.8) * 0.6 + mu.pulse * 0.5;
            const target = new THREE.Vector3(Math.cos(ang) * r, 1.8 + Math.sin(ang) * r, 8);
            beam(centre, dir.copy(target).sub(centre), b % 2 ? c1 : c2, 0.022);
          }
        } else if (pattern === 2) {
          // Crossfire: the outer emitters scan across each other.
          for (let e = 0; e < EMIT; e++) {
            const side = e < EMIT / 2 ? 1 : -1;
            for (let b = 0; b < 6; b++) {
              const scan = Math.sin(s * 1.3 + b * 0.6 + e) * 0.35;
              dir.set(side * (0.6 + b * 0.12), -0.12 + scan * 0.4, 0.9);
              beam(emitters[e], dir, side > 0 ? c1 : c2, 0.016);
            }
          }
        } else {
          // Sheet: a flat, rippling layer of light just over the crowd.
          const N_ = 90;
          for (let b = 0; b < N_; b++) {
            const ang = (b / (N_ - 1) - 0.5) * 2.1;
            const ripple = Math.sin(ang * 4 + s * 2) * 0.012 + Math.sin(s * 0.7) * 0.01;
            // Level with the heads at the back: it ends before reaching the floor.
            dir.set(Math.sin(ang), -0.1 + ripple, Math.cos(ang));
            col.copy(c1).lerp(c2, b / N_);
            beam(centre, dir, col, 0.014, 30);
          }
        }
        beams.count = n;
        beams.instanceMatrix.needsUpdate = true;
        if (beams.instanceColor) beams.instanceColor.needsUpdate = true;

        // Crowd bobbing on the beat; more at drops.
        const bounce = mu.bpm > 0 ? Math.pow(Math.sin(mu.beat * Math.PI), 2) : a.kick;
        crowd.forEach((c, i) => {
          const y = c.h + bounce * c.amt * (1 + mu.section) + Math.sin(t * 2 + c.ph * 6) * 0.01;
          m4.makeTranslation(c.x, y, c.z);
          bodies.setMatrixAt(i, m4);
          m4.makeTranslation(c.x, y + 0.62, c.z);
          heads.setMatrixAt(i, m4);
        });
        bodies.instanceMatrix.needsUpdate = true;
        heads.instanceMatrix.needsUpdate = true;

        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const sx = Math.sin(t * 0.11) * 1.5 * ctx.motion;
        // From the back of the crowd, a little above the heads.
        camera.position.set(sx, 2.9 + bounce * 0.03, 6);
        camera.lookAt(sx * 0.3, 3.2, -20);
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
