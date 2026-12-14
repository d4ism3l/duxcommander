import { useEffect, useRef } from "react";
import { AlertCircle, CheckCircle2, ChevronRight, Download, History, Trash2, Upload, X, XCircle } from "lucide-react";

import { formatDate, formatSize, safeName } from "../../format";
import { localeOf, useSettings, useT } from "../../store/settings";
import { MediaIcon } from "./Media";
import { promptExport, promptImport } from "./prompts";
import { activeJobs, jobTone, openHistory, openPanel, removeHistory, toggleHistory, useQueue } from "./store";

function dayLabel(ms: number | null, t: (k: string) => string, locale: string): string {
  if (ms == null) return "";
  const day = new Date(ms);
  const today = new Date();
  const start = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const diff = Math.round((start(today) - start(day)) / 86_400_000);
  if (diff === 0) return t("queue.history.today");
  if (diff === 1) return t("queue.history.yesterday");
  return formatDate(ms, "iso", locale).slice(0, 10);
}

function HistoryList() {
  const t = useT();
  const locale = localeOf(useSettings((s) => s.settings));
  const history = useQueue((s) => s.history);
  const panel = useQueue((s) => s.panel);
  const box = useRef<HTMLDivElement>(null);
  const size = (n: number) => formatSize(n, "short", locale);

  useEffect(() => {
    box.current?.querySelector<HTMLElement>(".q-history-row, button")?.focus();
    const close = (e: MouseEvent) => {
      if (!box.current?.parentElement?.contains(e.target as Node)) useQueue.setState({ historyOpen: false });
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, []);

  const copied = history.reduce((n, h) => n + h.job.bytes_done, 0);
  const withErrors = history.filter((h) => h.failed > 0 || h.job.errors_total > 0).length;
  const groups: { label: string; items: typeof history }[] = [];
  for (const h of history) {
    const label = dayLabel(h.job.finished_ms, t, locale);
    if (groups[groups.length - 1]?.label === label) groups[groups.length - 1].items.push(h);
    else groups.push({ label, items: [h] });
  }

  return (
    <div
      className="q-history"
      ref={box}
      role="dialog"
      aria-labelledby="q-history-title"
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          useQueue.setState({ historyOpen: false });
        }
      }}
    >
      <header className="q-history-head">
        <div>
          <h3 id="q-history-title">{t("queue.history")}</h3>
          <span className="muted">
            {history.length ? t("queue.history.stats", { count: history.length, size: size(copied) }) : t("queue.history.empty")}
            {withErrors > 0 && <> · <span className="q-err">{t("queue.history.withErrors", { count: withErrors })}</span></>}
          </span>
        </div>
        <button className="btn ghost" aria-label={t("common.close")} title={t("common.close")} onClick={() => useQueue.setState({ historyOpen: false })}><X size={15} aria-hidden /></button>
      </header>
      {history.length > 0 && (
        <div className="q-history-list">
          {groups.map((g) => (
            <section key={g.label} aria-label={g.label}>
              <h4>{g.label}</h4>
              <ul>
                {g.items.map((h) => {
                  const cancelled = h.job.state === "cancelled";
                  const bad = h.failed > 0 || h.job.errors_total > 0;
                  const tone = cancelled ? "wait" : bad ? "error" : "done";
                  const Icon = cancelled ? XCircle : bad ? AlertCircle : CheckCircle2;
                  return (
                    <li key={h.id}>
                      <button className="q-history-row" aria-current={panel?.history && panel.job === h.id ? "true" : undefined} onClick={() => openHistory(h.id)}>
                        <span className="q-history-icon" data-tone={tone}><Icon size={16} aria-hidden /></span>
                        <span className="q-history-main">
                          <span className="q-history-line">
                            <strong className="q-name-text">{safeName(h.job.label)}</strong>
                            <span className="q-history-time">{formatDate(h.job.finished_ms, "iso", locale).slice(11, 16)}</span>
                          </span>
                          <span className="q-history-dest" title={safeName(h.job.dest)}>{safeName(h.job.dest)}</span>
                          <span className="q-history-meta">
                            <span>{size(h.job.bytes_done)}</span>
                            <span>{t("queue.history.items", { done: Math.max(0, h.job.items_done - h.failed), total: h.job.items_total })}</span>
                            {cancelled && <span className="q-pill">{t("queue.state.cancelled")}</span>}
                            {h.failed > 0 && <span className="q-pill q-pill-err">{t("queue.history.failed", { count: h.failed })}</span>}
                          </span>
                        </span>
                        <ChevronRight size={16} className="q-history-go" aria-hidden />
                      </button>
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
        </div>
      )}
      {history.length > 0 && (
        <footer className="q-history-foot">
          <span className="muted">{t("queue.history.kept")}</span>
          <button className="btn q-history-clear" onClick={() => removeHistory(null)}><Trash2 size={14} aria-hidden /> {t("queue.history.clear")}</button>
        </footer>
      )}
    </div>
  );
}

/** Barra de la cola: un chip por trabajo activo (clic abre su ficha) y el historial de terminados. */
export function QueueDock() {
  const t = useT();
  const all = useQueue((s) => s.jobs);
  const jobs = activeJobs(all);

  const historyOpen = useQueue((s) => s.historyOpen);
  const open = useQueue((s) => (s.panel?.history ? null : s.panel?.job));
  const hasHistory = useQueue((s) => s.history.length > 0);
  if (!jobs.length && !hasHistory) return null;
  return (
    <nav className="q-dock" aria-label={t("queue.dock")}>
      <span className="q-dock-title">{t("queue.dock")}</span>
      <div className="q-chips">
        {jobs.map((job) => {
          const tone = jobTone(job);
          const percent = job.bytes_total > 0 ? Math.min(100, Math.floor((job.bytes_done / job.bytes_total) * 100)) : 0;
          const state = job.ask ? t("queue.state.ask") : job.paused ? t("queue.state.paused") : t(`queue.state.${job.state}`);
          return (
            <button
              key={job.id}
              className="q-chip"
              data-tone={tone}
              aria-pressed={open === job.id}
              title={`${safeName(job.dest)} · ${state} · ${job.items_done}/${job.items_total}`}
              onClick={() => openPanel(job.id)}
            >
              <span className="q-dot" data-tone={tone} aria-hidden />
              {job.media && job.media !== "unknown" && <MediaIcon kind={job.media} size={12} />}
              <span className="q-chip-label">{safeName(job.label)}</span>
              <span className="q-chip-bar" aria-hidden><span style={{ width: `${percent}%` }} /></span>
              <span className="q-chip-text">{tone === "pause" || job.ask ? state : `${percent} %`}</span>
            </button>
          );
        })}
        {!jobs.length && <span className="muted q-dock-idle">{t("queue.idle")}</span>}
      </div>
      <span className="tool-spacer" />
      <button className="btn ghost" title={t("cmd.dux.queue.import")} aria-label={t("cmd.dux.queue.import")} onClick={promptImport}><Upload size={15} aria-hidden /></button>
      {jobs.length > 0 && <button className="btn ghost" title={t("cmd.dux.queue.export")} aria-label={t("cmd.dux.queue.export")} onClick={() => promptExport(null)}><Download size={15} aria-hidden /></button>}
      <span className="q-history-anchor">
        <button className="btn ghost" aria-expanded={historyOpen} aria-haspopup="dialog" title={t("queue.history")} onClick={toggleHistory}>
          <History size={16} aria-hidden />
        </button>
        {historyOpen && <HistoryList />}
      </span>
    </nav>
  );
}
