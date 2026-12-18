import { create } from "zustand";

import { baseName } from "../format";
import { activeTab, navigate, setActiveSide, usePanels } from "./panels";
import { currentT, updateSettings, useSettings } from "./settings";
import { toast, useUi } from "./ui";

/** De dónde abre el visor un fichero: un elemento de un listado o una ruta local. */
export type ViewSource = { listingId: number; index: number } | { path: string };

/** Texto editado en el visor que aún no se ha guardado. */
export interface TextDraft {
  path: string;
  text: string;
  mtime_ms: number;
  bom: boolean;
}

/** Cómo estaba el visor al minimizarlo, para volver igual. */
export interface ViewRestore {
  mode: string;
  line: number;
  draft: TextDraft | null;
}

/** Un visor minimizado en la barra lateral. */
export interface Minimized {
  key: number;
  name: string;
  path: string;
  source: ViewSource;
  restore: ViewRestore;
}

interface SidebarState {
  minimized: Minimized[];
  /** La barra se abrió a mano estando vacía: se ve aunque no tenga nada hasta que se oculte. */
  forced: boolean;
  /** Ruta del fichero abierto ahora en el visor, para destacarlo si está fijado. */
  viewing: string | null;
}

export const useSidebar = create<SidebarState>(() => ({ minimized: [], viewing: null, forced: false }));

/** Anota qué fichero enseña el visor; `null` al cerrarlo. */
export function setViewing(path: string | null): void {
  if (useSidebar.getState().viewing !== path) useSidebar.setState({ viewing: path });
}

/** Si la barra se ve: activada y con algo dentro, o abierta a mano. */
export function sideVisible(enabled: boolean, count: number, forced: boolean): boolean {
  return enabled && (count > 0 || forced);
}

/** Muestra u oculta la barra lateral; vacía también se puede abrir y enseña cómo llenarla. */
export function toggleSideBar(): void {
  const settings = useSettings.getState().settings;
  const { minimized, forced } = useSidebar.getState();
  const count = sideCount(minimized, settings.pinned_files);
  const visible = sideVisible(settings.interface.side_bar, count, forced);
  useSidebar.setState({ forced: !visible && count === 0 });
  if (settings.interface.side_bar !== !visible) updateSettings((d) => { d.interface.side_bar = !visible; });
}

/** Elementos distintos de la barra: los fijados más los minimizados que no están fijados. */
export function sideCount(minimized: Minimized[], pinned: string[]): number {
  return pinned.length + minimized.filter((m) => !pinned.includes(m.path)).length;
}

let nextKey = 1;

/** Guarda el visor abierto en la barra lateral y lo cierra. */
export function minimizeViewer(item: Omit<Minimized, "key">): void {
  useSidebar.setState((s) => ({ minimized: [...s.minimized.filter((m) => m.path !== item.path), { ...item, key: nextKey++ }], forced: false }));
  useUi.setState({ viewer: null });
  if (!useSettings.getState().settings.interface.side_bar) updateSettings((d) => { d.interface.side_bar = true; });
}

/** Vuelve a abrir en el visor un fichero minimizado, como estaba. */
export function restoreMinimized(key: number): void {
  const item = useSidebar.getState().minimized.find((m) => m.key === key);
  if (!item) return;
  useSidebar.setState((s) => ({ minimized: s.minimized.filter((m) => m.key !== key) }));
  useUi.setState({ viewer: { ...item.source, restore: item.restore }, openMenu: null });
}

/** Quita de la barra un visor minimizado; si tenía cambios sin guardar, se pierden. */
export function closeMinimized(key: number): void {
  useSidebar.setState((s) => ({ minimized: s.minimized.filter((m) => m.key !== key) }));
}

export function isPinned(path: string): boolean {
  return useSettings.getState().settings.pinned_files.includes(path);
}

/** Fija un fichero en la barra lateral (o lo quita si ya estaba). */
export function togglePin(path: string): void {
  const t = currentT();
  const pinned = isPinned(path);
  useSidebar.setState({ forced: false });
  updateSettings((d) => {
    d.pinned_files = pinned ? d.pinned_files.filter((p) => p !== path) : [...d.pinned_files, path];
    d.interface.side_bar = true;
  });
  toast(t(pinned ? "side.unpinned" : "side.pinned", { name: baseName(path) }));
}

/** Abre en el visor un fichero fijado; si estaba minimizado, lo devuelve como estaba. */
export function openPinned(path: string): void {
  const min = useSidebar.getState().minimized.find((m) => m.path === path);
  if (min) {
    restoreMinimized(min.key);
    return;
  }
  useUi.setState({ viewer: { path }, openMenu: null });
}

/** Lleva el panel activo a la carpeta del fichero con el cursor sobre él. */
export function showInPanel(path: string): void {
  const side = usePanels.getState().activeSide;
  const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  const dir = cut <= 0 ? path.slice(0, cut + 1) || "/" : path.slice(0, cut);
  setActiveSide(side);
  void navigate(side, activeTab(side).key, { path: dir }, { focusName: baseName(path) });
}
