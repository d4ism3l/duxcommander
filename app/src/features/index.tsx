import * as extras from "./extras";
import * as ftp from "./ftp";
import * as link from "./link";
import * as ssh from "./ssh";
import * as tools from "./tools";

/** Cada función vive en su carpeta y aporta comandos, textos y una raíz de interfaz. */
export function FeatureRoots() {
  return (
    <>
      <tools.Root />
      <ssh.Root />
      <ftp.Root />
      <link.Root />
      <extras.Root />
    </>
  );
}
