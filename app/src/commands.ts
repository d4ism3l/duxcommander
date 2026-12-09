import { getCurrentWindow } from "@tauri-apps/api/window";

import { errorText } from "./errors";
import { api, isTauri } from "./ipc";
import { openOpDialog, startJob, targetsOf, useOps } from "./store/ops";
import { PALETTES } from "./palettes";
import {
  activateTab, activeTab, addTab, closeTab, entryIndexOfRow, getEntry, goHistory, goParent, goTo, makeDir, moveCursor, openRow, other,
  navigate, refresh, rowCount, selectAll, selectByMask, setActiveSide, setCursor, setSort, swapPanels, targetEqualsSource,
  toggleSelectRow, usePanels,
} from "./store/panels";
import { currentT, isDark, setSetting, updateSettings, useSettings } from "./store/settings";
import { openSettings, toast, useUi } from "./store/ui";

export interface Command {
  id: string;
  /** Atajos por defecto; el primero se muestra en los menús. */
  keys?: string[];
  /** Fase del plan en la que llega un comando aún no disponible. */
  phase?: string;
  /** No aparece en la paleta ni en la página de teclado (movimiento del cursor). */
  internal?: boolean;
  run?: () => void | Promise<void>;
}

const side = () => usePanels.getState().activeSide;
const visible = () => Math.max(1, usePanels.getState().panels[side()].visibleRows - 1);

function promptMkdir(): void {
  const t = currentT();
  useUi.setState({
    prompt: {
      title: t("prompt.mkdir.title"),
      label: t("prompt.mkdir.label"),
      initial: "",
      submit: async (value) => {
        try {
          await makeDir(side(), value.trim());
          toast(currentT()("toast.created", { name: value.trim() }));
          return null;
        } catch (e) {
          return String(e);
        }
      },
    },
  });
}

function promptRename(): void {
  const t = currentT();
  const s = side();
  const tab = activeTab(s);
  const targets = targetsOf(s);
  if (!targets || targets.indices.length !== 1 || !targets.single) return;
  const index = targets.indices[0];
  useUi.setState({
    prompt: {
      title: t("prompt.rename.title"),
      label: t("prompt.rename.label"),
      initial: targets.single,
      submit: async (value) => {
        const name = value.trim();
        if (name === targets.single) return null;
        try {
          const renamed = await api.rename(targets.listingId, index, name);
          await navigate(s, tab.key, { path: tab.path }, { focusName: renamed, history: "keep" });
          if (activeTab(other(s)).path === tab.path) void refresh(other(s));
          return null;
        } catch (e) {
          return String(e);
        }
      },
    },
  });
}

function startOp(kind: "copy" | "move" | "delete", permanent = false): void {
  const behavior = useSettings.getState().settings.behavior;
  if (!openOpDialog(kind, permanent)) return;
  if (kind === "delete" && !behavior.confirm_delete && !permanent && behavior.delete_to_trash) {
    const d = useOps.getState().dialog;
    if (d) void startJob(d, "", "skip", true);
  }
}

function promptMask(add: boolean): void {
  const t = currentT();
  const s = side();
  useUi.setState({
    prompt: {
      title: t(add ? "prompt.mask.add" : "prompt.mask.remove"),
      label: t("prompt.mask.label"),
      initial: lastMask,
      submit: async (value) => {
        try {
          await selectByMask(s, value, add);
          lastMask = value;
          return null;
        } catch (e) {
          return String(e);
        }
      },
    },
  });
}

async function copyToClipboard(full: boolean): Promise<void> {
  const targets = targetsOf(side());
  if (!targets) return;
  const count = await api.clipboardCopy(targets.listingId, targets.indices, full);
  toast(currentT()("toast.copied", { count }));
}

function addFavorite(): void {
  const path = activeTab(side()).path;
  if (!path || useSettings.getState().settings.favorites.some((f) => f.path === path)) return;
  updateSettings((d) => {
    d.favorites.push({ name: path.split(/[\\/]/).filter(Boolean).pop() ?? path, path });
  });
  toast(currentT()("toast.favAdded"));
}

function promptPath(): void {
  const t = currentT();
  const s = side();
  useUi.setState({
    prompt: {
      title: t("prompt.path.title"),
      label: t("prompt.path.label"),
      initial: activeTab(s).path,
      submit: async (value) => {
        const ok = await goTo(s, value.trim());
        return ok ? null : (activeTab(s).error ?? "not_found");
      },
    },
  });
}

