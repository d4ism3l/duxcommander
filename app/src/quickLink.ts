import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { isTauri } from "./ipc";

/** Fichero que la ventana de vista rápida debe mostrar; `null` si el cursor no está en ninguno. */
export interface QuickTarget {
  listingId: number;
  index: number;
  name: string;
  dir: boolean;
}

type Message = { type: "target"; target: QuickTarget | null } | { type: "ready" } | { type: "closed" };

const EVENT = { target: "dux://quick", ready: "dux://quick-ready", closed: "dux://quick-closed" } as const;

let channel: BroadcastChannel | null = null;
function bus(): BroadcastChannel {
  channel ??= new BroadcastChannel("dux-quick");
  return channel;
}

/** Si esta ventana es la de vista rápida separada. */
export function isQuickWindow(): boolean {
  if (isTauri) return getCurrentWindow().label === "quickview";
  return new URLSearchParams(location.search).has("quick");
}

function send(msg: Message): void {
  if (isTauri) {
    void emit(EVENT[msg.type], msg.type === "target" ? msg.target : null);
    return;
  }
  bus().postMessage(msg);
}

function on<T extends Message["type"]>(type: T, handler: (msg: Extract<Message, { type: T }>) => void): void {
  if (isTauri) {
    void listen<QuickTarget | null>(EVENT[type], (e) => handler((type === "target" ? { type, target: e.payload } : { type }) as Extract<Message, { type: T }>));
    return;
  }
  bus().addEventListener("message", (e: MessageEvent<Message>) => {
    if (e.data?.type === type) handler(e.data as Extract<Message, { type: T }>);
  });
}

export const quickLink = {
  sendTarget: (target: QuickTarget | null) => send({ type: "target", target }),
  ready: () => send({ type: "ready" }),
  closed: () => send({ type: "closed" }),
  onTarget: (h: (t: QuickTarget | null) => void) => on("target", (m) => h(m.target)),
  onReady: (h: () => void) => on("ready", () => h()),
  onClosed: (h: () => void) => on("closed", () => h()),
};
