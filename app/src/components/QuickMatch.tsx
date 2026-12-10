import type { MatchMode } from "../ipc";
import { safeName } from "../format";

/** Forma de comparar en la búsqueda rápida: sin acentos ni otras marcas y en minúsculas. */
export function fold(text: string): string {
  return text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

/** `fold` del nombre y, para cada unidad del resultado, dónde empieza y acaba su carácter en el original. */
function foldWithMap(name: string): { folded: string; from: number[]; to: number[] } {
  let folded = "";
  const from: number[] = [];
  const to: number[] = [];
  let at = 0;
  for (const ch of name) {
    const piece = fold(ch);
    for (let i = 0; i < piece.length; i++) {
      from.push(at);
      to.push(at + ch.length);
    }
    folded += piece;
    at += ch.length;
  }
  return { folded, from, to };
}

/** Tramo `[inicio, fin)` del nombre que casa con `text` según `mode` (sin mayúsculas ni acentos), o `null`. */
export function matchRange(name: string, text: string, mode: MatchMode): [number, number] | null {
  const needle = fold(text);
  if (!needle) return null;
  const { folded, from, to } = foldWithMap(name);
  const at = mode === "start" ? (folded.startsWith(needle) ? 0 : -1) : mode === "end" ? (folded.endsWith(needle) ? folded.length - needle.length : -1) : folded.indexOf(needle);
  return at < 0 ? null : [from[at], to[at + needle.length - 1]];
}

/**
 * Trozo mostrado del nombre (`shown`, que empieza en la posición `from` de `full`) con el
 * tramo de la búsqueda rápida resaltado. La búsqueda se hace sobre el nombre completo.
 */
export function QuickName({ full, shown, from = 0, text, mode }: { full: string; shown: string; from?: number; text: string; mode: MatchMode }) {
  const range = matchRange(full, text, mode);
  const start = range ? Math.max(range[0] - from, 0) : 0;
  const end = range ? Math.min(range[1] - from, shown.length) : 0;
  if (!range || start >= end) return <>{safeName(shown)}</>;
  return (
    <>
      {safeName(shown.slice(0, start))}
      <mark className="quick-hit">{safeName(shown.slice(start, end))}</mark>
      {safeName(shown.slice(end))}
    </>
  );
}
