import { create } from "zustand";

import { api, type EntryDto, type ListOptions, type ListingInfo, type MatchMode, type OpenTarget, type Roots, type SelectionSummary, type SortKey } from "../ipc";
import { baseName } from "../format";
import { copyDecor, dropDecor, loadDecor } from "./decor";
import { authorityOf, autoReconnects, cancelReconnect, markConnected, reconnect, wasConnected } from "./remote";
import { currentT, updateSettings, useSettings } from "./settings";

export type Side = "left" | "right";
export type ViewMode = "full" | "brief" | "thumbs";
export const PAGE_SIZE = 200;

/** Pestaña de terminal: no tiene listado; su shell vive en `features/term`. */
export type GroupSplit = "row" | "column";

/** Vistas como máximo en un grupo. */
export const GROUP_MAX = 4;

export interface TermMeta {
  title: string;
  remote: boolean;
  state: "starting" | "running" | "reconnecting" | "closed";
  /** Carpeta en la que está el shell (si se conoce): ahí se vuelve al reconectar o al arrancar. */
  cwd: string | null;
}

/** Prefijo de las terminales en la sesión guardada: `term:<carpeta>`. */
export const TERM_SESSION_PREFIX = "term:";

export interface Tab {
  key: number;
  path: string;
  listing: ListingInfo | null;
  /** `nav` al abrir otra carpeta, `refresh` al releer la misma. */
  loading: false | "nav" | "refresh";
  /** Trabajo previo a la carga (conectar con un servidor) con su texto y cómo cancelarlo. */
  busy: { text: string; cancel?: () => void } | null;
  error: string | null;
  /** Fila con el cursor, contando la fila «..» si se muestra. */
  cursor: number;
  /** Índices de entrada marcados (sin contar «..»). */
  selected: ReadonlySet<number>;
  summary: SelectionSummary;
  sort: SortKey;
  descending: boolean;
  history: string[];
  historyPos: number;
  pagesVersion: number;
  quick: string;
  /** Listado completo mientras la búsqueda rápida filtra: `listing` es entonces el filtrado. */
  base: ListingInfo | null;
  /** Opciones de búsqueda rápida propias de la pestaña; `null` = las de los ajustes. */
  quickOpts: QuickOptions | null;
  /** Juego de columnas: `null` según la ruta (modos de vista), `""` el predeterminado o un nombre. */
  columnSet: string | null;
  view: ViewMode;
  /** Pestaña bloqueada: las carpetas nuevas se abren en otra pestaña. */
  locked: boolean;
  /** Vista de rama: ficheros de todas las subcarpetas. Se apaga al cambiar de carpeta. */
  branch: boolean;
  /** Si no es `null`, la pestaña es una terminal abierta en `path`. */
  term: TermMeta | null;
  /** Grupo de vistas divididas al que pertenece; sus miembros van seguidos en la lista de pestañas. */
  group: number | null;
  /** Orientación del grupo: `row` lado a lado, `column` una encima de otra (igual en todos sus miembros). */
  split: GroupSplit;
  /** Parte del espacio del grupo que ocupa esta vista. */
  weight: number;
}

/** Cómo busca la búsqueda rápida: dónde casa el texto, si se resalta y si filtra el listado. */
export interface QuickOptions {
  match: MatchMode;
  highlight: boolean;
  filter: boolean;
}

interface PanelState {
  tabs: Tab[];
  active: number;
  visibleRows: number;
}

interface PanelsState {
  panels: Record<Side, PanelState>;
  activeSide: Side;
  roots: Roots | null;
}

const EMPTY_SUMMARY: SelectionSummary = { bytes: 0, files: 0, dirs: 0 };
let nextTabKey = 1;
const seq = new Map<number, number>();
const pages = new Map<number, Map<number, EntryDto[]>>();
const pending = new Set<string>();

function newTab(path: string): Tab {
  const p = useSettings.getState().settings.panels;
  return {
    key: nextTabKey++, path, listing: null, loading: false, busy: null, error: null, cursor: 0,
    selected: new Set(), summary: EMPTY_SUMMARY, sort: p.sort, descending: p.descending,
    history: [], historyPos: -1, pagesVersion: 0, quick: "", base: null, quickOpts: null, columnSet: p.default_columns || null, view: p.default_view, locked: false, branch: false, term: null,
    group: null, split: "row", weight: 1,
  };
}

export const usePanels = create<PanelsState>(() => ({
  panels: {
    left: { tabs: [newTab("")], active: 0, visibleRows: 20 },
    right: { tabs: [newTab("")], active: 0, visibleRows: 20 },
  },
  activeSide: "left",
  roots: null,
}));

export const other = (side: Side): Side => (side === "left" ? "right" : "left");

export function activeTab(side: Side, state: PanelsState = usePanels.getState()): Tab {
  const p = state.panels[side];
  return p.tabs[p.active];
}

function patchTab(side: Side, key: number, patch: Partial<Tab> | ((t: Tab) => Partial<Tab>)): void {
  usePanels.setState((s) => {
    const panel = s.panels[side];
    const tabs = panel.tabs.map((t) => (t.key === key ? { ...t, ...(typeof patch === "function" ? patch(t) : patch) } : t));
    return { panels: { ...s.panels, [side]: { ...panel, tabs } } };
  });
}

export function hasParentRow(tab: Tab): boolean {
  return useSettings.getState().settings.panels.show_parent_row && tab.listing?.parent != null;
}

export function rowCount(tab: Tab): number {
  return (tab.listing?.total ?? 0) + (hasParentRow(tab) ? 1 : 0);
}

/** Índice de entrada de una fila, o -1 si la fila es «..». */
export function entryIndexOfRow(tab: Tab, row: number): number {
  return hasParentRow(tab) ? row - 1 : row;
}

export function getEntry(listingId: number, index: number): EntryDto | undefined {
  return pages.get(listingId)?.get(Math.floor(index / PAGE_SIZE))?.[index % PAGE_SIZE];
}

