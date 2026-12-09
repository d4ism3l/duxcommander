import { useEffect, useState } from "react";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { baseName, formatSize } from "../../format";
import { refresh } from "../../store/panels";
import { localeOf, useSettings, useT } from "../../store/settings";
import { toolsApi, type ToolResult } from "./api";
import { JobProgress, useToolJob } from "./job";
import { closeTool, useTools } from "./store";

const MIB = 1024 * 1024;
/** Tamaños habituales de trozo, en bytes. El de 4 GiB − 1 es el máximo de un fichero en FAT32. */
export const PART_SIZES: { key: string; bytes: number }[] = [
  { key: "floppy", bytes: 1_457_664 },
  { key: "mail", bytes: 25 * MIB },
  { key: "100", bytes: 100 * MIB },
  { key: "cd", bytes: 700 * MIB },
  { key: "1g", bytes: 1024 * MIB },
  { key: "fat32", bytes: 4096 * MIB - 1 },
  { key: "dvd", bytes: 4_700_000_000 },
];
const UNITS = { kb: 1024, mb: MIB, gb: 1024 * MIB } as const;
type Unit = keyof typeof UNITS;

/** Bytes del trozo elegido; `null` si el tamaño a medida no es un número positivo. */
export function partBytes(choice: string, custom: string, unit: Unit): number | null {
  const preset = PART_SIZES.find((p) => p.key === choice);
  if (preset) return preset.bytes;
  const value = Number(custom.replace(",", "."));
  const bytes = Math.floor(value * UNITS[unit]);
  return Number.isFinite(bytes) && bytes >= 1 && bytes <= Number.MAX_SAFE_INTEGER ? bytes : null;
}

export function SplitJoinDialog() {
  const t = useT();
  const kind = useTools((s) => (s.open === "split" || s.open === "join" ? s.open : null));
  const ctx = useTools((s) => s.ctx);
  const locale = useSettings((s) => localeOf(s.settings));
  const [choice, setChoice] = useState("100");
  const [custom, setCustom] = useState("10");
  const [unit, setUnit] = useState<Unit>("mb");
  const [overwrite, setOverwrite] = useState(false);
  const [result, setResult] = useState<ToolResult | null>(null);
  const job = useToolJob();
  const close = () => {
    job.abandon();
    closeTool("split", "join");
  };
  const dialog = useDialog(kind != null, close);

  useEffect(() => {
    if (!kind) return;
    setOverwrite(false);
    setResult(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kind]);

  if (!kind || !ctx) return <dialog {...dialog} className="dialog" />;
  const bytes = kind === "split" ? partBytes(choice, custom, unit) : 1;
  const destId = ctx.otherListingId;

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (job.busy || destId == null || bytes == null) return;
    setResult(null);
    job.start(
      (on) => (kind === "split" ? toolsApi.split(ctx.listingId, ctx.indices[0], destId, bytes, overwrite, on) : toolsApi.join(ctx.listingId, ctx.indices[0], destId, overwrite, on)),
      (done) => {
        setResult(done);
        void refresh("left");
        void refresh("right");
      },
    );
  };

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="tools-split-title">
      <form onSubmit={submit}>
        <h2 id="tools-split-title">{t(kind === "split" ? "tools.split.title" : "tools.join.title", { name: ctx.single })}</h2>
        {kind === "split" && (
          <>
            <label className="field">
              <span>{t("tools.split.size")}</span>
              <select autoFocus value={choice} disabled={job.busy} onChange={(e) => setChoice(e.target.value)}>
                {PART_SIZES.map((p) => <option key={p.key} value={p.key}>{t(`tools.split.size.${p.key}`)} — {formatSize(p.bytes, "short", locale)}</option>)}
                <option value="custom">{t("tools.split.custom")}</option>
              </select>
            </label>
            {choice === "custom" && (
              <div className="tools-inline">
                <label className="field">
                  <span>{t("tools.split.customSize")}</span>
                  <input inputMode="decimal" value={custom} disabled={job.busy} aria-invalid={bytes == null} onChange={(e) => setCustom(e.target.value)} />
                </label>
                <label className="field">
                  <span>{t("tools.split.unit")}</span>
                  <select value={unit} disabled={job.busy} onChange={(e) => setUnit(e.target.value as Unit)}>
                    <option value="kb">KiB</option>
                    <option value="mb">MiB</option>
                    <option value="gb">GiB</option>
                  </select>
                </label>
              </div>
            )}
            {bytes == null && <p className="field-error" role="alert">{errorText(t, "invalid_size")}</p>}
          </>
        )}
        <p className="muted tools-hint">{t(kind === "split" ? "tools.split.where" : "tools.join.where", { dir: ctx.otherPath })}</p>
        <label className="tools-check"><input type="checkbox" autoFocus={kind === "join"} checked={overwrite} disabled={job.busy} onChange={(e) => setOverwrite(e.target.checked)} /> {t("tools.overwrite")}</label>
        {job.busy && <JobProgress msg={job.msg} locale={locale} label={t(kind === "split" ? "tools.split.running" : "tools.join.running")} />}
        {job.msg?.phase === "cancelled" && <p className="muted" role="status">{t("error.cancelled")}</p>}
        {job.error && <p className="field-error" role="alert">{errorText(t, job.error)}</p>}
        {result?.kind === "split" && (
          <p className="tools-good" role="status">{t("tools.split.done", { parts: result.parts, size: formatSize(result.size, "short", locale), crc: result.crc32, file: baseName(result.crc_file) })}</p>
        )}
        {result?.kind === "join" && (
          <p className={result.verified ? "tools-good" : "field-error"} role="status">
            {t(result.verified ? "tools.join.done" : "tools.join.unverified", { name: baseName(result.path), parts: result.parts, size: formatSize(result.size, "short", locale), crc: result.crc32 })}
          </p>
        )}
        <div className="dialog-actions">
          {job.busy ? <button type="button" className="btn" onClick={job.cancel}>{t("tools.stop")}</button> : <button type="button" className="btn" onClick={close}>{t(result ? "common.close" : "common.cancel")}</button>}
          {!result && <button type="submit" className="btn primary" disabled={job.busy || destId == null || bytes == null}>{t(kind === "split" ? "tools.split.run" : "tools.join.run")}</button>}
        </div>
      </form>
    </dialog>
  );
}
