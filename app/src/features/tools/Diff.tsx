import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef, useState } from "react";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { formatSize, safeName } from "../../format";
import { localeOf, useSettings, useT } from "../../store/settings";
import { toolsApi, type DiffOptions, type DiffResult, type DiffRow } from "./api";
import { JobProgress, useToolJob } from "./job";
import { closeTool, useTools } from "./store";

const ROW_H = 20;
/** Líneas iguales que se dejan alrededor de cada diferencia con «Solo diferencias». */
const CONTEXT = 3;

type Shown = { row: DiffRow; index: number } | { gap: number };

/** Filas a mostrar: todas o, con `onlyChanges`, las diferencias con su contexto y un hueco por tramo oculto. */
export function visibleRows(rows: DiffRow[], onlyChanges: boolean): Shown[] {
  if (!onlyChanges) return rows.map((row, index) => ({ row, index }));
  const keep = new Uint8Array(rows.length);
  rows.forEach((r, i) => {
    if (r.kind === "equal") return;
    for (let k = Math.max(0, i - CONTEXT); k <= Math.min(rows.length - 1, i + CONTEXT); k++) keep[k] = 1;
  });
  const out: Shown[] = [];
  let hidden = 0;
  rows.forEach((row, index) => {
    if (!keep[index]) return void hidden++;
    if (hidden) out.push({ gap: hidden });
    hidden = 0;
    out.push({ row, index });
  });
  if (hidden) out.push({ gap: hidden });
  return out;
}

/** Posiciones (en `shown`) donde empieza cada bloque de diferencias. */
export function hunkStarts(shown: Shown[]): number[] {
  const starts: number[] = [];
  let inside = false;
  shown.forEach((s, i) => {
    const changed = "row" in s && s.row.kind !== "equal";
    if (changed && !inside) starts.push(i);
    inside = changed;
  });
  return starts;
}

/** Como `safeName`, pero conserva el tabulador, que en una línea de texto es contenido normal. */
export function safeLine(text: string): string {
  return text.split("\t").map(safeName).join("\t");
}

/** Una línea con los tramos cambiados resaltados; cada trozo pasa por `safeName` para que los
 *  caracteres invisibles o de dirección bidi se vean en vez de reordenar el texto. */
function LineText({ text, spans }: { text: string; spans?: [number, number][] }) {
  if (!spans?.length) return <>{safeLine(text)}</>;
  const chars = Array.from(text);
  const parts: React.ReactNode[] = [];
  let at = 0;
  spans.forEach(([a, b], k) => {
    if (a > at) parts.push(safeLine(chars.slice(at, a).join("")));
    parts.push(<mark key={k} className="diff-hit">{safeLine(chars.slice(a, b).join(""))}</mark>);
    at = b;
  });
  if (at < chars.length) parts.push(safeLine(chars.slice(at).join("")));
  return <>{parts}</>;
}

