// @vitest-environment jsdom
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { IN_APP, SpotifyProvider, useSpotify } from "../src/state/spotify";

const transfer = vi.hoisted(() => vi.fn(async (_device: string, playing: boolean) => playing));
vi.mock("../src/state/player", () => ({ usePlayer: () => ({ s: { ...local } }) }));
const local = vi.hoisted(() => ({ playing: false, volume: 0.5, output: null as unknown, mixed: false, current: null as number | null }));
const jobs = vi.hoisted(() => ({ send: (_: unknown) => {} }));
const jobPlay = vi.hoisted(() => vi.fn(async () => {}));
const report = vi.hoisted(() => vi.fn(async (_: unknown) => {}));
const pause = vi.hoisted(() => vi.fn(async () => {}));
const selectedSpotify = vi.hoisted(() => vi.fn(async () => {}));
const control = vi.hoisted(() => vi.fn(async () => {}));
const remote = vi.hoisted(() => ({ now: null as unknown }));
vi.mock("../src/lib/api", () => ({
  errText: String,
  on: { spotifyJob: async (f: (x: unknown) => void) => { jobs.send = f; return () => {}; } },
  api: {
    outputSpotify: selectedSpotify,
    spotifyJobPlay: jobPlay,
    spotifyJobReady: async () => {},
    spotifyJobReport: report,
    spotify: {
      status: async () => ({ connected: true, needsReconnect: false }),
      playback: async () => remote.now,
      queue: async () => [{ uri: "spotify:track:2" }],
      transfer,
      control,
    },
  },
}));

const listeners: Record<string, (x: unknown) => void> = {};
class Player {
  addListener(ev: string, f: (x: unknown) => void) { listeners[ev] = f; }
  connect = async () => true;
  disconnect() {}
  setVolume = async () => {};
  pause = pause;
  activateElement = async () => {};
}
window.Spotify = { Player } as unknown as typeof window.Spotify;

const song = {
  paused: false,
  position: 0,
  track_window: { current_track: { uri: "spotify:track:1", name: "Song", duration_ms: 1000, artists: [], album: { name: "", images: [] } } },
};
let view: ReturnType<typeof render>;
let sp: ReturnType<typeof useSpotify>;
function Probe() {
  sp = useSpotify();
  return null;
}

beforeEach(async () => {
  // Recent Node versions hide jsdom's localStorage behind their own, which is off.
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
  });
  view = render(<SpotifyProvider><Probe /></SpotifyProvider>);
  await waitFor(() => expect(listeners.ready).toBeTruthy());
  act(() => listeners.ready({ device_id: "here" }));
});
afterEach(() => { cleanup(); vi.clearAllMocks(); vi.unstubAllGlobals(); remote.now = null; local.playing = false; local.output = null; local.mixed = false; local.current = null; });

test("a Spotify song in JukeBox's own queue plays here and reports its end", async () => {
  const clock = vi.spyOn(performance, "now").mockReturnValue(1000);
  local.current = -5;
  local.playing = true;
  await act(async () => jobs.send({ action: "play", token: 7, uri: "spotify:track:1", position: 0 }));
  expect(jobPlay).toHaveBeenCalledWith("here", "spotify:track:1");
  view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  act(() => listeners.player_state_changed(song));
  expect(report).toHaveBeenLastCalledWith({ token: 7, playing: true, position: 0, ended: false, error: null });
  expect(sp.active).toBeNull(); // the normal controls show it
  expect(pause).not.toHaveBeenCalled();
  // Rewound while loading isn't the end; later it is.
  act(() => listeners.player_state_changed({ ...song, paused: true }));
  expect(report).toHaveBeenLastCalledWith(expect.objectContaining({ ended: false }));
  clock.mockReturnValue(9000);
  act(() => listeners.player_state_changed({ ...song, paused: true }));
  expect(report).toHaveBeenLastCalledWith(expect.objectContaining({ token: 7, ended: true }));
  clock.mockRestore();
});

test("a song that starts just after it was skipped is hushed", async () => {
  await act(async () => jobs.send({ action: "play", token: 8, uri: "spotify:track:1", position: 0 }));
  act(() => jobs.send({ action: "stop", token: 8, uri: "", position: 0 }));
  pause.mockClear();
  act(() => listeners.player_state_changed(song));
  expect(pause).toHaveBeenCalled();
  expect(sp.active).toBeNull();
});

test("a Spotify speaker works beside Music Assistant, and can be left", async () => {
  local.mixed = true;
  view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  await act(() => sp.setDevice("speaker"));
  expect(transfer).toHaveBeenLastCalledWith("speaker", false);
  expect(sp.device).toBe("speaker");
  expect(sp.queues).toBe(false); // its queue isn't JukeBox's
  await act(() => sp.release());
  expect(sp.device).toBe(IN_APP);
  expect(sp.queues).toBe(true);
});

