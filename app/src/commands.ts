import { errorText } from "./errors";
import { api, isTauri } from "./ipc";
import { openOpDialog, startArchiveTest, startJob, startUndo, targetsOf, useOps } from "./store/ops";
import { dropFiles } from "./store/dnd";
import { togglePin, toggleSideBar } from "./store/sidebar";
import { PALETTES } from "./palettes";
import {
  activateTab, activeTab, addTab, closeTab, entryIndexOfRow, getEntry, goHistory, goParent, goTo, makeDir, moveCursor, moveCursorColumn, moveCursorRow, setView, selectSameExt, saveSelection, restoreSelection, saveSelectionFile, loadSelectionFile, selectionFileDir, toggleTabLock, moveTab, transferActiveTab, copyActiveTab, toggleBranch, openRow, other,
  navigate, refresh, rowCount, selectAll, selectByMask, setActiveSide, setCursor, setSort, swapPanels, targetEqualsSource,
  toggleSelectRow, usePanels, type Side,
} from "./store/panels";
import { currentT, flushSettings, isDark, setSetting, updateSettings, useSettings } from "./store/settings";
import { openSettings, toast, useUi } from "./store/ui";
import { focusMember, rotateGroup, splitTab, unsplit } from "./store/groups";
import { loadDecor, useDecor } from "./store/decor";
import { openColumnSets } from "./store/columnsUi";
import { openQuickWindow } from "./store/quickWindow";
import { recordUse } from "./store/frequent";
import { copyablePath, safeName } from "./format";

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

/** Pone la etiqueta a lo marcado; si ya la tenían todos, la quita. */
async function toggleTag(tag: number): Promise<void> {
  const s = side();
  const targets = targetsOf(s);
  const tab = activeTab(s);
  if (!targets || !tab.listing) return;
  const decor = useDecor.getState().byListing[tab.listing.id];
  const names = targets.indices.map((i) => getEntry(targets.listingId, i)).map((e) => (e ? (e.ext ? `${e.name}.${e.ext}` : e.name) : ""));
  const all = names.every((n) => decor?.tags[n]?.includes(tag));
  try {
    await api.tagsSet(targets.listingId, targets.indices, tag, !all);
    loadDecor(tab.listing.id, tab.listing.path, useSettings.getState().settings.panels.show_git);
  } catch (e) {
    toast(errorText(currentT(), e), "error");
  }
}

