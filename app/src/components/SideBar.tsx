import { useState } from "react";
import { FileText, FolderOpen, PanelRightClose, Pin, PinOff, X } from "lucide-react";

import { baseName, safeName } from "../format";
import { setSetting, useSettings, useT } from "../store/settings";
import { closeMinimized, openPinned, restoreMinimized, showInPanel, togglePin, useSidebar } from "../store/sidebar";

/**
 * Barra estrecha a la derecha de los paneles, de su misma altura: arriba los visores minimizados
 * (clic para volver a abrirlos como estaban) y debajo los ficheros fijados.
 */
export function SideBar() {
  const t = useT();
  const allMinimized = useSidebar((s) => s.minimized);
  const viewing = useSidebar((s) => s.viewing);
  const pinned = useSettings((s) => s.settings.pinned_files);
  const minimized = allMinimized.filter((m) => !pinned.includes(m.path));
  const [menu, setMenu] = useState<{ path: string; x: number; y: number } | null>(null);

  return (
    <aside className="side-bar" aria-label={t("side.title")} onMouseDown={(e) => e.stopPropagation()}>
      <button type="button" className="side-hide" title={t("cmd.dux.side.toggle")} aria-label={t("cmd.dux.side.toggle")} onClick={() => setSetting("interface", "side_bar", false)}>
        <PanelRightClose size={15} aria-hidden />
      </button>
      {minimized.length > 0 && <div className="side-title">{t("side.open")}</div>}
      {minimized.map((m) => {
        const title = `${safeName(m.name)}\n${safeName(m.path)}${m.restore.draft ? `\n● ${t("side.unsavedItem")}` : ""}`;
        return (
          <div key={m.key} className="side-item" data-dirty={m.restore.draft ? true : undefined}>
            <button type="button" className="side-open" title={`${t("side.restore")}: ${title}`} aria-label={`${t("side.restore")} ${safeName(m.name)}`} onClick={() => restoreMinimized(m.key)}>
              <FileText size={18} aria-hidden />
              <span className="side-name">{safeName(m.name)}</span>
            </button>
            <button type="button" className="side-close" title={t("side.closeItem")} aria-label={`${t("side.closeItem")} ${safeName(m.name)}`} onClick={() => closeMinimized(m.key)}>
              <X size={11} aria-hidden />
            </button>
          </div>
        );
      })}
      {pinned.length > 0 && <div className="side-title">{t("side.pinnedTitle")}</div>}
      {pinned.map((path) => {
        const min = allMinimized.find((m) => m.path === path);
        const open = !!min || viewing === path;
        const state = min ? t(min.restore.draft ? "side.state.minimizedDirty" : "side.state.minimized") : viewing === path ? t("side.state.viewing") : "";
        return (
          <div key={path} className="side-item" data-pinned data-open={open || undefined} data-dirty={min?.restore.draft ? true : undefined}>
            <button
              type="button"
              className="side-open"
              title={`${safeName(path)}${state ? `\n${state}` : ""}`}
              aria-label={`${t("side.restore")} ${safeName(baseName(path))}${state ? ` (${state})` : ""}`}
              aria-current={open || undefined}
              onClick={() => openPinned(path)}
              onContextMenu={(e) => {
                e.preventDefault();
                setMenu({ path, x: e.clientX, y: e.clientY });
              }}
            >
              <Pin size={18} aria-hidden />
              <span className="side-name">{safeName(baseName(path))}</span>
            </button>
            {min ? (
              <button type="button" className="side-close" title={t("side.closeItem")} aria-label={`${t("side.closeItem")} ${safeName(baseName(path))}`} onClick={() => closeMinimized(min.key)}>
                <X size={11} aria-hidden />
              </button>
            ) : (
              <button type="button" className="side-close" title={t("side.unpin")} aria-label={`${t("side.unpin")} ${safeName(baseName(path))}`} onClick={() => togglePin(path)}>
                <X size={11} aria-hidden />
              </button>
            )}
          </div>
        );
      })}
      {!minimized.length && !pinned.length && <p className="side-empty">{t("side.empty")}</p>}
      {menu && (
        <div
          className="menu-popup context-menu"
          role="menu"
          style={{ left: Math.max(4, Math.min(menu.x, window.innerWidth - 300)), top: Math.max(4, Math.min(menu.y, window.innerHeight - 120)) }}
          onMouseLeave={() => setMenu(null)}
        >
          <button type="button" role="menuitem" className="menu-item" onClick={() => { setMenu(null); openPinned(menu.path); }}>
            <span className="menu-icon"><FileText size={15} aria-hidden /></span>
            <span className="menu-label">{t("side.restore")}</span>
          </button>
          <button type="button" role="menuitem" className="menu-item" onClick={() => { setMenu(null); showInPanel(menu.path); }}>
            <span className="menu-icon"><FolderOpen size={15} aria-hidden /></span>
            <span className="menu-label">{t("side.showInPanel")}</span>
          </button>
          <button type="button" role="menuitem" className="menu-item" onClick={() => { setMenu(null); togglePin(menu.path); }}>
            <span className="menu-icon"><PinOff size={15} aria-hidden /></span>
            <span className="menu-label">{t("side.unpin")}</span>
          </button>
        </div>
      )}
    </aside>
  );
}
