import * as THREE from "three";
import type { SceneDef } from "./types";

/** A spiral galaxy of glowing points: mids swirl it, kicks push it outwards, highs sparkle. */
export const galaxy: SceneDef = {
  id: "galaxy",
  name: "Galaxy",
  create({ scene, camera, colors, motion }) {
    const N = 45000;
    const R = 12;
    const pos = new Float32Array(N * 3);
    const col = new Float32Array(N * 3);
    const rnd = new Float32Array(N);
    const c = new THREE.Color();
    const gauss = () => (Math.random() + Math.random() + Math.random() - 1.5) / 1.5;
    for (let i = 0; i < N; i++) {
      const r = Math.pow(Math.random(), 1.6) * R;
      const arm = Math.floor(Math.random() * 3);
      const a = (arm / 3) * Math.PI * 2 + r * 0.55 + gauss() * 0.35;
      pos[i * 3] = Math.cos(a) * r;
      pos[i * 3 + 1] = gauss() * 0.5 * (1 - r / R);
      pos[i * 3 + 2] = Math.sin(a) * r;
      c.copy(colors[0]).lerp(colors[1], r / R);
      if (Math.random() < 0.05) c.lerp(new THREE.Color(1, 1, 1), 0.5); // scattered bright stars
      col.set([c.r, c.g, c.b], i * 3);
      rnd[i] = Math.random();
    }
    const geo = new THREE.BufferGeometry();
    geo.setAttribute("position", new THREE.BufferAttribute(pos, 3));
    geo.setAttribute("color", new THREE.BufferAttribute(col, 3));
    geo.setAttribute("aRand", new THREE.BufferAttribute(rnd, 1));

    const uniforms = {
      uTime: { value: 0 },
      uSwirl: { value: 0 },
      uKick: { value: 0 },
      uHigh: { value: 0 },
      uScale: { value: window.devicePixelRatio },
    };
    const mat = new THREE.ShaderMaterial({
      uniforms,
      vertexColors: true,
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
      vertexShader: /* glsl */ `
        attribute float aRand;
        uniform float uTime, uSwirl, uKick, uHigh, uScale;
        varying vec3 vColor;
        varying float vTw;
        void main() {
          vec3 p = position;
          float r = length(p.xz);
          // Inner stars orbit faster; mids add extra swirl.
          float a = uSwirl / (0.6 + r * 0.35);
          p.xz = mat2(cos(a), -sin(a), sin(a), cos(a)) * p.xz;
          p.xz *= 1.0 + uKick * 0.12 * (0.3 + aRand);
          vec4 mv = modelViewMatrix * vec4(p, 1.0);
          vTw = 0.6 + 0.4 * sin(uTime * (2.0 + aRand * 6.0) + aRand * 40.0) * uHigh;
          gl_PointSize = (1.4 + aRand * 2.2 + uHigh * 2.5 * step(0.85, aRand)) * uScale * (14.0 / -mv.z);
          gl_Position = projectionMatrix * mv;
          vColor = color;
        }`,
      fragmentShader: /* glsl */ `
        varying vec3 vColor;
        varying float vTw;
        void main() {
          float d = length(gl_PointCoord - 0.5);
          float a = smoothstep(0.5, 0.0, d);
          gl_FragColor = vec4(vColor * vTw, a * 0.55);
        }`,
    });
    const points = new THREE.Points(geo, mat);
    points.rotation.x = 0.35;
    scene.add(points);
    camera.position.set(0, 4.5, 15);
    camera.lookAt(0, 0, 0);

    let swirl = 0;
    return {
      bloom: 0.7,
      update(t, dt, a) {
        swirl += dt * (0.12 + a.mid * 0.5) * motion;
        uniforms.uTime.value = t;
        uniforms.uSwirl.value = swirl;
        uniforms.uKick.value = a.kick;
        uniforms.uHigh.value = a.high;
        points.rotation.y = t * 0.03 * motion;
        camera.position.y = 4.5 + Math.sin(t * 0.05) * 1.5;
        camera.lookAt(0, 0, 0);
      },
      dispose() {
        scene.remove(points);
        geo.dispose();
        mat.dispose();
      },
    };
  },
};