function promptLink(symbolic: boolean): void {
  const t = currentT();
  const s = side();
  const tab = activeTab(s);
  const destTab = activeTab(other(s));
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 && tab.listing ? getEntry(tab.listing.id, index) : undefined;
  if (!tab.listing || !destTab.listing || !entry) return;
  const sourceId = tab.listing.id;
  const destId = destTab.listing.id;
  const name = entry.ext ? `${entry.name}.${entry.ext}` : entry.name;
  useUi.setState({
    prompt: {
      title: t(symbolic ? "prompt.symlink.title" : "prompt.hardlink.title", { name }),
      label: t("prompt.link.label", { dest: destTab.path }),
      initial: name.split(/[\\/]/).pop() ?? name,
      submit: async (value) => {
        try {
          const created = await api.linkCreate(sourceId, index, destId, value.trim(), symbolic);
          const o = other(s);
          await navigate(o, activeTab(o).key, { path: destTab.path }, { focusName: created, history: "keep" });
          return null;
        } catch (e) {
          return String(e);
        }
      },
    },
  });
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

function inDir(dir: string, name: string): string {
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return dir.endsWith(sep) ? dir + name : `${dir}${sep}${name}`;
}

/** Guardar los nombres marcados en un fichero de texto; si ya existe, Aceptar otra vez lo reemplaza. */
function promptSaveSelectionFile(): void {
  const t = currentT();
  const s = side();
  if (!activeTab(s).selected.size) {
    toast(errorText(t, "nothing_selected"), "error");
    return;
  }
  let confirmed: string | null = null;
  useUi.setState({
    prompt: {
      title: t("cmd.dux.select.saveFile"),
      label: t("prompt.selfile.label"),
      initial: inDir(selectionFileDir(s), t("selfile.default")),
      submit: async (value) => {
        const path = value.trim();
        try {
          const count = await saveSelectionFile(s, path, confirmed === path);
          toast(t("toast.selFileSaved", { count }));
          return null;
        } catch (e) {
          if (String(e) === "selfile_exists") confirmed = path;
          return String(e);
        }
      },
    },
  });
}

/** Editar el comentario (`descript.ion`) del fichero del cursor o el mismo para todos los marcados. */
/** Comprueba la integridad del comprimido bajo el cursor sin extraer nada. */
function testArchive(): void {
  const t = currentT();
  const s = side();
  const targets = targetsOf(s);
  const entry = targets && targets.indices.length === 1 ? getEntry(targets.listingId, targets.indices[0]) : undefined;
  if (!targets || !entry || entry.dir || entry.cat !== "archive") {
    toast(t("archive.test.pick"), "error");
    return;
  }
  startArchiveTest({ id: targets.listingId, index: targets.indices[0] }, targets.single);
}

function promptComment(): void {
  const t = currentT();
  const s = side();
  const targets = targetsOf(s);
  const listing = activeTab(s).listing;
  if (!targets || !listing) {
    toast(errorText(t, "nothing_selected"), "error");
    return;
  }
  if (listing.archive || listing.remote) {
    toast(errorText(t, listing.archive ? "read_only_archive" : "remote_unsupported"), "error");
    return;
  }
  const one = targets.indices.length === 1;
  const initial = one ? (getEntry(targets.listingId, targets.indices[0])?.comment ?? "") : "";
  useUi.setState({
    prompt: {
      title: one ? t("comment.titleOne", { name: safeName(targets.single) }) : t("comment.titleMany", { count: targets.indices.length }),
      label: t("comment.label"),
      initial,
      multiline: true,
      submit: async (value) => {
        try {
          await api.commentSet(targets.listingId, targets.indices, value.trim() ? value : null);
          await refresh(s);
          return null;
        } catch (e) {
          return String(e);
        }
      },
    },
  });
}

/** Marcar los nombres que lista un fichero; propone el fichero bajo el cursor si es de texto. */
function promptLoadSelectionFile(): void {
  const t = currentT();
  const s = side();
  const tab = activeTab(s);
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 && tab.listing ? getEntry(tab.listing.id, index) : undefined;
  const local = tab.listing && !tab.listing.archive && !tab.listing.remote;
  const underCursor = local && entry && !entry.dir && ["txt", "lst"].includes(entry.ext.toLowerCase()) ? `${entry.name}.${entry.ext}` : null;
  useUi.setState({
    prompt: {
      title: t("cmd.dux.select.loadFile"),
      label: t("prompt.selfile.label"),
      initial: inDir(selectionFileDir(s), underCursor ?? t("selfile.default")),
      submit: async (value) => {
        try {
          const count = await loadSelectionFile(s, value.trim());
          toast(t("toast.selFileLoaded", { count }));
          return null;
        } catch (e) {
          return String(e);
        }
      },
    },
  });
}

/** Copia la ruta de la carpeta del panel activo (en una consola, su carpeta). */
export async function copyDirPath(s: Side = side()): Promise<void> {
  const tab = activeTab(s);
  const path = copyablePath(tab.term ? (tab.term.cwd ?? tab.path) : (tab.listing?.path ?? tab.path));
  if (!path) return;
  const t = currentT();
  try {
    await api.clipboardWrite(path);
    toast(t("toast.pathCopied", { path }));
  } catch {
    toast(t("error.clipboard_failed"), "error");
  }
}

/** Fija en la barra lateral el fichero bajo el cursor (o lo quita si ya estaba). */
function pinCursor(): void {
  const tab = activeTab(side());
  const listing = tab.listing;
  if (!listing || listing.remote || listing.archive) return;
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 ? getEntry(listing.id, index) : undefined;
  if (!entry || entry.dir) return;
  const sep = listing.path.includes("\\") && !listing.path.includes("/") ? "\\" : "/";
  const name = entry.ext ? `${entry.name}.${entry.ext}` : entry.name;
  togglePin(`${listing.path.replace(/[\\/]+$/, "")}${sep}${name}`);
}

/** Pega en la carpeta del panel activo los ficheros copiados en otra aplicación: abre el diálogo de copiar. */
export async function pasteFiles(s: Side = side()): Promise<void> {
  const t = currentT();
  let paths: string[];
  try {
    paths = await api.clipboardFiles();
  } catch {
    toast(t("error.clipboard_failed"), "error");
    return;
  }
  if (!paths.length) {
    toast(t("toast.noFilesToPaste"));
    return;
  }
  await dropFiles(s, paths);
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

async function editCursor(): Promise<void> {
  const s = side();
  const tab = activeTab(s);
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 && tab.listing ? getEntry(tab.listing.id, index) : undefined;
  if (!tab.listing || !entry || entry.dir) return;
  const listingId = tab.listing.id;
  const launch = async (): Promise<string | null> => {
    try {
      await api.entryEdit(listingId, index);
      return null;
    } catch (e) {
      return String(e);
    }
  };
  const editor = useSettings.getState().settings.behavior.editor;
  if (!editor || editor === confirmedEditor) {
    const error = await launch();
    if (error) toast(errorText(currentT(), error), "error");
    return;
  }
  const t = currentT();
  useUi.setState({
    prompt: {
      title: t("prompt.editor.title"),
      label: t("prompt.editor.label"),
      initial: editor,
      submit: async (value) => {
        const program = value.trim();
        if (program !== editor) {
          setSetting("behavior", "editor", program);
          await flushSettings();
        }
        confirmedEditor = program;
        return launch();
      },
    },
  });
}

/** SEC-92: el programa externo se muestra y se confirma la primera vez en cada sesión. */
let confirmedEditor = "";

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
  { id: "dux.cursor.up", keys: ["Up"], internal: true, run: () => moveCursorRow(side(), -1) },
  { id: "dux.cursor.down", keys: ["Down"], internal: true, run: () => moveCursorRow(side(), 1) },
  { id: "dux.cursor.pageUp", keys: ["PageUp"], internal: true, run: () => moveCursor(side(), -visible()) },
  { id: "dux.cursor.pageDown", keys: ["PageDown"], internal: true, run: () => moveCursor(side(), visible()) },
  { id: "dux.cursor.left", keys: ["Left"], internal: true, run: () => moveCursorColumn(side(), -1) },
  { id: "dux.cursor.right", keys: ["Right"], internal: true, run: () => moveCursorColumn(side(), 1) },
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
  { id: "dux.entry.edit", keys: ["F4"], run: editCursor },
  { id: "dux.ops.copy", keys: ["F5"], run: () => startOp("copy") },
  { id: "dux.ops.move", keys: ["F6"], run: () => startOp("move") },
  { id: "dux.ops.rename", keys: ["Shift+F6"], run: promptRename },
  { id: "dux.ops.mkdir", keys: ["F7"], run: promptMkdir },
  { id: "dux.ops.undo", keys: ["Ctrl+Z"], run: () => startUndo(false) },
  { id: "dux.ops.redo", keys: ["Ctrl+Shift+Z", "Ctrl+Y"], run: () => startUndo(true) },
  { id: "dux.ops.delete", keys: ["F8", "Delete"], run: () => startOp("delete") },
  { id: "dux.ops.deletePermanent", keys: ["Shift+F8", "Shift+Delete"], run: () => startOp("delete", true) },

  { id: "dux.nav.parent", keys: ["Backspace", "Ctrl+PageUp"], run: () => goParent(side()) },
  {
    id: "dux.tools.diskUsage", keys: ["Alt+Shift+Enter"],
    run: () => {
      const tab = activeTab(side());
      if (tab.listing && !tab.listing.archive && !tab.listing.remote) useUi.setState({ usageRoot: tab.listing.path, openMenu: null });
    },
  },
  {
    id: "dux.tools.organize",
    run: () => {
      const tab = activeTab(side());
      if (tab.listing && !tab.listing.archive && !tab.listing.remote) useUi.setState({ organizeRoot: tab.listing.path, openMenu: null });
    },
  },
  { id: "dux.nav.recent", keys: ["Alt+Down"], run: () => useUi.setState({ places: "recent", openMenu: null }) },
  { id: "dux.shelf.show", keys: ["Ctrl+Shift+B"], run: () => useUi.setState({ places: "shelf", openMenu: null }) },
  {
    id: "dux.shelf.add", keys: ["Ctrl+Alt+S"],
    run: async () => {
      const targets = targetsOf(side());
      if (!targets) return;
      try {
        toast(currentT()("shelf.added", { count: await api.shelfAdd(targets.listingId, targets.indices) }));
      } catch (e) {
        toast(errorText(currentT(), e), "error");
      }
    },
  },
  ...[1, 2, 3, 4, 5, 6, 7].map((n): Command => ({ id: `dux.tag.${n}`, keys: [`Ctrl+Alt+${n}`], run: () => toggleTag(n) })),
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
  { id: "dux.tab.lock", run: () => toggleTabLock(side()) },
  { id: "dux.view.branch", keys: ["Ctrl+B"], run: () => toggleBranch(side()) },
  {
    id: "dux.view.quick", keys: ["Ctrl+Q"],
    run: () => useUi.setState((u) => ({ quickView: u.quickView ? null : other(side()) })),
  },
  { id: "dux.view.quickWindow", keys: ["Ctrl+Shift+Q"], run: () => void openQuickWindow(currentT()("quick.windowTitle")).catch((e) => toast(errorText(currentT(), e), "error")) },
  { id: "dux.tab.list", keys: ["Ctrl+Shift+Space"], run: () => useUi.setState({ openMenu: `tabs-${side()}` }) },
  { id: "dux.group.splitRow", keys: ["Ctrl+Shift+E"], run: () => splitTab(side(), "row", "files") },
  { id: "dux.group.splitColumn", keys: ["Ctrl+Shift+O"], run: () => splitTab(side(), "column", "files") },
  { id: "dux.group.splitTerm", keys: ["Ctrl+Shift+Enter"], run: () => splitTab(side(), "row", "term") },
  { id: "dux.group.next", keys: ["Alt+Shift+Right"], run: () => focusMember(side(), 1) },
  { id: "dux.group.prev", keys: ["Alt+Shift+Left"], run: () => focusMember(side(), -1) },
  { id: "dux.group.rotate", run: () => rotateGroup(side()) },
  { id: "dux.group.unsplit", keys: ["Ctrl+Shift+J"], run: () => unsplit(side()) },
  { id: "dux.tab.moveLeft", keys: ["Ctrl+Shift+PageUp"], run: () => moveTab(side(), -1) },
  { id: "dux.tab.moveRight", keys: ["Ctrl+Shift+PageDown"], run: () => moveTab(side(), 1) },
  { id: "dux.tab.toOther", keys: ["Ctrl+Shift+M"], run: () => transferActiveTab(side()) },
  { id: "dux.tab.copyToOther", keys: ["Ctrl+Alt+M"], run: () => copyActiveTab(side()) },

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
  { id: "dux.clip.copyDir", keys: ["Ctrl+Alt+Shift+C"], run: () => copyDirPath() },
  { id: "dux.clip.paste", keys: ["Ctrl+V"], run: () => pasteFiles() },
  { id: "dux.side.toggle", keys: ["Ctrl+Shift+L"], run: toggleSideBar },
  { id: "dux.side.pin", run: pinCursor },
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
  { id: "dux.select.sameExt", keys: ["Alt+Num+"], run: () => void selectSameExt(side(), true) },
  { id: "dux.select.unsameExt", keys: ["Alt+Num-"], run: () => void selectSameExt(side(), false) },
  {
    id: "dux.select.save", run: () => {
      toast(currentT()("toast.selSaved", { count: saveSelection(side()) }));
    },
  },
  {
    id: "dux.select.restore", run: async () => {
      toast(currentT()("toast.selRestored", { count: await restoreSelection(side()) }));
    },
  },
  { id: "dux.select.saveFile", run: promptSaveSelectionFile },
  { id: "dux.file.comment", keys: ["Ctrl+Alt+Z"], run: promptComment },
  { id: "dux.view.columns", run: openColumnSets },
  { id: "dux.select.loadFile", run: promptLoadSelectionFile },

  { id: "dux.view.brief", keys: ["Ctrl+F1"], run: () => setView(side(), "brief") },
  { id: "dux.view.full", keys: ["Ctrl+F2"], run: () => setView(side(), "full") },
  {
    id: "dux.view.thumbs", keys: ["Ctrl+Shift+F1"],
    run: () => {
      if (activeTab(side()).view === "thumbs") setView(side(), "full");
      else if (useSettings.getState().settings.panels.thumbnails) setView(side(), "thumbs");
      else toast(currentT()("view.thumbsOff"));
    },
  },
  {
    id: "dux.view.tree", keys: ["Ctrl+F8"],
    run: () => {
      const s = side();
      useUi.setState((u) => ({ tree: { ...u.tree, [s]: !u.tree[s] } }));
    },
  },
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
      if (isTauri) void api.appQuit();
    },
  },

  { id: "dux.search.files", keys: ["Ctrl+Shift+F", "Alt+F7"], run: () => useUi.setState({ searchOpen: true, openMenu: null }) },
  { id: "dux.ops.attrs", run: () => useUi.setState({ attrs: true, openMenu: null }) },
  { id: "dux.entry.openWith", keys: ["Shift+Enter"], run: () => useUi.setState({ openWith: true, openMenu: null }) },
  { id: "dux.file.properties", keys: ["Alt+Enter"], run: () => useUi.setState({ props: true, openMenu: null }) },
  { id: "dux.ops.symlink", keys: ["Ctrl+Shift+F5"], run: () => promptLink(true) },
  { id: "dux.ops.hardlink", run: () => promptLink(false) },
  { id: "dux.archive.pack", keys: ["Shift+F5", "Alt+F5"], run: () => useUi.setState({ pack: "pack", openMenu: null }) },
  { id: "dux.archive.unpack", keys: ["Alt+F9"], run: () => useUi.setState({ pack: "unpack", openMenu: null }) },
  { id: "dux.archive.test", keys: ["Alt+Shift+F9"], run: () => testArchive() },
  { id: "dux.link.send", phase: "F8" },
  { id: "dux.ftp.connect", keys: ["Ctrl+F"], run: () => useUi.setState({ remoteOpen: "ftp", openMenu: null }) },
  { id: "dux.remote.menu", keys: ["Ctrl+N"], run: () => useUi.setState({ openMenu: "remote" }) },
  { id: "dux.ssh.connect", run: () => useUi.setState({ remoteOpen: "ssh", openMenu: null }) },
  { id: "dux.ssh.catalog", run: () => useUi.setState({ remoteOpen: "ssh", openMenu: null }) },
];

