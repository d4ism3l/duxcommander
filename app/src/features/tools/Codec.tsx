import { useEffect, useState } from "react";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { baseName, formatSize, safeName } from "../../format";
import { refresh } from "../../store/panels";
import { localeOf, useSettings, useT } from "../../store/settings";
import { toolsApi, type Encoding, type ToolResult } from "./api";
import { JobProgress, useToolJob } from "./job";
import { closeTool, useTools } from "./store";

const ENCODINGS: Encoding[] = ["mime", "uue", "xxe"];

/** Codificar un fichero como texto (MIME, UUE, XXE) o decodificarlo, dejando el resultado en el otro panel. */
export function CodecDialog() {
  const t = useT();
  const kind = useTools((s) => (s.open === "encode" || s.open === "decode" ? s.open : null));
  const ctx = useTools((s) => s.ctx);
  const locale = useSettings((s) => localeOf(s.settings));
  const [encoding, setEncoding] = useState<Encoding>("mime");
  const [overwrite, setOverwrite] = useState(false);
  const [result, setResult] = useState<ToolResult | null>(null);
  const job = useToolJob();
  const close = () => {
    job.abandon();
    closeTool("encode", "decode");
  };
  const dialog = useDialog(kind != null, close);

  useEffect(() => {
    if (!kind) return;
    setOverwrite(false);
    setResult(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kind]);

  if (!kind || !ctx) return <dialog {...dialog} className="dialog" />;
  const destId = ctx.otherListingId;

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (job.busy || destId == null) return;
    setResult(null);
    job.start(
      (on) => (kind === "encode" ? toolsApi.encode(ctx.listingId, ctx.indices[0], destId, encoding, overwrite, on) : toolsApi.decode(ctx.listingId, ctx.indices[0], destId, overwrite, on)),
      (done) => {
        setResult(done);
        void refresh("left");
        void refresh("right");
      },
    );
  };

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="tools-codec-title">
      <form onSubmit={submit}>
        <h2 id="tools-codec-title">{t(kind === "encode" ? "tools.encode.title" : "tools.decode.title", { name: safeName(ctx.single) })}</h2>
        {kind === "encode" && (
          <label className="field">
            <span>{t("tools.encode.format")}</span>
            <select autoFocus value={encoding} disabled={job.busy} onChange={(e) => setEncoding(e.target.value as Encoding)}>
              {ENCODINGS.map((x) => <option key={x} value={x}>{t(`tools.encode.format.${x}`)}</option>)}
            </select>
          </label>
        )}
        {kind === "decode" && <p className="muted tools-hint">{t("tools.decode.formats")}</p>}
        <p className="muted tools-hint">{t(kind === "encode" ? "tools.encode.where" : "tools.decode.where", { dir: ctx.otherPath })}</p>
        <label className="tools-check"><input type="checkbox" autoFocus={kind === "decode"} checked={overwrite} disabled={job.busy} onChange={(e) => setOverwrite(e.target.checked)} /> {t("tools.overwrite")}</label>
        {job.busy && <JobProgress msg={job.msg} locale={locale} label={t(kind === "encode" ? "tools.encode.running" : "tools.decode.running")} />}
        {job.msg?.phase === "cancelled" && <p className="muted" role="status">{t("error.cancelled")}</p>}
        {job.error && <p className="field-error" role="alert">{errorText(t, job.error)}</p>}
        {result?.kind === "encode" && (
          <p className="tools-good" role="status">{t("tools.encode.done", { name: safeName(baseName(result.path)), size: formatSize(result.size, "short", locale) })}</p>
        )}
        {result?.kind === "decode" && (
          <div className="tools-good" role="status">
            <p>{t("tools.decode.done", { count: result.files.length, format: t(`tools.decode.format.${result.format}`), size: formatSize(result.bytes, "short", locale) })}</p>
            <ul className="tools-errors">
              {result.files.slice(0, 20).map((f) => <li key={f}>{safeName(baseName(f))}</li>)}
            </ul>
          </div>
        )}
        <div className="dialog-actions">
          {job.busy ? <button type="button" className="btn" onClick={job.cancel}>{t("tools.stop")}</button> : <button type="button" className="btn" onClick={close}>{t(result ? "common.close" : "common.cancel")}</button>}
          {!result && <button type="submit" className="btn primary" disabled={job.busy || destId == null}>{t(kind === "encode" ? "tools.encode.run" : "tools.decode.run")}</button>}
        </div>
      </form>
    </dialog>
  );
}
