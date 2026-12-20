import * as THREE from "three/webgpu";
import { abs, exp, floor, fract, length, mix, mx_fractal_noise_float, normalView, positionViewDirection, pow, uniformArray, positionWorld, reflector, smoothstep, step, uniform, uv, vec2, vec3 } from "three/tsl";
import { BG, U, band, type Engine, type N } from "../core";

// ---------- Moving heads ----------

/** A stage of moving spotlights sweeping through haze, with an LED wall behind. */
export const movingHeads: Engine = {
  id: "heads",
  create(ctx, p) {
    const scene = new THREE.Scene();
    scene.background = BG;
    scene.fog = new THREE.FogExp2(0x04050c, 0.022);
    const camera = new THREE.PerspectiveCamera(55, 1, 0.1, 200);
    const objs: THREE.Object3D[] = [];
    const T = uniform(0);
    const HEADS = 12;
    const TRUSS_Y = 7.5;
    const STAGE_Z = -10;

    // Where each spot lands on the floor (x, z, level) and its colour; the
    // floor and stage shade themselves from these, so 12 lights cost little.
    const hits = Array.from({ length: HEADS }, () => new THREE.Vector4(0, 0, 0, 0));
    const cols = Array.from({ length: HEADS }, () => new THREE.Vector4(1, 1, 1, 1));
    const HIT: N = uniformArray(hits, "vec4");
    const COL: N = uniformArray(cols, "vec4");
    const spots = (wp: N, sharp: number): N => {
      let sum: N = vec3(0, 0, 0);
      for (let i = 0; i < HEADS; i++) {
        const h: N = HIT.element(i);
        const d: N = length(wp.xz.sub(vec2(h.x, h.y)));
        // A hard-edged disc with a soft halo, like a real gobo spot.
        const disc: N = smoothstep(sharp, sharp * 0.7, d).add(exp(d.mul(-0.9)).mul(0.15));
        sum = sum.add(COL.element(i).xyz.mul(disc.mul(h.z)));
      }
      return sum;
    };

    // Floor: dark gloss with the spots on it.
    const refl: N = reflector({ resolutionScale: p.reflect ?? 0.4 });
    {
      const mat = new THREE.MeshBasicNodeMaterial();
      const wp: N = positionWorld;
      const grain: N = mx_fractal_noise_float(vec3(wp.x.mul(1.5), wp.z.mul(1.5), 0), 2, 2, 0.5);
      refl.uvNode = refl.uvNode.add(vec2(grain.mul(0.006), grain.mul(0.006)));
      mat.colorNode = vec3(0.01, 0.01, 0.014)
        .add(spots(wp, 1.1).mul(0.32))
        .add(refl.rgb.mul(0.16));
      const m = new THREE.Mesh(new THREE.PlaneGeometry(80, 60), mat);
      m.rotation.x = -Math.PI / 2;
      m.position.z = -8;
      scene.add(m);
      objs.push(m);
      refl.target.rotateX(-Math.PI / 2);
      refl.target.position.z = -8;
      scene.add(refl.target);
    }

    // LED wall: a grid of pixels showing a spectrum over a slow colour wash.
    {
      const W = 22;
      const H = 8;
      const mat = new THREE.MeshBasicNodeMaterial();
      const cA: N = uniform(ctx.colors[0].clone());
      const cB: N = uniform(ctx.colors[1].clone());
      const px: N = uv().mul(vec2(96, 36));
      const cell: N = fract(px);
      const led: N = smoothstep(0.5, 0.3, length(cell.sub(0.5)));
      const col: N = floor(px.x);
      const row: N = floor(px.y).div(36);
      // Spectrum mirrored about the centre.
      const bi: N = floor(abs(col.sub(48)).div(48).mul(31));
      const level: N = band(bi).mul(1.1);
      const bar: N = step(row, level);
      const wash: N = mix(cA, cB, fract(col.div(96).add(row.mul(0.3)).add(T.mul(0.05))).sub(0.5).abs().mul(2));
      const scan: N = smoothstep(0.92, 1, fract(row.sub(T.mul(0.4)))).mul(0.4);
      mat.colorNode = wash.mul(bar.mul(0.3).add(0.03).add(scan.mul(0.5))).mul(led).mul(U.pulse.mul(0.3).add(0.7));
      const wall = new THREE.Mesh(new THREE.PlaneGeometry(W, H), mat);
      wall.position.set(0, H / 2 + 1.2, STAGE_Z - 4);
      scene.add(wall);
      objs.push(wall);
    }

    // Stage deck and truss.
    {
      const steel = new THREE.MeshBasicMaterial({ color: 0x0c0d14 });
      const deckMat = new THREE.MeshBasicNodeMaterial();
      deckMat.colorNode = vec3(0.012, 0.012, 0.018).add(spots(positionWorld, 1.1).mul(0.25));
      const deck = new THREE.Mesh(new THREE.BoxGeometry(24, 1.2, 8), deckMat);
      deck.position.set(0, 0.6, STAGE_Z - 1);
      scene.add(deck);
      objs.push(deck);
      for (const y of [TRUSS_Y + 0.35, TRUSS_Y + 0.85]) {
        const bar = new THREE.Mesh(new THREE.BoxGeometry(26, 0.12, 0.12), steel);
        bar.position.set(0, y, STAGE_Z);
        scene.add(bar);
        objs.push(bar);
      }
      for (const x of [-12.5, 12.5]) {
        const leg = new THREE.Mesh(new THREE.BoxGeometry(0.4, TRUSS_Y + 1, 0.4), steel);
        leg.position.set(x, (TRUSS_Y + 1) / 2, STAGE_Z);
        scene.add(leg);
        objs.push(leg);
      }
    }

    // Fixtures: a yoke, a head, a lens, and a cone of light through haze.
    const BEAM_LEN = 22;
    const coneGeo = new THREE.CylinderGeometry(0.18, 1.6, BEAM_LEN, 24, 1, true);
    coneGeo.translate(0, -BEAM_LEN / 2, 0); // tip at the origin, pointing down -Y
    const coneMat = new THREE.MeshBasicNodeMaterial({
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
      side: THREE.DoubleSide,
    });
    {
      const wp: N = positionWorld;
      // Brighter through the middle of the cone, soft at its edges.
      const core: N = pow(abs(normalView.dot(positionViewDirection)), 1.6);
      const along: N = uv().y; // 1 at the lens, 0 at the far end
      const smoke: N = mx_fractal_noise_float(vec3(wp.x.mul(0.3), wp.y.mul(0.4).sub(T.mul(0.1)), wp.z.mul(0.3)), 3, 2, 0.5);
      const haze: N = smoothstep(-0.3, 0.5, smoke).mul(0.7).add(0.3);
      coneMat.colorNode = vec3(1, 1, 1).mul(haze);
      coneMat.opacityNode = core.mul(along.mul(0.75).add(0.08)).mul(p.haze ?? 0.5);
    }
    const cones = new THREE.InstancedMesh(coneGeo, coneMat, HEADS);
    cones.instanceColor = new THREE.InstancedBufferAttribute(new Float32Array(HEADS * 3), 3);
    const lensMat = new THREE.MeshBasicMaterial({ color: 0xffffff });
    const lenses = new THREE.InstancedMesh(new THREE.CircleGeometry(0.2, 20), lensMat, HEADS);
    lenses.instanceColor = new THREE.InstancedBufferAttribute(new Float32Array(HEADS * 3), 3);
    const headGeo = new THREE.CylinderGeometry(0.26, 0.32, 0.7, 16);
    headGeo.rotateX(Math.PI / 2);
    headGeo.translate(0, 0, -0.2);
    const bodyMat = new THREE.MeshBasicMaterial({ color: 0x15161e });
    const bodies = new THREE.InstancedMesh(headGeo, bodyMat, HEADS);
    const yokes = new THREE.InstancedMesh(new THREE.BoxGeometry(0.75, 0.5, 0.18), bodyMat, HEADS);
    for (const m of [cones, lenses, bodies, yokes]) {
      m.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
      m.frustumCulled = false;
      scene.add(m);
      objs.push(m);
    }
    cones.renderOrder = 3;

    const base = Array.from({ length: HEADS }, (_, i) => new THREE.Vector3(-11 + (i * 22) / (HEADS - 1), TRUSS_Y, STAGE_Z));
    const palette = [ctx.colors[0], ctx.colors[1], new THREE.Color(1, 0.15, 0.5), new THREE.Color(0.3, 0.4, 1), new THREE.Color(1, 0.6, 0.2), new THREE.Color(1, 1, 1)];
    const m4 = new THREE.Matrix4();
    const q = new THREE.Quaternion();
    const down = new THREE.Vector3(0, -1, 0);
    const fwd = new THREE.Vector3(0, 0, 1);
    const dir = new THREE.Vector3();
    const one = new THREE.Vector3(1, 1, 1);
    const tmp = new THREE.Vector3();
    const col = new THREE.Color();
    // Each head eases toward its target aim, like real motors.
    const aim = base.map(() => new THREE.Vector2(0, 0.5)); // pan, tilt (radians)
    let pattern = 0;
    let bars = 0;
    let lastBar = 0;
    let since = 0;
    let lastSection = 0.5;
    let hue = 0;
    let lastBeat = 0;
    let flip = 1;

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        T.value = t * ctx.motion;
        since += dt;
        if (mu.bar < lastBar) bars++;
        lastBar = mu.bar;
        const drop = mu.section > 0.7 && lastSection <= 0.7;
        lastSection = mu.section;
        if (drop || (mu.bpm > 0 && bars >= 8) || (mu.bpm === 0 && since > 10)) {
          pattern = drop ? 3 : (pattern + 1 + Math.floor(Math.random() * 3)) % 5;
          bars = 0;
          since = 0;
          hue++;
        }
        const beat = mu.bpm > 0 ? mu.beat : 0;
        if (beat < lastBeat) flip = -flip;
        lastBeat = beat;

        const s = t * ctx.motion;
        const loud = mu.section > 0.6;
        for (let i = 0; i < HEADS; i++) {
          const f = i / (HEADS - 1) - 0.5; // -0.5..0.5 along the truss
          let pan = 0;
          let tilt = 0.5;
          if (pattern === 0) {
            // Wave: a sweep that rolls along the truss.
            pan = Math.sin(s * 0.8 - i * 0.45) * 0.6;
            tilt = 0.55 + Math.sin(s * 0.6 - i * 0.3) * 0.25;
          } else if (pattern === 1) {
            // Fan: open and close on the beat.
            pan = f * (0.4 + (flip > 0 ? 1.1 : 0.2));
            tilt = 0.6;
          } else if (pattern === 2) {
            // Crossing: the two halves swing across each other.
            pan = (i % 2 ? 1 : -1) * Math.sin(s * 0.7) * 0.7;
            tilt = 0.45 + Math.cos(s * 0.5 + i) * 0.15;
          } else if (pattern === 3) {
            // Into the crowd: all heads lean out over the audience, circling.
            pan = f * 0.6 + Math.sin(s * 1.2 + i * 0.5) * 0.25;
            tilt = 0.95 + Math.cos(s * 1.2 + i * 0.5) * 0.2;
          } else {
            // Ballyhoo: each head circles on its own.
            pan = Math.sin(s * 0.9 + i * 1.7) * 0.7;
            tilt = 0.6 + Math.cos(s * 1.1 + i * 2.3) * 0.35;
          }
          const k = Math.min(1, dt * (loud ? 5 : 2.5));
          aim[i].x += (pan - aim[i].x) * k;
          aim[i].y += (tilt - aim[i].y) * k;

          // Direction: straight down, tilted towards the audience (+z), panned sideways.
          dir.set(Math.sin(aim[i].x) * Math.sin(aim[i].y), -Math.cos(aim[i].y), Math.cos(aim[i].x) * Math.sin(aim[i].y)).normalize();
          q.setFromUnitVectors(down, dir);
          m4.compose(base[i], q, one);
          cones.setMatrixAt(i, m4);
          // The head body looks along the beam; the yoke only pans.
          q.setFromUnitVectors(fwd, dir);
          m4.compose(base[i], q, one);
          bodies.setMatrixAt(i, m4);
          tmp.copy(dir).multiplyScalar(0.16).add(base[i]);
          m4.compose(tmp, q, one);
          lenses.setMatrixAt(i, m4);
          q.setFromAxisAngle(up3, aim[i].x);
          tmp.set(base[i].x, base[i].y + 0.15, base[i].z);
          m4.compose(tmp, q, one);
          yokes.setMatrixAt(i, m4);

          // Colour: two colours alternating, or all one in loud parts; strobe on kicks.
          const c = palette[(hue + (loud ? 0 : i % 2) * 2) % palette.length];
          const level = loud ? 0.35 + a.kick * 0.9 + mu.pulse * 0.2 : 0.75 + mu.pulse * 0.25;
          col.copy(c).multiplyScalar(level);
          cones.setColorAt(i, col);
          lenses.setColorAt(i, col.clone().multiplyScalar(1.4));
          // Where it lands on the floor (y = 0), for the spots.
          const tHit = dir.y < -0.05 ? base[i].y / -dir.y : 0;
          hits[i].set(base[i].x + dir.x * tHit, base[i].z + dir.z * tHit, tHit > 0 ? level : 0, 0);
          cols[i].set(c.r, c.g, c.b, 1);
        }
        for (const m of [cones, lenses, bodies, yokes]) m.instanceMatrix.needsUpdate = true;
        if (cones.instanceColor) cones.instanceColor.needsUpdate = true;
        if (lenses.instanceColor) lenses.instanceColor.needsUpdate = true;

        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const sx = Math.sin(t * 0.07) * 4 * ctx.motion;
        camera.position.set(sx, 2.4, 9 + Math.sin(t * 0.05) * 1.5);
        camera.lookAt(sx * 0.2, 4.2, STAGE_Z);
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
const up3 = new THREE.Vector3(0, 1, 0);