/** Los comandos de las funciones de `features/` sustituyen a los anunciados con el mismo id. */
export function registerCommands(extra: Command[]): void {
  for (const c of extra) {
    const i = COMMANDS.findIndex((x) => x.id === c.id);
    if (i >= 0) COMMANDS[i] = c;
    else COMMANDS.push(c);
    byId.set(c.id, c);
  }
}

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
/**
 * Atajos que los escritorios de Linux (Cinnamon, GNOME, Xfce) se quedan antes de que lleguen a la
 * ventana: no sirven como atajo principal de un comando.
 */
export const DESKTOP_KEYS: ReadonlySet<string> = new Set([
  "Alt+F1", "Alt+F2", "Alt+F4", "Alt+F5", "Alt+F7", "Alt+F8", "Alt+F10", "Alt+Space", "Alt+Tab", "Alt+Shift+Tab",
  "Ctrl+Alt+Tab", "Ctrl+Alt+Up", "Ctrl+Alt+Down", "Ctrl+Alt+Left", "Ctrl+Alt+Right",
  "Ctrl+Alt+Shift+Up", "Ctrl+Alt+Shift+Down", "Ctrl+Alt+Shift+Left", "Ctrl+Alt+Shift+Right",
  "Ctrl+Alt+Delete", "Ctrl+Alt+Escape", "Ctrl+Alt+L", "Ctrl+Alt+End", "Ctrl+Alt+T", "Ctrl+Alt+Shift+R",
]);

