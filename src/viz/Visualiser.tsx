import { useEffect, useRef } from "react";
import * as THREE from "three";
import { EffectComposer } from "three/examples/jsm/postprocessing/EffectComposer.js";
import { RenderPass } from "three/examples/jsm/postprocessing/RenderPass.js";
import { UnrealBloomPass } from "three/examples/jsm/postprocessing/UnrealBloomPass.js";
import { OutputPass } from "three/examples/jsm/postprocessing/OutputPass.js";
import { useAudioFrames, type AudioFrame } from "./audio";
import { SCENES } from "./scenes";
import type { Scene } from "./scenes/types";

/**
 * Album colours tamed for the stage: same hue, but mid lightness and real
 * saturation, so pale covers (near white) don't blow out to white and dark
 * ones don't vanish.
 */
export function stageColor(hex: string, fallback = "#3be0f0"): THREE.Color {
  let c = new THREE.Color(hex);
  const hsl = { h: 0, s: 0, l: 0 };
  c.getHSL(hsl, THREE.SRGBColorSpace);
  // Greys and blacks have no real hue (forcing saturation would turn them red): use JukeBox's own.
  if (hsl.s < 0.12) {
    c = new THREE.Color(fallback);
    c.getHSL(hsl, THREE.SRGBColorSpace);
  }
  c.setHSL(hsl.h, Math.max(hsl.s, 0.6), Math.min(Math.max(hsl.l, 0.42), 0.55), THREE.SRGBColorSpace);
  return c;
}

/**
 * Full-size WebGL visualiser. One renderer for its lifetime; the scene is
 * rebuilt when the scene, colours or cover change (each new song).
 * Loaded lazily, so three.js only downloads when visuals are first shown.
 */
export default function Visualiser({
  sceneId,
  colors,
  coverUrl,
  onFail,
  frames,
}: {
  sceneId: string;
  colors: [string, string];
  coverUrl?: string;
  onFail: () => void;
  /** Supply levels directly (the dev preview); otherwise they come from the engine. */
  frames?: { current: AudioFrame };
}) {
  const box = useRef<HTMLDivElement>(null);
  const live = useAudioFrames(!frames);
  const audio = frames ?? live;
  const gl = useRef<{
    renderer: THREE.WebGLRenderer;
    composer: EffectComposer;
    pass: RenderPass;
    bloom: UnrealBloomPass;
    scene: THREE.Scene;
    camera: THREE.PerspectiveCamera;
    current: Scene | null;
    started: number;
    aspect: number;
  } | null>(null);

  // Renderer, composer and the render loop: once.
  useEffect(() => {
    const el = box.current!;
    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({ antialias: false, powerPreference: "high-performance" });
    } catch {
      onFail();
      return;
    }
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 1.5));
    // Bright areas roll off smoothly instead of clipping to white.
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = 1.0;
    el.appendChild(renderer.domElement);
    const scene = new THREE.Scene();
    // Set through the scene so it's colour-managed (a raw clear colour comes out washed-out grey).
    scene.background = new THREE.Color(0x050616);
    const camera = new THREE.PerspectiveCamera(70, 1, 0.1, 200);
    const composer = new EffectComposer(renderer);
    const pass = new RenderPass(scene, camera);
    const bloom = new UnrealBloomPass(new THREE.Vector2(256, 256), 0.6, 0.2, 0.6);
    composer.addPass(pass);
    composer.addPass(bloom);
    composer.addPass(new OutputPass());
    const g: NonNullable<typeof gl.current> = {
      renderer,
      composer,
      pass,
      bloom,
      scene,
      camera,
      current: null,
      started: performance.now(),
      aspect: 1,
    };
    gl.current = g;

    const resize = () => {
      const w = Math.max(1, el.clientWidth);
      const h = Math.max(1, el.clientHeight);
      renderer.setSize(w, h);
      composer.setSize(w, h);
      camera.aspect = g.aspect = w / h;
      camera.updateProjectionMatrix();
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(el);

    const lost = (e: Event) => {
      e.preventDefault();
      onFail();
    };
    renderer.domElement.addEventListener("webglcontextlost", lost);

    let last = performance.now();
    renderer.setAnimationLoop(() => {
      const now = performance.now();
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      if (g.current) {
        g.current.update((now - g.started) / 1000, dt, audio.current);
        pass.camera = g.current.camera ?? camera;
      }
      composer.render(dt);
    });

    return () => {
      renderer.setAnimationLoop(null);
      ro.disconnect();
      renderer.domElement.removeEventListener("webglcontextlost", lost);
      g.current?.dispose();
      composer.dispose();
      renderer.dispose();
      renderer.domElement.remove();
      gl.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The scene: rebuilt for a new scene, new colours or a new cover.
  useEffect(() => {
    const g = gl.current;
    if (!g) return;
    let live = true;
    const motion = matchMedia("(prefers-reduced-motion: reduce)").matches ? 0.35 : 1;
    const build = (cover: THREE.Texture | null) => {
      if (!live || !gl.current) return;
      g.current?.dispose();
      g.camera.position.set(0, 0, 5);
      g.camera.rotation.set(0, 0, 0);
      const def = SCENES.find((s) => s.id === sceneId) ?? SCENES[0];
      g.current = def.create({
        scene: g.scene,
        camera: g.camera,
        colors: [stageColor(colors[0], "#3be0f0"), stageColor(colors[1], "#8b5cf6")],
        cover,
        motion,
        aspect: () => g.aspect,
      });
      g.bloom.strength = g.current.bloom ?? 0.6;
      g.started = performance.now();
    };
    let tex: THREE.Texture | null = null;
    if (coverUrl) {
      new THREE.TextureLoader().setCrossOrigin("anonymous").load(
        coverUrl,
        (t) => {
          t.colorSpace = THREE.SRGBColorSpace;
          tex = t;
          build(t);
        },
        undefined,
        () => build(null),
      );
    } else {
      build(null);
    }
    return () => {
      live = false;
      tex?.dispose();
    };
  }, [sceneId, colors[0], colors[1], coverUrl]);

  return <div ref={box} className="viz" style={{ width: "100%", height: "100%", overflow: "hidden" }} aria-hidden />;
}
