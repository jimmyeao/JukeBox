// A button with a pop-up menu, placed in a portal at the button and opening
// upwards when there's no room below. Closes on outside tap, Escape or scroll.
import { useEffect, useLayoutEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { errText } from "../lib/api";

export function MenuButton({
  label,
  title,
  icon,
  text,
  big = false,
  menuLabel,
  children,
}: {
  /** Accessible name of the button. */
  label: string;
  title: string;
  icon: ReactNode;
  /** Visible text, shown on the big (pill) style. */
  text?: string;
  big?: boolean;
  menuLabel: string;
  children: (close: () => void) => ReactNode;
}) {
  const btn = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState<{ x: number; y: number; up: boolean } | null>(null);
  const close = () => setAt(null);
  const toggle = () => {
    if (at) return close();
    const r = btn.current!.getBoundingClientRect();
    const up = r.bottom + 360 > window.innerHeight;
    setAt({ x: Math.min(r.right, window.innerWidth - 8), y: up ? r.top : r.bottom, up });
  };
  useEffect(() => {
    if (!at) return;
    const down = (e: PointerEvent) => {
      if (!menu.current?.contains(e.target as Node) && !btn.current?.contains(e.target as Node)) close();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        close();
        btn.current?.focus();
      }
    };
    const scroll = (e: Event) => {
      if (!menu.current?.contains(e.target as Node)) close();
    };
    document.addEventListener("pointerdown", down);
    document.addEventListener("keydown", key);
    document.addEventListener("scroll", scroll, true);
    return () => {
      document.removeEventListener("pointerdown", down);
      document.removeEventListener("keydown", key);
      document.removeEventListener("scroll", scroll, true);
    };
  }, [at]);
  // Keep the menu on screen at its measured size.
  useLayoutEffect(() => {
    const m = menu.current;
    if (m && at) m.style.left = `${Math.max(8, at.x - m.offsetWidth)}px`;
  });
  return (
    <>
      <button
        ref={btn}
        className={big ? "btn btn-primary" : "icon-btn"}
        title={title}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={!!at}
        onClick={toggle}
      >
        {icon}
        {big && text}
      </button>
      {at &&
        createPortal(
          <div
            ref={menu}
            className="pl-menu"
            role="menu"
            aria-label={menuLabel}
            style={at.up ? { bottom: window.innerHeight - at.y + 6 } : { top: at.y + 6 }}
          >
            {children(close)}
          </div>,
          document.body,
        )}
    </>
  );
}

/** Name field and button for making a new playlist. */
export function NameForm({
  onSubmit,
  button = "Create",
  autoFocus = true,
}: {
  onSubmit: (name: string) => Promise<unknown>;
  button?: string;
  autoFocus?: boolean;
}) {
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    onSubmit(name.trim())
      .catch((x) => setError(errText(x)))
      .finally(() => setBusy(false));
  };
  return (
    <form className="pl-new" onSubmit={submit}>
      <input
        value={name}
        autoFocus={autoFocus}
        maxLength={100}
        placeholder="Playlist name"
        aria-label="New playlist name"
        onChange={(e) => {
          setName(e.target.value);
          setError(null);
        }}
      />
      <button className="btn btn-light" type="submit" disabled={!name.trim() || busy}>
        {button}
      </button>
      {error && <p className="form-error">{error}</p>}
    </form>
  );
}
