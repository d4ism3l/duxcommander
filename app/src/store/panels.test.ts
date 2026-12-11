import { describe, expect, it } from "vitest";

import { moveTab, reorderTab, usePanels, type Tab } from "./panels";

function setTabs(keys: number[], active: number): void {
  usePanels.setState((s) => ({
    panels: { ...s.panels, left: { ...s.panels.left, tabs: keys.map((key) => ({ ...s.panels.left.tabs[0], key }) as Tab), active } },
  }));
}

function order(): { keys: number[]; activeKey: number } {
  const p = usePanels.getState().panels.left;
  return { keys: p.tabs.map((tb) => tb.key), activeKey: p.tabs[p.active].key };
}

describe("reordenar pestañas", () => {
  it("mueve una pestaña arrastrada y conserva la activa", () => {
    setTabs([1, 2, 3, 4], 1);
    reorderTab("left", 0, 3);
    expect(order()).toEqual({ keys: [2, 3, 4, 1], activeKey: 2 });
    reorderTab("left", 3, 1);
    expect(order()).toEqual({ keys: [2, 1, 3, 4], activeKey: 2 });
    reorderTab("left", 0, 2);
    expect(order()).toEqual({ keys: [1, 3, 2, 4], activeKey: 2 });
  });

  it("ignora posiciones fuera de rango y los atajos siguen moviendo la activa", () => {
    setTabs([1, 2, 3], 0);
    reorderTab("left", 0, 5);
    reorderTab("left", -1, 1);
    expect(order()).toEqual({ keys: [1, 2, 3], activeKey: 1 });
    moveTab("left", 1);
    expect(order()).toEqual({ keys: [2, 1, 3], activeKey: 1 });
    moveTab("left", -5);
    expect(order()).toEqual({ keys: [2, 1, 3], activeKey: 1 });
  });
});
