// Album art from the art:// cache, or a generated sleeve when a release has none.
import { artUrl, type Album } from "../lib/api";
import { hashColors } from "../state/library";

const MOTIFS = ["rings", "sun", "stripes", "grid", "wave", "split"] as const;

export function albumColors(album?: Album | null): [string, string] {
  return album?.colors ?? hashColors(`${album?.artist ?? ""}${album?.title ?? ""}`);
}

export function Cover({
  album,
  size = "100%",
  radius = 14,
}: {
  album?: Album | null;
  size?: number | string;
  radius?: number;
}) {
  const label = album ? `${album.title} by ${album.artist}` : "No artwork";
  const style = {
    width: size,
    height: typeof size === "number" ? size : undefined,
    borderRadius: radius,
    display: "block",
    flexShrink: 0,
    aspectRatio: "1",
  } as const;

  if (album?.art) {
    return (
      <img
        src={artUrl(album.art)}
        alt={label}
        loading="lazy"
        decoding="async"
        draggable={false}
        style={{ ...style, objectFit: "cover", background: "var(--surface)" }}
      />
    );
  }

  const [a, b] = albumColors(album);
  const seed = album ? album.id : 0;
  const motif = MOTIFS[seed % MOTIFS.length];
  const id = `g-${seed}`;
  return (
    <svg viewBox="0 0 100 100" style={style} role="img" aria-label={label}>
      <defs>
        <linearGradient id={id} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor={a} />
          <stop offset="1" stopColor={b} />
        </linearGradient>
      </defs>
      <rect width="100" height="100" fill={`url(#${id})`} />
      {motif === "rings" &&
        [38, 28, 18, 8].map((r) => (
          <circle key={r} cx="62" cy="40" r={r} fill="none" stroke="#fff" strokeOpacity=".35" strokeWidth="1.5" />
        ))}
      {motif === "sun" && (
        <>
          <circle cx="50" cy="58" r="26" fill="#fff" fillOpacity=".85" />
          {[0, 1, 2, 3].map((i) => (
            <rect key={i} x="0" y={62 + i * 7} width="100" height={2 + i} fill={b} />
          ))}
        </>
      )}
      {motif === "stripes" &&
        [0, 1, 2, 3, 4, 5].map((i) => (
          <rect key={i} x={-20 + i * 22} y="-10" width="8" height="140" fill="#000" fillOpacity=".22" transform="rotate(25 50 50)" />
        ))}
      {motif === "grid" && (
        <>
          {[0, 1, 2, 3, 4, 5, 6].map((i) => (
            <line key={`v${i}`} x1={50 + (i - 3) * 30} y1="100" x2="50" y2="52" stroke="#fff" strokeOpacity=".45" />
          ))}
          {[0, 1, 2, 3].map((i) => (
            <line key={`h${i}`} x1="0" x2="100" y1={56 + i * i * 4 + i * 4} y2={56 + i * i * 4 + i * 4} stroke="#fff" strokeOpacity=".45" />
          ))}
          <circle cx="50" cy="36" r="16" fill="#fff" fillOpacity=".8" />
        </>
      )}
      {motif === "wave" &&
        [0, 1, 2, 3, 4].map((i) => (
          <path key={i} d={`M0 ${40 + i * 12} Q25 ${30 + i * 12} 50 ${40 + i * 12} T100 ${40 + i * 12}`} fill="none" stroke="#fff" strokeOpacity={0.15 + i * 0.12} strokeWidth="2.5" />
        ))}
      {motif === "split" && (
        <>
          <path d="M0 100 L100 0 L100 100 Z" fill="#000" fillOpacity=".25" />
          <circle cx="32" cy="34" r="12" fill="none" stroke="#fff" strokeWidth="3" strokeOpacity=".8" />
        </>
      )}
    </svg>
  );
}
