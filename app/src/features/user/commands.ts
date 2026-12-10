import type { Command } from "../../commands";
import { useUi } from "../../store/ui";
import { openUserEditor } from "./store";

/** Comandos de la función «user» (botones y menú de usuario). */
export const commands: Command[] = [
  { id: "dux.user.menu", keys: ["Alt+U"], run: () => useUi.setState({ openMenu: "user" }) },
  { id: "dux.user.editButtons", run: () => openUserEditor("buttons") },
  { id: "dux.user.editMenu", run: () => openUserEditor("menu") },
];