export function ensurePages(side: Side, tab: Tab, first: number, last: number): void {
  const listing = tab.listing;
  if (!listing || listing.total === 0) return;
  const from = Math.max(0, Math.floor(first / PAGE_SIZE));
  const to = Math.min(Math.floor((listing.total - 1) / PAGE_SIZE), Math.floor(Math.max(last, 0) / PAGE_SIZE));
  for (let page = from; page <= to; page++) {
    const cache = pages.get(listing.id) ?? new Map<number, EntryDto[]>();
    pages.set(listing.id, cache);
    const tag = `${listing.id}:${page}`;
    if (cache.has(page) || pending.has(tag)) continue;
    pending.add(tag);
    api
      .listPage(listing.id, page * PAGE_SIZE, PAGE_SIZE)
      .then((rows) => {
        if (!pages.has(listing.id)) return;
        cache.set(page, rows);
        patchTab(side, tab.key, (t) => ({ pagesVersion: t.pagesVersion + 1 }));
      })
      .catch(() => undefined)
      .finally(() => pending.delete(tag));
  }
}

function listOptions(tab: Tab, branch = tab.branch): ListOptions {
  const p = useSettings.getState().settings.panels;
  return { sort: tab.sort, descending: tab.descending, dirs_first: p.dirs_first, show_hidden: p.show_hidden, branch };
}

/** Lo que se guarda de una pestaña: su carpeta, o `term:<carpeta>` si es una terminal. */
function sessionEntry(t: Tab): string {
  return t.term ? `${TERM_SESSION_PREFIX}${t.term.cwd ?? t.path}` : t.path;
}

export function saveSession(): void {
  const { panels } = usePanels.getState();
  const keepTerms = useSettings.getState().settings.connections.restore_terminals;
  const files = (side: Side) => panels[side].tabs.filter((t) => t.path && (!t.term || keepTerms));
  const paths = (side: Side) => files(side).map(sessionEntry);
  const activeOf = (side: Side) => Math.max(0, files(side).indexOf(panels[side].tabs[panels[side].active]));
  const groups = (side: Side) => files(side).map((t) => (t.group != null ? `${t.group}:${t.split}` : ""));
  updateSettings((d) => {
    d.session = {
      left: paths("left"), right: paths("right"), left_active: activeOf("left"), right_active: activeOf("right"),
      left_groups: groups("left"), right_groups: groups("right"),
    };
  });
}

interface NavOptions {
  focusName?: string;
  /** Releer la misma carpeta conservando marcas y cursor. */
  keepCursor?: boolean;
  history?: "push" | "keep";
  /** No mostrar el error en el panel: lanzarlo para que lo trate quien llama. */
  quiet?: boolean;
  /** Ya se intentó reconectar: si vuelve a fallar, se muestra el error. */
  noRecover?: boolean;
}

export async function navigate(side: Side, tabKey: number, target: OpenTarget, opts: NavOptions = {}): Promise<boolean> {
  const tab = usePanels.getState().panels[side].tabs.find((t) => t.key === tabKey);
  if (!tab) return false;
  const leaving = target.fromId != null || (target.path != null && target.path !== tab.path);
  if (tab.term && !leaving) return false;
  if ((tab.locked && tab.listing && leaving) || (tab.term && leaving)) {
    const fresh = newTab("");
    usePanels.setState((s) => {
      const panel = s.panels[side];
      const at = panel.tabs.findIndex((t) => t.key === tabKey) + 1;
      const tabs = [...panel.tabs.slice(0, at), fresh, ...panel.tabs.slice(at)];
      return { panels: { ...s.panels, [side]: { ...panel, tabs, active: at } } };
    });
    return navigate(side, fresh.key, target, { ...opts, history: "push" });
  }
  const token = (seq.get(tabKey) ?? 0) + 1;
  seq.set(tabKey, token);
  const sameDir = target.path != null && target.path === tab.path && tab.listing != null;
  const keepFilter = opts.keepCursor && sameDir && tab.base != null ? tab.quick : "";
  patchTab(side, tabKey, { loading: opts.keepCursor && sameDir ? "refresh" : "nav", error: null, quick: keepFilter });
  try {
    const old = tab.listing?.id;
    const offsetBefore = hasParentRow(tab) ? 1 : 0;
    const carry =
      opts.keepCursor && old != null
        ? { id: old, selected: [...tab.selected], cursor: tab.cursor - offsetBefore >= 0 ? tab.cursor - offsetBefore : null }
        : undefined;
    const branch = tab.branch && !leaving;
    const listing = await api.listOpen({ ...target, replace: undefined, carry }, listOptions(tab, branch));
    if (seq.get(tabKey) !== token) {
      api.listClose(listing.id).catch(() => undefined);
      return false;
    }
    for (const id of [old, tab.base?.id]) {
      if (id == null) continue;
      pages.delete(id);
      dropDecor(id);
      api.listClose(id).catch(() => undefined);
    }
    const linked = listing.remote ? authorityOf(listing.path) : null;
    if (linked) markConnected(linked);
    if (!listing.archive && !listing.branch && !listing.remote) {
      loadDecor(listing.id, listing.path, useSettings.getState().settings.panels.show_git);
      if (leaving || old == null) api.recentRecord(listing.path).catch(() => undefined);
    }
    pages.set(listing.id, new Map());

    let cursor = 0;
    const withParent = useSettings.getState().settings.panels.show_parent_row && listing.parent != null;
    if (opts.focusName) {
      const idx = await api.listIndexOf(listing.id, opts.focusName).catch(() => null);
      if (idx != null) cursor = idx + (withParent ? 1 : 0);
    } else if (opts.keepCursor) {
      cursor = listing.cursor != null
        ? listing.cursor + (withParent ? 1 : 0)
        : Math.min(tab.cursor, Math.max(0, listing.total + (withParent ? 1 : 0) - 1));
    }
    const kept = new Set(opts.keepCursor ? listing.selected : []);

    let { history, historyPos } = tab;
    if ((opts.history ?? "push") === "push" && history[historyPos] !== listing.path) {
      history = [...history.slice(0, historyPos + 1), listing.path].slice(-100);
      historyPos = history.length - 1;
    }
    patchTab(side, tabKey, {
      path: listing.path, listing, base: null, loading: false, error: null, cursor, branch: listing.branch,
      selected: kept, summary: kept.size ? tab.summary : EMPTY_SUMMARY, history, historyPos,
    });
    if (keepFilter) await applyFilter(side, tabKey, keepFilter, { keepCursor: true });
    if (kept.size) {
      api.listSum(listing.id, [...kept]).then((summary) => patchTab(side, tabKey, { summary })).catch(() => undefined);
    }
    saveSession();
    syncWatch();
    return true;
  } catch (e) {
    if (seq.get(tabKey) !== token) return false;
    const code = String(e);
    if ((code === "need_password" || code === "bad_password") && passwordPrompt) {
      patchTab(side, tabKey, { loading: false });
      const password = await passwordPrompt(code === "bad_password");
      if (password) return navigate(side, tabKey, { ...target, password }, opts);
      return false;
    }
    const authority = authorityOf(target.path ?? tab.path);
    if (authority && !opts.noRecover && autoReconnects(authority, code)) {
      patchTab(side, tabKey, { loading: false, busy: { text: currentT()(wasConnected(authority) ? "remote.reconnecting" : "remote.connecting", { name: authority }), cancel: () => cancelReconnect(authority) } });
      const ok = await reconnect(authority);
      patchTab(side, tabKey, { busy: null });
      if (seq.get(tabKey) !== token) return false;
      if (!ok) {
        if (opts.quiet) throw e;
        patchTab(side, tabKey, { error: code });
        return false;
      }
      return navigate(side, tabKey, target, { ...opts, noRecover: true });
    }
    if (opts.quiet) {
      patchTab(side, tabKey, { loading: false });
      throw e;
    }
    patchTab(side, tabKey, { loading: false, error: code });
    return false;
  }
}