async function openCursor(): Promise<void> {
  const s = side();
  try {
    const result = await openRow(s, activeTab(s).cursor);
    if (result === "opened") toast(currentT()("toast.opened"));
    if (result === "view") runCommand("dux.entry.view");
  } catch (e) {
    toast(errorText(currentT(), e), "error");
  }
}

function toggleTheme(): void {
  setSetting("appearance", "mode", isDark(useSettings.getState()) ? "light" : "dark");
}

function nextPalette(): void {
  const current = useSettings.getState().settings.appearance.palette;
  const i = PALETTES.findIndex((p) => p.id === current);
  setSetting("appearance", "palette", PALETTES[(i + 1) % PALETTES.length].id);
}

export const COMMANDS: Command[] = [
  { id: "dux.cursor.up", keys: ["Up"], internal: true, run: () => moveCursor(side(), -1) },
  { id: "dux.cursor.down", keys: ["Down"], internal: true, run: () => moveCursor(side(), 1) },
  { id: "dux.cursor.pageUp", keys: ["PageUp"], internal: true, run: () => moveCursor(side(), -visible()) },
  { id: "dux.cursor.pageDown", keys: ["PageDown"], internal: true, run: () => moveCursor(side(), visible()) },
  { id: "dux.cursor.first", keys: ["Home"], internal: true, run: () => setCursor(side(), 0) },
  { id: "dux.cursor.last", keys: ["End"], internal: true, run: () => setCursor(side(), rowCount(activeTab(side())) - 1) },

  { id: "dux.entry.open", keys: ["Enter", "Ctrl+PageDown"], run: openCursor },
  {
    id: "dux.entry.view", keys: ["F3"],
    run: () => {
      const s = side();
      const tab = activeTab(s);
      const index = entryIndexOfRow(tab, tab.cursor);
      if (!tab.listing || index < 0) return;
      const entry = getEntry(tab.listing.id, index);
      if (!entry || entry.dir) return;
      useUi.setState({ viewer: { listingId: tab.listing.id, index }, openMenu: null });
    },
  },
  { id: "dux.entry.edit", keys: ["F4"], phase: "F4" },
  { id: "dux.ops.copy", keys: ["F5"], run: () => startOp("copy") },
  { id: "dux.ops.move", keys: ["F6"], run: () => startOp("move") },
  { id: "dux.ops.rename", keys: ["Shift+F6"], run: promptRename },
  { id: "dux.ops.mkdir", keys: ["F7"], run: promptMkdir },
  { id: "dux.ops.delete", keys: ["F8", "Delete"], run: () => startOp("delete") },
  { id: "dux.ops.deletePermanent", keys: ["Shift+F8", "Shift+Delete"], run: () => startOp("delete", true) },

  { id: "dux.nav.parent", keys: ["Backspace", "Ctrl+PageUp"], run: () => goParent(side()) },
  { id: "dux.nav.favorites", keys: ["Ctrl+D"], run: () => useUi.setState({ favoritesOpen: true, openMenu: null }) },
  { id: "dux.nav.back", keys: ["Alt+Left"], run: () => goHistory(side(), -1) },
  { id: "dux.nav.forward", keys: ["Alt+Right"], run: () => goHistory(side(), 1) },
  { id: "dux.nav.home", keys: ["Ctrl+Home"], run: () => void goTo(side(), usePanels.getState().roots?.home ?? "") },
  { id: "dux.nav.root", keys: ["Ctrl+\\"], run: () => void goTo(side(), usePanels.getState().roots?.roots[0]?.path ?? "/") },
  { id: "dux.nav.editPath", keys: ["Ctrl+L"], run: promptPath },

  { id: "dux.view.refresh", keys: ["Ctrl+R", "F2"], run: () => void refresh(side()) },
  {
    id: "dux.view.toggleHidden", keys: ["Ctrl+H"],
    run: () => setSetting("panels", "show_hidden", !useSettings.getState().settings.panels.show_hidden),
  },
  { id: "dux.view.swapPanels", keys: ["Ctrl+U"], run: swapPanels },
  { id: "dux.view.targetEqualsSource", keys: ["Alt+Z"], run: targetEqualsSource },
  {
    id: "dux.view.toggleLayout",
    run: () => setSetting("panels", "layout", useSettings.getState().settings.panels.layout === "horizontal" ? "vertical" : "horizontal"),
  },
  { id: "dux.panel.switch", keys: ["Tab"], run: () => setActiveSide(other(side())) },

  { id: "dux.tab.new", keys: ["Ctrl+T"], run: () => addTab(side()) },
  { id: "dux.tab.close", keys: ["Ctrl+W"], run: () => closeTab(side()) },
  { id: "dux.tab.next", keys: ["Ctrl+Tab"], run: () => activateTab(side(), usePanels.getState().panels[side()].active + 1) },
  { id: "dux.tab.prev", keys: ["Ctrl+Shift+Tab"], run: () => activateTab(side(), usePanels.getState().panels[side()].active - 1) },

  {
    id: "dux.select.toggle", keys: ["Insert", "Space"],
    run: () => {
      const s = side();
      toggleSelectRow(s, activeTab(s).cursor);
      const viaSpace = lastCombo === "Space";
      if (!viaSpace || useSettings.getState().settings.behavior.space_moves_down) moveCursor(s, 1);
    },
  },
  { id: "dux.clip.copyNames", keys: ["Ctrl+Shift+C"], run: () => copyToClipboard(false) },
  { id: "dux.clip.copyPaths", keys: ["Ctrl+Alt+C"], run: () => copyToClipboard(true) },
  { id: "dux.nav.addFavorite", run: addFavorite },
  {
    id: "dux.entry.contextMenu", keys: ["Shift+F10", "ContextMenu"],
    run: () => {
      const row = document.querySelector<HTMLElement>('.panel[data-active] .row[data-cursor="active"]');
      const r = row?.getBoundingClientRect();
      useUi.setState({ contextMenu: { x: (r?.left ?? 100) + 40, y: r?.bottom ?? 100 } });
    },
  },
  { id: "dux.select.all", keys: ["Ctrl+A"], run: () => selectAll(side(), "all") },
  { id: "dux.select.none", keys: ["Ctrl+Shift+A"], run: () => selectAll(side(), "none") },
  { id: "dux.select.invert", keys: ["Num*", "Ctrl+I"], run: () => selectAll(side(), "invert") },
  { id: "dux.select.mask", keys: ["Num+"], run: () => promptMask(true) },
  { id: "dux.select.unmask", keys: ["Num-"], run: () => promptMask(false) },

  { id: "dux.sort.name", keys: ["Ctrl+F3"], run: () => setSort(side(), "name") },
  { id: "dux.sort.ext", keys: ["Ctrl+F4"], run: () => setSort(side(), "ext") },
  { id: "dux.sort.date", keys: ["Ctrl+F5"], run: () => setSort(side(), "date") },
  { id: "dux.sort.size", keys: ["Ctrl+F6"], run: () => setSort(side(), "size") },

  { id: "dux.theme.toggle", keys: ["Ctrl+Shift+D"], run: toggleTheme },
  { id: "dux.theme.nextPalette", keys: ["Ctrl+Shift+K"], run: nextPalette },
  { id: "dux.app.settings", keys: ["Ctrl+,"], run: () => openSettings() },
  { id: "dux.app.palette", keys: ["Ctrl+Shift+P"], run: () => useUi.setState({ paletteOpen: true, openMenu: null }) },
  { id: "dux.cmdline.focus", keys: ["Ctrl+G"], run: () => useUi.setState((s) => ({ cmdlineFocus: s.cmdlineFocus + 1 })) },
  { id: "dux.app.about", run: () => openSettings("about") },
  {
    id: "dux.app.quit", keys: ["Alt+F4"],
    run: () => {
      if (isTauri) void getCurrentWindow().close();
    },
  },

  { id: "dux.search.files", keys: ["Alt+F7", "Ctrl+Shift+F"], run: () => useUi.setState({ searchOpen: true, openMenu: null }) },
  { id: "dux.tools.multiRename", keys: ["Ctrl+M"], phase: "F5" },
  { id: "dux.tools.syncDirs", phase: "F5" },
  { id: "dux.tools.compareDirs", keys: ["Shift+F2"], phase: "F5" },
  { id: "dux.archive.pack", keys: ["Alt+F5"], run: () => useUi.setState({ pack: "pack", openMenu: null }) },
  { id: "dux.archive.unpack", keys: ["Alt+F9"], run: () => useUi.setState({ pack: "unpack", openMenu: null }) },
  { id: "dux.link.send", phase: "F8" },
  { id: "dux.ftp.connect", keys: ["Ctrl+F"], phase: "F7" },
  { id: "dux.ssh.connect", phase: "F13" },
  { id: "dux.ssh.catalog", phase: "F13" },
  { id: "dux.term.new", phase: "F13" },
];

