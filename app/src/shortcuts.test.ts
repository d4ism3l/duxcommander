import { describe, expect, it } from "vitest";

import { COMMANDS, DESKTOP_KEYS, shownKey } from "./commands";

describe("atajos de teclado", () => {
  it("ningún atajo lo tienen dos comandos", () => {
    const owners = new Map<string, string[]>();
    for (const c of COMMANDS) for (const k of c.keys ?? []) owners.set(k, [...(owners.get(k) ?? []), c.id]);
    const repeated = [...owners].filter(([, ids]) => ids.length > 1);
    expect(repeated).toEqual([]);
  });

  it("cada comando con atajo tiene uno que no se queda el escritorio, salvo salir (Alt+F4 cierra igual)", () => {
    const blocked = COMMANDS.filter((c) => c.keys?.length && c.keys.every((k) => DESKTOP_KEYS.has(k)) && c.id !== "dux.app.quit").map((c) => c.id);
    expect(blocked).toEqual([]);
  });

  it("los menús enseñan el atajo que funciona: comprimir con Shift+F5 y buscar con Ctrl+Shift+F", () => {
    expect(shownKey("dux.archive.pack", {})).toBe("Shift+F5");
    expect(shownKey("dux.search.files", {})).toBe("Ctrl+Shift+F");
    expect(shownKey("dux.archive.pack", { "dux.archive.pack": "Alt+F5" })).toBe("Alt+F5");
  });
});
