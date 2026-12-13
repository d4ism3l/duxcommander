import "./styles.css";

import { useEffect } from "react";

import { ImportDialog } from "./Import";
import { initQueue } from "./store";

export { QueueDock } from "./Dock";
export { QueuePanel } from "./Panel";

/** Diálogos de la cola de copias; se monta una vez en la raíz de la aplicación. */
export function Root() {
  useEffect(() => initQueue(), []);
  return <ImportDialog />;
}
