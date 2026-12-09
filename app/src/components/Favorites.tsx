import { useEffect, useState } from "react";
import { FolderHeart, Plus, X } from "lucide-react";

import { baseName, safeName } from "../format";
import { activeTab, goTo, usePanels } from "../store/panels";
import { updateSettings, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDialog } from "./Chrome";

export function FavoritesDialog() {
  const t = useT();
  const open = useUi((s) => s.favoritesOpen);
  const favorites = useSettings((s) => s.settings.favorites);
  const [index, setIndex] = useState(0);
  const close = () => useUi.setState({ favoritesOpen: false });
  const dialog = useDialog(open, close);
  const side = usePanels((s) => s.activeSide);
  const current = usePanels((s) => activeTab(s.activeSide, s).path);
  const already = favorites.some((f) => f.path === current);

  useEffect(() => {
    if (open) setIndex(0);
  }, [open]);

  const go = (path: string) => {
    close();
    void goTo(side, path);
  };
  const add = () =>
    updateSettings((d) => {
      d.favorites.push({ name: baseName(current) || current, path: current });
    });

  return (
    <dialog
      {...dialog}
      className="dialog palette"
      aria-label={t("fav.title")}
      onKeyDown={(e) => {
        if (e.key === "ArrowDown") { e.preventDefault(); setIndex(Math.min(index + 1, favorites.length - 1)); }
        if (e.key === "ArrowUp") { e.preventDefault(); setIndex(Math.max(index - 1, 0)); }
        if (e.key === "Enter" && favorites[index] && (e.target as HTMLElement).tagName !== "BUTTON") go(favorites[index].path);
      }}
    >
      {open && (
        <div className="fav">
          <header className="settings-head">
            <h3>{t("fav.title")}</h3>
            <button type="button" className="btn" disabled={already || !current} onClick={add} autoFocus>
              <Plus size={14} aria-hidden /> {t("fav.add")}
            </button>
          </header>
          <div className="palette-list" role="listbox">
            {favorites.length === 0 && <p className="muted fav-empty">{t("fav.empty")}</p>}
            {favorites.map((f, i) => (
              <div key={`${f.path}-${i}`} className="fav-row" data-on={i === index || undefined} onMouseEnter={() => setIndex(i)}>
                <button type="button" role="option" aria-selected={i === index} className="fav-go" onClick={() => go(f.path)}>
                  <FolderHeart size={16} aria-hidden />
                  <span>{safeName(f.name)}</span>
                  <span className="palette-id">{safeName(f.path)}</span>
                </button>
                <button
                  type="button"
                  className="btn ghost"
                  aria-label={t("fav.remove")}
                  title={t("fav.remove")}
                  onClick={() => updateSettings((d) => { d.favorites.splice(i, 1); })}
                >
                  <X size={14} aria-hidden />
                </button>
              </div>
            ))}
          </div>
        </div>
      )}
    </dialog>
  );
}
