import * as extras from "./extras";
import * as ftp from "./ftp";
import * as link from "./link";
import * as queue from "./queue";
import * as ssh from "./ssh";
import * as term from "./term";

export { TermPane } from "./term";
export { QueueDock, QueuePanel } from "./queue";
import * as tools from "./tools";
import * as user from "./user";


/** Cada función vive en su carpeta y aporta comandos, textos y una raíz de interfaz. */
export function FeatureRoots() {
  return (
    <>
      <tools.Root />
      <ssh.Root />
      <term.Root />
      <ftp.Root />
      <link.Root />
      <extras.Root />
      <user.Root />
      <queue.Root />
    </>
  );
}
