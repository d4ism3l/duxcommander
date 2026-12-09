import { create } from "zustand";

export interface PromptRequest {
  title: string;
  label: string;
  initial: string;
  /** Campo de contraseña: no se muestra lo tecleado. */
  secret?: boolean;
  /** `title` y `label` son claves de traducción, no texto. */
  translate?: boolean;
  /** Devuelve un código de error para mostrarlo sin cerrar el diálogo. */
  submit: (value: string) => Promise<string | null>;
}

export interface Toast {
  id: number;
  text: string;
  kind: "info" | "error";
}

interface UiState {
  settingsOpen: boolean;
  settingsPage: string;
  paletteOpen: boolean;
  favoritesOpen: boolean;
  searchOpen: boolean;
  viewer: { listingId: number; index: number } | null;
  pack: "pack" | "unpack" | null;
  contextMenu: { x: number; y: number } | null;
  prompt: PromptRequest | null;
  toasts: Toast[];
  openMenu: string | null;
  cmdlineFocus: number;
}

export const useUi = create<UiState>(() => ({
  settingsOpen: false,
  settingsPage: "appearance",
  paletteOpen: false,
  favoritesOpen: false,
  searchOpen: false,
  viewer: null,
  pack: null,
  contextMenu: null,
  prompt: null,
  toasts: [],
  openMenu: null,
  cmdlineFocus: 0,
}));

let nextToast = 1;

export function toast(text: string, kind: Toast["kind"] = "info"): void {
  const id = nextToast++;
  useUi.setState((s) => ({ toasts: [...s.toasts.slice(-3), { id, text, kind }] }));
  setTimeout(() => useUi.setState((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })), kind === "error" ? 6000 : 3200);
}

export function modalOpen(): boolean {
  const s = useUi.getState();
  return s.settingsOpen || s.paletteOpen || s.prompt != null || document.querySelector("dialog[open]") != null;
}

export function openSettings(page?: string): void {
  useUi.setState((s) => ({ settingsOpen: true, settingsPage: page ?? s.settingsPage, openMenu: null }));
}
