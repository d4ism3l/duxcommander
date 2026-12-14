import { useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { AlertCircle, ArrowDown, ArrowUp, CheckCircle2, ChevronsUp, Clock, Download, GripVertical, LoaderCircle, MinusCircle, Pause, Play, RotateCcw, SkipForward, Trash2, X, FastForward } from "lucide-react";

import { errorText } from "../../errors";
import { baseName, formatDate, formatDuration, formatSize, safeName } from "../../format";
import { localeOf, useSettings, useT } from "../../store/settings";
import type { QueueBatch, QueueItem, QueueJob } from "./api";
import { promptExport } from "./prompts";
import { answer, batchKey, batchRows, choose, closePanel, control, editBatch, editItems, jobTone, removeHistory, retryHistory, useQueue, type QueueFilter } from "./store";

type Row = { kind: "batch"; batch: QueueBatch; n: number } | { kind: "item"; batch: QueueBatch; item: QueueItem; visible: number[] };

const FILTERS: QueueFilter[] = ["all", "pending", "done", "error"];
const HEADER_H = 36;
const ITEM_H = 42;

function ItemIcon({ item }: { item: QueueItem }) {
  const t = useT();
  const label = t(`queue.item.${item.state}`);
  switch (item.state) {
    case "done":
      return <CheckCircle2 size={17} className="q-icon q-ok" role="img" aria-label={label} />;
    case "skipped":
      return <MinusCircle size={17} className="q-icon q-muted" role="img" aria-label={label} />;
    case "run":
      return <LoaderCircle size={17} className="q-icon q-run" role="img" aria-label={label} />;
    case "error":
    case "cancelled":
      return <AlertCircle size={17} className="q-icon q-err" role="img" aria-label={label} />;
    default:
      return <Clock size={17} className="q-icon q-muted" role="img" aria-label={label} />;
  }
}

function useSize() {
  const settings = useSettings((s) => s.settings);
  const locale = localeOf(settings);
  return (n: number) => formatSize(n, "short", locale);
}

function Ask({ job }: { job: QueueJob }) {
  const t = useT();
  const locale = localeOf(useSettings((s) => s.settings));
  const [all, setAll] = useState(false);
  const ask = job.ask;
  if (!ask) return null;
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
        <button className="btn" autoFocus onClick={() => answer(job.id, "skip", all)}>{t("opt.skip")}</button>
        <button className="btn" onClick={() => answer(job.id, "overwrite", all)}>{t("opt.overwrite")}</button>
        <button className="btn" onClick={() => answer(job.id, "keep_both", all)}>{t("ops.conflict.keepBoth")}</button>
        <label><input type="checkbox" checked={all} onChange={(e) => setAll(e.target.checked)} /> {t("ops.conflict.all")}</label>
        <span className="tool-spacer" />
        <button className="btn" onClick={() => answer(job.id, "cancel", false)}>{t("common.cancel")}</button>
      </div>
    </div>
  );
}

function BatchHeader({ job, batch, n }: { job: QueueJob; batch: QueueBatch; n: number }) {
  const t = useT();
  const size = useSize();
  const waiting = batch.state === "wait" || batch.state === "planning";
  const summary =
    batch.state === "planning" ? t("queue.batch.planning")
    : batch.state === "done" || batch.state === "cancelled" ? `${size(batch.bytes_total)} · ${t(`queue.batch.${batch.state}`)}`
    : batch.state === "run" ? `${size(batch.bytes_done)} / ${size(batch.bytes_total)}`
    : size(batch.bytes_total);
  return (
    <div className="q-batch" data-state={batch.state}>
      <span className="q-dot" data-tone={batch.state === "run" ? "run" : batch.state === "done" ? "done" : "wait"} aria-hidden />
      <strong>{t(batch.kind === "move" ? "queue.batch.move" : "queue.batch.copy", { n })}</strong>
      <span className="q-route" title={`${batch.source_dir} → ${batch.dest_dir}`}>{safeName(batch.source_dir)} → {safeName(batch.dest_dir)}</span>
      {batch.warning && <span className="q-warning">{errorText(t, batch.warning)}</span>}
      <span className="q-summary">{summary}</span>
      {waiting && (
        <span className="q-actions">
          <button className="btn ghost" aria-label={t("queue.batch.top")} title={t("queue.batch.top")} onClick={() => editBatch(job.id, batch.id, "top")}><ChevronsUp size={15} aria-hidden /></button>
          <button className="btn ghost" aria-label={t("queue.up")} title={t("queue.up")} onClick={() => editBatch(job.id, batch.id, "up")}><ArrowUp size={15} aria-hidden /></button>
          <button className="btn ghost" aria-label={t("queue.down")} title={t("queue.down")} onClick={() => editBatch(job.id, batch.id, "down")}><ArrowDown size={15} aria-hidden /></button>
          <button className="btn ghost" aria-label={t("queue.batch.remove")} title={t("queue.batch.remove")} onClick={() => editBatch(job.id, batch.id, "remove")}><Trash2 size={15} aria-hidden /></button>
        </span>
      )}
    </div>
  );
}

