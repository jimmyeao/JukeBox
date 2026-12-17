// Party mode on the touchscreen: mirrors Rust's party state, owns the PIN pad,
// full screen, and the idle → Now Playing behaviour.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, errText, on, type PartyState } from "../lib/api";
import { PinPad } from "../components/PinPad";

type PinRequest = {
  title: string;
  hint: string;
  submit: (pin: string) => Promise<unknown>;
  resolve: (ok: boolean) => void;
};

type Party = {
  party: PartyState;
  /** Host controls are hidden/refused right now. */
  locked: boolean;
  /** Ask for the PIN; resolves true if `submit` succeeded. */
  askPin: (title: string, hint: string, submit: (pin: string) => Promise<unknown>) => Promise<boolean>;
  unlock: () => Promise<boolean>;
  start: (pin?: string) => Promise<void>;
  stop: () => Promise<boolean>;
};

const initial: PartyState = {
  active: false,
  locked: false,
  unlockedSecs: 0,
  hasPin: false,
  guestLimit: 3,
  idleSecs: 60,
  remoteUrl: null,
  qrSvg: null,
};

const Ctx = createContext<Party | null>(null);
const LockedCtx = createContext(false);

const fullscreen = (on: boolean) => getCurrentWindow().setFullscreen(on).catch(() => {});

export function PartyProvider({ children, onIdle }: { children: ReactNode; onIdle: () => void }) {
  const [party, setParty] = useState<PartyState>(initial);
  const [pin, setPin] = useState<PinRequest | null>(null);

  useEffect(() => {
    api.party().then((p) => {
      setParty(p);
      if (p.active) fullscreen(true); // restarted mid-party
    });
    const u = on.party(setParty);
    return () => {
      u.then((f) => f());
    };
  }, []);

  // Host controls relock on their own; refresh when the window ends.
  useEffect(() => {
    if (!party.active || party.unlockedSecs <= 0) return;
    const t = setTimeout(() => api.party().then(setParty), party.unlockedSecs * 1000 + 250);
    return () => clearTimeout(t);
  }, [party.active, party.unlockedSecs]);

  // Idle at a party: show Now Playing (with the QR code) after a while.
  const idleCb = useRef(onIdle);
  idleCb.current = onIdle;
  useEffect(() => {
    if (!party.active) return;
    let t = 0;
    const arm = () => {
      clearTimeout(t);
      t = window.setTimeout(() => idleCb.current(), party.idleSecs * 1000);
    };
    const events = ["pointerdown", "keydown", "wheel"] as const;
    events.forEach((e) => window.addEventListener(e, arm, { passive: true }));
    arm();
    return () => {
      clearTimeout(t);
      events.forEach((e) => window.removeEventListener(e, arm));
    };
  }, [party.active, party.idleSecs]);

  const askPin = useCallback(
    (title: string, hint: string, submit: (pin: string) => Promise<unknown>) =>
      new Promise<boolean>((resolve) => setPin({ title, hint, submit, resolve })),
    [],
  );

  const value = useMemo<Party>(
    () => ({
      party,
      locked: party.active && party.locked,
      askPin,
      unlock: () => askPin("Host controls", "Enter the host PIN to skip, reorder and change settings.", api.partyUnlock),
      start: async (p) => {
        await api.partyStart(p);
        await fullscreen(true);
      },
      stop: async () => {
        const ok = await askPin("End the party?", "Enter the host PIN to end party mode.", api.partyStop);
        if (ok) await fullscreen(false);
        return ok;
      },
    }),
    [party, askPin],
  );

  return (
    <Ctx.Provider value={value}>
      <LockedCtx.Provider value={value.locked}>
        {children}
        {pin && (
          <PinPad
            title={pin.title}
            hint={pin.hint}
            onSubmit={async (p) => {
              try {
                await pin.submit(p);
                pin.resolve(true);
                setPin(null);
                return null;
              } catch (e) {
                return errText(e);
              }
            }}
            onCancel={() => {
              pin.resolve(false);
              setPin(null);
            }}
          />
        )}
      </LockedCtx.Provider>
    </Ctx.Provider>
  );
}

export function useParty() {
  const v = useContext(Ctx);
  if (!v) throw new Error("useParty outside PartyProvider");
  return v;
}

/** Cheap subscription for list rows: changes only when the lock flips. */
export const useLocked = () => useContext(LockedCtx);
