import { describe, expect, it, vi } from "vitest";

import { usePanels, type Tab } from "../../store/panels";
import { newLocalTerminal } from "./store";

vi.mock("./sessions", () => ({ focusInTerminal: () => false }));

function tabAt(path: string, remote: boolean): Tab {
  const base = usePanels.getState().panels.left.tabs[0];
  return { ...base, key: Math.floor(Math.random() * 1e9), path, term: null, listing: { id: 1, path, total: 0, remote, archive: null } } as unknown as Tab;
}

describe("nueva terminal local", () => {
  it("desde una pestaña remota abre una pestaña local en la carpeta del otro panel o en la personal", () => {
    usePanels.setState((s) => ({
      activeSide: "left",
      roots: { home: "/home/yo", roots: [] },
      panels: {
        left: { ...s.panels.left, tabs: [tabAt("sftp://yo@web/srv", true)], active: 0 },
        right: { ...s.panels.right, tabs: [tabAt("/home/yo/proyectos", false)], active: 0 },
      },
    }));
    newLocalTerminal();
    let left = usePanels.getState().panels.left;
    expect(left.tabs).toHaveLength(2);
    expect(left.tabs[left.active].term).toMatchObject({ remote: false, title: "proyectos" });
    expect(left.tabs[left.active].path).toBe("/home/yo/proyectos");

    usePanels.setState((s) => ({ panels: { ...s.panels, right: { ...s.panels.right, tabs: [tabAt("sftp://yo@db/var", true)], active: 0 } } }));
    usePanels.setState((s) => ({ panels: { ...s.panels, left: { ...s.panels.left, tabs: [tabAt("sftp://yo@web/srv", true)], active: 0 } } }));
    newLocalTerminal();
    left = usePanels.getState().panels.left;
    expect(left.tabs[left.active].path).toBe("/home/yo");
    expect(left.tabs[left.active].term?.remote).toBe(false);
  });
});
