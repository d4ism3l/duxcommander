import "./styles.css";

import { ChecksumCreateDialog, ChecksumVerifyDialog } from "./Checksum";
import { RenameDialog } from "./Rename";
import { SplitJoinDialog } from "./Split";
import { SyncDialog } from "./Sync";

/** Diálogos y paneles de la función «tools»; se monta una vez en la raíz de la aplicación. */
export function Root() {
  return (
    <>
      <RenameDialog />
      <SyncDialog />
      <ChecksumCreateDialog />
      <ChecksumVerifyDialog />
      <SplitJoinDialog />
    </>
  );
}
