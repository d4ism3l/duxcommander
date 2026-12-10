import { describe, expect, it } from "vitest";

import { commentLine, defaultColumns, gridTemplate, pathMatches, resolveColumns } from "./columns";
import { columnProblems } from "./components/Columns";
import { DEFAULT_SETTINGS } from "./defaults";
import type { Settings } from "./ipc";

const settings = (patch: Partial<Settings>): Settings => ({ ...structuredClone(DEFAULT_SETTINGS), ...patch });

describe("máscaras de ruta", () => {
  it("* y ? no cruzan carpetas; ** sí; sin mayúsculas; \\ como /", () => {
    expect(pathMatches("/home/*/Fotos", "/home/ana/fotos")).toBe(true);
    expect(pathMatches("/home/*/Fotos", "/home/ana/x/Fotos")).toBe(false);
    expect(pathMatches("/home/**/Fotos", "/home/ana/x/Fotos")).toBe(true);
    expect(pathMatches("/srv/web?", "/srv/web1")).toBe(true);
    expect(pathMatches("/srv/web?", "/srv/web12")).toBe(false);
    expect(pathMatches("C:\\Datos\\**", "c:/datos/2024/enero")).toBe(true);
    expect(pathMatches("/a/b.c", "/a/bxc")).toBe(false);
  });

  it("/** casa con la carpeta y todo lo de dentro, pero no con vecinas", () => {
    expect(pathMatches("/home/ana/Fotos/**", "/home/ana/Fotos")).toBe(true);
    expect(pathMatches("/home/ana/Fotos/**", "/home/ana/Fotos/2024/verano")).toBe(true);
    expect(pathMatches("/home/ana/Fotos/**", "/home/ana/FotosViejas")).toBe(false);
  });
});

describe("juego de columnas de una pestaña", () => {
  const s = settings({
    column_sets: [{ name: "Fotos", columns: ["size", "comment"] }, { name: "Código", columns: ["ext", "date"] }],
    view_modes: [{ mask: "/home/*/Fotos/**", set: "Fotos" }, { mask: "/home/**", set: "Código" }],
  });

  it("según la ruta gana el primer modo que casa", () => {
    expect(resolveColumns(s, "/home/ana/Fotos/2024", null)).toEqual({ set: "Fotos", auto: true, columns: ["size", "comment"] });
    expect(resolveColumns(s, "/home/ana/src", null).set).toBe("Código");
    expect(resolveColumns(s, "/etc", null)).toEqual({ set: null, auto: false, columns: defaultColumns(s.panels) });
  });

  it("la elección de la pestaña manda; un juego borrado vuelve al predeterminado", () => {
    expect(resolveColumns(s, "/home/ana/Fotos", "").set).toBeNull();
    expect(resolveColumns(s, "/etc", "Código")).toEqual({ set: "Código", auto: false, columns: ["ext", "date"] });
    expect(resolveColumns(s, "/etc", "no existe").set).toBeNull();
  });

  it("predeterminadas desde los ajustes y plantilla de la rejilla", () => {
    const p = { ...DEFAULT_SETTINGS.panels, show_ext: true, show_size: false, show_date: true, show_attr: false, show_comment: true };
    expect(defaultColumns(p)).toEqual(["ext", "date", "comment"]);
    expect(gridTemplate(["ext", "comment"])).toBe("minmax(0, 1fr) max-content minmax(0, 0.8fr)");
  });

  it("primera línea del comentario", () => {
    expect(commentLine(undefined)).toBe("");
    expect(commentLine("uno")).toBe("uno");
    expect(commentLine("uno\ndos")).toBe("uno …");
  });

  it("problemas al guardar", () => {
    expect(columnProblems([{ name: "A", columns: [] }], [{ mask: "/x/**", set: "A" }])).toEqual([]);
    expect(columnProblems([{ name: " ", columns: [] }], [])).toEqual(["cols.err.noName"]);
    expect(columnProblems([{ name: "A", columns: [] }, { name: "a", columns: [] }], [])).toEqual(["cols.err.dupName"]);
    expect(columnProblems([{ name: "A", columns: [] }], [{ mask: "", set: "B" }])).toEqual(["cols.err.noMask", "cols.err.noSet"]);
  });
});
