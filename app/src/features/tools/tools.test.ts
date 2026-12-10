import { describe, expect, it } from "vitest";

import type { SyncItem } from "./api";
import { en, es } from "./i18n";
import { PART_SIZES, partBytes } from "./Split";
import { actionsFor, nextAction } from "./Sync";
import type { DiffRow } from "./api";
import { hunkStarts, safeLine, visibleRows } from "./Diff";

const file = { kind: "file" as const, size: 1, mtime: 0 };
const item = (left: boolean, right: boolean, action: SyncItem["action"]): SyncItem => ({
  rel: "a", class: "different", action, left: left ? file : null, right: right ? file : null, content_skipped: false,
});

describe("herramientas", () => {
  it("el ciclo de acciones solo ofrece lo que es posible en cada elemento", () => {
    expect(actionsFor(item(true, true, "skip"))).toEqual(["copy_to_right", "copy_to_left", "skip", "delete_left", "delete_right"]);
    expect(actionsFor(item(true, false, "skip"))).toEqual(["copy_to_right", "skip", "delete_left"]);
    expect(actionsFor(item(false, true, "skip"))).toEqual(["copy_to_left", "skip", "delete_right"]);
  });

  it("el ciclo avanza copiar, omitir, borrar y vuelve a empezar; un conflicto pasa a la primera acción", () => {
    expect(nextAction(item(true, false, "copy_to_right"))).toBe("skip");
    expect(nextAction(item(true, false, "skip"))).toBe("delete_left");
    expect(nextAction(item(true, false, "delete_left"))).toBe("copy_to_right");
    expect(nextAction(item(true, true, "conflict"))).toBe("copy_to_right");
  });

  it("el tamaño del trozo sale de la lista o del valor a medida", () => {
    expect(partBytes("100", "", "mb")).toBe(100 * 1024 * 1024);
    expect(partBytes("fat32", "", "mb")).toBe(4294967295);
    expect(partBytes("custom", "1,5", "kb")).toBe(1536);
    expect(partBytes("custom", "2", "gb")).toBe(2 * 1024 ** 3);
    for (const bad of ["", "0", "-3", "abc", "1e400"]) expect(partBytes("custom", bad, "mb")).toBeNull();
    expect(PART_SIZES.every((p) => `tools.split.size.${p.key}` in es)).toBe(true);
  });

  it("los textos están en los dos idiomas", () => {
    expect(Object.keys(en).sort()).toEqual(Object.keys(es).sort());
  });
});

describe("comparar por contenido", () => {
  const row = (kind: DiffRow["kind"], i: number): DiffRow => ({ kind, left: kind === "insert" ? null : i, right: kind === "delete" ? null : i });
  const rows: DiffRow[] = Array.from({ length: 20 }, (_, i) => row(i === 10 ? "change" : i === 11 ? "insert" : i === 18 ? "delete" : "equal", i));

  it("muestra todas las filas o solo las diferencias con tres de contexto", () => {
    expect(visibleRows(rows, false)).toHaveLength(20);
    const only = visibleRows(rows, true);
    expect(only[0]).toEqual({ gap: 7 });
    const indices = only.flatMap((s) => ("row" in s ? [s.index] : []));
    expect(indices).toEqual([7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19]);
    expect(only.filter((s) => "gap" in s)).toHaveLength(1);
  });

  it("un bloque por cada tramo seguido de diferencias", () => {
    expect(hunkStarts(visibleRows(rows, false))).toEqual([10, 18]);
    const only = visibleRows(rows, true);
    expect(hunkStarts(only).map((i) => ("row" in only[i] ? only[i].index : -1))).toEqual([10, 18]);
    expect(hunkStarts(visibleRows([row("equal", 0)], true))).toEqual([]);
  });
});

describe("líneas seguras", () => {
  it("conserva el tabulador y hace visibles los caracteres bidi", () => {
    expect(safeLine("a\tb")).toBe("a\tb");
    expect(safeLine("x‮y")).toBe("x⟨U+202E⟩y");
  });
});

describe("renombrado múltiple: ayudas de la interfaz", () => {
  it("inserta marcadores, arma rangos y resalta lo que cambia", async () => {
    const { insertMarker, rangeMarker, changedSpan, parseNameList, presetFromRules, rulesFromPreset, initialRules } = await import("./renameUi");
    expect(insertMarker("[N]_x", 3, 3, "[C]")).toEqual({ text: "[N][C]_x", caret: 6 });
    expect(insertMarker("abc", 1, 2, "[E]")).toEqual({ text: "a[E]c", caret: 4 });
    expect(rangeMarker("N", 5, 2)).toBe("[N2-5]");
    expect(rangeMarker("E", 1, 1)).toBe("[E1]");
    expect(changedSpan("build_4.dat", "img_4.dat")).toEqual({ head: 0, tail: 6 });
    expect(changedSpan("año.txt", "año.txt")).toEqual({ head: 7, tail: 0 });
    expect(parseNameList("a\r\nb\n\n", 2)).toEqual({ names: ["a", "b"] });
    expect(parseNameList("a\nb\nc", 2)).toEqual({ error: "lines", got: 3 });
    const r = { ...initialRules(), name_template: "[N]-[C]", only_first: true, manual_names: ["x"] };
    const back = rulesFromPreset(presetFromRules("P", r));
    expect(back.name_template).toBe("[N]-[C]");
    expect(back.only_first).toBe(true);
    expect(back.manual_names).toEqual([]);
    expect(rulesFromPreset({ ...presetFromRules("P", r), case: "raro" }).case).toBe("unchanged");
  });
});