/** El atajo que se enseña en menús y botones: el primero que no se queda el escritorio. */
export function shownKey(id: string, overrides: Record<string, string>): string {
  const keys = keysOf(id, overrides);
  return keys.find((k) => !DESKTOP_KEYS.has(k)) ?? keys[0] ?? "";
}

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
  if (!c.internal) recordUse(id);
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
    items: ["dux.entry.open", "dux.entry.openWith", "dux.entry.view", "dux.entry.edit", null, "dux.ops.copy", "dux.ops.move", "dux.ops.rename", "dux.ops.mkdir", "dux.ops.delete", "dux.ops.deletePermanent", null, "dux.file.properties", "dux.ops.attrs", "dux.file.comment", "dux.ops.symlink", "dux.ops.hardlink", null, "dux.ops.undo", "dux.ops.redo", null, "dux.archive.pack", "dux.archive.unpack", "dux.archive.test", null, "dux.app.quit"],
  },
  { id: "mark", title: "menu.mark", items: ["dux.select.toggle", "dux.select.mask", "dux.select.unmask", "dux.select.all", "dux.select.none", "dux.select.invert", "dux.select.sameExt", "dux.select.unsameExt", null, "dux.select.save", "dux.select.restore", "dux.select.saveFile", "dux.select.loadFile", null, "dux.shelf.add", "dux.tag.1", "dux.tag.2", "dux.tag.3", "dux.tag.4", "dux.tag.5", "dux.tag.6", "dux.tag.7", null, "dux.clip.copyNames", "dux.clip.copyPaths", null, "dux.tools.compareDirs"] },
  {
    id: "commands", title: "menu.commands",
    items: ["dux.search.files", "dux.tools.multiRename", "dux.tools.syncDirs", "dux.tools.compareDirs", "dux.tools.diff", null, "dux.tools.checksumCreate", "dux.tools.checksumVerify", "dux.tools.split", "dux.tools.join", "dux.tools.encode", "dux.tools.decode", "dux.tools.diskUsage", "dux.tools.organize", null, "dux.nav.back", "dux.nav.forward", "dux.nav.parent", "dux.nav.home", "dux.nav.root", "dux.nav.editPath", "dux.nav.favorites", "dux.nav.recent", "dux.shelf.show", null, "dux.view.swapPanels", "dux.view.targetEqualsSource", null, "dux.queue.toggle", "dux.queue.history", "dux.queue.import", "dux.queue.export", "dux.queue.clear", null, "dux.app.palette"],
  },
  { id: "net", title: "menu.net", items: ["dux.remote.menu", null, "dux.ssh.connect", "dux.ssh.catalog", "dux.ssh.keys", "dux.ssh.authorized", null, "dux.term.new", "dux.term.newLocal", "dux.term.toggle", "dux.term.close", null, "dux.ftp.connect", null, "dux.link.send"] },
  {
    id: "view", title: "menu.view",
    items: ["dux.view.brief", "dux.view.full", "dux.view.thumbs", "dux.view.tree", "dux.view.branch", "dux.view.quick", "dux.view.quickWindow", "dux.view.columns", null, "dux.sort.name", "dux.sort.ext", "dux.sort.date", "dux.sort.size", null, "dux.view.refresh", "dux.view.toggleHidden", "dux.view.toggleLayout", null, "dux.tab.new", "dux.tab.close", "dux.tab.next", "dux.tab.prev", "dux.tab.lock", "dux.tab.list", "dux.tab.moveLeft", "dux.tab.moveRight", "dux.tab.toOther", "dux.tab.copyToOther", null, "dux.group.splitRow", "dux.group.splitColumn", "dux.group.splitTerm", "dux.group.next", "dux.group.prev", "dux.group.rotate", "dux.group.unsplit"],
  },
  { id: "config", title: "menu.config", items: ["dux.app.settings", "dux.view.columns", "dux.user.editButtons", "dux.user.editMenu", null, "dux.backup.export", "dux.backup.restore", null, "dux.theme.toggle", "dux.theme.nextPalette"] },
  { id: "help", title: "menu.help", items: ["dux.app.palette", "dux.app.about"] },
];

