import { useEffect, useRef } from "react";
import { Check, ClipboardPaste, Copy, Filter, Replace, Search, X } from "lucide-react";

import { copyDirPath, pasteFiles } from "../commands";

import type { MatchMode } from "../ipc";
import { safeName } from "../format";
import { clearQuick, quickOptions, setQuickOptions, type QuickOptions, type Side, type Tab } from "../store/panels";
import { updateSettings, useT } from "../store/settings";
import { openRenameFiltered } from "../features/tools/store";

const MODES: MatchMode[] = ["start", "contains", "end"];

/** Barra de la búsqueda rápida del panel: el texto, el botón de filtrar y cerrar. */
export function QuickBar({ side, tab }: { side: Side; tab: Tab }) {
  const t = useT();
  const opts = quickOptions(tab);
  if (!tab.quick && !tab.base) return null;
  return (
    <div className="quick-bar" role="status" onMouseDown={(e) => e.stopPropagation()}>
      <Search size={13} aria-hidden />
      <span className="quick-text">{safeName(tab.quick)}</span>
      <span className="quick-mode muted">{t(`quick.match.${opts.match}`)}</span>
      {tab.base && <span className="quick-count muted">{t("quick.count", { shown: tab.listing?.total ?? 0, total: tab.base.total })}</span>}
      <button
        className="quick-toggle"
        aria-pressed={opts.filter}
        title={t("quick.filterHint")}
        onClick={() => void setQuickOptions(side, tab.key, { ...opts, filter: !opts.filter })}
      >
        <Filter size={12} aria-hidden /> {t("quick.filter")}
      </button>
      {tab.base && (
        <button
          className="quick-toggle"
          title={t("quick.renameHint")}
          aria-label={t("quick.rename")}
          disabled={!tab.listing?.total}
          onClick={() => openRenameFiltered(side)}
        >
          <Replace size={12} aria-hidden />
        </button>
      )}
      <button className="quick-close" aria-label={t("quick.close")} title={t("quick.close")} onClick={() => clearQuick(side)}>
        <X size={12} aria-hidden />
      </button>
    </div>
  );
}

/** Menú del clic derecho sobre la ruta: opciones de búsqueda rápida de la pestaña. */
export function QuickMenu({ side, tab, at, onClose }: { side: Side; tab: Tab; at: { x: number; y: number }; onClose: () => void }) {
  const t = useT();
  const ref = useRef<HTMLDivElement>(null);
  const opts = quickOptions(tab);

  useEffect(() => {
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent ? e.key === "Escape" : !ref.current?.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", close, true);
    window.addEventListener("keydown", close, true);
    window.addEventListener("blur", close);
    ref.current?.querySelector<HTMLElement>("button")?.focus();
    return () => {
      window.removeEventListener("mousedown", close, true);
      window.removeEventListener("keydown", close, true);
      window.removeEventListener("blur", close);
    };
  }, [onClose]);

  const set = (patch: Partial<QuickOptions>) => void setQuickOptions(side, tab.key, { ...opts, ...patch });
  const item = (label: string, on: boolean, run: () => void, role: "menuitemradio" | "menuitemcheckbox") => (
    <button key={label} role={role} aria-checked={on} className="menu-item quick-item" onClick={run}>
      <span className="quick-check">{on && <Check size={13} aria-hidden />}</span>
      <span className="quick-label">{label}</span>
    </button>
  );

  return (
    <div
      ref={ref}
      className="menu-popup context-menu quick-menu"
      role="menu"
      aria-label={t("quick.menu")}
      style={{ left: Math.max(4, Math.min(at.x, window.innerWidth - 300)), top: Math.max(4, Math.min(at.y, window.innerHeight - 370)) }}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
        e.preventDefault();
        const items = [...(ref.current?.querySelectorAll<HTMLElement>("button:not(:disabled)") ?? [])];
        const i = items.indexOf(document.activeElement as HTMLElement);
        items[(i + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
      }}
    >
      {!tab.term && (
        <>
          <button role="menuitem" className="menu-item quick-item" onClick={() => { onClose(); void copyDirPath(side); }}>
            <span className="quick-check"><Copy size={13} aria-hidden /></span>
            <span className="quick-label">{t("cmd.dux.clip.copyDir")}</span>
          </button>
          <button role="menuitem" className="menu-item quick-item" disabled={!tab.listing || (tab.listing.archive && !tab.listing.archive_writable)} onClick={() => { onClose(); void pasteFiles(side); }}>
            <span className="quick-check"><ClipboardPaste size={13} aria-hidden /></span>
            <span className="quick-label">{t("cmd.dux.clip.paste")}</span>
          </button>
          <div className="menu-sep" role="separator" />
        </>
      )}
      <div className="menu-heading">{t(tab.quickOpts ? "quick.menuTab" : "quick.menu")}</div>
      {MODES.map((m) => item(t(`quick.match.${m}`), opts.match === m, () => set({ match: m }), "menuitemradio"))}
      <div className="menu-sep" role="separator" />
      {item(t("quick.highlight"), opts.highlight, () => set({ highlight: !opts.highlight }), "menuitemcheckbox")}
      {item(t("quick.filterList"), opts.filter, () => set({ filter: !opts.filter }), "menuitemcheckbox")}
      <div className="menu-sep" role="separator" />
      <button
        role="menuitem"
        className="menu-item quick-item"
        onClick={() => {
          updateSettings((d) => {
            d.behavior.quick_match = opts.match;
            d.behavior.quick_highlight = opts.highlight;
            d.behavior.quick_filter = opts.filter;
          });
          onClose();
        }}
      >
        <span className="quick-check" />
        <span className="quick-label">{t("quick.saveDefault")}</span>
      </button>
      <button
        role="menuitem"
        className="menu-item quick-item"
        disabled={!tab.quickOpts}
        onClick={() => {
          void setQuickOptions(side, tab.key, null);
          onClose();
        }}
      >
        <span className="quick-check" />
        <span className="quick-label">{t("quick.useDefault")}</span>
      </button>
    </div>
  );
}
