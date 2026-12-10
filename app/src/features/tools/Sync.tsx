import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { formatDate, formatSize, isRemotePath } from "../../format";
import type { OpProgress } from "../../ipc";
import { refresh } from "../../store/panels";
import { localeOf, useSettings, useT } from "../../store/settings";
import { toolsApi, type SyncAction, type SyncItem, type SyncMode, type SyncOptions, type SyncPlan, type SyncSide } from "./api";
import { JobProgress, useToolJob } from "./job";
import { closeTool, useTools } from "./store";

const ROW_H = 26;
const MODES: SyncMode[] = ["left_to_right", "right_to_left", "both", "mirror_to_right", "mirror_to_left"];
const SYMBOL: Record<SyncAction, string> = { copy_to_right: "→", copy_to_left: "←", skip: "=", delete_left: "✕ ←", delete_right: "→ ✕", conflict: "?" };
const SHOWN: SyncAction[] = ["copy_to_right", "copy_to_left", "delete_left", "delete_right", "skip", "conflict"];

/** Acciones posibles de un elemento, en el orden del ciclo: copiar →, ← copiar, omitir, borrar. */
export function actionsFor(item: SyncItem): SyncAction[] {
  const out: SyncAction[] = [];
  if (item.left) out.push("copy_to_right");
  if (item.right) out.push("copy_to_left");
  out.push("skip");
  if (item.left) out.push("delete_left");
  if (item.right) out.push("delete_right");
  return out;
}

export function nextAction(item: SyncItem): SyncAction {
  const cycle = actionsFor(item);
  return cycle[(cycle.indexOf(item.action) + 1) % cycle.length];
}

const isMirror = (mode: SyncMode) => mode === "mirror_to_right" || mode === "mirror_to_left";

