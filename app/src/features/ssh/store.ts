import { create } from "zustand";

import { activeTab, usePanels } from "../../store/panels";

export type KeysTab = "keys" | "known" | "authorized";

interface KeysState {
  open: KeysTab | false;
  /** Conexión `sftp://…` con la que se abre la pestaña de claves autorizadas. */
  authority: string;
}

export const useSshKeys = create<KeysState>(() => ({ open: false, authority: "" }));

/** Autoridad `sftp://usuario@host[:puerto]` del panel activo, o vacío si no es SFTP. */
export function activeSftp(): string {
  const path = activeTab(usePanels.getState().activeSide).listing?.path ?? "";
  const m = /^sftp:\/\/[^/]+/.exec(path);
  return m ? m[0] : "";
}

export function openKeys(tab: KeysTab = "keys"): void {
  useSshKeys.setState({ open: tab, authority: activeSftp() });
}