let passwordPrompt: ((retry: boolean) => Promise<string | null>) | null = null;

/** La interfaz registra aquí cómo pedir la contraseña de un comprimido. */
export function setPasswordPrompt(ask: (retry: boolean) => Promise<string | null>): void {
  passwordPrompt = ask;
}

function syncWatch(): void {
  const { panels } = usePanels.getState();
  const paths = new Set<string>();
  for (const side of ["left", "right"] as Side[]) {
    const tab = panels[side].tabs[panels[side].active];
    if (tab?.listing && !tab.listing.archive && !tab.listing.remote) paths.add(tab.listing.path);
  }
  api.watchSet([...paths]).catch(() => undefined);
}

const lastAuto: Record<Side, number> = { left: 0, right: 0 };
const autoTimer: Partial<Record<Side, ReturnType<typeof setTimeout>>> = {};

/** Relee los paneles que muestran una carpeta cambiada, como mucho una vez por segundo y lado. */
export function onFoldersChanged(paths: string[]): void {
  const changed = new Set(paths);
  for (const side of ["left", "right"] as Side[]) {
    const tab = activeTab(side);
    if (!tab.listing || !changed.has(tab.listing.path) || autoTimer[side]) continue;
    const wait = Math.max(0, 1000 - (Date.now() - lastAuto[side]));
    autoTimer[side] = setTimeout(() => {
      autoTimer[side] = undefined;
      lastAuto[side] = Date.now();
      if (!activeTab(side).loading) void refresh(side);
    }, wait);
  }
}

export async function selectByMask(side: Side, mask: string, add: boolean): Promise<void> {
  const tab = activeTab(side);
  if (!tab.listing) return;
  const matched = await api.listMatch(tab.listing.id, mask, false);
  const selected = new Set(tab.selected);
  for (const i of matched) {
    if (add) selected.add(i);
    else selected.delete(i);
  }
  setSelection(side, tab, selected);
}

/** Marca o desmarca los ficheros con la misma extensión que el de debajo del cursor. */
export async function selectSameExt(side: Side, add: boolean): Promise<boolean> {
  const tab = activeTab(side);
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 && tab.listing ? getEntry(tab.listing.id, index) : undefined;
  if (!entry || entry.dir || !entry.ext || /[*?[\]]/.test(entry.ext)) return false;
  await selectByMask(side, `*.${entry.ext}`, add);
  return true;
}

let savedSelection: string[] = [];

export function saveSelection(side: Side): number {
  const tab = activeTab(side);
  if (!tab.listing) return 0;
  const id = tab.listing.id;
  savedSelection = [...tab.selected]
    .map((i) => getEntry(id, i))
    .filter((e): e is EntryDto => e != null)
    .map((e) => (e.ext ? `${e.name}.${e.ext}` : e.name));
  return savedSelection.length;
}

/** Carpeta propuesta para el fichero de selección: la del panel si es local; si no, la personal. */
export function selectionFileDir(side: Side): string {
  const listing = activeTab(side).listing;
  return listing && !listing.archive && !listing.remote ? listing.path : usePanels.getState().roots?.home ?? "";
}

/** Guarda en `path` los nombres marcados del panel. */
export async function saveSelectionFile(side: Side, path: string, overwrite: boolean): Promise<number> {
  const tab = activeTab(side);
  if (!tab.listing) throw "listing_gone";
  return api.selectionSave(tab.listing.id, [...tab.selected].sort((a, b) => a - b), path, overwrite);
}

/** Marca, además de lo ya marcado, las entradas cuyos nombres están en el fichero `path`. */
export async function loadSelectionFile(side: Side, path: string): Promise<number> {
  const tab = activeTab(side);
  if (!tab.listing) throw "listing_gone";
  const found = await api.selectionLoad(tab.listing.id, path);
  const now = activeTab(side);
  if (now.listing?.id !== tab.listing.id) return 0;
  setSelection(side, now, new Set([...now.selected, ...found]));
  return found.length;
}