/** Submenú del menú contextual: título y comandos. */
export interface ContextSub {
  sub: string;
  items: string[];
}

export type ContextItem = string | null | ContextSub;

export const CONTEXT_MENU: ContextItem[] = [
  "dux.entry.open", "dux.entry.openWith", "dux.entry.view", "dux.entry.edit", null,
  "dux.ops.copy", "dux.ops.move", "dux.ops.rename", "dux.ops.delete", "dux.ops.deletePermanent", null,
  "dux.clip.paste", "dux.clip.copyNames", "dux.clip.copyPaths", "dux.clip.copyDir", null,
  { sub: "ctx.archive", items: ["dux.archive.pack", "dux.archive.unpack", "dux.archive.test"] },
  { sub: "ctx.tools", items: ["dux.tools.multiRename", "dux.tools.checksumCreate", "dux.tools.checksumVerify", "dux.tools.split", "dux.tools.join", "dux.tools.encode", "dux.tools.decode", "dux.tools.diff"] },
  { sub: "ctx.links", items: ["dux.ops.symlink", "dux.ops.hardlink"] },
  { sub: "ctx.tags", items: ["dux.tag.1", "dux.tag.2", "dux.tag.3", "dux.tag.4", "dux.tag.5", "dux.tag.6", "dux.tag.7"] },
  null, "dux.ops.mkdir", "dux.nav.addFavorite", "dux.shelf.add", "dux.view.refresh", null,
  "dux.side.pin", "dux.ops.attrs", "dux.file.comment", "dux.file.properties",
];

