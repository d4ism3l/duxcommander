import { UserItemsDialog } from "./Editor";

export { UserButtons, UserMenu } from "./Bar";

/** Diálogos de la función «user»; se monta una vez en la raíz de la aplicación. */
export function Root() {
  return <UserItemsDialog />;
}
