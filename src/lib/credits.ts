// Splitting a song's artist credit into the artists in it, so "Coldplay &
// BTS" and "Coldplay feat. Tove Lo" are filed under Coldplay rather than
// listed as artists of their own.

/** "feat.", "ft.", "featuring", "vs.", "with": what follows are guests. */
const GUESTS = /\s+[([]?(?:feat\.?|ft\.?|featuring|vs\.?|versus|with)\s+/i;
/** Between artists in a list: "&" " x " " and " (commas are handled first). */
const JOIN = /\s*(?:&|\s+x\s+|\s+and\s+)\s*/i;

const clean = (s: string) => s.replace(/[)\]]+$/, "").trim();

/**
 * The artists credited, main artist first. A list ("A, B", "A & B", "A x B")
 * is split only when one of its names is an artist in the library on its
 * own, so a band like "Simon & Garfunkel" or "Earth, Wind & Fire" stays whole.
 */
export function credits(credit: string, known: Set<string>): string[] {
  const [main, ...rest] = credit.split(GUESTS);
  const out: string[] = [];
  const add = (name: string) => {
    const n = clean(name);
    if (n && !out.includes(n)) out.push(n);
  };
  const isKnown = (n: string) => known.has(clean(n));
  const joined = (piece: string) => {
    const parts = piece.split(JOIN);
    return parts.length > 1 && parts.some(isKnown) ? parts : [piece];
  };
  const list = (s: string) => {
    const pieces = s.split(",").filter((p) => p.trim());
    const split = pieces.length > 1 && pieces.some((p) => isKnown(p) || joined(p).some(isKnown));
    for (const p of split ? pieces : [s]) joined(p).forEach(add);
  };
  list(main);
  // Guests are listed by name, so they're always split.
  for (const g of rest.join(", ").split(/\s*,\s*/)) {
    const parts = g.split(JOIN);
    (parts.length > 1 && !known.has(clean(g)) ? parts : [g]).forEach(add);
  }
  return out;
}

/** Every artist name that appears as a whole credit, for `credits`. */
export function knownArtists(names: Iterable<string>): Set<string> {
  const s = new Set<string>();
  for (const n of names) if (n) s.add(n.trim());
  return s;
}
