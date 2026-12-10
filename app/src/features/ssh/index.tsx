import "./styles.css";

import { KeysDialog } from "./Keys";

/** Diálogos y paneles de la función «ssh»; se monta una vez en la raíz de la aplicación. */
export function Root() {
  return <KeysDialog />;
}