export async function restoreSelection(side: Side): Promise<number> {
  const tab = activeTab(side);
  if (!tab.listing || savedSelection.length === 0) return 0;
  const id = tab.listing.id;
  const found = await Promise.all(savedSelection.map((name) => api.listIndexOf(id, name).catch(() => null)));
  const selected = new Set(tab.selected);
  for (const i of found) if (i != null) selected.add(i);
  setSelection(side, activeTab(side), selected);
  return found.filter((i) => i != null).length;
}

export function goTo(side: Side, path: string): Promise<boolean> {
  return navigate(side, activeTab(side).key, { path });
}

/** Marca la pestaña activa como ocupada (p. ej. conectando) o la libera con `null`. */
export function setBusy(side: Side, busy: Tab["busy"]): void {
  patchTab(side, activeTab(side).key, { busy, ...(busy ? { error: null } : {}) });
}

export function refresh(side: Side): Promise<boolean> {
  const tab = activeTab(side);
  return navigate(side, tab.key, { path: tab.path }, { keepCursor: true, history: "keep" });
}

export function refreshAll(): void {
  for (const side of ["left", "right"] as Side[]) {
    const { tabs, active } = usePanels.getState().panels[side];
    tabs.forEach((t, i) => {
      if (i === active) void navigate(side, t.key, { path: t.path }, { keepCursor: true, history: "keep" });
    });
  }
}

export function goParent(side: Side): void {
  const tab = activeTab(side);
  const parent = tab.listing?.parent;
  if (parent == null) return;
  void navigate(side, tab.key, { path: parent }, { focusName: baseName(tab.path) });
}

export function goHistory(side: Side, delta: number): void {
  const tab = activeTab(side);
  const pos = tab.historyPos + delta;
  if (pos < 0 || pos >= tab.history.length) return;
  patchTab(side, tab.key, { historyPos: pos });
  void navigate(side, tab.key, { path: tab.history[pos] }, { history: "keep" });
}

export type OpenResult = "navigated" | "opened" | "view" | "none";

export async function openRow(side: Side, row: number): Promise<OpenResult> {
  const tab = activeTab(side);
  if (!tab.listing) return "none";
  const index = entryIndexOfRow(tab, row);
  if (index < 0) {
    goParent(side);
    return "navigated";
  }
  const entry = getEntry(tab.listing.id, index);
  if (!entry) return "none";
  if (entry.dir) {
    await navigate(side, tab.key, { fromId: tab.listing.id, fromIndex: index });
    return "navigated";
  }
  if (tab.listing.remote || (tab.listing.archive && entry.cat !== "archive")) return "view";
  if (entry.cat === "archive") {
    try {
      if (await navigate(side, tab.key, { fromId: tab.listing.id, fromIndex: index }, { quiet: true })) return "navigated";
      return "none";
    } catch {
      /* No es un comprimido que sepamos abrir: se entrega al sistema. */
    }
  }
  await api.entryOpen(tab.listing.id, index);
  return "opened";
}

export function setCursor(side: Side, row: number): void {
  const tab = activeTab(side);
  const max = rowCount(tab) - 1;
  const cursor = Math.max(0, Math.min(row, max));
  const keepQuick = tab.base != null;
  if (cursor !== tab.cursor || (tab.quick && !keepQuick)) patchTab(side, tab.key, keepQuick ? { cursor } : { cursor, quick: "" });
}

export function moveCursor(side: Side, delta: number): void {
  setCursor(side, activeTab(side).cursor + delta);
}

const gridColumns: Record<Side, number> = { left: 1, right: 1 };
/** Filas y columnas que muestra cada pestaña: en un grupo cada vista mide distinto y manda la enfocada. */
const tabMetrics = new Map<number, { rows?: number; cols?: number }>();

function isFocusedTab(side: Side, key: number | undefined): boolean {
  return key == null || activeTab(side).key === key;
}

/** Columnas de la cuadrícula de miniaturas que se ven en la pestaña; las fija la propia vista. */
export function setGridColumns(side: Side, columns: number, key?: number): void {
  const cols = Math.max(1, columns);
  if (key != null) tabMetrics.set(key, { ...tabMetrics.get(key), cols });
  if (isFocusedTab(side, key)) gridColumns[side] = cols;
}

function applyMetrics(side: Side): void {
  const m = tabMetrics.get(activeTab(side).key);
  if (m?.cols) gridColumns[side] = m.cols;
  if (m?.rows) setVisibleRows(side, m.rows);
}

/** Arriba y abajo: una fila; en la vista de miniaturas, una fila de la cuadrícula. */
export function moveCursorRow(side: Side, delta: number): void {
  const tab = activeTab(side);
  setCursor(side, tab.cursor + (tab.view === "thumbs" ? delta * gridColumns[side] : delta));
}

/** En vista breve las flechas laterales saltan una columna entera; en miniaturas, una casilla. */
export function moveCursorColumn(side: Side, delta: number): void {
  const tab = activeTab(side);
  if (tab.view === "thumbs") {
    setCursor(side, tab.cursor + delta);
    return;
  }
  if (tab.view !== "brief") return;
  const rows = usePanels.getState().panels[side].visibleRows;
  setCursor(side, tab.cursor + delta * rows);
}

export function setView(side: Side, view: ViewMode): void {
  const tab = activeTab(side);
  if (tab.view !== view) patchTab(side, tab.key, { view });
}

let summaryTimer: ReturnType<typeof setTimeout> | undefined;

function setSelection(side: Side, tab: Tab, selected: Set<number>): void {
  patchTab(side, tab.key, { selected });
  clearTimeout(summaryTimer);
  const listing = tab.listing;
  if (!listing) return;
  if (selected.size === 0) {
    patchTab(side, tab.key, { summary: EMPTY_SUMMARY });
    return;
  }
  summaryTimer = setTimeout(() => {
    api
      .listSum(listing.id, [...selected])
      .then((summary) => {
        if (activeTab(side).listing?.id === listing.id) patchTab(side, tab.key, { summary });
      })
      .catch(() => undefined);
  }, 60);
}