test("with a shared queue, a tapped Spotify song goes in it", async () => {
  local.mixed = true;
  view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  const t = { uri: "spotify:track:3", name: "", artists: "", album: "", image: null, duration: 1, url: null, explicit: false };
  await act(() => sp.addToQueue(t));
  expect(selectedSpotify).toHaveBeenLastCalledWith(["spotify:track:3"], null, true, t);
});

test("the in-app player is only paused when it's playing", async () => {
  const again = () => view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  act(() => listeners.player_state_changed(null));
  local.playing = true;
  again();
  expect(pause).not.toHaveBeenCalled();
  local.playing = false;
  again();
  act(() => listeners.player_state_changed(song));
  local.playing = true;
  again();
  expect(pause).toHaveBeenCalledTimes(1);
});

test("with a Music Assistant device selected, Spotify songs go to its queue", async () => {
  act(() => listeners.player_state_changed(song));
  local.output = { id: "echo", name: "Echo" };
  local.playing = true;
  view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  expect(pause).toHaveBeenCalled();
  expect(sp.active).toBeNull();
  expect(sp.queues).toBe(true);
  const nine = { uri: "spotify:track:9", name: "Nine", artists: "A", album: "B", image: null, duration: 9, url: null, explicit: false };
  await act(() => sp.addToQueue(nine));
  expect(selectedSpotify).toHaveBeenLastCalledWith(["spotify:track:9"], null, true, nine);
  await act(() => sp.play({ context: "spotify:playlist:p", position: 0 }));
  expect(selectedSpotify).toHaveBeenLastCalledWith([], "spotify:playlist:p", false, null);
  // Even before the device reports that it's playing, a tap adds.
  local.playing = false;
  view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  expect(sp.queues).toBe(true);
});

test("JukeBox's own music pauses Spotify on another device", async () => {
  remote.now = { playing: true, device: "Echo", track: { uri: "spotify:track:1" }, position: 0, volume: 0.4 };
  act(() => sp.pollSoon());
  await waitFor(() => expect(sp.elsewhere).toBe(true), { timeout: 3000 });
  local.playing = true;
  view.rerender(<SpotifyProvider><Probe /></SpotifyProvider>);
  await waitFor(() => expect(control).toHaveBeenCalledWith("pause"));
  expect(sp.active).toBeNull();
  expect(sp.playback?.playing).toBe(false);
});

test("music on another device uses the player bar, its position and Spotify's queue", async () => {
  remote.now = { playing: true, device: "Echo", track: { uri: "spotify:track:1" }, position: 30, volume: 0.4 };
  act(() => sp.pollSoon());
  await waitFor(() => expect(sp.elsewhere).toBe(true), { timeout: 3000 });
  expect(sp.active?.device).toBe("Echo");
  expect(sp.position()).toBeGreaterThanOrEqual(30);
  await waitFor(() => expect(sp.upNext).toHaveLength(1));
  remote.now = { ...(remote.now as object), playing: false };
  await act(() => sp.control("pause"));
  // Still in the bar when paused, so it can be resumed.
  expect(sp.active?.playing).toBe(false);
});

test("choosing a device moves the music there, and back", async () => {
  act(() => listeners.player_state_changed(song));
  await act(() => sp.setDevice("echo"));
  expect(transfer).toHaveBeenLastCalledWith("echo", true);
  // The SDK reports no state once the music has left JukeBox.
  act(() => listeners.player_state_changed(null));
  await act(() => sp.setDevice(IN_APP));
  expect(transfer).toHaveBeenLastCalledWith("here", true);
});

test("a pause after a move is respected by the next move", async () => {
  act(() => listeners.player_state_changed(song));
  await act(() => sp.setDevice("echo"));
  act(() => listeners.player_state_changed(null));
  await act(() => sp.control("pause"));
  await act(() => sp.setDevice(IN_APP));
  expect(transfer).toHaveBeenLastCalledWith("here", false);
});

test("a playback error clears when a device is chosen or a song plays", async () => {
  act(() => listeners.playback_error({ message: "Playback error" }));
  expect(sp.inApp.error).toMatch(/Playback error/);
  await act(() => sp.setDevice("echo"));
  expect(sp.inApp.error).toBeNull();
  act(() => listeners.playback_error({ message: "Playback error" }));
  act(() => listeners.player_state_changed(song));
  expect(sp.inApp.error).toBeNull();
});

test("a failed move is reported and doesn't block the next one", async () => {
  transfer.mockRejectedValueOnce("No device");
  await act(async () => { await expect(sp.setDevice("echo")).rejects.toBe("No device"); });
  await act(() => sp.setDevice("phone"));
  expect(transfer).toHaveBeenLastCalledWith("phone", false);
});
