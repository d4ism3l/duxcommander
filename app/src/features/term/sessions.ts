import "@xterm/xterm/css/xterm.css";

import { FitAddon } from "@xterm/addon-fit";
import { Terminal, type ITheme } from "@xterm/xterm";

import { errorText } from "../../errors";
import { comboFromEvent } from "../../format";
import { closeTab, patchTerm, usePanels, type Side } from "../../store/panels";
import { currentT } from "../../store/settings";
import { fromBase64, termApi } from "./api";

/** Atajos que la terminal no se queda: los atiende la aplicación aunque el foco esté en ella. */
export const TERM_PASS = new Set(["Ctrl+J", "Ctrl+Shift+T", "Ctrl+Shift+W", "Ctrl+Tab", "Ctrl+Shift+Tab"]);

const LIGHT: ITheme = {
  black: "#1e1e1e", red: "#c42b1c", green: "#107c10", yellow: "#8a6d00", blue: "#005fb8", magenta: "#8a3ffc", cyan: "#00788a", white: "#6e6e6e",
  brightBlack: "#5a5a5a", brightRed: "#e0362c", brightGreen: "#0e9a0e", brightYellow: "#a58300", brightBlue: "#2b7bd6", brightMagenta: "#a05cff", brightCyan: "#0096ad", brightWhite: "#8a8a8a",
};

const DARK: ITheme = {
  black: "#2c2c2c", red: "#ff7b72", green: "#7ee787", yellow: "#e3b341", blue: "#60cdff", magenta: "#d2a8ff", cyan: "#76e3ea", white: "#d0d0d0",
  brightBlack: "#7a7a7a", brightRed: "#ffa198", brightGreen: "#aff5b4", brightYellow: "#f8e3a1", brightBlue: "#a5d6ff", brightMagenta: "#e2c5ff", brightCyan: "#b3f0ff", brightWhite: "#ffffff",
};

function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

/** Colores de la terminal sacados del tema activo de la aplicación. */
function themeOf(): ITheme {
  const dark = document.documentElement.dataset.theme === "dark";
  return {
    ...(dark ? DARK : LIGHT),
    background: cssVar("--dux-panel"),
    foreground: cssVar("--dux-text"),
    cursor: cssVar("--dux-accent"),
    cursorAccent: cssVar("--dux-panel"),
    selectionBackground: dark ? "rgba(96, 205, 255, 0.3)" : "rgba(0, 95, 184, 0.22)",
  };
}

/**
 * Una terminal viva. No pertenece a ningún componente: la pestaña solo coloca `el` en su sitio,
 * de modo que intercambiar paneles o mover la pestaña no reinicia el shell. Se destruye cuando
 * su pestaña desaparece de los dos paneles.
 */
interface Session {
  key: number;
  el: HTMLDivElement;
  term: Terminal;
  fit: () => void;
  id: number | null;
  closed: boolean;
  disposed: boolean;
}

const sessions = new Map<number, Session>();

function sideOf(key: number): Side | null {
  const { panels } = usePanels.getState();
  for (const side of ["left", "right"] as Side[]) if (panels[side].tabs.some((t) => t.key === key)) return side;
  return null;
}

