// Stage scenes: lit 3D sets in the spirit of Trippin's Unity shows (written
// for JukeBox, no Trippin code). Neon light is faked in the materials: every
// surface knows how far it is from the nearest portal and takes that
// portal's colour, so dozens of "lights" cost nothing, and the wet floor is a
// real reflection.
import * as THREE from "three/webgpu";
import {
  abs,
  cameraPosition,
  clamp,
  exp,
  float,
  floor,
  fract,
  min,
  positionLocal,
  varying,
  hash,
  instancedBufferAttribute,
  length,
  max,
  mix,
  mx_fractal_noise_float,
  normalView,
  normalWorld,
  positionViewDirection,
  pow,
  atan,
  reflect,
  normalize,
  uniformArray,
  positionWorld,
  reflector,
  select,
  smoothstep,
  step,
  uniform,
  uv,
  vec2,
  vec3,
} from "three/tsl";
import { BG, U, band, type Engine, type N } from "./core";

/** The half circle on top of an arch. */
class Arc extends THREE.Curve<THREE.Vector3> {
  constructor(
    private r: number,
    private y0: number,
  ) {
    super();
  }
  getPoint(t: number, out = new THREE.Vector3()) {
    return out.set(-Math.cos(t * Math.PI) * this.r, this.y0 + Math.sin(t * Math.PI) * this.r, 0);
  }
}

/** Arch outline in the portal's plane: verticals up to `spring`, then a half circle. */
function archCurve(halfW: number, spring: number, rect: boolean) {
  const path = new THREE.CurvePath<THREE.Vector3>();
  const v = (x: number, y: number) => new THREE.Vector3(x, y, 0);
  if (rect) {
    // A rectangle with rounded top corners.
    const top = spring + halfW * 0.75;
    const r = 0.6;
    path.add(new THREE.LineCurve3(v(-halfW, 0), v(-halfW, top - r)));
    path.add(new THREE.QuadraticBezierCurve3(v(-halfW, top - r), v(-halfW, top), v(-halfW + r, top)));
    path.add(new THREE.LineCurve3(v(-halfW + r, top), v(halfW - r, top)));
    path.add(new THREE.QuadraticBezierCurve3(v(halfW - r, top), v(halfW, top), v(halfW, top - r)));
    path.add(new THREE.LineCurve3(v(halfW, top - r), v(halfW, 0)));
  } else {
    path.add(new THREE.LineCurve3(v(-halfW, 0), v(-halfW, spring)));
    path.add(new Arc(halfW, spring));
    path.add(new THREE.LineCurve3(v(halfW, spring), v(halfW, 0)));
  }
  return path;
}