/** Fija las entradas marcadas de la pestaña activa de un panel a un conjunto de índices. */
export function setSelected(side: Side, indices: Iterable<number>): void {
  const tab = activeTab(side);
  const total = tab.listing?.total ?? 0;
  setSelection(side, tab, new Set([...indices].filter((i) => i >= 0 && i < total)));
}

export function toggleSelectRow(side: Side, row: number): void {
  const tab = activeTab(side);
  const index = entryIndexOfRow(tab, row);
  if (index < 0 || !tab.listing || index >= tab.listing.total) return;
  const selected = new Set(tab.selected);
  if (!selected.delete(index)) selected.add(index);
  setSelection(side, tab, selected);
}

export function selectAll(side: Side, mode: "all" | "none" | "invert"): void {
  const tab = activeTab(side);
  const total = tab.listing?.total ?? 0;
  const selected = new Set<number>();
  if (mode !== "none") for (let i = 0; i < total; i++) if (mode === "all" || !tab.selected.has(i)) selected.add(i);
  setSelection(side, tab, selected);
}

export function selectRange(side: Side, fromRow: number, toRow: number): void {
  const tab = activeTab(side);
  const selected = new Set(tab.selected);
  const [a, b] = fromRow <= toRow ? [fromRow, toRow] : [toRow, fromRow];
  for (let row = a; row <= b; row++) {
    const index = entryIndexOfRow(tab, row);
    if (index >= 0) selected.add(index);
  }
  setSelection(side, tab, selected);
}

export function setSort(side: Side, sort: SortKey): void {
  const tab = activeTab(side);
  const descending = tab.sort === sort ? !tab.descending : false;
  patchTab(side, tab.key, { sort, descending });
  void navigate(side, tab.key, { path: tab.path }, { history: "keep" });
}

export function setActiveSide(side: Side): void {
  if (usePanels.getState().activeSide !== side) usePanels.setState({ activeSide: side });
}

export function setVisibleRows(side: Side, rows: number, key?: number): void {
  if (key != null) tabMetrics.set(key, { ...tabMetrics.get(key), rows });
  if (!isFocusedTab(side, key)) return;
  usePanels.setState((s) =>
    s.panels[side].visibleRows === rows ? s : { panels: { ...s.panels, [side]: { ...s.panels[side], visibleRows: rows } } },
  );
}

export function addTab(side: Side, path?: string): void {
  const current = activeTab(side);
  const tab = newTab(path ?? current.path);
  usePanels.setState((s) => {
    const panel = s.panels[side];
    const tabs = [...panel.tabs.slice(0, panel.active + 1), tab, ...panel.tabs.slice(panel.active + 1)];
    return { panels: { ...s.panels, [side]: { ...panel, tabs, active: panel.active + 1 } } };
  });
  void navigate(side, tab.key, { path: tab.path });
}

export function toggleBranch(side: Side): void {
  const tab = activeTab(side);
  patchTab(side, tab.key, { branch: !tab.branch });
  void navigate(side, tab.key, { path: tab.path }, { history: "keep" });
}

export function toggleTabLock(side: Side): void {
  const tab = activeTab(side);
  patchTab(side, tab.key, { locked: !tab.locked });
}

/** Entradas de la tira de pestañas: cada pestaña suelta es una y un grupo de vistas divididas es una sola. */
export function tabEntries(tabs: readonly Tab[]): number[][] {
  const out: number[][] = [];
  tabs.forEach((t, i) => {
    const last = out[out.length - 1];
    if (t.group != null && last && tabs[last[0]].group === t.group) last.push(i);
    else out.push([i]);
  });
  return out;
}

export function moveTab(side: Side, delta: number): void {
  const panel = usePanels.getState().panels[side];
  const at = tabEntries(panel.tabs).findIndex((e) => e.includes(panel.active));
  reorderTab(side, at, at + delta);
}

/** Lleva la entrada `from` de la tira (pestaña o grupo entero) a la posición `to`; la pestaña activa sigue siendo la misma. */
export function reorderTab(side: Side, from: number, to: number): void {
  usePanels.setState((s) => {
    const panel = s.panels[side];
    const blocks = tabEntries(panel.tabs).map((e) => e.map((i) => panel.tabs[i]));
    const n = blocks.length;
    if (from === to || from < 0 || from >= n || to < 0 || to >= n) return s;
    const activeKey = panel.tabs[panel.active]?.key;
    const [moved] = blocks.splice(from, 1);
    blocks.splice(to, 0, moved);
    const tabs = blocks.flat();
    const active = Math.max(0, tabs.findIndex((tb) => tb.key === activeKey));
    return { panels: { ...s.panels, [side]: { ...panel, tabs, active } } };
  });
  saveSession();
}

/**
 * Pasa la entrada `from` (pestaña o grupo entero) del panel `side` al hueco `slot` del otro panel y la deja activa allí.
 * Las terminales siguen vivas: su sesión va por la clave de la pestaña. Si el panel de origen se queda vacío, se abre en
 * él una pestaña nueva en la misma carpeta.
 */
export function transferTab(side: Side, from: number, slot: number): void {
  const to = other(side);
  let fresh: Tab | null = null;
  usePanels.setState((s) => {
    const src = s.panels[side];
    const dst = s.panels[to];
    const blocks = tabEntries(src.tabs).map((e) => e.map((i) => src.tabs[i]));
    if (from < 0 || from >= blocks.length) return s;
    const activeKey = src.tabs[src.active]?.key;
    const [moved] = blocks.splice(from, 1);
    let rest = blocks.flat();
    if (!rest.length) {
      const base = moved.find((tb) => !tb.term) ?? moved[0];
      fresh = newTab(base.term?.cwd ?? base.path);
      rest = [fresh];
    }
    const restActive = Math.max(0, rest.findIndex((tb) => tb.key === activeKey));
    const target = tabEntries(dst.tabs).map((e) => e.map((i) => dst.tabs[i]));
    const at = Math.max(0, Math.min(slot, target.length));
    const offset = target.slice(0, at).reduce((n, b) => n + b.length, 0);
    target.splice(at, 0, moved);
    const tabs = target.flat();
    const focused = moved.findIndex((tb) => tb.key === activeKey);
    return {
      activeSide: to,
      panels: {
        ...s.panels,
        [side]: { ...src, tabs: rest, active: restActive },
        [to]: { ...dst, tabs, active: offset + Math.max(0, focused) },
      },
    };
  });
  const created = fresh as Tab | null;
  if (created) void navigate(side, created.key, { path: created.path });
  activateTab(to, usePanels.getState().panels[to].active);
  applyMetrics(side);
  syncWatch();
}

