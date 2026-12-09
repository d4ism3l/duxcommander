import { useEffect, useState } from "react";
import { File, FolderClock, Trash2, X } from "lucide-react";

import { errorText } from "../errors";
import { baseName, safeName } from "../format";
import { api, type RecentDir } from "../ipc";
import { goTo, navigate, activeTab, usePanels } from "../store/panels";
import { useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

const parentOf = (path: string) => path.replace(/[\\/][^\\/]*$/, "") || "/";

/** Bandeja y carpetas recientes: listas cortas para saltar a un sitio con el teclado. */
export function PlacesDialog() {
  const t = useT();
  const kind = useUi((s) => s.places);
  const close = () => useUi.setState({ places: null });
  const dialog = useDialog(kind != null, close);
  const side = usePanels((s) => s.activeSide);
  const [shelf, setShelf] = useState<string[]>([]);
  const [recent, setRecent] = useState<RecentDir[]>([]);
  const [index, setIndex] = useState(0);

  const reload = () => {
    if (kind === "shelf") api.shelfList().then(setShelf).catch((e) => toast(errorText(t, e), "error"));
    if (kind === "recent") api.recentDirs(40).then(setRecent).catch((e) => toast(errorText(t, e), "error"));
  };

  useEffect(() => {
    setIndex(0);
    reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kind]);

  const items = kind === "shelf" ? shelf : recent.map((r) => r.path);

  const go = (path: string) => {
    close();
    if (kind === "recent") {
      void goTo(side, path);
      return;
    }
    void navigate(side, activeTab(side).key, { path: parentOf(path) }, { focusName: baseName(path) });
  };

  const remove = async (paths: string[]) => {
    await api.shelfRemove(paths).catch(() => 0);
    reload();
  };

  return (
    <dialog
      {...dialog}
      className="dialog palette"
      aria-label={t(kind === "shelf" ? "shelf.title" : "recent.title")}
      onKeyDown={(e) => {
        if (e.key === "ArrowDown") { e.preventDefault(); setIndex(Math.min(index + 1, items.length - 1)); }
        if (e.key === "ArrowUp") { e.preventDefault(); setIndex(Math.max(index - 1, 0)); }
        if (e.key === "Enter" && items[index] && (e.target as HTMLElement).tagName !== "BUTTON") go(items[index]);
        if (e.key === "Delete" && kind === "shelf" && items[index]) void remove([items[index]]);
      }}
    >
      {kind && (
        <div className="fav">
          <header className="settings-head">
            <h3>{t(kind === "shelf" ? "shelf.title" : "recent.title")}</h3>
            {kind === "shelf" && (
              <button type="button" className="btn" disabled={!shelf.length} onClick={() => void remove([])}>
                <Trash2 size={14} aria-hidden /> {t("shelf.clear")}
              </button>
            )}
          </header>
          <div className="palette-list" role="listbox" tabIndex={0} autoFocus>
            {items.length === 0 && <p className="muted fav-empty">{t(kind === "shelf" ? "shelf.empty" : "recent.empty")}</p>}
            {items.map((path, i) => (
              <div key={path} className="fav-row" data-on={i === index || undefined} onMouseEnter={() => setIndex(i)}>
                <button type="button" role="option" aria-selected={i === index} className="fav-go" onClick={() => go(path)}>
                  {kind === "shelf" ? <File size={16} aria-hidden /> : <FolderClock size={16} aria-hidden />}
                  <span>{safeName(baseName(path) || path)}</span>
                  <span className="palette-id">
                    {safeName(kind === "shelf" ? parentOf(path) : path)}
                    {kind === "recent" && ` · ${t("recent.visits", { count: recent[i].visits })}`}
                  </span>
                </button>
                {kind === "shelf" && (
                  <button type="button" className="btn ghost" aria-label={t("shelf.remove")} title={t("shelf.remove")} onClick={() => void remove([path])}>
                    <X size={14} aria-hidden />
                  </button>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
    </dialog>
  );
}
