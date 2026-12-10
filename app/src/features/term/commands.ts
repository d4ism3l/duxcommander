import type { Command } from "../../commands";
import { closeActiveTerminal, newTerminal, toggleTerminal } from "./store";

/** Comandos de la función «term». Se añaden al registro general y a la paleta. */
export const commands: Command[] = [
  { id: "dux.term.new", keys: ["Ctrl+Shift+T"], run: newTerminal },
  { id: "dux.term.toggle", keys: ["Ctrl+J"], run: toggleTerminal },
  { id: "dux.term.close", keys: ["Ctrl+Shift+W"], run: closeActiveTerminal },
];
