import { api } from "../ipc";
import { quickLink, type QuickTarget } from "../quickLink";
import { entryIndexOfRow, getEntry, usePanels } from "./panels";

/** Retardo antes de enviar el fichero bajo el cursor, para no abrir cada uno al recorrer la lista. */
const SETTLE_MS = 150;

let open = false;
let last = "";
let timer: ReturnType<typeof setTimeout> | undefined;

/** Fichero bajo el cursor del panel activo, o `null` si está en `..` o la lista no ha cargado. */
export function currentTarget(): QuickTarget | null {
  const s = usePanels.getState();
  const panel = s.panels[s.activeSide];
  const tab = panel.tabs[panel.active];
  const listingId = tab?.listing?.id;
  if (!tab || listingId == null) return null;
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 ? getEntry(listingId, index) : undefined;
  if (index < 0) return { listingId, index, name: "..", dir: true };
  if (!entry) return null;
  return { listingId, index, name: entry.name, dir: entry.dir };
}

function push(force = false): void {
  if (!open) return;
  const target = currentTarget();
  const key = JSON.stringify(target);
  if (!force && key === last) return;
  last = key;
  quickLink.sendTarget(target);
}

/** Abre (o trae al frente) la ventana de vista rápida separada. */
export async function openQuickWindow(title: string): Promise<void> {
  await api.quickWindowOpen(title);
}

/** Mantiene la ventana de vista rápida al día con el cursor del panel activo mientras esté abierta. */
export function startQuickWindowSync(): void {
  quickLink.onReady(() => {
    open = true;
    push(true);
  });
  quickLink.onClosed(() => {
    open = false;
    last = "";
  });
  usePanels.subscribe(() => {
    if (!open) return;
    clearTimeout(timer);
    timer = setTimeout(() => push(), SETTLE_MS);
  });
}
