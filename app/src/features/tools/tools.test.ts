import { describe, expect, it } from "vitest";

import type { SyncItem } from "./api";
import { en, es } from "./i18n";
import { PART_SIZES, partBytes } from "./Split";
import { actionsFor, nextAction } from "./Sync";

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
