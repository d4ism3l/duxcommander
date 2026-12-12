import { create } from "zustand";

import { errorText } from "../../errors";
import { targetsOf } from "../../store/ops";
import { activeTab, getEntry, other, usePanels, type Side } from "../../store/panels";
import { currentT } from "../../store/settings";
import { toast } from "../../store/ui";

export type ToolKind = "rename" | "sync" | "checksumCreate" | "checksumVerify" | "split" | "join" | "encode" | "decode" | "diff";

/** Sobre qué actúa la herramienta abierta, capturado en el momento de abrirla. */
export interface ToolContext {
  side: Side;
  listingId: number;
  indices: number[];
  /** Nombre del único elemento, o vacío si son varios. */
  single: string;
  path: string;
  otherListingId: number | null;
  otherPath: string;
  leftId: number | null;
  rightId: number | null;
  leftPath: string;
  rightPath: string;
  /** Los dos ficheros de «Comparar por contenido». */
  pair?: DiffPair;
  /** Renombrado de rutas sueltas (resultados de una búsqueda) en vez de `listingId`/`indices`. */
  files?: RenameFile[];
  /** Se llama tras renombrar `files` con cada par (ruta antigua, ruta nueva). */
  onRenamed?: (moves: [string, string][]) => void;
}

/** Un fichero a renombrar por su ruta, con lo que se muestra en la vista previa. */
export interface RenameFile {
  path: string;
  dir: boolean;
  size: number;
  mtime: number | null;
}

export interface DiffPair {
  leftId: number;
  leftIndex: number;
  leftName: string;
  leftDir: string;
  rightId: number;
  rightIndex: number;
  rightName: string;
  rightDir: string;
}

interface ToolsState {
  open: ToolKind | null;
  ctx: ToolContext | null;
}

export const useTools = create<ToolsState>(() => ({ open: null, ctx: null }));

/** Las herramientas trabajan sobre el disco: dentro de un comprimido se avisa y no se abre nada.
 *  Comparar y sincronizar (`remoteOk`) también valen con paneles SFTP o FTP. */
export function localPanels(sides: Side[], remoteOk = false): boolean {
  if (sides.every((s) => !activeTab(s).listing?.archive && (remoteOk || !activeTab(s).listing?.remote))) return true;
  toast(errorText(currentT(), "tools_local_only"), "error");
  return false;
}

export function openTool(kind: ToolKind): boolean {
  const side = usePanels.getState().activeSide;
  const [left, right, mine, theirs] = [activeTab("left"), activeTab("right"), activeTab(side), activeTab(other(side))];
  const twoPanels = kind === "sync" || kind === "split" || kind === "join" || kind === "encode" || kind === "decode";
  if (!localPanels(kind === "sync" ? ["left", "right"] : twoPanels ? [side, other(side)] : [side], kind === "sync")) return false;
  const targets = targetsOf(side);
  if (kind !== "sync" && !targets) {
    toast(errorText(currentT(), "nothing_selected"), "error");
    return false;
  }
  const single = kind === "checksumVerify" || kind === "split" || kind === "join" || kind === "encode" || kind === "decode";
  if (single && targets && targets.indices.length !== 1) {
    toast(currentT()("tools.oneFile"), "error");
    return false;
  }
  useTools.setState({
    open: kind,
    ctx: {
      side,
      listingId: targets?.listingId ?? mine.listing?.id ?? 0,
      indices: targets?.indices ?? [],
      single: targets?.single ?? "",
      path: mine.path,
      otherListingId: theirs.listing?.id ?? null,
      otherPath: theirs.path,
      leftId: left.listing?.id ?? null,
      rightId: right.listing?.id ?? null,
      leftPath: left.path,
      rightPath: right.path,
    },
  });
  return true;
}

function contextOf(side: Side): ToolContext {
  const [left, right, mine, theirs] = [activeTab("left"), activeTab("right"), activeTab(side), activeTab(other(side))];
  return {
    side, listingId: mine.listing?.id ?? 0, indices: [], single: "", path: mine.path,
    otherListingId: theirs.listing?.id ?? null, otherPath: theirs.path,
    leftId: left.listing?.id ?? null, rightId: right.listing?.id ?? null, leftPath: left.path, rightPath: right.path,
  };
}

