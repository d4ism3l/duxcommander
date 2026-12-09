import { ChevronRight, HardDrive, Home, Plus, Usb, X } from "lucide-react";

import { errorText } from "../errors";
import { formatSize, baseName, pathCrumbs } from "../format";
import {
  activateTab, addTab, closeTab, goTo, refresh, setActiveSide, usePanels, type Side,
} from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { FileList } from "./FileList";

export function Panel({ side }: { side: Side }) {
  const t = useT();
  const settings = useSettings((s) => s.settings);
  const panel = usePanels((s) => s.panels[side]);
  const active = usePanels((s) => s.activeSide === side);
  const roots = usePanels((s) => s.roots);
  const tab = panel.tabs[panel.active];
  const locale = localeOf(settings);
  const ui = settings.interface;
  const listing = tab.listing;
  const crumbs = pathCrumbs(tab.path);

  return (
    <section className="panel" data-active={active || undefined} data-side={side} onMouseDown={() => setActiveSide(side)}>
      {ui.drive_bar && (
        <div className="drive-bar">
          {roots?.roots.map((r) => (
            <button
              key={r.path}
              className="chip"
              data-on={tab.path === r.path || (r.path !== "/" && tab.path.startsWith(r.path)) || undefined}
              title={r.path}
              onClick={() => void goTo(side, r.path)}
            >
              {r.kind === "removable" ? <Usb size={14} aria-hidden /> : <HardDrive size={14} aria-hidden />}
              {r.label}
            </button>
          ))}
          <button className="chip" title={roots?.home} onClick={() => void goTo(side, roots?.home ?? "")}>
            <Home size={14} aria-hidden />~
          </button>
          <span className="drive-info">
            {listing ? formatSize(listing.bytes, "short", locale) : ""}
          </span>
        </div>
      )}

      {ui.tab_bar && (
        <div className="tab-strip" role="tablist">
          {panel.tabs.map((tb, i) => (
            <div
              key={tb.key}
              role="tab"
              aria-selected={i === panel.active}
              className="tab"
              data-on={i === panel.active || undefined}
              title={tb.path}
              onMouseDown={(e) => {
                if (e.button === 1) closeTab(side, i);
                else activateTab(side, i);
              }}
            >
              <span className="tab-label">{baseName(tb.path) || tb.path || "…"}</span>
              {panel.tabs.length > 1 && (
                <button
                  className="tab-close"
                  aria-label={t("cmd.dux.tab.close")}
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={() => closeTab(side, i)}
                >
                  <X size={12} aria-hidden />
                </button>
              )}
            </div>
          ))}
          <button className="tab-add" aria-label={t("cmd.dux.tab.new")} title={t("cmd.dux.tab.new")} onClick={() => addTab(side)}>
            <Plus size={14} aria-hidden />
          </button>
        </div>
      )}

      <div className="path-bar">
        {crumbs.map((c, i) => (
          <span key={c.path} className="crumb-wrap">
            {i > 0 && <ChevronRight className="crumb-sep" size={12} aria-hidden />}
            <button className="crumb" onClick={() => void goTo(side, c.path)}>
              {c.label}
            </button>
          </span>
        ))}
      </div>

      <div className="panel-body">
        {tab.error ? (
          <div className="panel-message" role="alert">
            <p>{errorText(t, tab.error)}</p>
            <p className="muted">{tab.path}</p>
            <div className="row-actions">
              <button className="btn" onClick={() => void refresh(side)}>{t("error.retry")}</button>
              <button className="btn" onClick={() => void goTo(side, roots?.home ?? "")}>{t("error.goHome")}</button>
            </div>
          </div>
        ) : (
          <FileList side={side} tab={tab} active={active} />
        )}
        {!tab.error && listing?.total === 0 && <div className="panel-message empty muted">{t("status.empty")}</div>}
      </div>

      {ui.status_line && (
        <div className="status-line">
          {tab.quick ? (
            <span className="quick">{t("quick.search", { text: tab.quick })}</span>
          ) : listing?.archive && listing.rejected > 0 ? (
            <span className="quick">{t("archive.rejected", { count: listing.rejected })}</span>
          ) : tab.loading && !listing ? (
            t("status.loading")
          ) : listing ? (
            t("status.summary", {
              selBytes: formatSize(tab.summary.bytes, "short", locale),
              bytes: formatSize(listing.bytes, "short", locale),
              selFiles: tab.summary.files,
              files: listing.files,
              selDirs: tab.summary.dirs,
              dirs: listing.dirs,
            })
          ) : (
            ""
          )}
        </div>
      )}
    </section>
  );
}
