import "@xterm/xterm/css/xterm.css";

import { FitAddon } from "@xterm/addon-fit";
import { Terminal, type ITerminalOptions } from "@xterm/xterm";

import { errorText } from "../../errors";
import { baseName, comboFromEvent } from "../../format";
import type { TerminalSettings } from "../../ipc";
import { closeTab, patchTerm, usePanels, type Side } from "../../store/panels";
import { authorityOf, autoReconnects, cancelReconnect, reconnect, wasConnected } from "../../store/remote";
import { currentT, useSettings } from "../../store/settings";
import { toast } from "../../store/ui";
import { fromBase64, termApi, type TermMsg } from "./api";
import { termFont, termTheme } from "./themes";

/** Atajos que la terminal no se queda: los atiende la aplicación aunque el foco esté en ella. */
export const TERM_PASS = new Set([
  "Ctrl+J", "Ctrl+Shift+T", "Alt+Shift+T", "Ctrl+Shift+W", "Ctrl+Tab", "Ctrl+Shift+Tab",
  "Ctrl+Shift+E", "Ctrl+Shift+O", "Ctrl+Shift+Enter", "Alt+Shift+Right", "Alt+Shift+Left", "Ctrl+Shift+J",
]);

/**
 * Una terminal viva. No pertenece a ningún componente: la pestaña solo coloca `el` en su sitio,
 * de modo que intercambiar paneles o mover la pestaña no reinicia el shell. Se destruye cuando
 * su pestaña desaparece de los dos paneles. Si es SSH y la conexión se cae, se reconecta (según
 * los ajustes) y vuelve a abrir el shell en la última carpeta conocida.
 */
interface Session {
  key: number;
  el: HTMLDivElement;
  term: Terminal;
  fit: () => void;
  /** Carpeta en la que se abrió la pestaña. */
  path: string;
  authority: string | null;
  id: number | null;
  /** Cada apertura del shell tiene su número: los mensajes de una anterior se ignoran. */
  gen: number;
  closed: boolean;
  exited: boolean;
  disposed: boolean;
  /** Última carpeta del shell, como ruta de DuxCommander (local o `sftp://…`). */
  cwd: string | null;
  /** Carpeta remota relativa a la personal (`~/x`), cuando el shell solo la da así. */
  tilde: string | null;
  /** El shell anuncia su carpeta con OSC 7: los títulos ya no se usan para deducirla. */
  osc7: boolean;
  /** Reconectando: lo que se teclea no va a ningún sitio. */
  reconnecting: boolean;
  /** La reconexión falló: Intro reintenta y Esc cierra la pestaña. */
  failed: boolean;
}

const sessions = new Map<number, Session>();
/** Líneas enviadas a una terminal cuyo shell aún no está listo (abriendo o reconectando). */
const queued = new Map<number, string[]>();

function termSettings(): TerminalSettings {
  return useSettings.getState().settings.terminal;
}

function optionsOf(s: TerminalSettings): ITerminalOptions {
  return {
    fontFamily: termFont(s),
    fontSize: s.font_size,
    lineHeight: s.line_height / 100,
    cursorStyle: s.cursor_style,
    cursorBlink: s.cursor_blink,
    scrollback: s.scrollback,
    theme: termTheme(s.theme),
  };
}

/** El hueco alrededor de la terminal toma el fondo de su esquema de colores. */
function paint(s: Session): void {
  const host = s.el.parentElement;
  if (host) host.style.background = String(s.term.options.theme?.background ?? "");
}

function sideOf(key: number): Side | null {
  const { panels } = usePanels.getState();
  for (const side of ["left", "right"] as Side[]) if (panels[side].tabs.some((t) => t.key === key)) return side;
  return null;
}

function note(s: Session, text: string): void {
  s.term.write(`\r\n\x1b[2m[${text}]\x1b[0m\r\n`);
}

