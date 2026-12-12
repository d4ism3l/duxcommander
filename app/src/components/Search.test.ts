import { describe, expect, it } from "vitest";

import { activeFilters, buildSearchQuery, dayMs, EMPTY_FORM, flattenGroups, rangeError, toBytes, wastedBytes, renamableFiles } from "./Search";
import { renamedPairs } from "../features/tools/Rename";

describe("duplicados en la búsqueda", () => {
  const groups = [
    { size: 100, files: ["/a/x", "/b/x", "/c/x"] },
    { size: 10, files: ["/a/y", "/b/y"] },
  ];

  it("cada grupo es una cabecera seguida de sus ficheros", () => {
    const rows = flattenGroups(groups);
    expect(rows.map((r) => (r.kind === "group" ? `#${r.count}` : r.path))).toEqual(["#3", "/a/x", "/b/x", "/c/x", "#2", "/a/y", "/b/y"]);
    expect(rows[5]).toEqual({ kind: "file", group: 1, size: 10, path: "/a/y" });
  });

  it("lo recuperable deja una copia de cada grupo", () => {
    expect(wastedBytes(groups)).toBe(210);
    expect(wastedBytes([])).toBe(0);
  });
});

describe("filtros de la búsqueda", () => {
  it("las fechas son días locales completos", () => {
    expect(dayMs("2026-03-05")).toBe(new Date(2026, 2, 5).getTime());
    expect(dayMs("2026-03-05", true)).toBe(new Date(2026, 2, 6).getTime() - 1);
    expect(dayMs("")).toBeNull();
    expect(dayMs("5/3/2026")).toBeNull();
  });

  it("el formulario se traduce a la consulta: KB a bytes, fechas, antigüedad y atributos", () => {
    const q = buildSearchQuery({
      ...EMPTY_FORM, min_size: 2, max_size: 10, date_mode: "between", date_from: "2026-01-01", date_to: "",
      readonly: "no", only_hidden: true,
    }, "/r");
    expect([q.min_size, q.max_size]).toEqual([2048, 10240]);
    expect([q.modified_from_ms, q.modified_to_ms]).toEqual([new Date(2026, 0, 1).getTime(), null]);
    expect([q.attr_readonly, q.attr_hidden, q.include_hidden, q.newer_amount]).toEqual([false, true, true, null]);
    expect(buildSearchQuery({ ...EMPTY_FORM, archives: true }, "/r").archives).toBe(true);
    expect(buildSearchQuery({ ...EMPTY_FORM, archives: true, text: "x" }, "/r").archives).toBe(false);
    expect(buildSearchQuery(EMPTY_FORM, "/r").use_index).toBe(false);
    expect(buildSearchQuery(EMPTY_FORM, "/r", true).use_index).toBe(true);
    expect(buildSearchQuery({ ...EMPTY_FORM, text: "x" }, "/r", true).use_index).toBe(false);
    expect(buildSearchQuery({ ...EMPTY_FORM, archives: true }, "/r", true).use_index).toBe(false);
    const n = buildSearchQuery({ ...EMPTY_FORM, date_mode: "newer", newer_amount: 3, newer_unit: "weeks", date_from: "2026-01-01" }, "/r");
    expect([n.newer_amount, n.newer_unit, n.modified_from_ms, n.attr_readonly, n.attr_hidden]).toEqual([3, "weeks", null, null, null]);
  });

  it("el tamaño se pasa a bytes según la unidad elegida", () => {
    expect([toBytes(2, "KB"), toBytes(1.5, "MB"), toBytes(1, "GB"), toBytes(1, "TB"), toBytes(null, "GB")]).toEqual([2048, 1572864, 1024 ** 3, 1024 ** 4, null]);
    const q = buildSearchQuery({ ...EMPTY_FORM, min_size: 0.5, max_size: 2, size_unit: "GB" }, "/r");
    expect([q.min_size, q.max_size]).toEqual([1024 ** 3 / 2, 2 * 1024 ** 3]);
  });

  it("avisa de rangos al revés antes de buscar", () => {
    expect(rangeError({ ...EMPTY_FORM, min_size: 5, max_size: 1 })).toBe("search_size_range");
    expect(rangeError({ ...EMPTY_FORM, date_mode: "between", date_from: "2026-02-01", date_to: "2026-01-01" })).toBe("search_date_range");
    expect(rangeError({ ...EMPTY_FORM, date_mode: "between", date_from: "2026-01-01", date_to: "2026-01-01" })).toBeNull();
    expect(rangeError({ ...EMPTY_FORM, dupes: true, min_size: 5, max_size: 1 })).toBeNull();
  });

  it("cuenta los filtros puestos", () => {
    expect(activeFilters(EMPTY_FORM)).toBe(0);
    expect(activeFilters({ ...EMPTY_FORM, date_mode: "newer" })).toBe(0);
    expect(activeFilters({ ...EMPTY_FORM, max_size: 1, date_mode: "between", date_to: "2026-01-01", readonly: "yes", only_hidden: true })).toBe(4);
  });
});

describe("renombrar la lista de resultados", () => {
  it("solo entran los ficheros, y en duplicados todos los del grupo", () => {
    const m = (path: string, dir = false) => ({ path, dir, size: 3, mtime: 5, line: null });
    expect(renamableFiles([m("/a/x.txt"), m("/a/sub", true), m("/b/y.txt")], null).map((f) => f.path)).toEqual(["/a/x.txt", "/b/y.txt"]);
    expect(renamableFiles([], [{ size: 9, files: ["/a/1", "/b/1"] }])).toEqual([
      { path: "/a/1", dir: false, size: 9, mtime: null },
      { path: "/b/1", dir: false, size: 9, mtime: null },
    ]);
  });

  it("los pares renombrados salen de las filas ok, y ninguno si se quedó a medias", () => {
    const rows = [{ to: "uno-x.txt", status: "ok" }, { to: "y.txt", status: "unchanged" }, { to: "dos-z.txt", status: "ok" }];
    const paths = ["/d/uno/x.txt", "/d/y.txt", "/d/dos/z.txt"];
    expect(renamedPairs(paths, rows, 2)).toEqual([["/d/uno/x.txt", "/d/uno/uno-x.txt"], ["/d/dos/z.txt", "/d/dos/dos-z.txt"]]);
    expect(renamedPairs(paths, rows, 1)).toEqual([]);
  });
});
