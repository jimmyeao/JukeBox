import { useEffect, useState } from "react";
import { Delete } from "lucide-react";

/** Big-button PIN entry for a touchscreen. Submits automatically at 4 digits. */
export function PinPad({
  title,
  hint,
  onSubmit,
  onCancel,
}: {
  title: string;
  hint: string;
  /** Resolve with an error message, or null on success. */
  onSubmit: (pin: string) => Promise<string | null>;
  onCancel: () => void;
}) {
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (pin.length !== 4 || busy) return;
    setBusy(true);
    onSubmit(pin).then((err) => {
      setBusy(false);
      if (err) {
        setError(err);
        setPin("");
      }
    });
  }, [pin, busy, onSubmit]);

  const press = (d: string) => {
    setError(null);
    setPin((p) => (p.length < 4 ? p + d : p));
  };

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (/^\d$/.test(e.key)) press(e.key);
      else if (e.key === "Backspace") setPin((p) => p.slice(0, -1));
      else if (e.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [onCancel]);

  return (
    <div className="pin-sheet" role="dialog" aria-label={title} onClick={onCancel}>
      <div className="pin-card" onClick={(e) => e.stopPropagation()}>
        <h2>{title}</h2>
        <p className="muted">{hint}</p>
        <div className={`pin-dots${error ? " shake" : ""}`} aria-label={`${pin.length} of 4 digits entered`}>
          {[0, 1, 2, 3].map((i) => (
            <span key={i} className={i < pin.length ? "on" : ""} />
          ))}
        </div>
        <p className="pin-error" role="alert">{error ?? " "}</p>
        <div className="pin-keys">
          {["1", "2", "3", "4", "5", "6", "7", "8", "9"].map((d) => (
            <button key={d} onClick={() => press(d)} disabled={busy}>
              {d}
            </button>
          ))}
          <button className="pin-text" onClick={onCancel}>
            Cancel
          </button>
          <button onClick={() => press("0")} disabled={busy}>
            0
          </button>
          <button aria-label="Delete digit" onClick={() => setPin((p) => p.slice(0, -1))}>
            <Delete size={26} />
          </button>
        </div>
      </div>
    </div>
  );
}
