import { useEffect, useRef, useState } from "react";
import { AlertTriangle, Copy, FileCheck2, File, Folder, FolderInput, Package, PackageOpen, Pause, Play, Redo2, Trash2, Undo2, X, FastForward } from "lucide-react";

import { errorText } from "../errors";
import { baseName, formatDate, formatDuration, formatSize, safeName } from "../format";
import type { ConflictPolicy } from "../ipc";
import { answerConflict, closeOpDialog, controlJob, discardPending, dismissJob, resumePending, startJob, toggleDroppedKind, useOps, type JobView } from "../store/ops";
import { activeTab, getEntry } from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { useDialog } from "./Chrome";
import type { QueueProbe } from "../features/queue/api";
import { dialogTarget, enqueue, probe } from "../features/queue/store";

const POLICIES: ConflictPolicy[] = ["ask", "skip", "overwrite", "overwrite_older", "keep_both"];
const ICONS = { copy: Copy, move: FolderInput, delete: Trash2, pack: Package, unpack: PackageOpen, test: FileCheck2, undo: Undo2, redo: Redo2, resume: Play };

/** Botón al que pasa el foco con las flechas izquierda y derecha, dando la vuelta. */
export function arrowTarget(count: number, current: number, key: string): number | null {
  if (count === 0 || (key !== "ArrowLeft" && key !== "ArrowRight")) return null;
  const from = current < 0 ? 0 : current;
  return (from + (key === "ArrowRight" ? 1 : -1) + count) % count;
}

/** Mueve el foco entre los botones de `row` con las flechas izquierda y derecha. */
function onArrowKeys(e: React.KeyboardEvent<HTMLElement>) {
  const buttons = [...e.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
  const next = arrowTarget(buttons.length, buttons.indexOf(document.activeElement as HTMLButtonElement), e.key);
  if (next == null) return;
  e.preventDefault();
  e.stopPropagation();
  buttons[next].focus();
}

const PREVIEW = 4;

/** Confirmación de borrado: qué se borra, a dónde va y el botón de borrar con el foco. */
function DeleteConfirm({ toTrash }: { toTrash: boolean }) {
  const t = useT();
  const d = useOps((s) => s.dialog)!;
  const confirmRef = useRef<HTMLButtonElement>(null);
  const undoKey = useSettings((s) => s.settings.keys["dux.ops.undo"]) ?? "Ctrl+Z";

  useEffect(() => {
    const id = requestAnimationFrame(() => confirmRef.current?.focus());
    return () => cancelAnimationFrame(id);
  }, [d]);

  const entries = d.indices.map((i) => getEntry(d.listingId, i)).filter((e) => e != null);
  const dirs = entries.filter((e) => e.dir).length;
  const files = entries.length - dirs;
  const known = entries.length === d.indices.length;
  const name = (e: (typeof entries)[number]) => safeName(e.ext ? `${e.name}.${e.ext}` : e.name);
  const what = d.single ? `«${safeName(d.single)}»` : t("ops.items", { count: d.indices.length });
  const Icon = toTrash ? Trash2 : AlertTriangle;

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        void startJob(d, "", "skip", toTrash);
      }}
    >
      <header className="confirm-head" data-danger={!toTrash || undefined}>
        <span className="confirm-icon" aria-hidden><Icon size={22} strokeWidth={1.8} /></span>
        <div className="confirm-heading">
          <h2 id="op-title">{t(toTrash ? "ops.confirm.trash" : "ops.confirm.delete", { what })}</h2>
          <p>
            {known && !d.single && <>{t("ops.delete.summary", { files, dirs })} · </>}
            {safeName(activeTab(d.side).path)}
          </p>
        </div>
      </header>
      {!d.single && entries.length > 0 && (
        <ul className="confirm-list">
          {entries.slice(0, PREVIEW).map((e, i) => (
            <li key={i}>
              {e.dir ? <Folder size={14} aria-hidden /> : <File size={14} aria-hidden />}
              <span>{name(e)}</span>
            </li>
          ))}
          {d.indices.length > PREVIEW && <li className="muted">{t("ops.delete.more", { count: d.indices.length - PREVIEW })}</li>}
        </ul>
      )}
      <p className="confirm-note" data-danger={!toTrash || undefined}>
        {toTrash ? t("ops.delete.trashNote", { key: undoKey }) : t("ops.permanentWarning")}
      </p>
      <div className="dialog-actions confirm-actions" onKeyDown={onArrowKeys}>
        <button type="button" className="btn" onClick={closeOpDialog}>{t("common.cancel")}</button>
        <button ref={confirmRef} type="submit" className="btn primary danger">
          <Icon size={15} aria-hidden />
          {t(toTrash ? "ops.delete.toTrash" : "ops.delete.permanent")}
        </button>
      </div>
    </form>
  );
}

