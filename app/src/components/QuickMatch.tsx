import type { MatchMode } from "../ipc";
import { safeName } from "../format";

/** Tramo `[inicio, fin)` del nombre que casa con `text` según `mode`, o `null`. */
export function matchRange(name: string, text: string, mode: MatchMode): [number, number] | null {
  if (!text) return null;
  const lower = name.toLowerCase();
  const needle = text.toLowerCase();
  if (lower.length !== name.length) return null;
  const at = mode === "start" ? (lower.startsWith(needle) ? 0 : -1) : mode === "end" ? (lower.endsWith(needle) ? lower.length - needle.length : -1) : lower.indexOf(needle);
  return at < 0 ? null : [at, at + needle.length];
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
