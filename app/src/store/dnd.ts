import { errorText } from "../errors";
import { baseName } from "../format";
import { api, type FileDropEvent } from "../ipc";
import { useOps } from "./ops";
import { activeTab, entryIndexOfRow, refresh, setActiveSide, usePanels, type Side, type Tab } from "./panels";
import { currentT, useSettings } from "./settings";
import { toast, useUi } from "./ui";

/** Píxeles que hay que mover el ratón con el botón pulsado para que empiece el arrastre. */
const THRESHOLD = 6;

/** Entradas que arrastra la fila `row`: las marcadas si ella lo está; si no, solo ella. */
export function dragIndices(tab: Tab, row: number): number[] {
  const index = entryIndexOfRow(tab, row);
  if (index < 0 || !tab.listing || index >= tab.listing.total) return [];
  return tab.selected.has(index) ? [...tab.selected].sort((a, b) => a - b) : [index];
}

/**
 * Con el botón izquierdo pulsado sobre la fila `row`, empieza el arrastre nativo de ficheros en cuanto el ratón se
 * mueve unos píxeles. Solo en carpetas locales: los comprimidos y los servidores no tienen ficheros en disco.
 */
export function armFileDrag(side: Side, tab: Tab, row: number, e: React.MouseEvent): void {
  if (e.button !== 0 || !tab.listing || tab.listing.archive || tab.listing.remote) return;
  const listingId = tab.listing.id;
  const x0 = e.clientX;
  const y0 = e.clientY;
  const stop = () => {
    window.removeEventListener("mousemove", onMove, true);
    window.removeEventListener("mouseup", stop, true);
    window.removeEventListener("blur", stop);
  };
  const onMove = (ev: MouseEvent) => {
    if ((ev.buttons & 1) === 0) return stop();
    if (Math.abs(ev.clientX - x0) < THRESHOLD && Math.abs(ev.clientY - y0) < THRESHOLD) return;
    stop();
    const current = usePanels.getState().panels[side].tabs.find((t) => t.key === tab.key) ?? tab;
    const indices = dragIndices(current, row);
    if (!indices.length || current.listing?.id !== listingId) return;
    api.dragStart(listingId, indices).catch((err) => toast(errorText(currentT(), err), "error"));
  };
  window.addEventListener("mousemove", onMove, true);
  window.addEventListener("mouseup", stop, true);
  window.addEventListener("blur", stop);
}

/** Panel bajo el punto `(x, y)` de la ventana, si lo hay. */
function sideAt(x: number, y: number): Side | null {
  const el = document.elementFromPoint(x, y)?.closest<HTMLElement>(".panel[data-side]");
  const side = el?.dataset.side;
  return side === "left" || side === "right" ? side : null;
}

/** Abre el diálogo de copiar hacia la carpeta del panel `side` con los ficheros soltados `paths`. */
export async function dropFiles(side: Side, paths: string[]): Promise<void> {
  const t = currentT();
  const tab = activeTab(side);
  if (!paths.length) return;
  if (tab.term || !tab.listing) {
    toast(t("drop.notHere"));
    return;
  }
  if (tab.listing.archive && !tab.listing.archive_writable) {
    toast(errorText(t, "read_only_archive"), "error");
    return;
  }
  const panels = useSettings.getState().settings.panels;
  let dropped;
  try {
    dropped = await api.dropSource(paths, { sort: "name", descending: false, dirs_first: panels.dirs_first, show_hidden: true });
  } catch (err) {
    toast(errorText(t, err), "error");
    return;
  }
  if (dropped.info.path === tab.listing.path) {
    api.listClose(dropped.info.id).catch(() => undefined);
    return;
  }
  if (dropped.skipped > 0) toast(t("drop.skipped", { count: dropped.skipped }));
  setActiveSide(side);
  useOps.setState({
    dialog: {
      kind: "copy", side, listingId: dropped.info.id, indices: dropped.indices,
      single: dropped.indices.length === 1 ? baseName(paths.find((p) => p.startsWith(dropped.info.path)) ?? paths[0]) : "",
      dest: tab.path, destId: tab.listing.id, permanent: false, dropped: true,
    },
  });
}

function onFileDrop(e: FileDropEvent): void {
  if (e.type === "leave") {
    useUi.setState({ fileDrop: null });
    return;
  }
  const side = sideAt(e.x, e.y);
  if (e.type === "over") {
    if (useUi.getState().fileDrop !== side) useUi.setState({ fileDrop: side });
    return;
  }
  useUi.setState({ fileDrop: null });
  if (side) void dropFiles(side, e.paths);
}

let started = false;

/** Escucha los ficheros que se sueltan en la ventana y el final de los arrastres hacia fuera. Una sola vez. */
export function initDnd(): void {
  if (started) return;
  started = true;
  void api.onFileDrop(onFileDrop);
  void api.onDragEnd((end) => {
    if (end.error) toast(errorText(currentT(), end.error), "error");
    if (end.outcome === "move") {
      void refresh("left");
      void refresh("right");
    }
  });
}
