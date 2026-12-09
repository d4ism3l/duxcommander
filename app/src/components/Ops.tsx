import { useEffect, useState } from "react";
import { Copy, FolderInput, Package, PackageOpen, Pause, Play, Trash2, X } from "lucide-react";

import { errorText } from "../errors";
import { formatDuration, formatSize } from "../format";
import type { ConflictPolicy } from "../ipc";
import { closeOpDialog, controlJob, dismissJob, startJob, useOps, type JobView } from "../store/ops";
import { localeOf, useSettings, useT } from "../store/settings";
import { useDialog } from "./Chrome";

const POLICIES: ConflictPolicy[] = ["skip", "overwrite", "overwrite_older", "keep_both"];
const ICONS = { copy: Copy, move: FolderInput, delete: Trash2, pack: Package, unpack: PackageOpen };

export function OpDialog() {
  const t = useT();
  const d = useOps((s) => s.dialog);
  const behavior = useSettings((s) => s.settings.behavior);
  const [dest, setDest] = useState("");
  const [conflict, setConflict] = useState<ConflictPolicy>("skip");
  const dialog = useDialog(d != null, closeOpDialog);

  useEffect(() => {
    if (!d) return;
    setDest(d.dest);
    setConflict(behavior.default_conflict);
  }, [d, behavior.default_conflict]);

  if (!d) return <dialog {...dialog} className="dialog" />;
  const what = d.single ? `«${d.single}»` : t("ops.items", { count: d.indices.length });
  const toTrash = d.kind === "delete" && !d.permanent && behavior.delete_to_trash;
  const title =
    d.kind === "delete"
      ? t(toTrash ? "ops.confirm.trash" : "ops.confirm.delete", { what })
      : t(d.kind === "copy" ? "ops.confirm.copy" : "ops.confirm.move", { what });

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (d.kind !== "delete" && !dest.trim()) return;
    void startJob(d, dest.trim(), conflict, toTrash);
  };

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="op-title">
      <form onSubmit={submit}>
        <h2 id="op-title">{title}</h2>
        {d.kind === "delete" ? (
          !toTrash && <p className="field-error">{t("ops.permanentWarning")}</p>
        ) : (
          <>
            <label className="field">
              <span>{t("ops.dest")}</span>
              <input autoFocus value={dest} spellCheck={false} autoComplete="off" onChange={(e) => setDest(e.target.value)} onFocus={(e) => e.currentTarget.select()} />
            </label>
            <label className="field">
              <span>{t("ops.ifExists")}</span>
              <select value={conflict} onChange={(e) => setConflict(e.target.value as ConflictPolicy)}>
                {POLICIES.map((p) => <option key={p} value={p}>{t(`opt.${p}`)}</option>)}
              </select>
            </label>
          </>
        )}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={closeOpDialog}>{t("common.cancel")}</button>
          <button type="submit" className={`btn primary${d.kind === "delete" && !toTrash ? " danger" : ""}`} autoFocus={d.kind === "delete"}>
            {t(d.kind === "delete" ? "cmd.dux.ops.delete" : d.kind === "copy" ? "cmd.dux.ops.copy" : "ops.move")}
          </button>
        </div>
      </form>
    </dialog>
  );
}

function JobRow({ job }: { job: JobView }) {
  const t = useT();
  const settings = useSettings((s) => s.settings);
  const locale = localeOf(settings);
  const [, tick] = useState(0);
  const p = job.progress;
  const finished = job.finishedAt != null;

  useEffect(() => {
    if (finished) return;
    const timer = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, [finished]);

  const Icon = ICONS[job.kind];
  const what = job.single ? `«${job.single}»` : t("ops.items", { count: job.count });
  const byBytes = p.bytes_total > 0;
  const ratio = byBytes ? p.bytes_done / p.bytes_total : p.files_total > 0 ? p.files_done / p.files_total : 0;
  const percent = finished && p.phase === "done" ? 100 : Math.min(100, Math.floor(ratio * 100));
  const elapsed = ((job.finishedAt ?? Date.now()) - job.startedAt) / 1000;
  const remaining = byBytes && job.speed > 0 ? (p.bytes_total - p.bytes_done) / job.speed : NaN;
  const size = (n: number) => formatSize(n, "short", locale);

  let state = t(`ops.verb.${job.kind}`, { what });
  if (job.startError) state = errorText(t, job.startError);
  else if (p.phase === "cancelled") state = t("ops.cancelled", { what });
  else if (p.phase === "done") state = t(p.errors_total ? "ops.doneWithErrors" : "ops.done", { what, errors: p.errors_total });
  else if (job.paused) state = t("ops.paused", { what });
  else if (p.phase === "scanning") state = t("ops.scanning", { what });

  return (
    <div className="job" data-state={job.startError || p.errors_total ? "error" : p.phase}>
      <Icon size={16} aria-hidden className="job-icon" />
      <div className="job-main">
        <div className="job-line">
          <span className="job-title">{state}</span>
          {job.dest && <span className="muted job-dest">→ {job.dest}</span>}
          <span className="job-percent">{percent} %</span>
        </div>
        <div className="bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} aria-label={state}>
          <span className="bar-fill" style={{ width: `${percent}%` }} />
        </div>
        <div className="job-line muted job-stats">
          <span className="job-current" title={p.current}>{finished ? "" : p.current}</span>
          <span>{t("ops.files", { done: p.files_done, total: p.files_total })}</span>
          {byBytes && <span>{size(p.bytes_done)} / {size(p.bytes_total)}</span>}
          {!finished && job.speed > 0 && <span>{size(job.speed)}/s</span>}
          <span>{t("ops.elapsed", { time: formatDuration(elapsed) })}</span>
          {!finished && Number.isFinite(remaining) && <span>{t("ops.remaining", { time: formatDuration(remaining) })}</span>}
          {p.skipped > 0 && <span>{t("ops.skipped", { count: p.skipped })}</span>}
        </div>
        {finished && p.errors.length > 0 && (
          <ul className="job-errors">
            {p.errors.slice(0, 50).map((e, i) => (
              <li key={i}><span className="job-error-path">{e.path}</span> — {errorText(t, e.code)}</li>
            ))}
            {p.errors_total > 50 && <li className="muted">{t("ops.moreErrors", { count: p.errors_total - 50 })}</li>}
          </ul>
        )}
      </div>
      <div className="job-actions">
        {!finished && job.backendId != null && job.kind !== "pack" && job.kind !== "unpack" && (
          <button className="btn ghost" aria-label={t(job.paused ? "ops.resume" : "ops.pause")} title={t(job.paused ? "ops.resume" : "ops.pause")} onClick={() => controlJob(job.key, job.paused ? "resume" : "pause")}>
            {job.paused ? <Play size={15} aria-hidden /> : <Pause size={15} aria-hidden />}
          </button>
        )}
        <button
          className="btn ghost"
          aria-label={t(finished ? "common.close" : "common.cancel")}
          title={t(finished ? "common.close" : "common.cancel")}
          onClick={() => (finished ? dismissJob(job.key) : controlJob(job.key, "cancel"))}
        >
          <X size={15} aria-hidden />
        </button>
      </div>
    </div>
  );
}

export function JobsPanel() {
  const jobs = useOps((s) => s.jobs);
  if (!jobs.length) return null;
  return (
    <section className="jobs" aria-live="polite">
      {jobs.map((j) => <JobRow key={j.key} job={j} />)}
    </section>
  );
}
