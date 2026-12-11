import { describe, expect, it, vi } from "vitest";

import { activateEntry, closeEntry, closeTab, normalizeGroups, reorderTab, tabEntries, usePanels, type Tab } from "./panels";
import { focusMember, rotateGroup, unsplit } from "./groups";

vi.mock("../features/term/sessions", () => ({ focusInTerminal: () => false }));

function tab(key: number, group: number | null = null): Tab {
  const base = usePanels.getState().panels.left.tabs[0];
  return { ...base, key, group, split: "row", weight: 1, term: null, listing: { id: key, path: `/d${key}`, total: 0 } } as unknown as Tab;
}

function setTabs(tabs: Tab[], active: number): void {
  usePanels.setState((s) => ({ activeSide: "left", panels: { ...s.panels, left: { ...s.panels.left, tabs, active } } }));
}

function state() {
  const p = usePanels.getState().panels.left;
  return { keys: p.tabs.map((t) => t.key), groups: p.tabs.map((t) => t.group), active: p.tabs[p.active].key };
}

describe("grupos de vistas divididas", () => {
  it("la tira muestra cada grupo como una sola entrada y se reordena por entradas", () => {
    setTabs([tab(1), tab(2, 7), tab(3, 7), tab(4)], 2);
    expect(tabEntries(usePanels.getState().panels.left.tabs)).toEqual([[0], [1, 2], [3]]);
    reorderTab("left", 1, 2);
    expect(state()).toMatchObject({ keys: [1, 4, 2, 3], active: 3 });
    reorderTab("left", 2, 0);
    expect(state()).toMatchObject({ keys: [2, 3, 1, 4], active: 3 });
  });

  it("al cerrar una vista el foco pasa a otra del grupo y un grupo de una sola vista se deshace", () => {
    setTabs([tab(1), tab(2, 7), tab(3, 7), tab(4)], 2);
    closeTab("left", 2);
    expect(state()).toEqual({ keys: [1, 2, 4], groups: [null, null, null], active: 2 });
  });

  it("cerrar la entrada de un grupo cierra todas sus vistas", () => {
    setTabs([tab(1), tab(2, 7), tab(3, 7), tab(5, 7), tab(4)], 0);
    closeEntry("left", 1);
    expect(state().keys).toEqual([1, 4]);
  });

  it("volver a un grupo desde la tira enfoca su última vista enfocada", () => {
    setTabs([tab(1), tab(2, 8), tab(3, 8), tab(5, 8)], 1);
    focusMember("left", 1);
    focusMember("left", 1);
    expect(state().active).toBe(5);
    focusMember("left", 1);
    expect(state().active).toBe(2);
    focusMember("left", -1);
    expect(state().active).toBe(5);
    activateEntry("left", 0);
    expect(state().active).toBe(1);
    activateEntry("left", 1);
    expect(state().active).toBe(5);
  });

  it("girar cambia la orientación y deshacer deja las vistas como pestañas sueltas", () => {
    setTabs([tab(1), tab(2, 9), tab(3, 9)], 1);
    rotateGroup("left");
    expect(usePanels.getState().panels.left.tabs[2].split).toBe("column");
    unsplit("left");
    expect(state()).toEqual({ keys: [1, 2, 3], groups: [null, null, null], active: 2 });
  });

  it("normalizar deshace grupos de una vista o con miembros separados", () => {
    const out = normalizeGroups([tab(1, 3), tab(2), tab(3, 3), tab(4, 5), tab(5, 5), tab(6, 6)]);
    expect(out.map((t) => t.group)).toEqual([null, null, null, 5, 5, null]);
  });
});
