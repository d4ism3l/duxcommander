import { create } from "zustand";

export interface PromptRequest {
  title: string;
  label: string;
  initial: string;
  /** Campo de contraseña: no se muestra lo tecleado. */
  secret?: boolean;
  /** Texto de varias líneas: Intro añade una línea y Ctrl+Intro acepta. */
  multiline?: boolean;
  /** Solo para mostrar el valor (confirmaciones): no se puede editar. */
  readOnly?: boolean;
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
  places: "shelf" | "recent" | null;
  usageRoot: string | null;
  organizeRoot: string | null;
  /** Diálogo de conexiones abierto en la pestaña indicada. */
  remoteOpen: false | "ssh" | "ftp";
  searchOpen: boolean;
  viewer: (import("./sidebar").ViewSource & { restore?: import("./sidebar").ViewRestore }) | null;
  pack: "pack" | "unpack" | null;
  attrs: boolean;
  props: boolean;
  openWith: boolean;
  contextMenu: { x: number; y: number } | null;
  prompt: PromptRequest | null;
  toasts: Toast[];
  openMenu: string | null;
  cmdlineFocus: number;
  /** Árbol de carpetas visible junto a cada panel. */
  tree: { left: boolean; right: boolean };
  /** Panel que muestra la vista rápida del fichero bajo el cursor del otro. */
  quickView: "left" | "right" | null;
  /** Hueco de la tira de pestañas del panel indicado donde caería la pestaña que se arrastra desde el otro, y si se copia. */
  tabDrop: { side: "left" | "right"; slot: number; copy: boolean } | null;
  /** Panel sobre el que se van a soltar ficheros arrastrados. */
  fileDrop: "left" | "right" | null;
}

export const useUi = create<UiState>(() => ({
  settingsOpen: false,
  tree: { left: false, right: false },
  quickView: null,
  tabDrop: null,
  fileDrop: null,
  settingsPage: "appearance",
  paletteOpen: false,
  favoritesOpen: false,
  places: null,
  usageRoot: null,
  organizeRoot: null,
  remoteOpen: false,
  searchOpen: false,
  viewer: null,
  pack: null,
  attrs: false,
  props: false,
  openWith: false,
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
