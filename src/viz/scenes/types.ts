import type * as THREE from "three";
import type { AudioFrame } from "../audio";

export type SceneCtx = {
  scene: THREE.Scene;
  camera: THREE.PerspectiveCamera;
  /** The current album's two colours. */
  colors: [THREE.Color, THREE.Color];
  /** The album cover, if it has one. */
  cover: THREE.Texture | null;
  /** 0..1: lower when the system asks for reduced motion. */
  motion: number;
  /** Width / height of the drawing area, kept current. */
  aspect(): number;
};

export type Scene = {
  /** `t` seconds since the scene started, `dt` since the last frame. */
  update(t: number, dt: number, a: AudioFrame): void;
  dispose(): void;
  /** Glow strength for this scene (default 0.9). */
  bloom?: number;
  /** A scene may use its own camera (e.g. full-screen shaders). */
  camera?: THREE.Camera;
};

export type SceneDef = { id: string; name: string; create(ctx: SceneCtx): Scene };