/** Sobre qué se abre el menú contextual: el elemento bajo el cursor y dónde está. */
export interface ContextTarget {
  entry: boolean;
  dir: boolean;
  archive: boolean;
  inArchive: boolean;
  /** Dentro de un comprimido que se puede editar: se permiten copiar, mover, renombrar, borrar y crear carpetas. */
  archiveWritable?: boolean;
  remote: boolean;
}

const NEEDS_ENTRY = new Set([
  "dux.entry.open", "dux.entry.openWith", "dux.entry.view", "dux.entry.edit", "dux.ops.copy", "dux.ops.move", "dux.ops.rename", "dux.ops.delete",
  "dux.side.pin", "dux.ops.deletePermanent", "dux.clip.copyNames", "dux.clip.copyPaths", "dux.archive.unpack", "dux.tools.checksumCreate", "dux.tools.split",
  "dux.tools.join", "dux.tools.encode", "dux.tools.decode", "dux.tools.diff", "dux.ops.symlink", "dux.ops.hardlink", "dux.shelf.add",
  "dux.ops.attrs", "dux.file.comment", "dux.file.properties", "dux.tools.multiRename", "dux.archive.test",
]);
/** Escrituras que un comprimido editable admite. */
const ARCHIVE_WRITES = new Set(["dux.ops.move", "dux.ops.rename", "dux.ops.delete", "dux.ops.deletePermanent", "dux.clip.paste", "dux.ops.mkdir"]);
const FILE_ONLY = new Set(["dux.side.pin", "dux.entry.view", "dux.entry.edit", "dux.entry.openWith", "dux.tools.split", "dux.tools.join", "dux.tools.encode", "dux.tools.decode", "dux.tools.checksumVerify"]);
const WRITES = new Set([
  "dux.ops.move", "dux.ops.rename", "dux.ops.delete", "dux.ops.deletePermanent", "dux.clip.paste", "dux.ops.mkdir", "dux.ops.attrs", "dux.file.comment",
  "dux.ops.symlink", "dux.ops.hardlink", "dux.archive.pack", "dux.tools.multiRename", "dux.tools.split", "dux.tools.join", "dux.tools.encode",
  "dux.tools.decode", "dux.tools.checksumCreate",
]);
const LOCAL_ONLY = new Set([
  "dux.side.pin",
  "dux.ops.symlink", "dux.ops.hardlink", "dux.ops.attrs", "dux.file.comment", "dux.entry.edit", "dux.entry.openWith", "dux.tools.split", "dux.tools.join",
  "dux.tools.encode", "dux.tools.decode", "dux.tools.checksumCreate", "dux.tools.checksumVerify", "dux.archive.pack", "dux.archive.unpack",
  ...[1, 2, 3, 4, 5, 6, 7].map((n) => `dux.tag.${n}`),
]);

