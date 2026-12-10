import { create } from "zustand";

import { errorText } from "../../errors";
import { targetsOf } from "../../store/ops";
import { activeTab, other, usePanels, type Side } from "../../store/panels";
import { currentT } from "../../store/settings";
import { toast } from "../../store/ui";

export type ToolKind = "rename" | "sync" | "checksumCreate" | "checksumVerify" | "split" | "join" | "encode" | "decode";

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
