import * as THREE from "three/webgpu";
import { abs, cameraPosition, clamp, exp, float, floor, fract, min, positionLocal, varying, hash, length, mix, mx_fractal_noise_float, atan, normalize, positionWorld, smoothstep, step, uniform, uv, vec2, vec3 } from "three/tsl";
import { BG, U, type Engine, type N } from "../core";

// ---------- Synthwave road ----------

/** Driving a neon road between wireframe hills toward a striped sun (or a moon). */
export const synthwave: Engine = {
  id: "synthwave",
  create(ctx, p) {
    const night = (p.night ?? 0) === 1;
    const scene = new THREE.Scene();
    scene.background = BG;
    const fogCol = night ? 0x070417 : 0x1a0624;
    scene.fog = new THREE.FogExp2(fogCol, night ? 0.016 : 0.012);
    const camera = new THREE.PerspectiveCamera(62, 1, 0.1, 400);
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const off = uniform(0); // distance travelled
    const wave = uniform(-100); // a pulse of light running down the grid
    const colA: N = uniform(ctx.colors[0].clone());
    const colB: N = uniform(ctx.colors[1].clone());
    const pink: N = vec3(1, 0.2, 0.7);
    let sunMesh: THREE.Mesh | null = null;

    // Sky: a gradient dome with stars, glowing at the horizon.
    {
      const mat = new THREE.MeshBasicNodeMaterial({ side: THREE.BackSide, fog: false });
      const d: N = normalize(positionWorld.sub(cameraPosition));
      const y: N = d.y;
      const top: N = night ? vec3(0.005, 0.005, 0.02) : vec3(0.02, 0.01, 0.06);
      const mid: N = night ? vec3(0.03, 0.02, 0.09) : vec3(0.18, 0.03, 0.22);
      const glow: N = night ? colB.mul(0.15) : mix(pink, vec3(1, 0.5, 0.2), 0.3).mul(0.5);
      const sky: N = mix(mix(glow, mid, smoothstep(0, 0.12, y)), top, smoothstep(0.1, 0.6, y));
      const cell: N = floor(vec2(atan(d.z, d.x).mul(260), y.mul(180)));
      const star: N = step(0.985, hash(cell.x.add(cell.y.mul(917)).add(4000))).mul(smoothstep(0.05, 0.3, y));
      mat.colorNode = sky.add(vec3(0.8, 0.8, 1).mul(star.mul(night ? 0.9 : 0.5)));
      const dome = new THREE.Mesh(new THREE.SphereGeometry(300, 48, 24), mat);
      dome.renderOrder = -1;
      scene.add(dome);
      objs.push(dome);
    }

    // The sun (or moon): a disc low on the horizon, striped across its lower half.
    {
      const mat = new THREE.MeshBasicNodeMaterial({ transparent: true, fog: false, depthWrite: false });
      const q: N = uv().sub(0.5).mul(2);
      const r: N = length(q);
      const disc: N = smoothstep(1, 0.97, r);
      const yy: N = q.y.mul(-1).add(1).mul(0.5); // 0 at top, 1 at bottom
      const gap: N = smoothstep(0.25, 0.75, yy).mul(0.6);
      const slits: N = step(gap, fract(yy.mul(14).sub(T.mul(0.25))));
      const body: N = night
        ? mix(vec3(0.75, 0.8, 0.95), vec3(0.45, 0.5, 0.7), yy).mul(0.45)
        : mix(vec3(1, 0.8, 0.25), mix(pink, colA, 0.3), smoothstep(0.1, 0.7, yy)).mul(0.75);
      const halo: N = exp(r.sub(1).max(0).mul(-3.5)).mul(0.35);
      mat.colorNode = body.mul(disc.mul(night ? 1 : slits)).add((night ? colB : pink).mul(halo));
      mat.opacityNode = clamp(disc.mul(night ? 1 : slits).add(halo), 0, 1);
      const sun = new THREE.Mesh(new THREE.PlaneGeometry(120, 120), mat);
      sun.position.set(0, night ? 40 : 30, -260);
      sun.renderOrder = 0;
      scene.add(sun);
      objs.push(sun);
      sunMesh = sun;
    }

    // Hills: a plane whose height comes from noise, flat near the road; it
    // scrolls by moving the noise, not the mesh.
    const W = 160;
    const L = 260;
    const hill = (x: N, z: N): N => {
      const n: N = mx_fractal_noise_float(vec3(x.mul(0.045), z.mul(0.045), 0), 4, 2, 0.5).mul(0.5).add(0.5);
      return smoothstep(4, 22, abs(x)).mul(n.mul(n).mul(p.hills ?? 26));
    };
    {
      const geo = new THREE.PlaneGeometry(W, L, 160, 220);
      geo.rotateX(-Math.PI / 2);
      geo.translate(0, 0, -L / 2 + 10);
      const mat = new THREE.MeshBasicNodeMaterial();
      const wz: N = positionLocal.z.sub(off);
      const h: N = hill(positionLocal.x, wz);
      mat.positionNode = vec3(positionLocal.x, h, positionLocal.z);
      const gx: N = varying(positionLocal.x);
      const gz: N = varying(wz);
      const gh: N = varying(h);
      const cx: N = fract(gx.div(3));
      const cz: N = fract(gz.div(3));
      const line: N = smoothstep(0.08, 0, min(cx, cx.oneMinus())).max(smoothstep(0.08, 0, min(cz, cz.oneMinus())));
      const runner: N = exp(abs(gz.add(wave)).mul(-0.25)).mul(1.4);
      const lc: N = mix(colA, mix(colB, pink, 0.3), smoothstep(0, 18, gh));
      mat.colorNode = vec3(0.012, 0.004, 0.03).add(lc.mul(line).mul(float(0.55).add(runner).add(U.bass.mul(0.35))));
      const m = new THREE.Mesh(geo, mat);
      scene.add(m);
      objs.push(m);
    }

    // The road: asphalt, neon edges, a dashed centre line, scrolling with the drive.
    {
      const mat = new THREE.MeshBasicNodeMaterial();
      const x: N = positionWorld.x;
      const z: N = positionWorld.z.sub(off);
      const edge: N = smoothstep(0.12, 0, abs(abs(x).sub(3.6)));
      const dash: N = smoothstep(0.1, 0, abs(x)).mul(step(0.5, fract(z.div(6))));
      const lanes: N = smoothstep(0.05, 0, abs(abs(x).sub(1.8))).mul(step(0.6, fract(z.div(4)))).mul(0.4);
      const sheen: N = mx_fractal_noise_float(vec3(x.mul(2), z.mul(0.5), 0), 2, 2, 0.5).mul(0.01);
      mat.colorNode = vec3(0.015, 0.012, 0.025)
        .add(sheen)
        .add(pink.mul(edge).mul(U.pulse.mul(0.4).add(0.9)))
        .add(vec3(1, 0.85, 0.5).mul(dash.add(lanes)).mul(0.8));
      const road = new THREE.Mesh(new THREE.PlaneGeometry(8, L), mat);
      road.rotation.x = -Math.PI / 2;
      road.position.set(0, 0.02, -L / 2 + 10);
      scene.add(road);
      objs.push(road);
    }

    // Light posts down both sides, a neon cap each, passing on the beat grid.
    const POSTS = 24;
    const SP = 14;
    const postMat = new THREE.MeshBasicMaterial({ color: 0x0a0812 });
    const capMat = new THREE.MeshBasicNodeMaterial();
    capMat.colorNode = mix(colB, pink, 0.4).mul(U.pulse.mul(0.6).add(0.8));
    const posts = new THREE.InstancedMesh(new THREE.BoxGeometry(0.15, 5, 0.15), postMat, POSTS * 2);
    const caps = new THREE.InstancedMesh(new THREE.BoxGeometry(1.4, 0.12, 0.25), capMat, POSTS * 2);
    for (const m of [posts, caps]) {
      m.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
      m.frustumCulled = false;
      scene.add(m);
      objs.push(m);
    }

    let dist = 0;
    let speed = 0;
    let lastBeat = 0;
    let waveZ = -100;
    const m4 = new THREE.Matrix4();

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        T.value = t * ctx.motion;
        const target = ((p.speed ?? 14) + a.energy * 16 + (mu.section > 0.7 ? 10 : 0)) * ctx.motion;
        speed += (target - speed) * Math.min(1, dt * 1.2);
        dist += speed * dt;
        off.value = dist;
        // A pulse of light runs away down the grid on each beat.
        const beat = mu.bpm > 0 ? mu.beat : 0;
        if (beat < lastBeat || (mu.bpm === 0 && a.kick > 0.85 && waveZ > 80)) waveZ = 0;
        lastBeat = beat;
        waveZ += dt * 60;
        // The grid is drawn in scrolled z (z - dist); place the band waveZ ahead of the camera.
        wave.value = waveZ + dist - 6;
        const P = POSTS * SP;
        for (let i = 0; i < POSTS; i++) {
          const zz = 10 - ((((i * SP - dist) % P) + P) % P);
          for (const side of [-1, 1]) {
            const k = i * 2 + (side > 0 ? 1 : 0);
            m4.makeTranslation(side * 5.2, 2.5, zz);
            posts.setMatrixAt(k, m4);
            m4.makeTranslation(side * 4.7, 5, zz);
            caps.setMatrixAt(k, m4);
          }
        }
        posts.instanceMatrix.needsUpdate = true;
        caps.instanceMatrix.needsUpdate = true;
        if (sunMesh) sunMesh.scale.setScalar(1 + a.bass * 0.04);
        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const sx = Math.sin(t * 0.21) * 1.1 * ctx.motion;
        camera.position.set(sx, 1.5 + Math.sin(t * 0.33) * 0.08, 6);
        camera.lookAt(sx * 0.3, 3.2, -60);
        camera.rotation.z += Math.sin(t * 0.21) * -0.02 * ctx.motion;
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
