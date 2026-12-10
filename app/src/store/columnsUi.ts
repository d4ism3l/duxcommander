import { create } from "zustand";

import { activeTab, usePanels } from "./panels";

interface ColumnsUi {
  editing: boolean;
  /** Ruta con la que se propone un modo de vista nuevo. */
  path: string;
}

/** Estado del editor de juegos de columnas y modos de vista. */
export const useColumnsUi = create<ColumnsUi>(() => ({ editing: false, path: "" }));

export function openColumnSets(): void {
  const side = usePanels.getState().activeSide;
  useColumnsUi.setState({ editing: true, path: activeTab(side).path });
}