/** «Comparar por contenido»: dos ficheros de texto lado a lado, o el primer byte distinto si alguno es binario. */
export function DiffDialog() {
  const t = useT();
  const open = useTools((s) => s.open === "diff");
  const pair = useTools((s) => s.ctx?.pair);
  const locale = useSettings((s) => localeOf(s.settings));
  const [options, setOptions] = useState<DiffOptions>({ ignore_case: false, ignore_space: false });
  const [onlyChanges, setOnlyChanges] = useState(false);
  const [result, setResult] = useState<DiffResult | null>(null);
  const [hunk, setHunk] = useState(-1);
  const job = useToolJob();
  const scroller = useRef<HTMLDivElement>(null);
  const close = () => {
    job.abandon();
    closeTool("diff");
  };
  const dialog = useDialog(open, close);

  const shown = useMemo(() => (result?.mode === "text" ? visibleRows(result.rows, onlyChanges) : []), [result, onlyChanges]);
  const starts = useMemo(() => hunkStarts(shown), [shown]);
  const virtualizer = useVirtualizer({ count: shown.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 20 });

  const run = (opts: DiffOptions) => {
    if (!pair) return;
    setResult(null);
    setHunk(-1);
    job.start(
      (on) => toolsApi.diff(pair.leftId, pair.leftIndex, pair.rightId, pair.rightIndex, opts, on),
      (done) => {
        if (done.kind !== "diff") return;
        setResult(done);
      },
    );
  };

  useEffect(() => {
    if (!open || !pair) return;
    setOnlyChanges(false);
    run(options);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, pair]);

  useEffect(() => {
    if (result?.mode === "text") scroller.current?.focus();
  }, [result]);

  if (!open || !pair) return <dialog {...dialog} className="dialog" />;

  const setOption = (key: keyof DiffOptions, value: boolean) => {
    const next = { ...options, [key]: value };
    setOptions(next);
    run(next);
  };
  const go = (delta: number) => {
    if (!starts.length) return;
    const next = hunk < 0 ? (delta > 0 ? 0 : starts.length - 1) : Math.min(starts.length - 1, Math.max(0, hunk + delta));
    setHunk(next);
    virtualizer.scrollToIndex(starts[next], { align: "center" });
  };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "F8" || (e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp"))) {
      e.preventDefault();
      go(e.shiftKey || e.key === "ArrowUp" ? -1 : 1);
    }
  };

  const text = result?.mode === "text" ? result : null;
  const summary = !result
    ? null
    : result.mode === "binary"
      ? result.first_difference == null
        ? t("tools.diff.binarySame", { size: formatSize(result.left_size, "short", locale) })
        : t("tools.diff.binaryDiff", {
            offset: result.first_difference.toLocaleString(locale),
            hex: result.first_difference.toString(16).toUpperCase(),
            count: result.differing_bytes.toLocaleString(locale),
            left: formatSize(result.left_size, "short", locale),
            right: formatSize(result.right_size, "short", locale),
          })
      : result.identical
        ? t("tools.diff.identical")
        : result.hunks === 0
          ? t("tools.diff.equivalent")
          : t("tools.diff.summary", { hunks: result.hunks, added: result.added, removed: result.removed, changed: result.changed });

  return (
    <dialog {...dialog} className="dialog tools-wide tools-diff" aria-labelledby="tools-diff-title" onKeyDown={onKey}>
      <h2 id="tools-diff-title">{t("tools.diff.title")}</h2>
      <div className="tools-diff-names">
        <span title={`${safeName(pair.leftDir)}`}>{safeName(pair.leftName)}{text && <small className="muted"> · {text.left.encoding} · {formatSize(text.left.size, "short", locale)}</small>}</span>
        <span title={`${safeName(pair.rightDir)}`}>{safeName(pair.rightName)}{text && <small className="muted"> · {text.right.encoding} · {formatSize(text.right.size, "short", locale)}</small>}</span>
      </div>
      <div className="tools-diff-bar">
        <label className="tools-check"><input type="checkbox" checked={options.ignore_case} disabled={job.busy} onChange={(e) => setOption("ignore_case", e.target.checked)} /> {t("tools.diff.ignoreCase")}</label>
        <label className="tools-check"><input type="checkbox" checked={options.ignore_space} disabled={job.busy} onChange={(e) => setOption("ignore_space", e.target.checked)} /> {t("tools.diff.ignoreSpace")}</label>
        <label className="tools-check"><input type="checkbox" checked={onlyChanges} disabled={!text} onChange={(e) => { setOnlyChanges(e.target.checked); setHunk(-1); }} /> {t("tools.diff.onlyChanges")}</label>
        <span className="tools-diff-spacer" />
        <button type="button" className="btn" disabled={!starts.length} onClick={() => go(-1)} title="Shift+F8">{t("tools.diff.prev")}</button>
        <button type="button" className="btn" disabled={!starts.length} onClick={() => go(1)} title="F8">{t("tools.diff.next")}</button>
        {starts.length > 0 && <span className="muted">{t("tools.diff.position", { n: hunk < 0 ? "–" : hunk + 1, total: starts.length })}</span>}
      </div>
      {job.busy && <JobProgress msg={job.msg} locale={locale} label={t("tools.diff.running")} />}
      {job.msg?.phase === "cancelled" && <p className="muted" role="status">{t("error.cancelled")}</p>}
      {job.error && <p className="field-error" role="alert">{errorText(t, job.error)}</p>}
      {summary && <p className={result && (result.mode === "text" ? result.hunks === 0 : result.first_difference == null) ? "tools-good" : "muted"} role="status">{summary}</p>}
      {text?.approximate && <p className="muted tools-hint">{t("tools.diff.approximate")}</p>}
      {text && text.left.cut_lines + text.right.cut_lines > 0 && <p className="muted tools-hint">{t("tools.diff.cut")}</p>}
      {text && (
        <div ref={scroller} className="tools-diff-list" tabIndex={0} role="table" aria-label={t("tools.diff.title")}>
          <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
            {virtualizer.getVirtualItems().map((v) => {
              const s = shown[v.index];
              const style = { transform: `translateY(${v.start}px)`, height: ROW_H };
              if ("gap" in s) {
                return <div key={v.key} className="tools-diff-row tools-diff-gap" style={style} role="row">{t("tools.diff.hidden", { count: s.gap })}</div>;
              }
              const { row } = s;
              const current = hunk >= 0 && starts[hunk] === v.index;
              return (
                <div key={v.key} className="tools-diff-row" data-kind={row.kind} data-current={current || undefined} style={style} role="row">
                  <span className="tools-diff-ln">{row.left != null ? row.left + 1 : ""}</span>
                  <span className="tools-diff-text" data-side="left">{row.left != null && <LineText text={text.left.lines[row.left]} spans={row.left_spans} />}</span>
                  <span className="tools-diff-ln">{row.right != null ? row.right + 1 : ""}</span>
                  <span className="tools-diff-text" data-side="right">{row.right != null && <LineText text={text.right.lines[row.right]} spans={row.right_spans} />}</span>
                </div>
              );
            })}
          </div>
        </div>
      )}
      <div className="dialog-actions">
        {job.busy && <button type="button" className="btn" onClick={job.cancel}>{t("tools.stop")}</button>}
        <button type="button" className="btn" onClick={close}>{t("common.close")}</button>
      </div>
    </dialog>
  );
}
