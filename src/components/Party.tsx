import { useState } from "react";
import { Lock, PartyPopper, Smartphone } from "lucide-react";
import { api, errText } from "../lib/api";
import { useParty } from "../state/party";
import { useRun, useToast } from "./Toast";
import type { Route } from "./Views";

/** The QR code guests scan, as rendered by Rust (SVG, no network needed). */
export function PartyQr({ size = 180, caption = true }: { size?: number; caption?: boolean }) {
  const { party } = useParty();
  if (!party.active || !party.qrSvg) return null;
  return (
    <div className="party-qr">
      <div className="qr" style={{ width: size, height: size }} dangerouslySetInnerHTML={{ __html: party.qrSvg }} />
      {caption && (
        <div className="qr-caption">
          <strong>Add songs from your phone</strong>
          <span className="track-sub">Scan with your camera, or go to {party.remoteUrl?.replace(/^http:\/\//, "").replace(/\/$/, "")}</span>
        </div>
      )}
    </div>
  );
}

const IDLE_CHOICES = [
  { secs: 30, label: "30 seconds" },
  { secs: 60, label: "1 minute" },
  { secs: 120, label: "2 minutes" },
  { secs: 300, label: "5 minutes" },
];

function Options() {
  const { party, locked } = useParty();
  const run = useRun();
  const set = (limit: number, idle: number) => run(api.partyOptions(limit, idle));
  return (
    <div className="party-options">
      <div className="opt">
        <div className="track-text">
          <span className="track-title">Songs each guest can queue</span>
          <span className="track-sub">How many songs one phone can have waiting at a time</span>
        </div>
        <div className="stepper">
          <button className="icon-btn" disabled={locked || party.guestLimit <= 1} aria-label="Fewer" onClick={() => set(party.guestLimit - 1, party.idleSecs)}>
            −
          </button>
          <span className="stepper-value">{party.guestLimit}</span>
          <button className="icon-btn" disabled={locked || party.guestLimit >= 10} aria-label="More" onClick={() => set(party.guestLimit + 1, party.idleSecs)}>
            +
          </button>
        </div>
      </div>
      <div className="opt">
        <div className="track-text">
          <span className="track-title">Show Now Playing when nobody's touching the screen for</span>
        </div>
        <div className="chips" role="radiogroup">
          {IDLE_CHOICES.map((c) => (
            <button
              key={c.secs}
              role="radio"
              aria-checked={party.idleSecs === c.secs}
              className={`chip${party.idleSecs === c.secs ? " on" : ""}`}
              disabled={locked}
              onClick={() => set(party.guestLimit, c.secs)}
            >
              {c.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

export function PartyView({ nav }: { nav: (r: Route) => void }) {
  const p = useParty();
  const toast = useToast();
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);

  if (!p.party.active) {
    const needPin = !p.party.hasPin;
    const start = async () => {
      setError(null);
      try {
        await p.start(needPin ? pin : undefined);
        toast("The party's on. Guests can scan the code to add songs.");
        nav({ view: "browse" });
      } catch (e) {
        setError(errText(e));
      }
    };
    return (
      <section className="party-intro">
        <PartyPopper size={44} className="party-icon" />
        <h1 className="hero-title">Party mode</h1>
        <p className="hero-sub">
          JukeBox goes full screen and becomes a jukebox for your guests. Anyone can browse and add songs here or
          from their phone. Skipping, reordering, volume and settings stay with you, behind a PIN.
        </p>
        <Options />
        {needPin && (
          <label className="pin-field">
            <span className="track-title">Choose a 4-digit host PIN</span>
            <input
              inputMode="numeric"
              pattern="[0-9]*"
              maxLength={4}
              value={pin}
              onChange={(e) => setPin(e.target.value.replace(/\D/g, "").slice(0, 4))}
              placeholder="••••"
              aria-label="Host PIN"
            />
          </label>
        )}
        {error && <p className="form-error" role="alert">{error}</p>}
        <div className="hero-actions">
          <button className="btn btn-light big" onClick={start} disabled={needPin && pin.length !== 4}>
            <PartyPopper size={22} /> Start the party
          </button>
        </div>
        <p className="muted small">
          Phones need to be on the same Wi-Fi as this computer. The first time, your firewall may ask whether JukeBox
          can use the network: allow it on private networks.
        </p>
      </section>
    );
  }

  return (
    <section className="party-live">
      <h1 className="page-title">The party's on</h1>
      <div className="party-live-grid">
        <div className="party-qr-big">
          <PartyQr size={260} caption={false} />
          <p className="track-title">
            <Smartphone size={18} /> Scan to add songs
          </p>
          <p className="muted">{p.party.remoteUrl}</p>
        </div>
        <div>
          <Options />
          {p.locked ? (
            <button className="btn btn-primary" onClick={() => p.unlock()}>
              <Lock size={18} /> Unlock host controls
            </button>
          ) : (
            <ChangePin />
          )}
          <div className="hero-actions">
            <button
              className="btn btn-ghost"
              onClick={async () => {
                if (await p.stop()) toast("Party mode is off.");
              }}
            >
              End the party
            </button>
          </div>
        </div>
      </div>
    </section>
  );
}

function ChangePin() {
  const { askPin } = useParty();
  const toast = useToast();
  return (
    <button
      className="btn btn-ghost"
      onClick={async () => {
        if (await askPin("New host PIN", "Enter the new 4-digit PIN.", api.partyChangePin)) toast("Host PIN changed.");
      }}
    >
      Change PIN
    </button>
  );
}
