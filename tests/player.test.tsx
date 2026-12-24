// @vitest-environment jsdom
import { afterEach, expect, test, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { PlayerProvider, usePlayer } from "../src/state/player";
import { LibraryProvider, useLibrary, useScan } from "../src/state/library";
import type { PlayerState, ScanStatus } from "../src/lib/api";

const events = vi.hoisted(() => ({
  player: (_: PlayerState) => {},
  position: (_: number | null, __: number) => {},
  scan: (_: ScanStatus) => {},
  refresh: () => {},
}));
const track = { id: 7, title: "First", artist: "Band", genre: "Pop", albumId: 1 };
const initial = { current: 7, queue: [7], queuedBy: ["Sam"], playing: true, position: 1, external: [] };
const snapshot = vi.fn(async (_after?: number) => ({ albums: [], tracks: [track] }));

vi.mock("../src/lib/api", () => ({
  api: {
    state: async () => initial,
    sources: async () => [],
    playlists: async () => [],
    snapshot: (after?: number) => snapshot(after),
    scanStatus: async () => ({ running: false }),
  },
  on: {
    playerState: async (f: typeof events.player) => { events.player = f; return () => {}; },
    position: async (f: typeof events.position) => { events.position = f; return () => {}; },
    scan: async (f: typeof events.scan) => { events.scan = f; return () => {}; },
    libraryChanged: async (f: typeof events.refresh) => { events.refresh = f; return () => {}; },
    playlists: async () => () => {},
    playerError: async () => () => {},
    outputError: async () => () => {},
  },
}));

let queue: unknown;
let artists: unknown;
function Probe() {
  const player = usePlayer();
  queue = player.queue;
  artists = useLibrary().artists;
  const scan = useScan();
  return <div>{player.current?.title} {player.s.position} {player.queue[0]?.by} {scan.warning}</div>;
}

async function mount() {
  render(<LibraryProvider><PlayerProvider><Probe /></PlayerProvider></LibraryProvider>);
  await screen.findByText("First 1 Sam");
}

afterEach(() => { cleanup(); vi.useRealTimers(); vi.clearAllMocks(); });

test("position events preserve queue identity and ignore other tracks", async () => {
  await mount();
  const original = queue;
  act(() => events.position(7, 3));
  expect(screen.getByText("First 3 Sam")).toBeTruthy();
  expect(queue).toBe(original);
  act(() => events.position(8, 99));
  expect(screen.getByText("First 3 Sam")).toBeTruthy();
  act(() => events.player({ ...initial, queuedBy: ["Alex"] } as PlayerState));
  expect(screen.getByText("First 1 Alex")).toBeTruthy();
});

test("progress and incomplete-scan warnings do not rebuild the library", async () => {
  await mount();
  const original = artists;
  act(() => events.scan({ running: true, done: 64, total: 128, phase: "Scanning", warning: null }));
  act(() => events.scan({ running: false, done: 0, total: 0, phase: "", warning: "Partial scan" }));
  expect(screen.getByText(/Partial scan/)).toBeTruthy();
  expect(artists).toBe(original);
  expect(snapshot).toHaveBeenCalledTimes(1);
  act(() => { events.refresh(); events.refresh(); });
  await waitFor(() => expect(snapshot).toHaveBeenCalledTimes(2), { timeout: 2500 });
});

test("a scan appends new tracks once and reconciles removals on completion", async () => {
  function Titles() {
    return <div>{useLibrary().tracks.map((t) => t.title).join(", ")}</div>;
  }
  render(<LibraryProvider><Titles /></LibraryProvider>);
  await screen.findByText("First");
  vi.useFakeTimers();
  const second = { ...track, id: 9, title: "Second" };
  snapshot.mockResolvedValueOnce({ albums: [], tracks: [second] })
    .mockResolvedValueOnce({ albums: [], tracks: [] })
    .mockResolvedValueOnce({ albums: [], tracks: [second] });
  const progress = { running: true, done: 1, total: 2, phase: "Scanning", warning: null };
  act(() => events.scan(progress));
  await act(() => vi.advanceTimersByTimeAsync(3000));
  expect(snapshot).toHaveBeenLastCalledWith(7);
  expect(screen.getByText("First, Second")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(3000));
  expect(snapshot).toHaveBeenLastCalledWith(9);
  act(() => { events.scan({ ...progress, running: false }); events.refresh(); });
  await act(() => vi.advanceTimersByTimeAsync(6000));
  expect(snapshot).toHaveBeenCalledTimes(4);
  expect(snapshot).toHaveBeenLastCalledWith(undefined);
  expect(screen.getByText("Second")).toBeTruthy();
});
