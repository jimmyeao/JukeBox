import * as THREE from "three";
import type { SceneDef } from "./types";

/** The album cover, mirrored into a slowly turning kaleidoscope that breathes with the bass. */
export const kaleido: SceneDef = {
  id: "kaleido",
  name: "Cover kaleidoscope",
  create({ scene, colors, cover, motion, aspect }) {
    const cam = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
    const uniforms = {
      uTime: { value: 0 },
      uBass: { value: 0 },
      uKick: { value: 0 },
      uAspect: { value: 1 },
      uTex: { value: cover },
      uHasTex: { value: cover ? 1 : 0 },
      uA: { value: colors[0].clone() },
      uB: { value: colors[1].clone() },
    };
    const mat = new THREE.ShaderMaterial({
      uniforms,
      depthTest: false,
      vertexShader: /* glsl */ `
        varying vec2 vUv;
        void main() { vUv = uv; gl_Position = vec4(position.xy, 0.0, 1.0); }`,
      fragmentShader: /* glsl */ `
        uniform float uTime, uBass, uKick, uAspect, uHasTex;
        uniform sampler2D uTex;
        uniform vec3 uA, uB;
        varying vec2 vUv;
        const float SEG = 8.0;
        void main() {
          vec2 p = (vUv - 0.5) * vec2(uAspect, 1.0);
          float r = length(p);
          float a = atan(p.y, p.x) + uTime * 0.06;
          float s = 6.2831853 / SEG;
          a = mod(a, s);
          a = abs(a - s * 0.5);              // mirror inside each slice
          float zoom = 0.9 - uBass * 0.12 - uKick * 0.05;
          vec2 q = vec2(cos(a), sin(a)) * r * zoom;
          q += vec2(sin(uTime * 0.05), cos(uTime * 0.04)) * 0.15;
          vec3 col;
          if (uHasTex > 0.5) {
            col = texture2D(uTex, fract(q + 0.5)).rgb;
          } else {
            // No cover: interference lines in the album colours.
            float w = 0.5 + 0.5 * sin(q.x * 14.0 + uTime * 0.7) * sin(q.y * 11.0 - uTime * 0.5);
            float f = fract(w * 4.0);
            float line = smoothstep(0.0, 0.08, f) * (1.0 - smoothstep(0.12, 0.2, f));
            col = mix(uA, uB, w) * (0.08 + line * 0.9 + uBass * 0.08);
          }
          // Rim of album colour that pulses with the kick, and a soft vignette.
          col += mix(uA, uB, r) * smoothstep(0.35, 0.9, r) * (0.25 + uKick * 0.35);
          col *= smoothstep(1.25, 0.2, r);
          gl_FragColor = vec4(col, 1.0);
        }`,
    });
    const quad = new THREE.Mesh(new THREE.PlaneGeometry(2, 2), mat);
    quad.frustumCulled = false;
    scene.add(quad);
    let tt = 0;

    return {
      bloom: 0.45,
      camera: cam,
      update(_t, dt, a) {
        tt += dt * motion * (0.6 + a.energy);
        uniforms.uTime.value = tt;
        uniforms.uBass.value = a.bass;
        uniforms.uKick.value = a.kick;
        uniforms.uAspect.value = aspect();
      },
      dispose() {
        scene.remove(quad);
        quad.geometry.dispose();
        mat.dispose();
      },
    };
  },
};