/** Si un comando del menú contextual tiene sentido sobre `target`. */
export function contextApplies(id: string, target: ContextTarget): boolean {
  if (NEEDS_ENTRY.has(id) && !target.entry) return false;
  if (FILE_ONLY.has(id) && target.dir) return false;
  if ((id === "dux.archive.unpack" || id === "dux.archive.test") && !target.archive) return false;
  if (id === "dux.archive.unpack" && target.inArchive) return false;
  if (target.inArchive && (WRITES.has(id) || id.startsWith("dux.tag.")) && !(target.archiveWritable && ARCHIVE_WRITES.has(id))) return false;
  if (target.remote && LOCAL_ONLY.has(id)) return false;
  return true;
}

/** El menú contextual que se enseña sobre `target`: sin lo que no aplica, sin submenús vacíos ni separadores sobrantes. */
export function contextMenuFor(target: ContextTarget): ContextItem[] {
  const out: ContextItem[] = [];
  for (const item of CONTEXT_MENU) {
    if (item == null) {
      if (out.length && out[out.length - 1] != null) out.push(null);
    } else if (typeof item === "string") {
      if (contextApplies(item, target)) out.push(item);
    } else {
      const items = item.items.filter((id) => contextApplies(id, target));
      if (items.length) out.push({ sub: item.sub, items });
    }
  }
  while (out.length && out[out.length - 1] == null) out.pop();
  return out;
}

export const FN_BAR: { key: string; id: string }[] = [
  { key: "F3", id: "dux.entry.view" },
  { key: "F4", id: "dux.entry.edit" },
  { key: "F5", id: "dux.ops.copy" },
  { key: "F6", id: "dux.ops.move" },
  { key: "F7", id: "dux.ops.mkdir" },
  { key: "F8", id: "dux.ops.delete" },
  { key: "Alt+F4", id: "dux.app.quit" },
];
