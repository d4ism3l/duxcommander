import { useEffect, useRef, useState } from "react";

import { formatSize } from "../../format";
import { toolsApi, type ToolMsg, type ToolResult } from "./api";

/** Un trabajo de herramientas en curso: progreso, error final y cancelación. */
export function useToolJob() {
  const [msg, setMsg] = useState<ToolMsg | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const id = useRef<number | null>(null);
  const run = useRef(0);
  const wantCancel = useRef(false);

  const start = (launch: (on: (m: ToolMsg) => void) => Promise<number>, onDone?: (result: ToolResult) => void): void => {
    const mine = ++run.current;
    id.current = null;
    wantCancel.current = false;
    setMsg(null);
    setError(null);
    setBusy(true);
    launch((m) => {
      if (mine !== run.current) return;
      setMsg(m);
      if (m.phase === "running") return;
      id.current = null;
      setBusy(false);
      if (m.phase === "error") setError(m.error ?? "unknown");
      if (m.phase === "done" && m.result) onDone?.(m.result);
    })
      .then((jobId) => {
        if (mine !== run.current) return void toolsApi.cancel(jobId);
        id.current = jobId;
        if (wantCancel.current) void toolsApi.cancel(jobId);
      })
      .catch((e: unknown) => {
        if (mine !== run.current) return;
        setBusy(false);
        setError(String(e));
      });
  };

  const cancel = (): void => {
    wantCancel.current = true;
    if (id.current != null) void toolsApi.cancel(id.current);
  };

  /** Deja de escuchar el trabajo actual y lo cancela (al cerrar el diálogo). */
  const abandon = (): void => {
    cancel();
    run.current++;
    id.current = null;
    setBusy(false);
    setMsg(null);
    setError(null);
  };

  useEffect(() => () => {
    if (id.current != null) void toolsApi.cancel(id.current);
  }, []);

  return { msg, busy, error, start, cancel, abandon, setError };
}

interface BarProps {
  done: number;
  total: number;
  label: string;
}

export function ProgressBar({ done, total, label }: BarProps) {
  const percent = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
  return (
    <div className="bar" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={total > 0 ? percent : undefined}>
      <span className="bar-fill" style={{ width: `${total > 0 ? percent : 100}%`, opacity: total > 0 ? 1 : 0.35 }} />
    </div>
  );
}

/** Barra y cifras de un trabajo: por bytes si se conocen, si no por ficheros. */
export function JobProgress({ msg, locale, label }: { msg: Pick<ToolMsg, "files_done" | "files_total" | "bytes_done" | "bytes_total"> | null; locale: string; label: string }) {
  const byBytes = (msg?.bytes_total ?? 0) > 0;
  const done = byBytes ? (msg?.bytes_done ?? 0) : (msg?.files_done ?? 0);
  const total = byBytes ? (msg?.bytes_total ?? 0) : (msg?.files_total ?? 0);
  return (
    <div className="tools-progress">
      <ProgressBar done={done} total={total} label={label} />
      <span className="muted tools-progress-text" aria-live="polite">
        {label}
        {msg ? ` · ${msg.files_done}${msg.files_total ? ` / ${msg.files_total}` : ""}` : ""}
        {byBytes ? ` · ${formatSize(msg?.bytes_done ?? 0, "short", locale)} / ${formatSize(msg?.bytes_total ?? 0, "short", locale)}` : ""}
      </span>
    </div>
  );
}
