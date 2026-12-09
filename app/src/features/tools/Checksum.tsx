import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { baseName } from "../../format";
import { refresh } from "../../store/panels";
import { localeOf, useSettings, useT } from "../../store/settings";
import { toast } from "../../store/ui";
import { toolsApi, type AlgorithmInfo, type VerifyRow } from "./api";
import { JobProgress, useToolJob } from "./job";
import { closeTool, useTools } from "./store";

const ROW_H = 24;

export function ChecksumCreateDialog() {
  const t = useT();
  const open = useTools((s) => s.open === "checksumCreate");
  const ctx = useTools((s) => s.ctx);
  const locale = useSettings((s) => localeOf(s.settings));
  const [algorithms, setAlgorithms] = useState<AlgorithmInfo[]>([]);
  const [algorithm, setAlgorithm] = useState("sha256");
  const [name, setName] = useState("");
  const [overwrite, setOverwrite] = useState(false);
  const job = useToolJob();
  const close = () => {
    job.abandon();
    closeTool("checksumCreate");
  };
  const dialog = useDialog(open, close);

  useEffect(() => {
    if (!open || !ctx) return;
    setName(ctx.single || baseName(ctx.path) || "sumas");
    setOverwrite(false);
    toolsApi.algorithms().then(setAlgorithms).catch(() => setAlgorithms([]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open || !ctx) return <dialog {...dialog} className="dialog" />;
  const chosen = algorithms.find((a) => a.id === algorithm);

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (job.busy || !name.trim()) return;
    job.start(
      (on) => toolsApi.checksumCreate(ctx.listingId, ctx.indices, algorithm, name.trim(), overwrite, on),
      (result) => {
        if (result.kind !== "sums") return;
        toast(t("tools.sums.created", { count: result.count, name: baseName(result.path) }));
        void refresh(ctx.side);
        closeTool("checksumCreate");
      },
    );
  };

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="tools-sums-title">
      <form onSubmit={submit}>
        <h2 id="tools-sums-title">{t("tools.sums.title", { what: ctx.single ? `«${ctx.single}»` : t("ops.items", { count: ctx.indices.length }) })}</h2>
        <label className="field">
          <span>{t("tools.sums.algorithm")}</span>
          <select autoFocus value={algorithm} disabled={job.busy} onChange={(e) => setAlgorithm(e.target.value)}>
            {algorithms.map((a) => <option key={a.id} value={a.id}>{a.name} (.{a.extension}){a.weak ? ` — ${t("tools.sums.weakTag")}` : ""}</option>)}
          </select>
        </label>
        {chosen?.weak && <p className="field-error" role="alert">{t("tools.sums.weak", { name: chosen.name })}</p>}
        <label className="field">
          <span>{t("tools.sums.name")}</span>
          <input value={name} spellCheck={false} autoComplete="off" disabled={job.busy} onChange={(e) => setName(e.target.value)} onFocus={(e) => e.currentTarget.select()} />
        </label>
        <p className="muted tools-hint">{t("tools.sums.where", { file: `${name.trim()}.${chosen?.extension ?? ""}`, dir: ctx.path })}</p>
        <label className="tools-check"><input type="checkbox" checked={overwrite} disabled={job.busy} onChange={(e) => setOverwrite(e.target.checked)} /> {t("tools.overwrite")}</label>
        {job.busy && <JobProgress msg={job.msg} locale={locale} label={t("tools.sums.creating")} />}
        {job.msg?.phase === "cancelled" && <p className="muted" role="status">{t("error.cancelled")}</p>}
        {job.error && <p className="field-error" role="alert">{errorText(t, job.error)}</p>}
        <div className="dialog-actions">
          {job.busy ? <button type="button" className="btn" onClick={job.cancel}>{t("tools.stop")}</button> : <button type="button" className="btn" onClick={close}>{t("common.cancel")}</button>}
          <button type="submit" className="btn primary" disabled={job.busy || !name.trim()}>{t("tools.sums.create")}</button>
        </div>
      </form>
    </dialog>
  );
}

export function ChecksumVerifyDialog() {
  const t = useT();
  const open = useTools((s) => s.open === "checksumVerify");
  const ctx = useTools((s) => s.ctx);
  const locale = useSettings((s) => localeOf(s.settings));
  const [rows, setRows] = useState<VerifyRow[]>([]);
  const [summary, setSummary] = useState<{ ok: number; failed: number } | null>(null);
  const [onlyFailed, setOnlyFailed] = useState(false);
  const job = useToolJob();
  const scroller = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const close = () => {
    job.abandon();
    closeTool("checksumVerify");
  };
  const dialog = useDialog(open, close);
  const shown = onlyFailed ? rows.filter((r) => r.status !== "ok") : rows;
  const virtualizer = useVirtualizer({ count: shown.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 12 });

  useEffect(() => {
    if (!open || !ctx) return;
    closeButton.current?.focus();
    setRows([]);
    setSummary(null);
    setOnlyFailed(false);
    job.start(
      (on) => toolsApi.checksumVerify(ctx.listingId, ctx.indices[0], on),
      (result) => {
        if (result.kind !== "verify") return;
        setRows(result.items);
        setSummary({ ok: result.ok, failed: result.failed });
        setOnlyFailed(result.failed > 0);
      },
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open || !ctx) return <dialog {...dialog} className="dialog" />;
  return (
    <dialog {...dialog} className="dialog tools-wide" aria-labelledby="tools-verify-title">
      <div className="search-layout">
        <h2 id="tools-verify-title">{t("tools.verify.title", { name: ctx.single })}</h2>
        {job.busy && <JobProgress msg={job.msg} locale={locale} label={t("tools.verify.running")} />}
        {job.msg?.phase === "cancelled" && <p className="muted" role="status">{t("error.cancelled")}</p>}
        {job.error && <p className="field-error" role="alert">{errorText(t, job.error)}</p>}
        {summary && (
          <p className={summary.failed ? "field-error" : "tools-good"} role="status">
            {t(summary.failed ? "tools.verify.failed" : "tools.verify.allOk", { ok: summary.ok, failed: summary.failed })}
          </p>
        )}
        <div ref={scroller} className="search-results" role="list" tabIndex={0} aria-label={t("tools.verify.results")}>
          <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((v) => {
              const row = shown[v.index];
              return (
                <div key={v.key} role="listitem" className="tools-row tools-verify-row" data-status={row.status} style={{ height: ROW_H, transform: `translateY(${v.start}px)` }} title={row.name}>
                  <span className="muted tools-line">{row.line}</span>
                  <span>{row.name}</span>
                  <span className="tools-status">
                    {t(`tools.verify.status.${row.status}`)}
                    {row.code ? ` (${errorText(t, row.code)})` : ""}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
        <div className="search-foot">
          <label className="tools-check search-status">
            <input type="checkbox" checked={onlyFailed} disabled={!summary} onChange={(e) => setOnlyFailed(e.target.checked)} /> {t("tools.verify.onlyFailed")}
          </label>
          {job.busy && <button type="button" className="btn" onClick={job.cancel}>{t("tools.stop")}</button>}
          <button ref={closeButton} type="button" className="btn primary" onClick={close}>{t("common.close")}</button>
        </div>
      </div>
    </dialog>
  );
}
