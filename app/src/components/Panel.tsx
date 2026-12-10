import { ChevronRight, GitBranch, HardDrive, Home, Lock, Plus, Usb, X } from "lucide-react";

import { errorText } from "../errors";
import { formatSize, baseName, pathCrumbs, safeName } from "../format";
import {
  activateTab, addTab, closeTab, goTo, refresh, setActiveSide, usePanels, type Side,
} from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDecor } from "../store/decor";
import { BriefList } from "./BriefList";
import { TreeView } from "./TreeView";
import { QuickView } from "./QuickView";
import { FileList } from "./FileList";
import { PanelLoading, useDelayed } from "./PanelLoading";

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
  const showTree = useUi((s) => s.tree[side]);
  const quick = useUi((s) => s.quickView === side);
  const busyText = tab.busy?.text ?? (tab.loading === "nav" ? t("status.loading") : null);
  const showLoading = useDelayed(busyText != null);
  const showBar = useDelayed(tab.loading === "refresh" && !tab.busy, 300);
  const gitBranch = useDecor((s) => (listing ? s.byListing[listing.id]?.git?.branch ?? null : null));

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
              title={safeName(tb.path)}
              onMouseDown={(e) => {
                if (e.button === 1) closeTab(side, i);
                else activateTab(side, i);
              }}
            >
              {tb.locked && <Lock className="tab-lock" size={11} aria-label={t("tab.locked")} />}
              {(tb.busy || tb.loading) && <span className="spinner tab-spinner" aria-label={t("status.loading")} />}
              <span className="tab-label">{safeName(baseName(tb.path) || tb.path) || "…"}</span>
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
        {tab.branch && <span className="branch-badge" title={t("cmd.dux.view.branch")}>{t("panel.branch")}</span>}
        {crumbs.map((c, i) => (
          <span key={c.path} className="crumb-wrap">
            {i > 0 && <ChevronRight className="crumb-sep" size={12} aria-hidden />}
            <button className="crumb" onClick={() => void goTo(side, c.path)}>
              {safeName(c.label)}
            </button>
          </span>
        ))}
      </div>

      <div className="panel-main">
      {showTree && <TreeView side={side} path={tab.path} />}
      <div className="panel-body">
        {quick ? (
          <QuickView source={side === "left" ? "right" : "left"} />
        ) : tab.error ? (
          <div className="panel-message" role="alert">
            <p>{errorText(t, tab.error)}</p>
            <p className="muted">{safeName(tab.path)}</p>
            <div className="row-actions">
              <button className="btn" onClick={() => void refresh(side)}>{t("error.retry")}</button>
              <button className="btn" onClick={() => void goTo(side, roots?.home ?? "")}>{t("error.goHome")}</button>
            </div>
          </div>
        ) : tab.view === "brief" ? (
          <BriefList side={side} tab={tab} active={active} />
        ) : (
          <FileList side={side} tab={tab} active={active} />
        )}
        {!quick && !tab.error && listing?.total === 0 && !showLoading && <div className="panel-message empty muted">{t("status.empty")}</div>}
        {!quick && showLoading && busyText && <PanelLoading text={busyText} onCancel={tab.busy?.cancel} />}
        {!quick && !showLoading && showBar && <PanelLoading text={t("status.loading")} bar />}
      </div>
      </div>

      {ui.status_line && (
        <div className="status-line">
          {tab.quick ? (
            <span className="quick">{t("quick.search", { text: tab.quick })}</span>
          ) : (listing?.archive || listing?.remote) && listing.rejected > 0 ? (
            <span className="quick">{t(listing.remote ? "remote.rejected" : "archive.rejected", { count: listing.rejected })}</span>
          ) : busyText && (showLoading || !listing) ? (
            busyText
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
          {gitBranch && <span className="git-branch" title={t("git.branch", { branch: gitBranch })}><GitBranch size={12} aria-hidden /> {safeName(gitBranch)}</span>}
        </div>
      )}
    </section>
  );
}