/** Comillas de shell para un trozo de ruta. */
function shellQuote(text: string): string {
  return `'${text.replace(/'/g, `'\\''`)}'`;
}

/** Guarda la carpeta del shell si ha cambiado (y si los ajustes piden seguirla). */
function setCwd(s: Session, cwd: string | null, tilde: string | null): void {
  if (!useSettings.getState().settings.connections.track_term_dir) return;
  s.tilde = tilde;
  if (cwd === s.cwd && !tilde) return;
  s.cwd = cwd;
  const shown = cwd ?? tilde;
  const title = shown ? baseName(shown.replace(/\/+$/, "")) || shown : null;
  patchTerm(s.key, cwd ? { cwd, ...(title ? { title } : {}) } : title ? { title } : {});
}

/** OSC 7 (`file://equipo/ruta`): la forma exacta en que muchos shells anuncian su carpeta. */
function onOsc7(s: Session, data: string): boolean {
  const m = /^file:\/\/[^/]*(\/.*)$/.exec(data);
  if (!m) return false;
  let path: string;
  try {
    path = decodeURIComponent(m[1]);
  } catch {
    return false;
  }
  s.osc7 = true;
  setCwd(s, s.authority ? `${s.authority}${path}` : path, null);
  return true;
}

/** Título con la forma habitual `usuario@equipo: carpeta` (el de bash en Debian/Ubuntu). */
function onTitle(s: Session, data: string): boolean {
  if (s.osc7) return false;
  const m = /^[^\s@:]+@[^\s:]+:\s*(.+?)\s*$/.exec(data);
  if (!m) return false;
  const dir = m[1];
  if (dir.startsWith("/")) setCwd(s, s.authority ? `${s.authority}${dir}` : dir, null);
  else if (dir === "~" || dir.startsWith("~/")) {
    const home = usePanels.getState().roots?.home;
    if (s.authority) setCwd(s, null, dir);
    else if (home) setCwd(s, `${home.replace(/\/+$/, "")}${dir.slice(1)}`, null);
  }
  return false;
}

/** Abre (o vuelve a abrir) el shell de la sesión en `where`. */
function openShell(s: Session, where: string): void {
  const t = currentT();
  const gen = ++s.gen;
  s.closed = false;
  s.exited = false;
  const live = () => !s.disposed && s.gen === gen;

  const onMsg = (msg: TermMsg) => {
    if (!live()) return;
    if (msg.kind === "data") s.term.write(fromBase64(msg.data));
    else if (msg.kind === "exit") {
      s.exited = true;
      if (msg.code) s.term.write(`\r\n\x1b[2m[${t("term.exitCode", { code: msg.code })}]\x1b[0m`);
    } else if (msg.kind === "closed") onClosed(s, gen);
  };

  termApi
    .open(where, s.term.cols, s.term.rows, onMsg)
    .then((info) => {
      if (!live()) {
        void termApi.close(info.id);
        return;
      }
      s.id = info.id;
      patchTerm(s.key, { remote: info.remote, state: s.closed ? "closed" : "running", ...(s.cwd ? {} : { title: info.title }) });
      if (s.term.cols && s.term.rows) void termApi.resize(info.id, s.term.cols, s.term.rows).catch(() => {});
      if (s.authority && s.tilde) {
        const rest = s.tilde.slice(2);
        void termApi.write(info.id, ` cd ~${rest ? `/${shellQuote(rest)}` : ""} && clear\r`).catch(() => {});
      }
      flush(s);
    })
    .catch((e) => {
      if (!live()) return;
      const code = String(e);
      if (s.authority && autoReconnects(s.authority, code)) {
        void recover(s, false);
        return;
      }
      s.term.write(`\x1b[31m${errorText(t, e)}\x1b[0m\r\n`);
      end(s, t("term.ended"));
    });
}

/** Escribe en el shell las líneas que esperaban a que estuviera listo. */
function flush(s: Session): void {
  const lines = queued.get(s.key);
  if (!lines || s.id == null) return;
  queued.delete(s.key);
  const id = s.id;
  for (const line of lines) void termApi.write(id, `${line}\r`).catch(() => end(s, currentT()("term.ended")));
}

/**
 * Inyecta `line` en el shell de la terminal `key` como si se tecleara y se pulsara Intro. Si el
 * shell aún se está abriendo o reconectando, la línea espera y se envía en cuanto esté listo.
 * Devuelve `false` si la terminal ya terminó y no puede recibirla.
 */
export function sendToTerminal(key: number, line: string): boolean {
  const s = sessions.get(key);
  if (s && (s.closed || s.failed) && !s.reconnecting) return false;
  if (s && s.id != null && !s.reconnecting) {
    void termApi.write(s.id, `${line}\r`).catch(() => end(s, currentT()("term.ended")));
    return true;
  }
  queued.set(key, [...(queued.get(key) ?? []), line]);
  return true;
}

function end(s: Session, text: string): void {
  queued.delete(s.key);
  if (s.closed || s.disposed) return;
  s.closed = true;
  s.id = null;
  note(s, text);
  patchTerm(s.key, { state: "closed" });
}

/** El shell terminó: si fue una caída de SSH (sin `exit`), se intenta reconectar. */
function onClosed(s: Session, gen: number): void {
  if (s.disposed || s.gen !== gen) return;
  s.id = null;
  if (s.authority && !s.exited && autoReconnects(s.authority, "connection_lost")) {
    void recover(s, false);
    return;
  }
  end(s, currentT()("term.ended"));
}

/** Reconecta el servidor de la sesión y vuelve a abrir el shell en la última carpeta conocida. */
async function recover(s: Session, manual: boolean): Promise<void> {
  const t = currentT();
  if (!s.authority) return;
  s.closed = true;
  s.id = null;
  s.reconnecting = true;
  s.failed = false;
  const again = wasConnected(s.authority);
  patchTerm(s.key, { state: "reconnecting" });
  note(s, t(again ? "term.reconnecting" : "term.connecting"));
  const ok = await reconnect(s.authority, manual);
  s.reconnecting = false;
  if (s.disposed) return;
  if (!ok) {
    s.closed = false;
    s.failed = true;
    end(s, t("term.reconnectFailed"));
    return;
  }
  s.failed = false;
  note(s, t(again ? "term.reconnected" : "term.connected"));
  openShell(s, s.cwd ?? s.path);
}

/** Copia lo marcado al portapapeles y lo avisa. `false` si no había nada marcado. */
function copySelection(term: Terminal): boolean {
  if (!term.hasSelection()) return false;
  const text = term.getSelection();
  const t = currentT();
  if (!navigator.clipboard) {
    toast(t("term.clipboardError"), "error");
    return true;
  }
  navigator.clipboard.writeText(text).then(
    () => toast(t("term.copied", { n: text.length })),
    () => toast(t("term.clipboardError"), "error"),
  );
  return true;
}

/** Pega el portapapeles una sola vez: la acción propia del navegador ya se ha cancelado. */
function pasteClipboard(term: Terminal): void {
  const t = currentT();
  if (!navigator.clipboard) {
    toast(t("term.clipboardError"), "error");
    return;
  }
  navigator.clipboard.readText().then(
    (text) => text && term.paste(text),
    () => toast(t("term.clipboardError"), "error"),
  );
}

function create(key: number, path: string, cwd: string | null, host: HTMLElement): Session {
  const el = document.createElement("div");
  el.className = "term-view";
  host.appendChild(el);
  const term = new Terminal(optionsOf(termSettings()));
  const fitAddon = new FitAddon();
  term.loadAddon(fitAddon);
  term.open(el);
  const s: Session = {
    key, el, term, path, authority: authorityOf(path), id: null, gen: 0, closed: false, exited: false, disposed: false,
    cwd, tilde: null, osc7: false, reconnecting: false, failed: false,
    fit: () => {
      if (el.offsetWidth > 0 && el.offsetHeight > 0) fitAddon.fit();
    },
  };
  s.fit();

  term.parser.registerOscHandler(7, (data) => onOsc7(s, data));
  term.parser.registerOscHandler(0, (data) => onTitle(s, data));
  term.parser.registerOscHandler(2, (data) => onTitle(s, data));

  term.attachCustomKeyEventHandler((ev) => {
    const combo = comboFromEvent(ev);
    if (!combo) return true;
    if (TERM_PASS.has(combo)) return false;
    if (combo === "Ctrl+Shift+C") {
      ev.preventDefault();
      if (ev.type === "keydown") copySelection(term);
      return false;
    }
    if (combo === "Ctrl+Shift+V") {
      ev.preventDefault();
      if (ev.type === "keydown") pasteClipboard(term);
      return false;
    }
    return true;
  });

  el.addEventListener("contextmenu", (ev) => {
    ev.preventDefault();
    if (copySelection(term)) term.clearSelection();
    else pasteClipboard(term);
    term.focus();
  });

  term.onSelectionChange(() => {
    if (termSettings().copy_on_select && term.hasSelection()) void navigator.clipboard?.writeText(term.getSelection()).catch(() => {});
  });

  term.onData((data) => {
    if (s.reconnecting) return;
    if (s.failed) {
      if (data === "\r") restartTerminal(key);
      else if (data === "\x1b") {
        const side = sideOf(key);
        if (side) closeTab(side, usePanels.getState().panels[side].tabs.findIndex((tb) => tb.key === key));
      }
      return;
    }
    if (s.closed) {
      const side = sideOf(key);
      if (side) closeTab(side, usePanels.getState().panels[side].tabs.findIndex((tb) => tb.key === key));
    } else if (s.id != null) void termApi.write(s.id, data).catch(() => end(s, currentT()("term.ended")));
  });
  term.onResize(({ cols, rows }) => {
    if (s.id != null) void termApi.resize(s.id, cols, rows).catch(() => {});
  });
  sessions.set(key, s);
  paint(s);
  openShell(s, cwd ?? path);
  return s;
}

/** Coloca la terminal de la pestaña `key` dentro de `host`, creándola la primera vez. */
export function attachTerminal(key: number, path: string, cwd: string | null, host: HTMLElement): Session {
  const existing = sessions.get(key);
  if (!existing) return create(key, path, cwd, host);
  if (existing.el.parentElement !== host) host.appendChild(existing.el);
  paint(existing);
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

/**
 * Vuelve a abrir el shell de la pestaña `key` en su última carpeta. En SSH reconecta antes el
 * servidor (a petición del usuario: un intento); en local abre un shell nuevo.
 */
export function restartTerminal(key: number): void {
  const s = sessions.get(key);
  if (!s) return;
  if (s.id != null) void termApi.close(s.id);
  s.gen++;
  s.id = null;
  if (s.authority) {
    void recover(s, true);
    return;
  }
  s.term.reset();
  openShell(s, s.cwd ?? s.path);
}

/** Deja de reintentar la reconexión de la terminal `key`. */
export function stopReconnect(key: number): void {
  const s = sessions.get(key);
  if (s?.authority) cancelReconnect(s.authority);
}

/** Carpeta actual de la terminal `key` (o la de apertura, si el shell no la ha dicho). */
export function terminalDir(key: number): string | null {
  const s = sessions.get(key);
  return s ? (s.cwd ?? s.path) : null;
}

function dispose(s: Session): void {
  s.disposed = true;
  queued.delete(s.key);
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

function applyOptions(): void {
  const opts = optionsOf(termSettings());
  for (const s of sessions.values()) {
    for (const [k, v] of Object.entries(opts)) (s.term.options as Record<string, unknown>)[k] = v;
    paint(s);
    s.fit();
  }
}

let lastTerminal = useSettings.getState().settings.terminal;
useSettings.subscribe((state) => {
  if (state.settings.terminal === lastTerminal) return;
  lastTerminal = state.settings.terminal;
  applyOptions();
});

if (typeof MutationObserver !== "undefined") {
  new MutationObserver(() => {
    if (termSettings().theme === "app" || termSettings().font_family === "") applyOptions();
  }).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "style", "class"] });
}

export function focusInTerminal(): boolean {
  return !!(document.activeElement as HTMLElement | null)?.closest?.(".term-pane");
}
