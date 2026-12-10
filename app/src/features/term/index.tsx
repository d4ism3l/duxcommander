import "./styles.css";

export { TermPane } from "./Pane";
export { newTerminal } from "./store";

/** La función «term» no tiene diálogos: sus terminales viven en pestañas de los paneles. */
export function Root() {
  return null;
}