export function OpDialog() {
  const t = useT();
  const d = useOps((s) => s.dialog);
  const behavior = useSettings((s) => s.settings.behavior);
  const [dest, setDest] = useState("");
  const [conflict, setConflict] = useState<ConflictPolicy>("skip");
  const [queue, setQueue] = useState<QueueProbe | null>(null);
  const dialog = useDialog(d != null, closeOpDialog);

  const opened = d ? `${d.listingId}:${d.dest}` : "";
  useEffect(() => {
    if (!opened) return;
    setDest(useOps.getState().dialog?.dest ?? "");
    setConflict(behavior.default_conflict);
  }, [opened, behavior.default_conflict]);

  useEffect(() => {
    setQueue(null);
    if (!d || d.kind === "delete" || !dest.trim()) return;
    let live = true;
    const timer = setTimeout(() => {
      probe(dialogTarget(d, dest.trim())).then((p) => live && setQueue(p), () => undefined);
    }, 200);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [d, dest]);

  if (!d) return <dialog {...dialog} className="dialog" />;
  const toTrash = d.kind === "delete" && !d.permanent && behavior.delete_to_trash;
  if (d.kind === "delete") {
    return (
      <dialog {...dialog} className="dialog confirm-dialog" aria-labelledby="op-title">
        <DeleteConfirm toTrash={toTrash} />
      </dialog>
    );
  }
  const what = d.single ? `«${d.single}»` : t("ops.items", { count: d.indices.length });
  const title = t(d.kind === "copy" ? "ops.confirm.copy" : "ops.confirm.move", { what });

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!dest.trim()) return;
    void startJob(d, dest.trim(), conflict, false);
  };

  const toQueue = () => {
    const target = dest.trim();
    if (!target) return;
    if (queue?.direct) {
      void startJob(d, target, conflict, false);
      return;
    }
    closeOpDialog();
    void enqueue(dialogTarget(d, target), d.indices, conflict);
  };

  const hint = !queue ? "" : queue.direct ? t(`queue.direct.${queue.direct}`) : queue.job != null ? t("queue.willAppend", { label: queue.label, n: queue.batches + 1 }) : t("queue.willCreate", { label: queue.label });
  const hintMedia = queue && !queue.direct && queue.media && queue.media !== "unknown" ? ` ${t("queue.toDest", { kind: t(`queue.media.kind.${queue.media}`) })}` : "";

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="op-title" onKeyDown={(e) => {
      if (e.key === "F2" && !e.ctrlKey && !e.altKey && !e.metaKey) {
        e.preventDefault();
        e.stopPropagation();
        toQueue();
      }
    }}>
      <form onSubmit={submit}>
        <h2 id="op-title">{title}</h2>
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
        <p className="muted q-hint-line" aria-live="polite">{hint}{hintMedia}</p>
        <div className="dialog-actions" onKeyDown={onArrowKeys}>
          <button type="button" className="btn" onClick={closeOpDialog}>{t("common.cancel")}</button>
          {d.dropped && (
            <button type="button" className="btn" onClick={toggleDroppedKind}>
              {t(d.kind === "copy" ? "drop.toMove" : "drop.toCopy")}
            </button>
          )}
          <button type="button" className="btn" onClick={toQueue} title={hint}>
            {t("queue.toQueue")} <kbd>F2</kbd>
          </button>
          <button type="submit" className="btn primary">
            {t(d.kind === "copy" ? "cmd.dux.ops.copy" : "ops.move")}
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
  const what = job.kind === "undo" || job.kind === "redo" ? "" : job.single ? `«${job.single}»` : t("ops.items", { count: job.count });
  const byBytes = p.bytes_total > 0;
  const ratio = byBytes ? p.bytes_done / p.bytes_total : p.files_total > 0 ? p.files_done / p.files_total : 0;
  const percent = finished && p.phase === "done" ? 100 : Math.min(100, Math.floor(ratio * 100));
  const elapsed = ((job.finishedAt ?? Date.now()) - job.startedAt) / 1000;
  const remaining = byBytes && job.speed > 0 ? (p.bytes_total - p.bytes_done) / job.speed : NaN;
  const size = (n: number) => formatSize(n, "short", locale);
  const fileTotal = p.current_total ?? 0;
  const fileDone = Math.min(fileTotal, p.current_done ?? 0);
  const showFile = fileTotal > 0 && p.files_total > 1 && p.phase === "running" && !p.ask;
  const filePercent = fileTotal > 0 ? Math.floor((fileDone / fileTotal) * 100) : 0;

  let state = t(`ops.verb.${job.kind}`, { what });
  if (job.startError) state = errorText(t, job.startError);
  else if (p.phase === "cancelled") state = t("ops.cancelled", { what });
  else if (p.phase === "done") state = t(p.errors_total ? "ops.doneWithErrors" : "ops.done", { what, errors: p.errors_total });
  else if (p.ask) state = t("ops.waiting", { what });
  else if (job.paused) state = t("ops.paused", { what });
  else if (p.phase === "scanning") state = t("ops.scanning", { what });
  else if (p.phase === "queued") state = t("ops.queued", { what });

  return (
    <div className="job" data-state={job.startError || p.errors_total ? "error" : p.phase}>
      <Icon size={16} aria-hidden className="job-icon" />
      <div className="job-main">
        <div className="job-line">
          <span className="job-title">{state}</span>
          {job.dest && <span className="muted job-dest">→ {safeName(job.dest)}</span>}
          <span className="job-percent">{percent} %</span>
        </div>
        <div className="bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} aria-label={state}>
          <span className="bar-fill" style={{ width: `${percent}%` }} />
        </div>
        {!finished && showFile && (
          <div className="job-file">
            <span className="job-current" title={safeName(p.current)}>{safeName(baseName(p.current) || p.current)}</span>
            <div className="bar bar-file" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={filePercent} aria-label={t("ops.currentFile")}>
              <span className="bar-fill" style={{ width: `${filePercent}%` }} />
            </div>
            <span className="job-file-bytes">{size(fileDone)} / {size(fileTotal)}</span>
          </div>
        )}
        <div className="job-line muted job-stats">
          {!showFile && <span className="job-current" title={safeName(p.current)}>{finished ? "" : safeName(p.current)}</span>}
          <span>{t("ops.files", { done: p.files_done, total: p.files_total })}</span>
          {byBytes && <span>{size(p.bytes_done)} / {size(p.bytes_total)}</span>}
          {!finished && job.speed > 0 && <span>{size(job.speed)}/s</span>}
          <span>{t("ops.elapsed", { time: formatDuration(elapsed) })}</span>
          {!finished && Number.isFinite(remaining) && <span>{t("ops.remaining", { time: formatDuration(remaining) })}</span>}
          {p.skipped > 0 && <span>{t("ops.skipped", { count: p.skipped })}</span>}
          {(p.resumed ?? 0) > 0 && <span>{t("ops.resumedBytes", { bytes: size(p.resumed ?? 0) })}</span>}
        </div>
        {!finished && p.ask && (
          <ConflictQuestion jobKey={job.key} ask={p.ask} locale={locale} />
        )}
        {finished && p.errors.length > 0 && (
          <ul className="job-errors">
            {p.errors.slice(0, 50).map((e, i) => (
              <li key={i}><span className="job-error-path">{safeName(e.path)}</span> — {errorText(t, e.code)}</li>
            ))}
            {p.errors_total > 50 && <li className="muted">{t("ops.moreErrors", { count: p.errors_total - 50 })}</li>}
          </ul>
        )}
      </div>
      <div className="job-actions">
        {!finished && job.backendId != null && p.phase === "queued" && (
          <button className="btn ghost" aria-label={t("ops.startNow")} title={t("ops.startNow")} onClick={() => controlJob(job.key, "start_now")}>
            <FastForward size={15} aria-hidden />
          </button>
        )}
        {!finished && job.backendId != null && job.kind !== "pack" && job.kind !== "unpack" && job.kind !== "test" && !p.ask && p.phase !== "queued" && (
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

function ConflictQuestion({ jobKey, ask, locale }: { jobKey: number; ask: NonNullable<JobView["progress"]["ask"]>; locale: string }) {
  const t = useT();
  const [all, setAll] = useState(false);
  const side = (path: string, size: number, mtime: number | null) => (
    <span className="conflict-side">
      <span className="job-error-path">{safeName(path)}</span>
      <span className="muted">{formatSize(size, "short", locale)} · {formatDate(mtime, "iso", locale)}</span>
    </span>
  );
  return (
    <div className="conflict" role="alertdialog" aria-label={t("ops.conflict.title")}>
      <strong>{t("ops.conflict.title")}</strong>
      <div className="conflict-sides">
        <span className="muted">{t("ops.conflict.new")}</span>{side(ask.src, ask.src_size, ask.src_mtime)}
        <span className="muted">{t("ops.conflict.existing")}</span>{side(ask.dst, ask.dst_size, ask.dst_mtime)}
      </div>
      <div className="conflict-actions">
        <button className="btn" autoFocus onClick={() => answerConflict(jobKey, "skip", all)}>{t("opt.skip")}</button>
        <button className="btn" onClick={() => answerConflict(jobKey, "overwrite", all)}>{t("opt.overwrite")}</button>
        <button className="btn" onClick={() => answerConflict(jobKey, "keep_both", all)}>{t("ops.conflict.keepBoth")}</button>
        <label><input type="checkbox" checked={all} onChange={(e) => setAll(e.target.checked)} /> {t("ops.conflict.all")}</label>
        <span className="tool-spacer" />
        <button className="btn" onClick={() => answerConflict(jobKey, "cancel", false)}>{t("common.cancel")}</button>
      </div>
    </div>
  );
}

function PendingRow({ job }: { job: import("../ipc").PendingJob }) {
  const t = useT();
  const settings = useSettings((s) => s.settings);
  return (
    <div className="job" data-state="cancelled">
      <Play size={16} aria-hidden className="job-icon" />
      <div className="job-main">
        <span className="job-title">{t(`ops.pending.${job.kind}`, { count: job.sources })}</span>
        <span className="muted job-stats">
          {safeName(job.first)}{job.dest ? ` → ${safeName(job.dest)}` : ""} · {t("ops.pending.done", { items: job.items_done, bytes: formatSize(job.bytes_done, "short", localeOf(settings)) })}
          {job.damaged ? ` · ${t("ops.pending.damaged")}` : ""}
        </span>
      </div>
      <div className="job-actions">
        <button className="btn" onClick={() => resumePending(job)}>{t("ops.resume")}</button>
        <button className="btn" onClick={() => discardPending(job)}>{t("ops.pending.discard")}</button>
      </div>
    </div>
  );
}

export function JobsPanel() {
  const jobs = useOps((s) => s.jobs);
  const pending = useOps((s) => s.pending);
  if (!jobs.length && !pending.length) return null;
  return (
    <section className="jobs" aria-live="polite">
      {pending.map((p) => <PendingRow key={p.journal} job={p} />)}
      {jobs.map((j) => <JobRow key={j.key} job={j} />)}
    </section>
  );
}
