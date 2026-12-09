import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowUp, RefreshCw, X } from "lucide-react";

import { errorText } from "../errors";
import { formatSize, safeName } from "../format";
import { api, type UsageCell, type UsageMap, type UsageMsg } from "../ipc";
import { goTo, navigate, activeTab, usePanels } from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

const HUES = [210, 28, 140, 280, 350, 180, 50, 250, 100, 320];

/** Uso de disco de la carpeta del panel activo, como mapa de árbol que se recorre con clic. */
export function DiskUsageDialog() {
  const t = useT();
  const root = useUi((s) => s.usageRoot);
  const close = () => useUi.setState({ usageRoot: null });
  const dialog = useDialog(root != null, close);
  const locale = useSettings((s) => localeOf(s.settings));
  const side = usePanels((s) => s.activeSide);
  const [scan, setScan] = useState<number | null>(null);
  const [progress, setProgress] = useState<UsageMsg | null>(null);
  const [sub, setSub] = useState<string[]>([]);
  const [map, setMap] = useState<UsageMap | null>(null);
  const [hover, setHover] = useState<UsageCell | null>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const box = useRef<HTMLDivElement>(null);
  const size$ = (n: number) => formatSize(n, "short", locale);

  const start = () => {
    if (!root) return;
    setMap(null);
    setSub([]);
    setProgress(null);
    api
      .usageScan(root, (m) => {
        setProgress(m);
        if (m.kind === "failed") toast(errorText(t, m.code), "error");
      })
      .then(setScan)
      .catch((e) => toast(errorText(t, e), "error"));
  };

  useEffect(() => {
    if (!root) return;
    start();
    return () => {
      setScan((id) => {
        if (id != null) api.usageCancel(id, true).catch(() => undefined);
        return null;
      });
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [root]);

  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: Math.floor(el.clientWidth), h: Math.floor(el.clientHeight) }));
    ro.observe(el);
    return () => ro.disconnect();
  }, [root]);

  const done = progress?.kind === "done";
  useEffect(() => {
    if (scan == null || !done || size.w < 20 || size.h < 20) return;
    const timer = setTimeout(() => {
      api.usageMap(scan, sub, size.w, size.h, 3).then(setMap).catch((e) => toast(errorText(t, e), "error"));
    }, 60);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scan, done, sub, size.w, size.h]);

  const open = (cell: UsageCell) => {
    if (cell.kind === "dir") {
      setSub([...sub, ...cell.path]);
      return;
    }
    if (!map) return;
    const dirParts = cell.kind === "other" ? cell.path : cell.path.slice(0, -1);
    const dir = [map.path, ...dirParts].join("/").replace(/\/+/g, "/");
    close();
    if (cell.kind === "file") void navigate(side, activeTab(side).key, { path: dir }, { focusName: cell.path[cell.path.length - 1] });
    else void goTo(side, dir);
  };

  const colorOf = (cell: UsageCell) => {
    const top = cell.path[0] ?? "";
    let h = 0;
    for (const ch of top) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
    const hue = HUES[h % HUES.length];
    const mix = cell.kind === "other" ? 18 : cell.leaf ? 62 - cell.depth * 8 : 30;
    return `color-mix(in srgb, hsl(${hue} 65% 50%) ${mix}%, var(--dux-bg))`;
  };

  const running = progress && progress.kind === "progress";
  return (
    <dialog
      {...dialog}
      className="dialog usage-dialog"
      aria-label={t("usage.title")}
      onKeyDown={(e) => {
        if (e.key === "Backspace" && sub.length) { e.preventDefault(); setSub(sub.slice(0, -1)); }
      }}
    >
      {root && (
        <div className="usage">
          <header className="settings-head">
            <h3>{t("usage.title")}</h3>
            <button type="button" className="btn ghost" disabled={!sub.length} onClick={() => setSub(sub.slice(0, -1))} title={t("usage.up")} aria-label={t("usage.up")}>
              <ArrowUp size={14} aria-hidden />
            </button>
            <span className="usage-path" title={map?.path ?? root}><bdi dir="ltr">{safeName(map?.path ?? root)}</bdi></span>
            <button type="button" className="btn ghost" onClick={start} title={t("usage.rescan")} aria-label={t("usage.rescan")}>
              <RefreshCw size={14} aria-hidden />
            </button>
            <button type="button" className="btn ghost" onClick={close} aria-label={t("common.close")} autoFocus>
              <X size={14} aria-hidden />
            </button>
          </header>
          <div className="usage-stats muted">
            {running && progress.kind === "progress" && t("usage.scanning", { files: progress.files, size: size$(progress.bytes) })}
            {map && (
              <>
                {t("usage.summary", { size: size$(map.size), files: map.files, dirs: map.dirs })}
                {map.errors > 0 && ` · ${t("usage.errors", { count: map.errors })}`}
                {map.volume_total != null && map.volume_available != null && ` · ${t("usage.volume", { free: size$(map.volume_available), total: size$(map.volume_total) })}`}
              </>
            )}
            {progress?.kind === "cancelled" && t("usage.cancelled")}
          </div>
          <div className="usage-map" ref={box} onMouseLeave={() => setHover(null)}>
            {running && <div className="usage-wait">{t("usage.wait")}</div>}
            {map?.cells.map((c, i) => (
              <button
                type="button"
                key={i}
                className="usage-cell"
                data-kind={c.kind}
                data-leaf={c.leaf || undefined}
                style={{ left: c.x, top: c.y, width: c.w, height: c.h, background: colorOf(c) }}
                onMouseEnter={() => setHover(c)}
                onClick={(e) => { e.stopPropagation(); open(c); }}
                tabIndex={c.depth === 1 ? 0 : -1}
              >
                {c.w > 56 && c.h > 16 && (c.leaf || c.depth === 1) && (
                  <span>{c.kind === "other" ? t("usage.other", { count: c.count }) : safeName(c.path[c.path.length - 1])}</span>
                )}
              </button>
            ))}
          </div>
          <footer className="usage-hover muted">
            {hover ? `${safeName([...sub, ...hover.path].join("/"))}${hover.kind === "other" ? ` (${t("usage.other", { count: hover.count })})` : ""} — ${size$(hover.size)}${map && map.size ? ` · ${((hover.size / map.size) * 100).toFixed(1)} %` : ""}` : t("usage.hint")}
          </footer>
        </div>
      )}
    </dialog>
  );
}