const byId = new Map(COMMANDS.map((c) => [c.id, c]));
let lastCombo = "";
let lastMask = "*.*";

export function command(id: string): Command | undefined {
  return byId.get(id);
}

export function commandTitle(id: string): string {
  return currentT()(`cmd.${id}`);
}

/** Atajos efectivos de un comando: el del usuario, si lo cambió, sustituye a los de fábrica. */
export function keysOf(id: string, overrides: Record<string, string>): string[] {
  if (id in overrides) return overrides[id] ? [overrides[id]] : [];
  return byId.get(id)?.keys ?? [];
}

export function buildKeymap(overrides: Record<string, string>): Map<string, string> {
  const map = new Map<string, string>();
  for (const c of COMMANDS) for (const k of keysOf(c.id, overrides)) if (!map.has(k)) map.set(k, c.id);
  return map;
}

export function runCommand(id: string, combo = ""): void {
  const c = byId.get(id);
  if (!c) return;
  if (!c.run) {
    const t = currentT();
    toast(t("toast.pending", { title: t(`cmd.${id}`), phase: c.phase ?? "?" }));
    return;
  }
  lastCombo = combo;
  Promise.resolve(c.run()).catch((e) => toast(errorText(currentT(), e), "error"));
}

export interface MenuDef {
  id: string;
  title: string;
  items: (string | null)[];
}

