import { useState } from "react";
import { AlertCircle, AlertTriangle, CheckCircle2 } from "lucide-react";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { formatSize, safeName } from "../../format";
import { localeOf, useSettings, useT } from "../../store/settings";
import type { ImportCheck } from "./api";
import { commitImport, discardImport, useQueue } from "./store";

function CheckIcon({ check }: { check: ImportCheck }) {
  if (check === "ok") return <CheckCircle2 size={15} className="q-icon q-ok" aria-hidden />;
  if (check === "changed") return <AlertTriangle size={15} className="q-icon q-warn" aria-hidden />;
  return <AlertCircle size={15} className="q-icon q-err" aria-hidden />;
}

/** Revisión de un `.duxqueue` (importado o recuperado) antes de ponerlo en la cola. */
export function ImportDialog() {
  const t = useT();
  const locale = localeOf(useSettings((s) => s.settings));
  const preview = useQueue((s) => s.importing);
  const [withChanged, setWithChanged] = useState(false);
  const dialog = useDialog(preview != null, discardImport);
  if (!preview) return <dialog {...dialog} className="dialog" />;
  const size = (n: number) => formatSize(n, "short", locale);
  const usable = preview.ok + (withChanged ? preview.changed : 0);
  return (
    <dialog {...dialog} className="dialog q-import" aria-labelledby="q-import-title">
      <h2 id="q-import-title">{t(preview.recovered ? "queue.import.recovered" : "queue.import.title")}</h2>
      {preview.recovered ? <p className="muted">{t("queue.import.recoveredHint")}</p> : <p className="muted q-route">{safeName(preview.path)}</p>}
      <p className="q-import-summary">{t("queue.import.summary", { ok: preview.ok, changed: preview.changed, bad: preview.bad, size: size(preview.bytes) })}</p>
      <div className="q-import-list">
        {preview.jobs.map((job, j) => (
          <section key={j} className="q-import-job">
            <header>
              <strong>{t("queue.import.dest")}: {safeName(job.dest)}</strong>
              {job.free != null && <span className="muted">{t("queue.import.needed", { needed: size(job.needed), free: size(job.free) })}</span>}
              {job.no_space && <span className="q-warning">{errorText(t, "no_space")}</span>}
            </header>
            {job.batches.map((b, i) => (
              <div key={i} className="q-import-batch">
                <div className="q-route muted">
                  {t(b.kind === "move" ? "queue.batch.move" : "queue.batch.copy", { n: i + 1 })} → {safeName(b.dest_dir)}
                  {b.dest_error && <span className="q-warning"> {errorText(t, b.dest_error)}</span>}
                </div>
                <ul>
                  {b.items.map((item, k) => (
                    <li key={k} data-check={b.dest_error ? "missing" : item.check}>
                      <CheckIcon check={b.dest_error ? "missing" : item.check} />
                      <span className="q-name-text" title={safeName(item.path)}>{safeName(item.path)}</span>
                      <span className="muted">{item.check === "ok" ? size(item.bytes) : t(`queue.import.check.${item.check}`)}</span>
                    </li>
                  ))}
                </ul>
              </div>
            ))}
          </section>
        ))}
      </div>
      {preview.changed > 0 && (
        <label className="q-import-opt"><input type="checkbox" checked={withChanged} onChange={(e) => setWithChanged(e.target.checked)} /> {t("queue.import.withChanged")}</label>
      )}
      {!usable && <p className="q-warning">{t("queue.import.nothing")}</p>}
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={discardImport}>{t("common.cancel")}</button>
        <button type="button" className="btn primary" disabled={!usable} onClick={() => void commitImport(withChanged)}>{t("queue.import.add")}</button>
      </div>
    </dialog>
  );
}
