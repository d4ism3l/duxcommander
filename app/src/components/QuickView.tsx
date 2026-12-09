import { useEffect, useState } from "react";
import { Folder } from "lucide-react";

import { safeName } from "../format";
import { entryIndexOfRow, getEntry, usePanels, type Side } from "../store/panels";
import { useT } from "../store/settings";
import { useUi } from "../store/ui";
import { Viewer } from "./Viewer";

/** Retardo antes de abrir el fichero bajo el cursor, para no abrir cada uno al recorrer la lista. */
const SETTLE_MS = 150;

/** Vista rápida (Ctrl+Q): este panel muestra el fichero que tiene el cursor en el otro panel. */
export function QuickView({ source }: { source: Side }) {
  const t = useT();
  const tab = usePanels((s) => s.panels[source].tabs[s.panels[source].active]);
  const index = entryIndexOfRow(tab, tab.cursor);
  const listingId = tab.listing?.id;
  const entry = listingId != null && index >= 0 ? getEntry(listingId, index) : undefined;
  const [shown, setShown] = useState<{ listingId: number; index: number } | null>(null);
  const close = () => useUi.setState({ quickView: null });

  useEffect(() => {
    if (listingId == null || index < 0 || !entry || entry.dir) {
      setShown(null);
      return;
    }
    const timer = setTimeout(() => setShown({ listingId, index }), SETTLE_MS);
    return () => clearTimeout(timer);
  }, [listingId, index, entry]);

  if (entry?.dir || index < 0) {
    const name = index < 0 ? ".." : entry ? entry.name : "";
    return (
      <div className="quick-view quick-empty">
        <Folder size={40} aria-hidden />
        <p>{safeName(name)}</p>
        <p className="muted">{t("quick.folder")}</p>
      </div>
    );
  }
  if (!shown) return <div className="quick-view quick-empty muted">{entry ? "" : t("quick.none")}</div>;
  return (
    <div className="quick-view">
      <Viewer key={`${shown.listingId}:${shown.index}`} listingId={shown.listingId} index={shown.index} close={close} />
    </div>
  );
}