function ItemRow({ job, batch, item, visible, dragging, setDragging }: { job: QueueJob; batch: QueueBatch; item: QueueItem; visible: number[]; dragging: { batch: number; index: number; over: number | null } | null; setDragging: (d: { batch: number; index: number; over: number | null } | null) => void }) {
  const t = useT();
  const size = useSize();
  const key = batchKey(job.id, batch.id);
  const chosen = useQueue((s) => s.chosen[key]?.includes(item.index) ?? false);
  const chosenList = useQueue((s) => s.chosen[key]);
  const waiting = item.state === "wait";
  const percent = item.bytes > 0 ? Math.min(100, Math.floor((item.done / item.bytes) * 100)) : item.state === "done" ? 100 : 0;
  const note =
    item.state === "run" ? `${size(item.done)} / ${size(item.bytes)}`
    : item.state === "error" ? errorText(t, item.code ?? "failed")
    : item.files > 1 ? t("queue.item.files", { count: item.files })
    : t(`queue.item.${item.state}`);
  const targets = () => (chosen && chosenList?.length ? chosenList : [item.index]);
  return (
    <div
      className="q-item"
      data-state={item.state}
      data-chosen={chosen || undefined}
      data-drop={dragging && dragging.batch === batch.id && dragging.over === item.index && waiting && dragging.index !== item.index ? true : undefined}
      data-q-batch={batch.id}
      data-q-index={item.index}
      data-q-wait={waiting || undefined}
      onPointerDown={(e) => {
        if (!waiting || e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
        const x0 = e.clientX;
        const y0 = e.clientY;
        let moving = false;
        let over: number | null = null;
        const stop = () => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", stop);
          setDragging(null);
        };
        const onMove = (ev: PointerEvent) => {
          if (!moving && Math.abs(ev.clientX - x0) < 5 && Math.abs(ev.clientY - y0) < 5) return;
          if (!moving) {
            moving = true;
            if (!chosen) choose(job.id, batch.id, item.index, "only", visible);
          }
          const el = document.elementFromPoint(ev.clientX, ev.clientY)?.closest<HTMLElement>(".q-item[data-q-wait]");
          over = el && Number(el.dataset.qBatch) === batch.id ? Number(el.dataset.qIndex) : null;
          setDragging({ batch: batch.id, index: item.index, over });
        };
        const onUp = () => {
          stop();
          if (!moving || over == null) return;
          const moved = useQueue.getState().chosen[key] ?? [item.index];
          if (!moved.includes(over)) editItems(job.id, batch.id, moved, "before", over);
        };
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", stop);
      }}
    >
      <span className="q-grip" aria-hidden>{waiting && <GripVertical size={14} />}</span>
      <ItemIcon item={item} />
      <button
        className="q-name"
        disabled={!waiting}
        aria-pressed={waiting ? chosen : undefined}
        title={safeName(item.path)}
        onClick={(e) => choose(job.id, batch.id, item.index, e.shiftKey ? "range" : e.ctrlKey || e.metaKey ? "toggle" : "only", visible)}
      >
        <span className="q-name-text">{safeName(item.name)}</span>
        <span className="q-note">{note}</span>
      </button>
      <span className="bar q-bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} aria-label={safeName(item.name)}>
        <span className="bar-fill" style={{ width: `${percent}%` }} />
      </span>
      <span className="q-size">{size(item.bytes)}</span>
      <span className="q-actions">
        {waiting && (
          <>
            <button className="btn ghost" aria-label={t("queue.next")} title={t("queue.nextKey")} onClick={() => editItems(job.id, batch.id, targets(), "top")}><ChevronsUp size={15} aria-hidden /></button>
            <button className="btn ghost" aria-label={t("queue.up")} title={t("queue.upKey")} onClick={() => editItems(job.id, batch.id, targets(), "up")}><ArrowUp size={15} aria-hidden /></button>
            <button className="btn ghost" aria-label={t("queue.down")} title={t("queue.downKey")} onClick={() => editItems(job.id, batch.id, targets(), "down")}><ArrowDown size={15} aria-hidden /></button>
            <button className="btn ghost" aria-label={t("queue.remove")} title={t("queue.removeKey")} onClick={() => editItems(job.id, batch.id, targets(), "remove")}><X size={15} aria-hidden /></button>
          </>
        )}
      </span>
    </div>
  );
}

