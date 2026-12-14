import { create } from "zustand";

const STORAGE_KEY = "dux.frequent.v1";
const MIN_USES = 2;

/** Comandos que no cuentan como frecuentes: se usan sin pensar (abrir, cambiar de panel, marcar) o ya tienen sitio fijo. */
const IGNORED = new Set(["dux.entry.open", "dux.panel.switch", "dux.select.toggle", "dux.app.quit", "dux.app.palette", "dux.app.settings"]);

interface FrequentState {
  counts: Record<string, number>;
  hidden: string[];
}

function load(): FrequentState {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "null") as Partial<FrequentState> | null;
    const counts: Record<string, number> = {};
    for (const [id, n] of Object.entries(raw?.counts ?? {})) if (typeof n === "number" && n > 0) counts[id] = Math.floor(n);
    const hidden = Array.isArray(raw?.hidden) ? raw.hidden.filter((x): x is string => typeof x === "string") : [];
    return { counts, hidden };
  } catch {
    return { counts: {}, hidden: [] };
  }
}

export const useFrequent = create<FrequentState>(load);

let saveTimer: ReturnType<typeof setTimeout> | null = null;

function save(): void {
  if (saveTimer) return;
  saveTimer = setTimeout(() => {
    saveTimer = null;
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(useFrequent.getState()));
    } catch {
      return;
    }
  }, 1000);
}

/** Cuenta un uso del comando `id`, salvo los que nunca se proponen como frecuentes. */
export function recordUse(id: string): void {
  if (IGNORED.has(id) || id.startsWith("dux.cursor.")) return;
  useFrequent.setState((s) => ({ counts: { ...s.counts, [id]: (s.counts[id] ?? 0) + 1 } }));
  save();
}

/** Deja de proponer `id` como frecuente (sus usos se siguen contando). */
export function hideFrequent(id: string): void {
  useFrequent.setState((s) => (s.hidden.includes(id) ? s : { hidden: [...s.hidden, id] }));
  save();
}

/** Olvida todos los usos y los comandos ocultos. */
export function resetFrequent(): void {
  useFrequent.setState({ counts: {}, hidden: [] });
  save();
}

/**
 * Los `n` comandos más usados (con al menos dos usos), del más al menos usado, sin los ocultos ni los de `exclude`.
 * A igualdad de usos, por identificador, para que el orden de la barra no baile.
 */
export function topFrequent(state: FrequentState, n: number, exclude: ReadonlySet<string>, known: (id: string) => boolean): string[] {
  if (n <= 0) return [];
  const hidden = new Set(state.hidden);
  return Object.entries(state.counts)
    .filter(([id, count]) => count >= MIN_USES && !hidden.has(id) && !exclude.has(id) && known(id))
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .slice(0, n)
    .map(([id]) => id);
}