export function SyncDialog() {
  const t = useT();
  const open = useTools((s) => s.open === "sync");
  const ctx = useTools((s) => s.ctx);
  const locale = useSettings((s) => localeOf(s.settings));
  const [options, setOptions] = useState<SyncOptions>({ recursive: true, by_content: false, ignore_hidden: false, mask: "", mode: "left_to_right" });
  const [plan, setPlan] = useState<SyncPlan | null>(null);
  const [cursor, setCursor] = useState(0);
  const [confirm, setConfirm] = useState(false);
  const [running, setRunning] = useState<OpProgress | null>(null);
  const [runId, setRunId] = useState<number | null>(null);
  const [finished, setFinished] = useState<OpProgress | null>(null);
  const job = useToolJob();
  const scroller = useRef<HTMLDivElement>(null);
  const planId = useRef<number | null>(null);
  const items = plan?.items ?? [];
  const virtualizer = useVirtualizer({ count: items.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 12 });

  const dropPlan = () => {
    if (planId.current != null) void toolsApi.syncDiscard(planId.current).catch(() => undefined);
    planId.current = null;
    setPlan(null);
    setConfirm(false);
  };
  const close = () => {
    job.abandon();
    if (runId != null) void toolsApi.cancel(runId);
    dropPlan();
    closeTool("sync");
  };
  const dialog = useDialog(open, close);

  useEffect(() => {
    if (!open) return;
    setPlan(null);
    setRunning(null);
    setFinished(null);
    setRunId(null);
    setConfirm(false);
    setCursor(0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open || !ctx) return <dialog {...dialog} className="dialog" />;
  const busy = job.busy || running != null;
  const totals = plan?.totals;
  const deletes = totals ? totals.delete_left.files + totals.delete_left.dirs + totals.delete_right.files + totals.delete_right.dirs : 0;
  const remoteDeletes = totals && plan
    ? (isRemotePath(plan.left_root) ? totals.delete_left.files + totals.delete_left.dirs : 0) + (isRemotePath(plan.right_root) ? totals.delete_right.files + totals.delete_right.dirs : 0)
    : 0;
  const acting = totals ? totals.copy_to_left.files + totals.copy_to_left.dirs + totals.copy_to_right.files + totals.copy_to_right.dirs + deletes : 0;

  const compare = (e: React.FormEvent) => {
    e.preventDefault();
    if (busy || ctx.leftId == null || ctx.rightId == null) return;
    dropPlan();
    setFinished(null);
    setCursor(0);
    const [leftId, rightId] = [ctx.leftId, ctx.rightId];
    job.start(
      (on) => toolsApi.syncCompare(leftId, rightId, options, on),
      (result) => {
        if (result.kind !== "plan") return;
        planId.current = result.id;
        setPlan(result);
        scroller.current?.focus();
      },
    );
  };

  const setMode = (mode: SyncMode) => {
    setOptions((o) => ({ ...o, mode }));
    setConfirm(false);
    if (!plan) return;
    toolsApi.syncSetMode(plan.id, mode).then(setPlan).catch((e: unknown) => job.setError(String(e)));
  };

  const cycle = (index: number) => {
    const item = items[index];
    if (!plan || !item || busy) return;
    const action = nextAction(item);
    toolsApi
      .syncSetAction(plan.id, index, action)
      .then((next) => {
        setConfirm(false);
        setPlan((p) => (p && p.id === plan.id ? { ...p, totals: next, items: p.items.map((it, i) => (i === index ? { ...it, action } : it)) } : p));
      })
      .catch((e: unknown) => job.setError(String(e)));
  };

  const run = () => {
    if (!plan || busy || acting === 0 || (deletes > 0 && !confirm)) return;
    const id = plan.id;
    setFinished(null);
    setRunning({ phase: "scanning", files_total: 0, files_done: 0, bytes_total: 0, bytes_done: 0, current: "", skipped: 0, errors: [], errors_total: 0 });
    toolsApi
      .syncRun(id, deletes > 0 && confirm, (p) => {
        if (p.phase !== "done" && p.phase !== "cancelled") return setRunning(p);
        setRunning(null);
        setRunId(null);
        setFinished(p);
        planId.current = null;
        setPlan(null);
        setConfirm(false);
        void refresh("left");
        void refresh("right");
      })
      .then(setRunId)
      .catch((e: unknown) => {
        setRunning(null);
        job.setError(String(e));
      });
  };

  const onKeys = (e: React.KeyboardEvent) => {
    const moves: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 15, PageUp: -15, Home: -items.length, End: items.length };
    if (e.key in moves) {
      e.preventDefault();
      const next = Math.max(0, Math.min(items.length - 1, cursor + moves[e.key]));
      setCursor(next);
      virtualizer.scrollToIndex(next);
    } else if (e.key === " " || e.key === "Enter") {
      e.preventDefault();
      cycle(cursor);
    }
  };

  const sideText = (side: SyncSide | null) =>
    side ? `${side.kind === "dir" ? t("size.dir") : formatSize(side.size, "short", locale)}  ${formatDate(side.mtime, "iso", locale)}` : "";

  return (
    <dialog {...dialog} className="dialog tools-wide" aria-labelledby="tools-sync-title">
      <form className="search-layout" onSubmit={compare}>
        <h2 id="tools-sync-title">{t("tools.sync.title")}</h2>
        <div className="tools-roots muted">
          <span title={ctx.leftPath}>{ctx.leftPath}</span>
          <span aria-hidden>⇄</span>
          <span title={ctx.rightPath}>{ctx.rightPath}</span>
        </div>
        <div className="search-options">
          <label><input type="checkbox" checked={options.recursive} disabled={busy} onChange={(e) => setOptions({ ...options, recursive: e.target.checked })} /> {t("tools.sync.recursive")}</label>
          <label><input type="checkbox" checked={options.by_content} disabled={busy} onChange={(e) => setOptions({ ...options, by_content: e.target.checked })} /> {t("tools.sync.byContent")}</label>
          <label><input type="checkbox" checked={options.ignore_hidden} disabled={busy} onChange={(e) => setOptions({ ...options, ignore_hidden: e.target.checked })} /> {t("tools.sync.ignoreHidden")}</label>
          <label>
            {t("tools.sync.mask")}{" "}
            <input className="tools-mask" value={options.mask} placeholder="*.*" spellCheck={false} autoComplete="off" disabled={busy} onChange={(e) => setOptions({ ...options, mask: e.target.value })} />
          </label>
          <label>
            {t("tools.sync.mode")}{" "}
            <select autoFocus value={options.mode} disabled={busy} onChange={(e) => setMode(e.target.value as SyncMode)}>
              {MODES.map((m) => <option key={m} value={m}>{t(`tools.sync.mode.${m}`)}</option>)}
            </select>
          </label>
          <span className="tool-spacer" />
          {job.busy && <button type="button" className="btn" onClick={job.cancel}>{t("tools.stop")}</button>}
          <button type="submit" className="btn primary" disabled={busy}>{t("tools.sync.compare")}</button>
        </div>
        {isMirror(options.mode) && (
          <p className="field-error tools-warning" role="alert">
            {t("tools.sync.mirrorWarning", { side: t(options.mode === "mirror_to_right" ? "tools.sync.right" : "tools.sync.left") })}
          </p>
        )}
        {job.error && <p className="field-error" role="alert">{errorText(t, job.error)}</p>}
        {job.busy && <JobProgress msg={job.msg} locale={locale} label={t("tools.sync.comparing")} />}
        {running && <JobProgress msg={running} locale={locale} label={running.current || t("tools.sync.running")} />}
        {plan && plan.errors.length > 0 && (
          <p className="field-error" role="alert" title={plan.errors.map((e) => `${e.path}: ${errorText(t, e.code)}`).join("\n")}>
            {t("tools.sync.unread", { count: plan.errors.length })}
          </p>
        )}
        <div ref={scroller} className="search-results" role="listbox" tabIndex={0} aria-label={t("tools.sync.plan")} aria-activedescendant={items.length ? `tools-sync-row-${cursor}` : undefined} onKeyDown={onKeys}>
          {plan && items.length === 0 && <p className="muted search-empty">{t("tools.sync.empty")}</p>}
          {!plan && !finished && !busy && <p className="muted search-empty">{t("tools.sync.start")}</p>}
          {finished && !plan && (
            <div className="search-empty" role="status">
              <p>{t(finished.phase === "cancelled" ? "tools.sync.cancelled" : "tools.sync.done", { files: finished.files_done, size: formatSize(finished.bytes_done, "short", locale) })}</p>
              {finished.errors_total > 0 && (
                <>
                  <p className="field-error">{t("tools.sync.errors", { count: finished.errors_total })}</p>
                  <ul className="tools-errors">
                    {finished.errors.slice(0, 50).map((e, i) => <li key={i}>{e.path}: {errorText(t, e.code)}</li>)}
                  </ul>
                </>
              )}
            </div>
          )}
          <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((v) => {
              const item = items[v.index];
              return (
                <div
                  key={v.key}
                  id={`tools-sync-row-${v.index}`}
                  role="option"
                  aria-selected={v.index === cursor}
                  className="tools-row tools-sync-row"
                  data-on={v.index === cursor || undefined}
                  data-action={item.action}
                  style={{ height: ROW_H, transform: `translateY(${v.start}px)` }}
                  onMouseDown={() => setCursor(v.index)}
                  title={item.rel}
                >
                  <span className="muted tools-side">{sideText(item.left)}</span>
                  <button type="button" tabIndex={-1} className="tools-action" disabled={busy} onClick={() => cycle(v.index)} aria-label={`${t(`tools.sync.action.${item.action}`)}: ${item.rel}`} title={t(`tools.sync.action.${item.action}`)}>
                    {SYMBOL[item.action]}
                  </button>
                  <span className="muted tools-side">{sideText(item.right)}</span>
                  <span className="tools-rel">
                    {item.rel}
                    {item.content_skipped && <span className="muted" title={t("tools.sync.contentSkipped")}> ⚠ {t("tools.sync.contentSkippedShort")}</span>}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
        {totals && (
          <div className="tools-totals" aria-live="polite">
            {SHOWN.filter((a) => totals[a].files + totals[a].dirs > 0).map((a) => (
              <span key={a} data-action={a}>
                {SYMBOL[a]} {t(`tools.sync.action.${a}`)}: {totals[a].files + totals[a].dirs}
                {a !== "skip" && a !== "conflict" ? ` (${formatSize(totals[a].bytes, "short", locale)})` : ""}
              </span>
            ))}
          </div>
        )}
        {plan && deletes > 0 && (
          <label className="field-error tools-confirm">
            <input type="checkbox" checked={confirm} disabled={busy} onChange={(e) => setConfirm(e.target.checked)} /> {t(remoteDeletes > 0 ? "tools.sync.confirmDeleteRemote" : "tools.sync.confirmDelete", { count: deletes, remote: remoteDeletes })}
          </label>
        )}
        <div className="search-foot">
          <span className="muted search-status">{plan ? t("tools.sync.keys") : ""}</span>
          {running && <button type="button" className="btn" disabled={runId == null} onClick={() => runId != null && void toolsApi.cancel(runId)}>{t("tools.stop")}</button>}
          <button type="button" className="btn" onClick={close}>{t("common.close")}</button>
          <button type="button" className={deletes > 0 ? "btn primary danger" : "btn primary"} disabled={!plan || busy || acting === 0 || (deletes > 0 && !confirm)} onClick={run}>
            {t("tools.sync.run")}
          </button>
        </div>
      </form>
    </dialog>
  );
}