/** Ficha del trabajo de la cola: progreso total, lotes y cada elemento, con su orden editable. */
export function QueuePanel() {
  const t = useT();
  const size = useSize();
  const panel = useQueue((s) => s.panel);
  const viewing = useQueue((s) => (s.panel?.history ? s.viewing : null));
  const live = useQueue((s) => (s.panel?.history ? undefined : s.jobs.find((j) => j.id === s.panel?.job)));
  const liveItems = useQueue((s) => s.items);
  const livePending = useQueue((s) => s.pending);
  const summary = useQueue((s) => (s.panel?.history ? s.history.find((h) => h.id === s.panel?.job) : undefined));
  const job = viewing?.job ?? live;
  const items = viewing ? Object.fromEntries(viewing.items.map((b) => [batchKey(viewing.job.id, b.batch), b.items])) : liveItems;
  const pending = viewing ? {} : livePending;
  const chosen = useQueue((s) => s.chosen);
  const filter = useQueue((s) => s.filter);
  const speed = useQueue((s) => (job ? s.speed[job.id] ?? 0 : 0));
  const [dragging, setDragging] = useState<{ batch: number; index: number; over: number | null } | null>(null);
  const scroller = useRef<HTMLDivElement>(null);

  const rows: Row[] = [];
  if (job) {
    job.batches.forEach((batch, n) => {
      const key = batchKey(job.id, batch.id);
      const list = batchRows(items[key] ?? [], pending[key] ?? [], filter);
      if (!list.length && filter !== "all") return;
      rows.push({ kind: "batch", batch, n: n + 1 });
      const visible = list.filter((i) => i.state === "wait").map((i) => i.index);
      for (const item of list) rows.push({ kind: "item", batch, item, visible });
    });
  }
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: (i) => (rows[i]?.kind === "batch" ? HEADER_H : ITEM_H),
    overscan: 8,
  });

  if (panel?.history && !viewing) {
    return (
      <section className="panel q-panel" aria-busy="true">
        <p className="muted q-empty">{t("status.loading")}</p>
      </section>
    );
  }
  if (!panel || !job) return null;
  const historyId = panel.history ? panel.job : null;
  const finished = job.state === "done" || job.state === "cancelled";
  const tone = jobTone(job);
  const running = job.batches.find((b) => b.state === "run");
  const runItem = running ? (items[batchKey(job.id, running.id)] ?? []).find((i) => i?.state === "run") : undefined;
  const partial = runItem ? Math.min(runItem.done, runItem.bytes) : 0;
  const ratio = (n: number) => (job.bytes_total > 0 ? (n / job.bytes_total) * 100 : 0);
  const percent = job.bytes_total > 0 ? Math.min(100, Math.floor((job.bytes_done / job.bytes_total) * 100)) : finished ? 100 : 0;
  const elapsed = ((job.finished_ms ?? Date.now()) - job.started_ms) / 1000;
  const remaining = speed > 0 ? (job.bytes_total - job.bytes_done) / speed : NaN;
  const state =
    job.ask ? t("queue.state.ask")
    : job.paused && !finished ? t("queue.state.paused")
    : t(`queue.state.${job.state}`);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.stopPropagation();
      closePanel();
      return;
    }
    const target = Object.entries(chosen).find(([k, v]) => k.startsWith(`${job.id}:`) && v.length);
    if (!target) return;
    const [jobId, batchId] = target[0].split(":").map(Number);
    const action = e.key === "Delete" ? "remove" : !e.altKey ? null : e.key === "ArrowUp" ? "up" : e.key === "ArrowDown" ? "down" : e.key === "Home" ? "top" : e.key === "End" ? "bottom" : null;
    if (!action) return;
    e.preventDefault();
    e.stopPropagation();
    editItems(jobId, batchId, target[1], action);
  };

  return (
    <section className="panel q-panel" aria-label={t("queue.panel", { label: job.label })} onKeyDown={onKeyDown}>
      <header className="q-head">
        <span className="q-dot q-dot-big" data-tone={tone} aria-hidden />
        <div className="q-head-text">
          <h2>{t("queue.title", { label: safeName(job.label) })}</h2>
          <span className="q-dest">{safeName(job.dest)}</span>
          <span className="muted">{[job.device, job.free != null ? t("queue.free", { size: size(job.free) }) : ""].filter(Boolean).join(" · ")}</span>
        </div>
        <button className="btn ghost" aria-label={t("common.close")} title={t("common.close")} onClick={closePanel}><X size={16} aria-hidden /></button>
      </header>
      <div className="q-total">
        <div className="q-total-line">
          <strong>{state}</strong>
          <span className="muted">{t("queue.counts", { batches: job.batches.length, items: job.items_total })}</span>
          <span className="q-percent">{percent} %</span>
        </div>
        <div className="q-bar-total" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} aria-label={state}>
          <span className="q-seg-done" data-tone={tone} style={{ width: `${ratio(job.bytes_done - partial)}%` }} />
          <span className="q-seg-run" style={{ width: `${ratio(partial)}%` }} />
        </div>
        <dl className="q-stats">
          <div><dt>{t("queue.stat.copied")}</dt><dd>{size(job.bytes_done)} / {size(job.bytes_total)}</dd></div>
          <div><dt>{t("queue.stat.items")}</dt><dd>{job.items_done} / {job.items_total}</dd></div>
          <div><dt>{t("queue.stat.speed")}</dt><dd>{!finished && speed > 0 ? `${size(speed)}/s` : "—"}</dd></div>
          <div><dt>{finished ? t("queue.stat.elapsed") : t("queue.stat.remaining")}</dt><dd>{finished ? formatDuration(elapsed) : Number.isFinite(remaining) ? formatDuration(remaining) : "—"}</dd></div>
          <div><dt>{t("queue.stat.errors")}</dt><dd data-bad={job.errors_total > 0 || undefined}>{job.errors_total}</dd></div>
        </dl>
        {!finished && job.current && <div className="q-current muted" title={safeName(job.current)}>{safeName(baseName(job.current) || job.current)}</div>}
        <div className="q-buttons">
          {!finished && job.state === "queued" && <button className="btn" onClick={() => control(job.id, "start_now")}><FastForward size={15} aria-hidden /> {t("ops.startNow")}</button>}
          {!finished && <button className="btn" onClick={() => control(job.id, job.paused ? "resume" : "pause")}>{job.paused ? <Play size={15} aria-hidden /> : <Pause size={15} aria-hidden />} {t(job.paused ? "ops.resume" : "ops.pause")}</button>}
          {!finished && running && <button className="btn" onClick={() => control(job.id, "skip_batch")}><SkipForward size={15} aria-hidden /> {t("queue.skipBatch")}</button>}
          {!finished && <button className="btn" onClick={() => control(job.id, "cancel")}><X size={15} aria-hidden /> {t("queue.cancel")}</button>}
          {!finished && <button className="btn" onClick={() => promptExport(job.id)}><Download size={15} aria-hidden /> {t("queue.export")}</button>}
          {historyId != null && (summary?.failed ?? 0) > 0 && <button className="btn" onClick={() => void retryHistory(historyId)}><RotateCcw size={15} aria-hidden /> {t("queue.retry", { count: summary?.failed ?? 0 })}</button>}
          {historyId != null && <button className="btn" onClick={() => removeHistory(historyId)}><Trash2 size={15} aria-hidden /> {t("queue.dismiss")}</button>}
        </div>
        <Ask job={job} />
        {viewing?.truncated && <p className="muted q-note-line">{t("queue.truncated")}</p>}
      </div>
      <div className="q-filters" role="tablist" aria-label={t("queue.filter")}>
        {FILTERS.map((f) => (
          <button key={f} role="tab" aria-selected={filter === f} className="q-filter" onClick={() => useQueue.setState({ filter: f })}>{t(`queue.filter.${f}`)}</button>
        ))}
        <span className="tool-spacer" />
        {!finished && <span className="muted q-hint">{t("queue.hint")}</span>}
      </div>
      <div className="q-list" ref={scroller}>
        <div style={{ height: virtual.getTotalSize(), position: "relative" }}>
          {virtual.getVirtualItems().map((v) => {
            const row = rows[v.index];
            return (
              <div key={v.key} className="q-row" style={{ position: "absolute", top: 0, left: 0, right: 0, height: v.size, transform: `translateY(${v.start}px)` }}>
                {row.kind === "batch"
                  ? <BatchHeader job={job} batch={row.batch} n={row.n} />
                  : <ItemRow job={job} batch={row.batch} item={row.item} visible={row.visible} dragging={dragging} setDragging={setDragging} />}
              </div>
            );
          })}
        </div>
        {!rows.length && <p className="muted q-empty">{t("queue.filterEmpty")}</p>}
      </div>
    </section>
  );
}
