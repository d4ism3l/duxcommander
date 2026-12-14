import { describe, expect, it, vi } from "vitest";

import { copyTab, transferTab, usePanels, type Side, type Tab } from "./panels";
import { dragIndices } from "./dnd";
import { topFrequent } from "./frequent";

vi.mock("../features/term/sessions", () => ({ focusInTerminal: () => false }));

function tab(key: number, group: number | null = null, term = false): Tab {
  const base = usePanels.getState().panels.left.tabs[0];
  return {
    ...base, key, group, split: "row", weight: 1, path: `/d${key}`,
    term: term ? { title: "sh", remote: false, state: "running", cwd: `/t${key}` } : null,
    listing: term ? null : { id: key, path: `/d${key}`, total: 3 },
  } as unknown as Tab;
}

function setPanels(left: Tab[], leftActive: number, right: Tab[], rightActive: number): void {
  usePanels.setState((s) => ({
    activeSide: "left",
    panels: { left: { ...s.panels.left, tabs: left, active: leftActive }, right: { ...s.panels.right, tabs: right, active: rightActive } },
  }));
}

function keys(side: Side) {
  const p = usePanels.getState().panels[side];
  return { keys: p.tabs.map((t) => t.key), active: p.tabs[p.active].key };
}

describe("pasar pestañas al otro panel", () => {
  it("la pestaña queda en el hueco elegido del otro panel, activa, y el foco pasa a ese panel", () => {
    setPanels([tab(1), tab(2), tab(3)], 1, [tab(10), tab(11)], 0);
    transferTab("left", 1, 1);
    expect(keys("left")).toEqual({ keys: [1, 3], active: 1 });
    expect(keys("right")).toEqual({ keys: [10, 2, 11], active: 2 });
    expect(usePanels.getState().activeSide).toBe("right");
  });

  it("un grupo de vistas pasa entero y conserva la vista enfocada", () => {
    setPanels([tab(1), tab(2, 7), tab(3, 7)], 2, [tab(10)], 0);
    transferTab("left", 1, 1);
    expect(keys("left")).toEqual({ keys: [1], active: 1 });
    expect(keys("right")).toEqual({ keys: [10, 2, 3], active: 3 });
  });

  it("si el panel se queda sin pestañas abre una nueva en la carpeta de la que se fue; una terminal conserva su clave", () => {
    setPanels([tab(5, null, true)], 0, [tab(10)], 0);
    transferTab("left", 0, 0);
    const left = usePanels.getState().panels.left.tabs;
    expect(left).toHaveLength(1);
    expect(left[0].path).toBe("/t5");
    expect(left[0].term).toBeNull();
    expect(keys("right")).toEqual({ keys: [5, 10], active: 5 });
  });
});

describe("copiar pestañas con Ctrl", () => {
  it("la copia va al otro panel con su carpeta, vista e historial, sin marcas ni bloqueo, y la original no cambia", () => {
    const original = { ...tab(2), view: "brief", sort: "size", history: ["/a", "/d2"], historyPos: 1, selected: new Set([1]), locked: true } as unknown as Tab;
    setPanels([tab(1), original], 1, [tab(10)], 0);
    copyTab("left", 1, "right", 1);
    expect(keys("left")).toEqual({ keys: [1, 2], active: 2 });
    const right = usePanels.getState().panels.right;
    const copy = right.tabs[1];
    expect(right.active).toBe(1);
    expect(copy.key).not.toBe(2);
    expect(copy).toMatchObject({ path: "/d2", view: "brief", sort: "size", history: ["/a", "/d2"], historyPos: 1, locked: false, term: null });
    expect(copy.selected.size).toBe(0);
    expect(usePanels.getState().activeSide).toBe("right");
  });

  it("dentro del mismo panel la copia queda en el hueco elegido; un grupo se copia entero con grupo nuevo", () => {
    setPanels([tab(1), tab(2, 7), tab(3, 7)], 2, [tab(10)], 0);
    copyTab("left", 1, "left", 0);
    const left = usePanels.getState().panels.left.tabs;
    expect(left).toHaveLength(5);
    expect(left.slice(2).map((t) => t.key)).toEqual([1, 2, 3]);
    expect(left[0].group).toBe(left[1].group);
    expect(left[0].group).not.toBe(7);
    expect(left.slice(0, 2).map((t) => t.path)).toEqual(["/d2", "/d3"]);
    expect(usePanels.getState().panels.left.active).toBe(1);
  });

  it("de una terminal sale una terminal nueva en su carpeta, sin tocar la original", () => {
    setPanels([tab(5, null, true)], 0, [tab(10)], 0);
    copyTab("left", 0, "right", 0);
    expect(keys("left")).toEqual({ keys: [5], active: 5 });
    const copy = usePanels.getState().panels.right.tabs[0];
    expect(copy.key).not.toBe(5);
    expect(copy.path).toBe("/t5");
    expect(copy.term).toMatchObject({ remote: false, state: "starting", cwd: null });
  });
});

describe("arrastrar ficheros", () => {
  it("se arrastran las marcadas si la fila lo está y, si no, solo la fila", () => {
    const t = { ...tab(1), selected: new Set([2, 0]) } as unknown as Tab;
    const noParent = (x: Tab) => ({ ...x, listing: { ...x.listing!, parent: null } }) as Tab;
    expect(dragIndices(noParent(t), 2)).toEqual([0, 2]);
    expect(dragIndices(noParent(t), 1)).toEqual([1]);
    expect(dragIndices(noParent(t), 7)).toEqual([]);
  });
});

describe("comandos frecuentes", () => {
  it("salen los más usados con al menos dos usos, sin ocultos, fijos ni desconocidos, y con orden estable", () => {
    const counts = { a: 5, b: 2, c: 9, d: 1, e: 2, f: 7, g: 4 };
    const top = topFrequent({ counts, hidden: ["f"] }, 4, new Set(["c"]), (id) => id !== "g");
    expect(top).toEqual(["a", "b", "e"]);
    expect(topFrequent({ counts, hidden: [] }, 0, new Set(), () => true)).toEqual([]);
  });
});