function create(key: number, path: string, host: HTMLElement): Session {
  const el = document.createElement("div");
  el.className = "term-view";
  host.appendChild(el);
  const term = new Terminal({ fontFamily: cssVar("--dux-mono") || "monospace", fontSize: 13, cursorBlink: true, scrollback: 5000, theme: themeOf() });
  const fitAddon = new FitAddon();
  term.loadAddon(fitAddon);
  term.open(el);
  const s: Session = {
    key, el, term, id: null, closed: false, disposed: false,
    fit: () => {
      if (el.offsetWidth > 0 && el.offsetHeight > 0) fitAddon.fit();
    },
  };
  s.fit();
  const t = currentT();

  term.attachCustomKeyEventHandler((ev) => {
    const combo = comboFromEvent(ev);
    if (!combo) return true;
    if (TERM_PASS.has(combo)) return false;
    if (combo === "Ctrl+Shift+C") {
      if (ev.type === "keydown" && term.hasSelection()) void navigator.clipboard?.writeText(term.getSelection());
      return false;
    }
    if (combo === "Ctrl+Shift+V") {
      if (ev.type === "keydown") void navigator.clipboard?.readText().then((text) => term.paste(text)).catch(() => {});
      return false;
    }
    return true;
  });

  const end = (note: string) => {
    if (s.closed || s.disposed) return;
    s.closed = true;
    term.write(`\r\n\x1b[2m[${note}]\x1b[0m\r\n`);
    patchTerm(key, { state: "closed" });
  };

  termApi
    .open(path, term.cols, term.rows, (msg) => {
      if (s.disposed) return;
      if (msg.kind === "data") term.write(fromBase64(msg.data));
      else if (msg.kind === "exit" && msg.code) term.write(`\r\n\x1b[2m[${t("term.exitCode", { code: msg.code })}]\x1b[0m`);
      else if (msg.kind === "closed") end(t("term.ended"));
    })
    .then((info) => {
      if (s.disposed) {
        void termApi.close(info.id);
        return;
      }
      s.id = info.id;
      patchTerm(key, { title: info.title, remote: info.remote, state: s.closed ? "closed" : "running" });
      if (term.cols && term.rows) void termApi.resize(info.id, term.cols, term.rows).catch(() => {});
    })
    .catch((e) => {
      if (s.disposed) return;
      term.write(`\x1b[31m${errorText(t, e)}\x1b[0m\r\n`);
      end(t("term.ended"));
    });

  term.onData((data) => {
    if (s.closed) {
      const side = sideOf(key);
      if (side) closeTab(side, usePanels.getState().panels[side].tabs.findIndex((tb) => tb.key === key));
    } else if (s.id != null) void termApi.write(s.id, data).catch(() => end(t("term.ended")));
  });
  term.onResize(({ cols, rows }) => {
    if (s.id != null) void termApi.resize(s.id, cols, rows).catch(() => {});
  });
  sessions.set(key, s);
  return s;
}

/** Coloca la terminal de la pestaña `key` dentro de `host`, creándola la primera vez. */
export function attachTerminal(key: number, path: string, host: HTMLElement): Session {
  const existing = sessions.get(key);
  if (!existing) return create(key, path, host);
  if (existing.el.parentElement !== host) host.appendChild(existing.el);
  existing.fit();
  return existing;
}

/** Quita la vista de su sitio sin cerrar el shell (la pestaña deja de verse o cambia de panel). */
export function detachTerminal(key: number, host: HTMLElement): void {
  const s = sessions.get(key);
  if (s && s.el.parentElement === host) host.removeChild(s.el);
}

export function focusTerminal(key: number): void {
  const s = sessions.get(key);
  if (!s) return;
  s.fit();
  s.term.focus();
}

function dispose(s: Session): void {
  s.disposed = true;
  if (s.id != null) void termApi.close(s.id);
  s.term.dispose();
  s.el.remove();
  sessions.delete(s.key);
}

/** Las sesiones cuyas pestañas ya no existen se cierran (pestaña cerrada, por el motivo que sea). */
usePanels.subscribe((state) => {
  if (sessions.size === 0) return;
  const alive = new Set<number>();
  for (const side of ["left", "right"] as Side[]) for (const t of state.panels[side].tabs) if (t.term) alive.add(t.key);
  for (const s of [...sessions.values()]) if (!alive.has(s.key)) dispose(s);
});

const themes = new MutationObserver(() => {
  for (const s of sessions.values()) s.term.options.theme = themeOf();
});
themes.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "style", "class"] });

export function focusInTerminal(): boolean {
  return !!(document.activeElement as HTMLElement | null)?.closest?.(".term-pane");
}