/**
 * Copia de una pestaña con clave nueva: misma carpeta, orden, vista, columnas, rama e historial, sin marcas, filtro ni
 * bloqueo. De una terminal sale una terminal nueva en su carpeta (local o SSH): la sesión no se duplica.
 */
function cloneTab(t: Tab, group: number | null): Tab {
  const layout = { group, split: t.split, weight: t.weight };
  if (t.term) return { ...newTab(t.term.cwd ?? t.path), ...layout, term: { ...t.term, state: "starting", cwd: null } };
  return {
    ...newTab(t.path), ...layout,
    sort: t.sort, descending: t.descending, view: t.view, columnSet: t.columnSet, branch: t.branch,
    history: [...t.history], historyPos: t.historyPos,
  };
}

/**
 * Copia la entrada `from` (pestaña o grupo entero) del panel `side` en el hueco `slot` del panel `to`, que puede ser
 * el mismo, y la deja activa allí. La original no cambia.
 */
export function copyTab(side: Side, from: number, to: Side, slot: number): void {
  const src = usePanels.getState().panels[side];
  const entry = tabEntries(src.tabs)[from];
  if (!entry) return;
  const members = entry.map((i) => src.tabs[i]);
  const group = members.length > 1 ? newGroupId() : null;
  const copies = members.map((m) => cloneTab(m, group));
  const focusedKey = src.tabs[src.active]?.key;
  const focused = Math.max(0, members.findIndex((m) => m.key === focusedKey));
  usePanels.setState((s) => {
    const dst = s.panels[to];
    const target = tabEntries(dst.tabs).map((e) => e.map((i) => dst.tabs[i]));
    const at = Math.max(0, Math.min(slot, target.length));
    const offset = target.slice(0, at).reduce((n, b) => n + b.length, 0);
    target.splice(at, 0, copies);
    return { activeSide: to, panels: { ...s.panels, [to]: { ...dst, tabs: target.flat(), active: offset + focused } } };
  });
  for (const c of copies) if (!c.term) void navigate(to, c.key, { path: c.path }, { history: "keep" });
  activateTab(to, usePanels.getState().panels[to].active);
  syncWatch();
}

/** Copia la pestaña o el grupo activo del panel `side` al final del otro panel. */
export function copyActiveTab(side: Side): void {
  const panel = usePanels.getState().panels[side];
  const at = tabEntries(panel.tabs).findIndex((e) => e.includes(panel.active));
  copyTab(side, at, other(side), tabEntries(usePanels.getState().panels[other(side)].tabs).length);
}

/** Pasa la pestaña o el grupo activo del panel `side` al final del otro panel. */
export function transferActiveTab(side: Side): void {
  const panel = usePanels.getState().panels[side];
  const at = tabEntries(panel.tabs).findIndex((e) => e.includes(panel.active));
  transferTab(side, at, tabEntries(usePanels.getState().panels[other(side)].tabs).length);
}

let nextGroup = 1;

/** Número para un grupo nuevo de vistas divididas. */
export function newGroupId(): number {
  return nextGroup++;
}

/** Deja como pestañas sueltas los grupos de una sola vista o con miembros separados en la lista. */
export function normalizeGroups(tabs: Tab[]): Tab[] {
  const count = new Map<number, number>();
  const runs = new Map<number, number>();
  tabs.forEach((t, i) => {
    if (t.group == null) return;
    count.set(t.group, (count.get(t.group) ?? 0) + 1);
    if (i === 0 || tabs[i - 1].group !== t.group) runs.set(t.group, (runs.get(t.group) ?? 0) + 1);
  });
  return tabs.map((t) => (t.group != null && ((count.get(t.group) ?? 0) < 2 || (runs.get(t.group) ?? 0) > 1) ? { ...t, group: null, weight: 1 } : t));
}

/** Cambia el reparto de espacio entre las vistas de un grupo. */
export function setTabWeights(side: Side, weights: ReadonlyMap<number, number>): void {
  usePanels.setState((s) => {
    const panel = s.panels[side];
    const tabs = panel.tabs.map((t) => (weights.has(t.key) ? { ...t, weight: weights.get(t.key)! } : t));
    return { panels: { ...s.panels, [side]: { ...panel, tabs } } };
  });
}

/** Transforma las pestañas del panel y deja como sueltos los grupos que se queden con una sola vista. */
export function patchTabs(side: Side, map: (t: Tab) => Tab): void {
  usePanels.setState((s) => {
    const panel = s.panels[side];
    return { panels: { ...s.panels, [side]: { ...panel, tabs: normalizeGroups(panel.tabs.map(map)) } } };
  });
}

export function closeTab(side: Side, index?: number): void {
  const panel = usePanels.getState().panels[side];
  const i = index ?? panel.active;
  const closing = panel.tabs[i];
  if (panel.tabs.length <= 1) {
    if (!closing?.term) return;
    const files = newTab(closing.path);
    usePanels.setState((s) => ({ panels: { ...s.panels, [side]: { ...panel, tabs: [files], active: 0 } } }));
    void navigate(side, files.key, { path: files.path });
    return;
  }
  for (const l of [closing.listing, closing.base]) {
    if (!l) continue;
    pages.delete(l.id);
    dropDecor(l.id);
    api.listClose(l.id).catch(() => undefined);
  }
  seq.delete(closing.key);
  tabMetrics.delete(closing.key);
  const tabs = normalizeGroups(panel.tabs.filter((_, j) => j !== i));
  let active = Math.min(i < panel.active ? panel.active - 1 : panel.active, tabs.length - 1);
  if (i === panel.active && closing.group != null) {
    const sibling = [i - 1, i].find((j) => j >= 0 && j < tabs.length && panel.tabs[j < i ? j : j + 1]?.group === closing.group);
    if (sibling != null) active = sibling;
  }
  usePanels.setState((s) => ({ panels: { ...s.panels, [side]: { ...panel, tabs, active } } }));
  activateTab(side, active);
}

