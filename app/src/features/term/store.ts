import { activeTab, activateTab, addTerminalTab, closeTab, other, setActiveSide, usePanels } from "../../store/panels";
import { currentT } from "../../store/settings";
import { toast } from "../../store/ui";
import { focusInTerminal } from "./sessions";

/** Abre una terminal en una pestaña del panel activo, en su carpeta (local, o SSH si es SFTP). */
export function newTerminal(): void {
  const side = usePanels.getState().activeSide;
  const tab = activeTab(side);
  const listing = tab.listing;
  if (listing?.archive) {
    toast(currentT()("error.terminal_archive"), "error");
    return;
  }
  const path = tab.term ? (tab.term.cwd ?? tab.path) : (listing?.path ?? tab.path);
  if (!path) return;
  const title = path.replace(/[/\\]+$/, "").split(/[/\\]/).pop() || path;
  addTerminalTab(side, path, { title, remote: tab.term ? tab.term.remote : !!listing?.remote, state: "starting", cwd: null });
}

/** Desde una terminal, pasa al otro panel; desde los ficheros, va a la última terminal del panel o abre una. */
export function toggleTerminal(): void {
  const side = usePanels.getState().activeSide;
  if (activeTab(side).term && focusInTerminal()) {
    (document.activeElement as HTMLElement).blur();
    setActiveSide(other(side));
    return;
  }
  const tabs = usePanels.getState().panels[side].tabs;
  const last = tabs.map((t, i) => (t.term ? i : -1)).filter((i) => i >= 0).pop();
  if (last == null) newTerminal();
  else activateTab(side, last);
}

export function closeActiveTerminal(): void {
  const side = usePanels.getState().activeSide;
  if (activeTab(side).term) closeTab(side);
}
