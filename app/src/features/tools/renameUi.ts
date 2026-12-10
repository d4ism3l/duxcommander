import type { RenamePreset } from "../../ipc";
import type { CaseMode, RenameRules } from "./api";

export const CASES: CaseMode[] = ["unchanged", "lower", "upper", "first_of_each_word", "first_letter"];

export const initialRules = (): RenameRules => ({
  name_template: "[N]", ext_template: "[E]", search: "", replace: "", regex: false, case_sensitive: false,
  only_first: false, include_ext: true, counter_start: 1, counter_step: 1, counter_digits: 1, case: "unchanged",
  manual_names: [], tz_offset_min: new Date().getTimezoneOffset(),
});

/** Inserta `marker` en `text` sustituyendo la selección `[start, end)`; devuelve el texto y el cursor. */
export function insertMarker(text: string, start: number, end: number, marker: string): { text: string; caret: number } {
  const a = Math.max(0, Math.min(start, text.length));
  const b = Math.max(a, Math.min(end, text.length));
  return { text: text.slice(0, a) + marker + text.slice(b), caret: a + marker.length };
}

/** Marcador de rango de TC para los caracteres `from`…`to` (desde 1, ambos incluidos). */
export function rangeMarker(field: "N" | "E", from: number, to: number): string {
  const [a, b] = from <= to ? [from, to] : [to, from];
  return a === b ? `[${field}${a}]` : `[${field}${a}-${b}]`;
}

/** Longitud del principio y del final que comparten dos nombres, para resaltar lo que cambia. */
export function changedSpan(from: string, to: string): { head: number; tail: number } {
  const a = [...from];
  const b = [...to];
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
  return { head, tail };
}

/** Lista de «Editar nombres»: una línea por elemento; da error si no cuadra el número de líneas. */
export function parseNameList(text: string, count: number): { names: string[] } | { error: "lines"; got: number } {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  while (lines.length > count && lines[lines.length - 1] === "") lines.pop();
  if (lines.length !== count) return { error: "lines", got: lines.length };
  return { names: lines };
}

export function presetFromRules(name: string, r: RenameRules): RenamePreset {
  return {
    name, name_template: r.name_template, ext_template: r.ext_template, search: r.search, replace: r.replace, regex: r.regex,
    case_sensitive: r.case_sensitive, only_first: r.only_first, include_ext: r.include_ext, counter_start: r.counter_start,
    counter_step: r.counter_step, counter_digits: r.counter_digits, case: r.case,
  };
}

export function rulesFromPreset(p: RenamePreset): RenameRules {
  const base = initialRules();
  const { name: _name, ...rest } = p;
  return { ...base, ...rest, case: CASES.includes(p.case as CaseMode) ? (p.case as CaseMode) : "unchanged" };
}