/** Renombrado múltiple de todo lo que deja ver el filtro de la pestaña activa de `side`. */
export function openRenameFiltered(side: Side): boolean {
  if (!localPanels([side])) return false;
  const tab = activeTab(side);
  const total = tab.base ? tab.listing?.total ?? 0 : 0;
  if (!tab.listing || total === 0) {
    toast(errorText(currentT(), "nothing_selected"), "error");
    return false;
  }
  useTools.setState({ open: "rename", ctx: { ...contextOf(side), listingId: tab.listing.id, indices: Array.from({ length: total }, (_, i) => i) } });
  return true;
}

/** Renombrado múltiple de rutas sueltas, por ejemplo los resultados de una búsqueda. */
export function openRenameFiles(files: RenameFile[], onRenamed?: (moves: [string, string][]) => void): boolean {
  if (!files.length) {
    toast(errorText(currentT(), "nothing_selected"), "error");
    return false;
  }
  const side = usePanels.getState().activeSide;
  useTools.setState({ open: "rename", ctx: { ...contextOf(side), files, onRenamed } });
  return true;
}

function entryName(listingId: number, index: number): string | null {
  const e = getEntry(listingId, index);
  if (!e || e.dir) return null;
  return e.ext ? `${e.name}.${e.ext}` : e.name;
}

/**
 * «Comparar por contenido»: los dos ficheros marcados del panel activo o, si no, el del cursor
 * (o el único marcado) de cada panel. El de la izquierda es siempre el del panel izquierdo.
 */
export function openDiff(): boolean {
  const t = currentT();
  const side = usePanels.getState().activeSide;
  const mine = targetsOf(side);
  let pair: DiffPair | null = null;
  if (mine && mine.indices.length === 2) {
    if (!localPanels([side])) return false;
    const [a, b] = mine.indices.map((i) => entryName(mine.listingId, i));
    const dir = activeTab(side).path;
    if (a && b) pair = { leftId: mine.listingId, leftIndex: mine.indices[0], leftName: a, leftDir: dir, rightId: mine.listingId, rightIndex: mine.indices[1], rightName: b, rightDir: dir };
  } else if (mine && mine.indices.length === 1) {
    if (!localPanels([side, other(side)])) return false;
    const theirs = targetsOf(other(side));
    if (theirs && theirs.indices.length === 1) {
      const [l, r] = side === "left" ? [mine, theirs] : [theirs, mine];
      const [a, b] = [entryName(l.listingId, l.indices[0]), entryName(r.listingId, r.indices[0])];
      if (a && b) pair = { leftId: l.listingId, leftIndex: l.indices[0], leftName: a, leftDir: activeTab("left").path, rightId: r.listingId, rightIndex: r.indices[0], rightName: b, rightDir: activeTab("right").path };
    }
  }
  if (!pair) {
    toast(t("tools.diff.pick"), "error");
    return false;
  }
  const [left, right] = [activeTab("left"), activeTab("right")];
  useTools.setState({
    open: "diff",
    ctx: {
      side, listingId: pair.leftId, indices: [pair.leftIndex], single: pair.leftName, path: pair.leftDir,
      otherListingId: pair.rightId, otherPath: pair.rightDir,
      leftId: left.listing?.id ?? null, rightId: right.listing?.id ?? null, leftPath: left.path, rightPath: right.path,
      pair,
    },
  });
  return true;
}

/** Vuelve a tomar de los paneles los listados y rutas de izquierda y derecha (tras cambiarlas). */
export function refreshPanelsContext(): void {
  const ctx = useTools.getState().ctx;
  if (!ctx) return;
  const [left, right] = [activeTab("left"), activeTab("right")];
  useTools.setState({ ctx: { ...ctx, leftId: left.listing?.id ?? null, rightId: right.listing?.id ?? null, leftPath: left.path, rightPath: right.path } });
}

/**
 * Cierra la herramienta abierta. Con `kinds`, solo si es una de esas: el evento `close` de un
 * diálogo llega con retraso y no debe cerrar otra herramienta abierta entretanto.
 */
export function closeTool(...kinds: ToolKind[]): void {
  const open = useTools.getState().open;
  if (kinds.length > 0 && (open == null || !kinds.includes(open))) return;
  useTools.setState({ open: null, ctx: null });
}
