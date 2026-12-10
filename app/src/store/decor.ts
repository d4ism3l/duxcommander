import { create } from "zustand";

import { api, type Decor, type TagDef } from "../ipc";

interface DecorState {
  /** Etiquetas y Git por id de listado. */
  byListing: Record<number, Decor>;
  defs: TagDef[];
}

export const useDecor = create<DecorState>(() => ({ byListing: {}, defs: [] }));

let defsLoaded = false;

export function loadTagDefs(): void {
  if (defsLoaded) return;
  defsLoaded = true;
  api.tagsDefs().then((defs) => useDecor.setState({ defs })).catch(() => { defsLoaded = false; });
}

/** Pide etiquetas y estado de Git de la carpeta de un listado; si falla, la lista se ve sin ellos. */
export function loadDecor(listingId: number, path: string, git: boolean): void {
  loadTagDefs();
  api
    .decor(path, git)
    .then((decor) => useDecor.setState((s) => ({ byListing: { ...s.byListing, [listingId]: decor } })))
    .catch(() => undefined);
}

export function dropDecor(listingId: number): void {
  useDecor.setState((s) => {
    if (!(listingId in s.byListing)) return s;
    const byListing = { ...s.byListing };
    delete byListing[listingId];
    return { byListing };
  });
}

/** Da a un listado derivado (filtrado) las etiquetas y el Git del listado del que sale. */
export function copyDecor(fromId: number, toId: number): void {
  useDecor.setState((s) => (fromId in s.byListing ? { byListing: { ...s.byListing, [toId]: s.byListing[fromId] } } : s));
}
