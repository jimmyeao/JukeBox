// Stage scenes: lit 3D sets in the spirit of Trippin's Unity shows (written
// for JukeBox, no Trippin code). Neon light is faked in the materials: every
// surface knows how far it is from the nearest portal and takes that
// portal's colour, so dozens of "lights" cost nothing, and the wet floor is a
// real reflection.
import * as THREE from "three/webgpu";
import {
  abs,
  clamp,
  exp,
  float,
  floor,
  fract,
  hash,
  length,
  max,
  mix,
  mx_fractal_noise_float,
  normalWorld,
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
import { BG, U, type Engine, type N } from "./core";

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

export const STAGE_ENGINES = [neonHall];