/** Abre una pestaña de terminal en `path` junto a la activa y devuelve su clave. */
export function addTerminalTab(side: Side, path: string, meta: TermMeta): number {
  const tab = { ...newTab(path), term: meta };
  usePanels.setState((s) => {
    const panel = s.panels[side];
    const tabs = [...panel.tabs.slice(0, panel.active + 1), tab, ...panel.tabs.slice(panel.active + 1)];
    return { activeSide: side, panels: { ...s.panels, [side]: { ...panel, tabs, active: panel.active + 1 } } };
  });
  syncWatch();
  saveSession();
  return tab.key;
}

/** Actualiza los datos de una pestaña de terminal, esté en el panel que esté. */
export function patchTerm(key: number, patch: Partial<TermMeta>): void {
  for (const side of ["left", "right"] as Side[]) {
    if (usePanels.getState().panels[side].tabs.some((t) => t.key === key && t.term)) {
      patchTab(side, key, (t) => ({ term: t.term ? { ...t.term, ...patch } : null }));
    }
  }
  if ("cwd" in patch) saveSession();
}

/** Última vista enfocada de cada grupo: al volver al grupo desde la tira se enfoca esa. */
const groupFocus = new Map<number, number>();

/** Activa la entrada `entry` de la tira: la pestaña, o la última vista enfocada de su grupo. */
export function activateEntry(side: Side, entry: number): void {
  const panel = usePanels.getState().panels[side];
  const members = tabEntries(panel.tabs)[entry];
  if (!members) return;
  if (members.includes(panel.active)) return activateTab(side, panel.active);
  const head = panel.tabs[members[0]];
  const remembered = head.group != null ? members.find((i) => panel.tabs[i].key === groupFocus.get(head.group!)) : undefined;
  activateTab(side, remembered ?? members[0]);
}

/** Cierra una entrada de la tira: la pestaña o todas las vistas de su grupo. */
export function closeEntry(side: Side, entry: number): void {
  const members = tabEntries(usePanels.getState().panels[side].tabs)[entry];
  for (const i of [...(members ?? [])].reverse()) closeTab(side, i);
}

export function activateTab(side: Side, index: number): void {
  const panel = usePanels.getState().panels[side];
  const n = panel.tabs.length;
  const active = ((index % n) + n) % n;
  usePanels.setState((s) => ({ panels: { ...s.panels, [side]: { ...s.panels[side], active } } }));
  const tab = panel.tabs[active];
  if (tab.group != null) {
    groupFocus.set(tab.group, tab.key);
    for (const m of panel.tabs) {
      if (m.group === tab.group && m.key !== tab.key && !m.term && !m.listing && !m.loading) void navigate(side, m.key, { path: m.path });
    }
  }
  applyMetrics(side);
  if (!tab.term && !tab.listing && !tab.loading) void navigate(side, tab.key, { path: tab.path }, { history: "push" });
  saveSession();
  syncWatch();
}

export function swapPanels(): void {
  usePanels.setState((s) => ({ panels: { left: s.panels.right, right: s.panels.left }, activeSide: other(s.activeSide) }));
  saveSession();
  syncWatch();
}

export function targetEqualsSource(): void {
  const side = usePanels.getState().activeSide;
  void goTo(other(side), activeTab(side).path);
}

let quickTimer: ReturnType<typeof setTimeout> | undefined;
const filterSeq = new Map<number, number>();

/** Opciones de búsqueda rápida de una pestaña: las suyas o, si no tiene, las de los ajustes. */
export function quickOptions(tab: Tab): QuickOptions {
  if (tab.quickOpts) return tab.quickOpts;
  const b = useSettings.getState().settings.behavior;
  return { match: b.quick_match, highlight: b.quick_highlight, filter: b.quick_filter };
}

/**
 * Deja en la pestaña el listado de las entradas que casan con `text` (todas si está vacío),
 * conservando marcas y, si se pide, el cursor. Con el texto vacío vuelve al listado completo.
 */
async function applyFilter(side: Side, tabKey: number, text: string, opts: { keepCursor?: boolean } = {}): Promise<void> {
  const tab = usePanels.getState().panels[side].tabs.find((t) => t.key === tabKey);
  const current = tab?.listing;
  if (!tab || !current) return;
  const base = tab.base ?? current;
  const token = (filterSeq.get(tabKey) ?? 0) + 1;
  filterSeq.set(tabKey, token);
  const offset = hasParentRow(tab) ? 1 : 0;
  const carry = { id: current.id, selected: [...tab.selected], cursor: tab.cursor - offset >= 0 ? tab.cursor - offset : null };
  const found = await api.listFilter(base.id, text, quickOptions(tab).match, carry).catch(() => null);
  if (!found) return;
  const now = usePanels.getState().panels[side].tabs.find((t) => t.key === tabKey);
  if (filterSeq.get(tabKey) !== token || !now || now.listing?.id !== current.id) {
    api.listClose(found.id).catch(() => undefined);
    return;
  }
  const drop = (id: number) => {
    pages.delete(id);
    dropDecor(id);
    api.listClose(id).catch(() => undefined);
  };
  if (current.id !== base.id) drop(current.id);
  pages.set(found.id, new Map());
  copyDecor(base.id, found.id);
  if (!text) drop(base.id);
  const listing: ListingInfo = { ...base, ...found };
  const withParent = hasParentRow({ ...now, listing });
  const parentRow = withParent ? 1 : 0;
  const cursor = (opts.keepCursor || !text) && found.cursor != null ? found.cursor + parentRow : text && found.total > 0 ? parentRow : 0;
  const selected = new Set(found.selected);
  patchTab(side, tabKey, { listing, base: text ? base : null, quick: text, cursor, selected, summary: selected.size ? now.summary : EMPTY_SUMMARY });
  if (selected.size) api.listSum(found.id, [...selected]).then((summary) => patchTab(side, tabKey, { summary })).catch(() => undefined);
}

