import type { Command } from "../../commands";
import { promptExport, promptImport } from "./prompts";
import { removeHistory, toggleHistory, togglePanel } from "./store";

/** Comandos de la cola de copias. Se añaden al registro general y a la paleta. */
export const commands: Command[] = [
  { id: "dux.queue.toggle", keys: ["Ctrl+Shift+F2"], run: togglePanel },
  { id: "dux.queue.export", run: () => promptExport(null) },
  { id: "dux.queue.import", run: promptImport },
  { id: "dux.queue.history", run: toggleHistory },
  { id: "dux.queue.clear", run: () => removeHistory(null) },
];
