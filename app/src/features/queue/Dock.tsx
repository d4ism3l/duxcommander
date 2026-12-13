import { Download, Upload, X } from "lucide-react";

import { safeName } from "../../format";
import { useT } from "../../store/settings";
import { promptExport, promptImport } from "./prompts";
import { dismiss, jobTone, openPanel, useQueue } from "./store";

/** Barra con un chip por trabajo de la cola: estado por color, progreso y clic para abrir su ficha. */
export function QueueDock() {
  const t = useT();
  const jobs = useQueue((s) => s.jobs);
  const open = useQueue((s) => s.panel?.job);
  if (!jobs.length) return null;
  const finished = jobs.some((j) => j.state === "done" || j.state === "cancelled");
  return (
    <nav className="q-dock" aria-label={t("queue.dock")}>
      <span className="q-dock-title">{t("queue.dock")}</span>
      <div className="q-chips">
        {jobs.map((job) => {
          const tone = jobTone(job);
          const percent = job.bytes_total > 0 ? Math.min(100, Math.floor((job.bytes_done / job.bytes_total) * 100)) : job.state === "done" ? 100 : 0;
          const state = job.ask ? t("queue.state.ask") : job.paused && job.state !== "done" && job.state !== "cancelled" ? t("queue.state.paused") : t(`queue.state.${job.state}`);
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
              <span className="q-chip-label">{safeName(job.label)}</span>
              <span className="q-chip-bar" aria-hidden><span style={{ width: `${percent}%` }} /></span>
              <span className="q-chip-text">{tone === "pause" || tone === "error" || job.ask ? state : `${percent} %`}</span>
            </button>
          );
        })}
      </div>
      <span className="tool-spacer" />
      <button className="btn ghost" title={t("cmd.dux.queue.import")} aria-label={t("cmd.dux.queue.import")} onClick={promptImport}><Upload size={15} aria-hidden /></button>
      <button className="btn ghost" title={t("cmd.dux.queue.export")} aria-label={t("cmd.dux.queue.export")} onClick={() => promptExport(null)}><Download size={15} aria-hidden /></button>
      {finished && <button className="btn ghost" title={t("cmd.dux.queue.clear")} aria-label={t("cmd.dux.queue.clear")} onClick={() => dismiss(null)}><X size={15} aria-hidden /></button>}
    </nav>
  );
}
