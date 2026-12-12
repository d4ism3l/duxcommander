import { useEffect, useState } from "react";
import { Folder } from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { safeName } from "../format";
import { isTauri } from "../ipc";
import { quickLink, type QuickTarget } from "../quickLink";
import { useT } from "../store/settings";
import { Viewer } from "./Viewer";

function closeWindow(): void {
  if (isTauri) void getCurrentWindow().close();
  else window.close();
}

/** Ventana de vista rápida separada: muestra el fichero que tiene el cursor en el panel activo de la ventana principal. */
export function QuickWindow() {
  const t = useT();
  const [target, setTarget] = useState<QuickTarget | null>(null);

  useEffect(() => {
    quickLink.onTarget(setTarget);
    quickLink.ready();
    const bye = () => quickLink.closed();
    window.addEventListener("pagehide", bye);
    return () => window.removeEventListener("pagehide", bye);
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) closeWindow();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  if (!target || target.dir) {
    return (
      <div className="quick-view quick-empty">
        {target && <Folder size={40} aria-hidden />}
        {target && <p>{safeName(target.name)}</p>}
        <p className="muted">{target ? t("quick.folder") : t("quick.windowNone")}</p>
      </div>
    );
  }
  return (
    <div className="quick-view">
      <Viewer key={`${target.listingId}:${target.index}`} listingId={target.listingId} index={target.index} close={closeWindow} />
    </div>
  );
}
