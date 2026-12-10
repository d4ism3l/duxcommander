import type { Command } from "../../commands";
import { useUi } from "../../store/ui";
import { openKeys } from "./store";

/** Comandos de la función «ssh». Se añaden al registro general y a la paleta. */
export const commands: Command[] = [
  { id: "dux.ssh.keys", run: () => { useUi.setState({ openMenu: null }); openKeys("keys"); } },
  { id: "dux.ssh.known", run: () => { useUi.setState({ openMenu: null }); openKeys("known"); } },
  { id: "dux.ssh.authorized", run: () => { useUi.setState({ openMenu: null }); openKeys("authorized"); } },
];
