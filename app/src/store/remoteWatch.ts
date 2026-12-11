import { api } from "../ipc";
import { navigate, usePanels, type Side } from "./panels";
import { authorityOf, autoReconnects, markLost, reconnect, useLinks, wasConnected } from "./remote";

const EVERY_MS = 10_000;

/** Relee las pestañas activas que muestran una carpeta de `authority` (tras reconectar). */
export function refreshRemoteTabs(authority: string): void {
  const { panels } = usePanels.getState();
  for (const side of ["left", "right"] as Side[]) {
    const tab = panels[side].tabs[panels[side].active];
    if (tab && !tab.term && authorityOf(tab.path) === authority) {
      void navigate(side, tab.key, { path: tab.path }, { keepCursor: true, history: "keep", noRecover: true });
    }
  }
}

/** Autoridades de las pestañas de ficheros abiertas (las terminales vigilan su propio canal). */
function usedAuthorities(): Set<string> {
  const used = new Set<string>();
  const { panels } = usePanels.getState();
  for (const side of ["left", "right"] as Side[]) {
    for (const tab of panels[side].tabs) {
      const a = tab.term ? null : authorityOf(tab.path);
      if (a) used.add(a);
    }
  }
  return used;
}

async function check(): Promise<void> {
  const used = [...usedAuthorities()].filter(wasConnected);
  if (used.length === 0) return;
  const list = await api.remoteList().catch(() => null);
  if (!list) return;
  for (const authority of used) {
    const info = list.find((r) => r.authority === authority);
    if (info && !info.closed) continue;
    const state = useLinks.getState().by[authority]?.state;
    if (state === "reconnecting" || state === "failed") continue;
    markLost(authority);
    if (autoReconnects(authority, "connection_lost") && (await reconnect(authority))) refreshRemoteTabs(authority);
  }
}

let timer: ReturnType<typeof setInterval> | undefined;

/**
 * Vigila cada pocos segundos las conexiones que usan las pestañas: una que se cae sin que nadie
 * esté navegando se detecta igual, se reconecta (si los ajustes lo piden) y se relee el panel.
 * Si la reconexión ya falló (o el usuario canceló la contraseña) no insiste: queda el botón de
 * reconectar y la próxima navegación.
 */
export function startRemoteWatch(): void {
  if (timer) return;
  timer = setInterval(() => void check(), EVERY_MS);
}