/** Travelling through a steel hall of neon portals over wet concrete. */
export const neonHall: Engine = {
  id: "neonhall",
  create(ctx, p) {
    const scene = new THREE.Scene();
    scene.background = BG;
    scene.fog = new THREE.FogExp2(0x05060f, 0.028);
    const camera = new THREE.PerspectiveCamera(62, 1, 0.1, 200);
    const objs: THREE.Object3D[] = [];
    const extra: (() => void)[] = [];

    const GAP = p.gap ?? 5;
    const HALF = 3; // half width of the hall
    const SPRING = 2.1; // where the arch starts to curve
    const rect = (p.shape ?? 0) === 1;
    const T = uniform(0);
    const wave = uniform(0); // a bright band that runs down the hall on each beat
    const colA: N = uniform(ctx.colors[0].clone());
    const colB: N = uniform(ctx.colors[1].clone());
    const pink: N = vec3(1, 0.17, 0.75);

    // ----- Light from the portals, as a function of world position -----
    // Portal k sits at z = k * GAP. Its colour comes from a hash of k, so
    // tubes, walls, floor and haze all agree without sharing any data.
    const portalIndex = (z: N): N => floor(z.div(GAP).add(0.5));
    const violet: N = vec3(0.45, 0.2, 1);
    const portalColour = (k: N): N => {
      // The album's two colours plus neon pink and violet, so the hall never
      // goes one colour even when the cover is.
      // In a fixed order (A, pink, B, violet), so neighbours always differ.
      const i: N = floor(fract(k.div(4)).mul(4).add(0.5));
      return select(i.lessThan(0.5), colA, select(i.lessThan(1.5), pink, select(i.lessThan(2.5), colB, violet)));
    };
    // How lit a portal is: the travelling wave, the beat, a flicker on the treble.
    const portalLevel = (k: N): N => {
      const kz: N = k.mul(GAP);
      const band: N = exp(abs(kz.sub(wave)).div(GAP * 1.4).negate());
      const flick: N = step(0.93, hash(k.add(floor(T.mul(12))))).mul(U.high).mul(0.6);
      return float(0.55).add(band.mul(1.3)).add(U.pulse.mul(0.25)).add(flick);
    };
    /** Coloured light falling on a point from the nearest two portals. */
    const neonLight = (wp: N): N => {
      const k0: N = portalIndex(wp.z);
      const near = (k: N): N => {
        const d: N = abs(wp.z.sub(k.mul(GAP)));
        return portalColour(k).mul(portalLevel(k)).mul(exp(d.mul(0.9).negate()));
      };
      return near(k0).add(near(k0.add(1)).mul(0.6)).add(near(k0.sub(1)).mul(0.6));
    };

    // ----- Portals: neon tube, steel frame behind it, haze card in front -----
    const COUNT = p.count ?? 18;
    const curve = archCurve(HALF - 0.15, SPRING, rect);
    const neonGeo = new THREE.TubeGeometry(curve, 160, 0.055, 10, false);
    const steelGeo = new THREE.TubeGeometry(archCurve(HALF - 0.05, SPRING, rect), 120, 0.17, 8, false);
    const innerGeo = new THREE.TubeGeometry(archCurve(HALF - 0.45, SPRING - 0.1, rect), 140, 0.025, 8, false);

    const neonMat = new THREE.MeshBasicNodeMaterial();
    {
      const k: N = portalIndex(positionWorld.z);
      neonMat.colorNode = portalColour(k).mul(portalLevel(k)).mul(1.15);
    }
    const innerMat = new THREE.MeshBasicNodeMaterial();
    {
      const k: N = portalIndex(positionWorld.z);
      // The thin inner tube takes the next colour along, and pulses harder.
      innerMat.colorNode = portalColour(k.add(1)).mul(portalLevel(k).mul(0.6).add(U.pulse.mul(0.9)));
    }
    const steelMat = new THREE.MeshBasicNodeMaterial();
    {
      // Brushed steel: dark, catching its own portal's light on the side
      // facing it, with a sheen along the tube.
      const facing: N = clamp(normalWorld.z.mul(-1).add(0.35), 0, 1);
      const sheen: N = smoothstep(0.6, 1, normalWorld.y.add(normalWorld.x.abs()).mul(0.7));
      steelMat.colorNode = vec3(0.02, 0.021, 0.025).add(neonLight(positionWorld).mul(facing.mul(0.16).add(sheen.mul(0.1))));
    }
    const neon = new THREE.InstancedMesh(neonGeo, neonMat, COUNT);
    const inner = new THREE.InstancedMesh(innerGeo, innerMat, COUNT);
    const steel = new THREE.InstancedMesh(steelGeo, steelMat, COUNT);
    for (const m of [neon, inner, steel]) {
      m.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
      m.frustumCulled = false;
      scene.add(m);
      objs.push(m);
    }

    // Haze: a soft glow around each arch, as if the air caught the light.
    const hazeGeo = new THREE.PlaneGeometry(HALF * 2 + 3, SPRING + HALF + 2.5);
    hazeGeo.translate(0, (SPRING + HALF + 2.5) / 2 - 0.6, 0);
    const hazeMat = new THREE.MeshBasicNodeMaterial({
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
      side: THREE.DoubleSide,
    });
    {
      const w = HALF * 2 + 3;
      const h = SPRING + HALF + 2.5;
      const x: N = uv().x.sub(0.5).mul(w);
      const y: N = uv().y.mul(h).sub(0.6);
      const r = HALF - 0.15;
      const dArch: N = rect
        ? max(abs(x).sub(r), y.sub(SPRING + r * 0.75)).abs()
        : select(y.lessThan(SPRING), abs(abs(x).sub(r)), abs(length(vec2(x, y.sub(SPRING))).sub(r)));
      const k: N = portalIndex(positionWorld.z);
      const glow: N = exp(dArch.mul(1.6).negate()).mul(0.16).add(exp(dArch.mul(5).negate()).mul(0.12));
      hazeMat.colorNode = portalColour(k).mul(portalLevel(k));
      hazeMat.opacityNode = glow.mul(p.haze ?? 1);
    }
    const haze = new THREE.InstancedMesh(hazeGeo, hazeMat, COUNT);
    haze.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    haze.frustumCulled = false;
    haze.renderOrder = 2;
    scene.add(haze);
    objs.push(haze);

    // ----- The hall: steel panels, ribs between portals, strip lights -----
    const LEN = 140;
    const hall = new THREE.Group();
    const wallMat = new THREE.MeshBasicNodeMaterial({ side: THREE.DoubleSide });
    {
      const wp: N = positionWorld;
      const along: N = wp.z;
      const up: N = wp.y.add(abs(wp.x).mul(0.5));
      // Panel seams: thin dark lines where fract wraps.
      const seamZ: N = smoothstep(0.46, 0.5, abs(fract(along.div(GAP / 3)).sub(0.5)));
      const seamY: N = smoothstep(0.46, 0.5, abs(fract(up.div(1.3)).sub(0.5)));
      const brushed: N = mx_fractal_noise_float(vec3(along.mul(0.4), up.mul(12), 0), 2, 2, 0.5).mul(0.012);
      const base: N = vec3(0.022, 0.024, 0.03).add(brushed).mul(seamZ.max(seamY).mul(-0.6).add(1));
      // Strip lights along the bottom of each wall: dashes that chase.
      const strip: N = smoothstep(0.08, 0, abs(wp.y.sub(0.35))).mul(step(0.45, fract(along.mul(0.8).add(T.mul(3)))));
      wallMat.colorNode = base
        .add(neonLight(wp).mul(0.07))
        .add(mix(colA, colB, 0.5).mul(strip).mul(U.energy.mul(0.8).add(0.4)));
    }
    // Walls up to the spring line, and a curved (or flat) ceiling.
    for (const side of [-1, 1]) {
      const g = new THREE.PlaneGeometry(LEN, SPRING + (rect ? HALF * 0.75 : 0) + 0.2);
      const m = new THREE.Mesh(g, wallMat);
      m.rotation.y = (side * Math.PI) / 2;
      m.position.set(side * (HALF + 0.2), (SPRING + (rect ? HALF * 0.75 : 0)) / 2, 0);
      hall.add(m);
    }
    if (rect) {
      const g = new THREE.PlaneGeometry(HALF * 2 + 0.4, LEN);
      const m = new THREE.Mesh(g, wallMat);
      m.rotation.x = Math.PI / 2;
      m.position.y = SPRING + HALF * 0.75 + 0.15;
      hall.add(m);
    } else {
      const g = new THREE.CylinderGeometry(HALF + 0.2, HALF + 0.2, LEN, 40, 1, true, -Math.PI / 2, Math.PI);
      const m = new THREE.Mesh(g, wallMat);
      m.rotation.x = Math.PI / 2;
      m.position.y = SPRING;
      hall.add(m);
    }
    scene.add(hall);
    objs.push(hall);

    // ----- Wet concrete floor: puddles mirror sharply, concrete blurs -----
    const floorMat = new THREE.MeshBasicNodeMaterial();
    const refl: N = reflector({ resolutionScale: p.reflect ?? 0.5 });
    {
      const wp: N = positionWorld;
      const n: N = mx_fractal_noise_float(vec3(wp.x.mul(0.35), wp.z.mul(0.35), 0), 3, 2, 0.5);
      const puddle: N = smoothstep(0.02, 0.12, n);
      const grit: N = mx_fractal_noise_float(vec3(wp.x.mul(4), wp.z.mul(4), 1), 2, 2, 0.5);
      // Rough concrete smears the reflection; puddles keep it nearly sharp.
      const smear: N = mix(float(0.012), float(0.002), puddle);
      refl.uvNode = refl.uvNode.add(vec2(grit.mul(smear), grit.mul(smear).mul(0.5)));
      const concrete: N = vec3(0.03, 0.031, 0.034).add(grit.mul(0.01));
      const reflAmt: N = mix(float(0.12), float(0.7), puddle);
      floorMat.colorNode = concrete.add(neonLight(wp).mul(mix(float(0.12), float(0.04), puddle))).add(refl.rgb.mul(reflAmt));
    }
    const floorGeo = new THREE.PlaneGeometry(HALF * 2 + 0.4, LEN);
    const floorMesh = new THREE.Mesh(floorGeo, floorMat);
    floorMesh.rotation.x = -Math.PI / 2;
    scene.add(floorMesh);
    objs.push(floorMesh);
    refl.target.rotateX(-Math.PI / 2);
    scene.add(refl.target);

    // ----- Motion -----
    const m4 = new THREE.Matrix4();
    let camZ = 0;
    let speed = 0;
    let lastBeat = 0;
    let waveZ = 0;

    return {
      scene,
      camera,
      update(t, dt, a, mu) {
        T.value = t * ctx.motion;
        // Speed follows energy; drops surge.
        const target = ((p.speed ?? 4) + a.energy * 7 + (mu.section > 0.7 ? 6 : 0)) * ctx.motion;
        speed += (target - speed) * Math.min(1, dt * 1.5);
        camZ -= speed * dt;

        // Each beat (or kick, without a beat grid) sends a band of light down the hall.
        const beat = mu.bpm > 0 ? mu.beat : a.kick > 0.8 ? 0 : 1;
        if (beat < lastBeat) waveZ = camZ - 2;
        lastBeat = beat;
        waveZ -= (18 + speed) * dt;
        wave.value = waveZ;

        // Portals from just behind the camera to far ahead, on their fixed grid.
        const first = Math.floor(camZ / GAP) + 1;
        for (let i = 0; i < COUNT; i++) {
          const z = (first - i) * GAP;
          m4.makeTranslation(0, 0, z);
          neon.setMatrixAt(i, m4);
          inner.setMatrixAt(i, m4);
          haze.setMatrixAt(i, m4);
          m4.makeTranslation(0, 0, z + 0.25);
          steel.setMatrixAt(i, m4);
        }
        for (const m of [neon, inner, steel, haze]) m.instanceMatrix.needsUpdate = true;

        // The hall, floor and mirror plane travel with the camera; their
        // patterns are in world space, so nothing seems to move but you.
        const mid = camZ - LEN / 2 + 12;
        hall.position.z = mid;
        floorMesh.position.z = mid;
        refl.target.position.set(0, 0, mid);

        camera.aspect = ctx.aspect();
        camera.updateProjectionMatrix();
        const sx = Math.sin(t * 0.23) * 0.7 * ctx.motion;
        const sy = 1.55 + Math.sin(t * 0.37) * 0.12 * ctx.motion;
        camera.position.set(sx, sy, camZ);
        camera.lookAt(sx * 0.4, 1.9 + Math.sin(t * 0.19) * 0.25, camZ - 12);
        camera.rotation.z += Math.sin(t * 0.17) * 0.03 * ctx.motion;
      },
      dispose() {
        extra.forEach((f) => f());
        for (const o of objs)
          o.traverse((x) => {
            const mesh = x as THREE.Mesh;
            mesh.geometry?.dispose();
            const mat = mesh.material as THREE.Material | undefined;
            mat?.dispose?.();
          });
      },
    };
  },
};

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

export const STAGE_ENGINES = [neonHall, lasers, movingHeads, lightForest, gimbal, synthwave];