export const MENUS: MenuDef[] = [
  {
    id: "files", title: "menu.files",
    items: ["dux.entry.open", "dux.entry.view", "dux.entry.edit", null, "dux.ops.copy", "dux.ops.move", "dux.ops.rename", "dux.ops.mkdir", "dux.ops.delete", "dux.ops.deletePermanent", null, "dux.archive.pack", "dux.archive.unpack", null, "dux.app.quit"],
  },
  { id: "mark", title: "menu.mark", items: ["dux.select.toggle", "dux.select.mask", "dux.select.unmask", "dux.select.all", "dux.select.none", "dux.select.invert", null, "dux.clip.copyNames", "dux.clip.copyPaths", null, "dux.tools.compareDirs"] },
  {
    id: "commands", title: "menu.commands",
    items: ["dux.search.files", "dux.tools.multiRename", "dux.tools.syncDirs", null, "dux.nav.back", "dux.nav.forward", "dux.nav.parent", "dux.nav.home", "dux.nav.root", "dux.nav.editPath", "dux.nav.favorites", null, "dux.view.swapPanels", "dux.view.targetEqualsSource", "dux.app.palette"],
  },
  { id: "net", title: "menu.net", items: ["dux.ssh.connect", "dux.ssh.catalog", "dux.term.new", null, "dux.ftp.connect", null, "dux.link.send"] },
  {
    id: "view", title: "menu.view",
    items: ["dux.sort.name", "dux.sort.ext", "dux.sort.date", "dux.sort.size", null, "dux.view.refresh", "dux.view.toggleHidden", "dux.view.toggleLayout", null, "dux.tab.new", "dux.tab.close", "dux.tab.next", "dux.tab.prev"],
  },
  { id: "config", title: "menu.config", items: ["dux.app.settings", null, "dux.theme.toggle", "dux.theme.nextPalette"] },
  { id: "help", title: "menu.help", items: ["dux.app.palette", "dux.app.about"] },
];

export const CONTEXT_MENU: (string | null)[] = [
  "dux.entry.open", "dux.entry.view", "dux.entry.edit", null, "dux.ops.copy", "dux.ops.move", "dux.ops.rename", "dux.ops.delete", null,
  "dux.clip.copyNames", "dux.clip.copyPaths", null, "dux.ops.mkdir", "dux.nav.addFavorite", "dux.view.refresh",
];

export const FN_BAR: { key: string; id: string }[] = [
  { key: "F3", id: "dux.entry.view" },
  { key: "F4", id: "dux.entry.edit" },
  { key: "F5", id: "dux.ops.copy" },
  { key: "F6", id: "dux.ops.move" },
  { key: "F7", id: "dux.ops.mkdir" },
  { key: "F8", id: "dux.ops.delete" },
  { key: "Alt+F4", id: "dux.app.quit" },
];