async function setQuick(side: Side, text: string): Promise<void> {
  const tab = activeTab(side);
  if (!tab.listing) return;
  const opts = quickOptions(tab);
  clearTimeout(quickTimer);
  if (opts.filter) {
    patchTab(side, tab.key, { quick: text });
    await applyFilter(side, tab.key, text);
    return;
  }
  patchTab(side, tab.key, { quick: text });
  if (!text) return;
  quickTimer = setTimeout(() => {
    if (!activeTab(side).base) patchTab(side, tab.key, { quick: "" });
  }, 1500);
  const offset = hasParentRow(tab) ? 1 : 0;
  const start = Math.max(0, tab.cursor - offset);
  const found = await api.listFind(tab.listing.id, text, start, opts.match).catch(() => null);
  if (found != null && activeTab(side).key === tab.key) patchTab(side, tab.key, { cursor: found + offset });
}

export async function quickSearch(side: Side, char: string): Promise<void> {
  await setQuick(side, activeTab(side).quick + char);
}

/** Borra la última letra de la búsqueda rápida; `false` si no había búsqueda. */
export function quickBackspace(side: Side): boolean {
  const tab = activeTab(side);
  if (!tab.quick) return false;
  void setQuick(side, tab.quick.slice(0, -1));
  return true;
}

export function clearQuick(side: Side): boolean {
  const tab = activeTab(side);
  if (!tab.quick && !tab.base) return false;
  clearTimeout(quickTimer);
  if (tab.base) void applyFilter(side, tab.key, "");
  else patchTab(side, tab.key, { quick: "" });
  return true;
}

/** Cambia las opciones de búsqueda rápida de la pestaña activa (`null` = volver a los ajustes) y rehace la búsqueda en curso. */
/** Elige el juego de columnas de una pestaña (`null` = según la ruta). */
export function setColumnSet(side: Side, tabKey: number, columnSet: string | null): void {
  patchTab(side, tabKey, { columnSet });
}

export async function setQuickOptions(side: Side, tabKey: number, quickOpts: QuickOptions | null): Promise<void> {
  const tab = usePanels.getState().panels[side].tabs.find((t) => t.key === tabKey);
  if (!tab) return;
  patchTab(side, tabKey, { quickOpts });
  const now = { ...tab, quickOpts };
  if (!tab.quick && !tab.base) return;
  if (quickOptions(now).filter) await applyFilter(side, tabKey, tab.quick);
  else if (tab.base) {
    await applyFilter(side, tabKey, "");
    patchTab(side, tabKey, { quick: tab.quick });
  }
}

export async function makeDir(side: Side, name: string): Promise<void> {
  const tab = activeTab(side);
  if (!tab.listing) throw "listing_gone";
  const created = await api.makeDir(tab.listing.id, name);
  await navigate(side, tab.key, { path: tab.path }, { focusName: created, history: "keep" });
  const o = other(side);
  if (activeTab(o).path === tab.path) void refresh(o);
}

export async function initPanels(): Promise<void> {
  const roots = await api.roots().catch(() => ({ home: "", roots: [] }));
  const { session } = useSettings.getState().settings;
  const restore = useSettings.getState().settings.behavior.restore_tabs;
  const terms = useSettings.getState().settings.connections.restore_terminals;
  const restored = (entry: string): Tab | null => {
    if (!entry.startsWith(TERM_SESSION_PREFIX)) return newTab(entry);
    const path = entry.slice(TERM_SESSION_PREFIX.length);
    if (!terms || !path) return null;
    const title = baseName(path.replace(/[/\\]+$/, "")) || path;
    return { ...newTab(path), term: { title, remote: !!authorityOf(path), state: "starting", cwd: path } };
  };
  const ids = new Map<string, number>();
  const build = (paths: string[], active: number, groups: string[]): PanelState => {
    const want = restore && paths.length ? paths : [roots.home];
    const at = Math.min(active, want.length - 1);
    let tabs: Tab[] = [];
    let current = 0;
    want.forEach((entry, i) => {
      const tab = restored(entry);
      if (!tab) return;
      if (i === at) current = tabs.length;
      const m = restore && paths.length ? /^(\d+):(row|column)$/.exec(groups[i] ?? "") : null;
      if (m) {
        const id = ids.get(m[1]) ?? newGroupId();
        ids.set(m[1], id);
        tab.group = id;
        tab.split = m[2] as GroupSplit;
      }
      tabs.push(tab);
    });
    if (tabs.length === 0) tabs.push(newTab(roots.home));
    tabs = normalizeGroups(tabs);
    return { tabs, active: current, visibleRows: 20 };
  };
  usePanels.setState({
    roots,
    panels: {
      left: build(session.left, session.left_active, session.left_groups ?? []),
      right: build(session.right, session.right_active, session.right_groups ?? []),
    },
  });
  for (const side of ["left", "right"] as Side[]) {
    const p = usePanels.getState().panels[side];
    const focused = p.tabs[p.active];
    for (const t of p.tabs) {
      if (focused.group != null && t.group === focused.group && !t.term && t.key !== focused.key) void navigate(side, t.key, { path: t.path });
    }
  }
  api.onChanged(onFoldersChanged);
  for (const side of ["left", "right"] as Side[]) {
    const tab = activeTab(side);
    if (tab.term) continue;
    const ok = await navigate(side, tab.key, { path: tab.path });
    if (!ok && tab.path !== roots.home && !authorityOf(tab.path)) await navigate(side, tab.key, { path: roots.home });
  }
}
