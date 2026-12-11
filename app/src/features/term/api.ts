import { Channel, invoke } from "@tauri-apps/api/core";

import { api, isTauri } from "../../ipc";

export type TermMsg = { kind: "data"; data: string } | { kind: "exit"; code: number | null } | { kind: "closed" };

export interface TermInfo {
  id: number;
  title: string;
  remote: boolean;
}

interface TermBackend {
  open(path: string, cols: number, rows: number, on: (m: TermMsg) => void): Promise<TermInfo>;
  write(id: number, data: string): Promise<void>;
  resize(id: number, cols: number, rows: number): Promise<void>;
  close(id: number): Promise<void>;
}

/** Bytes en base64 (como los manda el backend) a partir de texto UTF-8. */
export function toBase64(text: string): string {
  let bin = "";
  for (const b of new TextEncoder().encode(text)) bin += String.fromCharCode(b);
  return btoa(bin);
}

export function fromBase64(data: string): Uint8Array {
  const bin = atob(data);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

const tauriBackend: TermBackend = {
  open: (path, cols, rows, on) => {
    const onEvent = new Channel<TermMsg>();
    onEvent.onmessage = on;
    return invoke("dux_term_open", { path, cols, rows, onEvent });
  },
  write: (id, data) => invoke("dux_term_write", { id, data }),
  resize: (id, cols, rows) => invoke("dux_term_resize", { id, cols, rows }),
  close: (id) => invoke("dux_term_close", { id }),
};

/** Shell de mentira para el modo simulado: eco, borrar, `ls`, `pwd`, `clear` y `exit`. */
interface MockShell {
  authority: string | null;
  cwd: string;
  line: string;
  on: (m: TermMsg) => void;
}

const mockShells = new Map<number, MockShell>();
let mockNext = 1;

function mockSay(shell: MockShell, text: string): void {
  shell.on({ kind: "data", data: toBase64(text) });
}

function mockPrompt(shell: MockShell): void {
  mockSay(shell, `\x1b[32mdemo@dux\x1b[0m:\x1b[34m${shell.cwd}\x1b[0m$ `);
}

function mockRun(id: number, shell: MockShell): void {
  const cmd = shell.line.trim();
  shell.line = "";
  mockSay(shell, "\r\n");
  if (cmd === "exit") {
    mockShells.delete(id);
    shell.on({ kind: "exit", code: 0 });
    shell.on({ kind: "closed" });
    return;
  }
  const cd = /^cd\s+(\S+)$/.exec(cmd);
  if (cd) {
    const target = cd[1];
    shell.cwd = target.startsWith("/") ? target : `${shell.cwd.replace(/\/+$/, "")}/${target}`;
    mockSay(shell, `\x1b]7;file://dux${shell.cwd}\x07`);
  } else if (cmd === "clear") mockSay(shell, "\x1b[2J\x1b[H");
  else if (cmd === "pwd") mockSay(shell, `${shell.cwd}\r\n`);
  else if (cmd === "ls") mockSay(shell, "\x1b[34mDescargas\x1b[0m  \x1b[34mDocumentos\x1b[0m  notas.txt  informe.pdf  \x1b[32mscript.sh\x1b[0m\r\n");
  else if (cmd) mockSay(shell, `${cmd.split(" ")[0]}: orden no encontrada (simulador)\r\n`);
  mockPrompt(shell);
}

const mockBackend: TermBackend = {
  open: async (path, _cols, _rows, on) => {
    await new Promise((r) => setTimeout(r, 300));
    if (path.startsWith("ftp")) throw "terminal_ftp_unsupported";
    const authority = /^sftp:\/\/[^/]+/.exec(path)?.[0] ?? null;
    if (authority && !(await api.remoteList()).some((r) => r.authority === authority)) throw "remote_not_connected";
    const id = mockNext++;
    const shell: MockShell = { authority, cwd: path.replace(/^sftp:\/\/[^/]+/, "") || "/", line: "", on };
    mockShells.set(id, shell);
    mockSay(shell, `Terminal simulada en ${path}\r\n`);
    mockPrompt(shell);
    const title = path.replace(/[/\\]+$/, "").split(/[/\\]/).pop() || path;
    return { id, title, remote: path.startsWith("sftp://") };
  },
  write: async (id, data) => {
    const shell = mockShells.get(id);
    if (!shell) throw "terminal_gone";
    for (const ch of data) {
      if (ch === "\r") mockRun(id, shell);
      else if (ch === "\x7f") {
        if (shell.line) {
          shell.line = shell.line.slice(0, -1);
          mockSay(shell, "\b \b");
        }
      } else if (ch >= " ") {
        shell.line += ch;
        mockSay(shell, ch);
      }
      if (!mockShells.has(id)) break;
    }
  },
  resize: async () => {},
  close: async (id) => {
    mockShells.delete(id);
  },
};

/** Simulador: una caída de `authority` cierra sus shells como lo haría el servidor. */
if (!isTauri && typeof window !== "undefined") {
  window.addEventListener("dux-mock-drop", (e) => {
    const authority = (e as CustomEvent<string>).detail;
    for (const [id, shell] of mockShells) {
      if (shell.authority !== authority) continue;
      mockShells.delete(id);
      shell.on({ kind: "closed" });
    }
  });
}

export const termApi: TermBackend = isTauri ? tauriBackend : mockBackend;
