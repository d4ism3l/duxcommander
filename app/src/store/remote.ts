import { create } from "zustand";

import { api } from "../ipc";
import type { RemoteInfo } from "../ipc";
import { currentT, useSettings } from "./settings";
import { toast } from "./ui";

export type LinkState = "ok" | "lost" | "reconnecting" | "failed";

export interface LinkStatus {
  state: LinkState;
  attempt: number;
  max: number;
  /** Código del último error, si la reconexión falló. */
  error: string | null;
}

/** Estado de cada conexión remota que usan las pestañas, por autoridad (`sftp://yo@nas`). */
export const useLinks = create<{ by: Record<string, LinkStatus> }>(() => ({ by: {} }));

/** Errores tras los que tiene sentido volver a conectar: la conexión se cayó o ya no existe. */
const DROPPED = new Set(["connection_lost", "remote_not_connected", "timeout", "unreachable", "protocol", "channel_refused", "terminal_closed"]);

/** Errores en los que reintentar no sirve: los resuelve el usuario. */
const FINAL = new Set([
  "auth_failed", "auth_cancelled", "cancelled", "catalog_not_found", "host_key_changed", "host_key_rejected", "host_key_revoked",
  "host_key_unsupported", "key_not_found", "key_invalid", "key_passphrase_wrong", "tls_rejected", "password_unavailable", "agent_unavailable",
]);

export function authorityOf(path: string): string | null {
  return /^(?:sftp|ftps?):\/\/[^/]+/.exec(path)?.[0] ?? null;
}

export function isDropped(code: string): boolean {
  return DROPPED.has(code) || code.startsWith("io:");
}

function setLink(authority: string, patch: Partial<LinkStatus>): void {
  useLinks.setState((s) => {
    const prev = s.by[authority] ?? { state: "ok", attempt: 0, max: 0, error: null };
    return { by: { ...s.by, [authority]: { ...prev, ...patch } } };
  });
}

/** Autoridades que el usuario desconectó a propósito: no se reconectan solas. */
const closedByUser = new Set<string>();
/** Autoridades conectadas en esta ejecución: una que falte de la lista se ha caído. */
const seen = new Set<string>();
const inflight = new Map<string, Promise<boolean>>();
const cancelled = new Set<string>();

export function markConnected(authority: string, info?: RemoteInfo | void): void {
  closedByUser.delete(authority);
  seen.add(authority);
  setLink(authority, { state: "ok", attempt: 0, error: null });
  if (info && info.forward_agent_auto) toast(currentT()("remote.forwardAgentAuto", { name: info.label }));
}

export function wasConnected(authority: string): boolean {
  return seen.has(authority);
}

export async function disconnectRemote(authority: string): Promise<boolean> {
  closedByUser.add(authority);
  cancelReconnect(authority);
  useLinks.setState((s) => {
    const by = { ...s.by };
    delete by[authority];
    return { by };
  });
  return api.remoteDisconnect(authority);
}

/**
 * ¿Se reconecta sola esta autoridad tras el error `code`? Con la reconexión automática activa,
 * salvo si el usuario la desconectó. Si nunca se conectó en esta ejecución (sesión restaurada al
 * arrancar), además hace falta «reconectar las pestañas remotas al arrancar».
 */
export function autoReconnects(authority: string, code: string): boolean {
  const c = useSettings.getState().settings.connections;
  if (!c.auto_reconnect || closedByUser.has(authority) || !isDropped(code)) return false;
  return seen.has(authority) || c.restore_remote;
}

export function cancelReconnect(authority: string): void {
  if (inflight.has(authority)) cancelled.add(authority);
}

function pause(ms: number, authority: string): Promise<void> {
  return new Promise((resolve) => {
    const started = Date.now();
    const tick = () => (cancelled.has(authority) || Date.now() - started >= ms ? resolve() : setTimeout(tick, 100));
    tick();
  });
}

/**
 * Vuelve a conectar `authority` con su entrada del catálogo: varios intentos espaciados según los
 * ajustes (uno solo si lo pide el usuario). Las llamadas simultáneas comparten el mismo intento,
 * así pestañas y terminales del mismo servidor no reconectan dos veces.
 */
export function reconnect(authority: string, manual = false): Promise<boolean> {
  const running = inflight.get(authority);
  if (running) return running;
  closedByUser.delete(authority);
  const c = useSettings.getState().settings.connections;
  const max = manual ? 1 : c.reconnect_attempts;
  const job = (async () => {
    let error: string | null = null;
    for (let attempt = 1; attempt <= max; attempt++) {
      if (cancelled.has(authority)) break;
      setLink(authority, { state: "reconnecting", attempt, max, error: null });
      try {
        markConnected(authority, await api.remoteReconnect(authority));
        return true;
      } catch (e) {
        error = String(e);
        if (FINAL.has(error)) break;
      }
      if (attempt < max) await pause(c.reconnect_delay * 1000, authority);
    }
    const wasCancelled = cancelled.has(authority);
    setLink(authority, { state: "failed", error: wasCancelled ? "cancelled" : error });
    return false;
  })().finally(() => {
    inflight.delete(authority);
    cancelled.delete(authority);
  });
  inflight.set(authority, job);
  return job;
}

export function markLost(authority: string): void {
  if (!inflight.has(authority)) setLink(authority, { state: "lost" });
}
