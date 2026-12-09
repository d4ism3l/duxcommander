import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { refresh } from "../../store/panels";
import { useT } from "../../store/settings";
import { toast } from "../../store/ui";
import { toolsApi, type CaseMode, type RenamePreview, type RenameRules } from "./api";
import { closeTool, useTools } from "./store";

const ROW_H = 24;
const CASES: CaseMode[] = ["unchanged", "lower", "upper", "first_of_each_word", "first_letter"];

const initialRules = (): RenameRules => ({
  name_template: "[N]", ext_template: "[E]", search: "", replace: "", regex: false, case_sensitive: false,
  counter_start: 1, counter_step: 1, counter_digits: 1, case: "unchanged", tz_offset_min: new Date().getTimezoneOffset(),
});

const int = (text: string, fallback: number, min: number, max: number): number => {
  const n = Number.parseInt(text, 10);
  return Number.isFinite(n) ? Math.max(min, Math.min(max, n)) : fallback;
};

export function RenameDialog() {
  const t = useT();
  const open = useTools((s) => s.open === "rename");
  const ctx = useTools((s) => s.ctx);
  const [rules, setRules] = useState<RenameRules>(initialRules);
  const [preview, setPreview] = useState<RenamePreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [canUndo, setCanUndo] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const seq = useRef(0);
  const dialog = useDialog(open, () => closeTool("rename"));
  const rows = preview?.rows ?? [];
  const virtualizer = useVirtualizer({ count: rows.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 12 });

  useEffect(() => {
    if (!open) return;
    setRules(initialRules());
    setPreview(null);
    setError(null);
    setBusy(false);
    toolsApi.renameCanUndo().then(setCanUndo).catch(() => setCanUndo(false));
  }, [open]);

  useEffect(() => {
    if (!open || !ctx) return;
    const mine = ++seq.current;
    const timer = setTimeout(() => {
      toolsApi
        .renamePreview(ctx.listingId, ctx.indices, rules)
        .then((p) => {
          if (mine !== seq.current) return;
          setPreview(p);
          setError(null);
        })
        .catch((e: unknown) => {
          if (mine !== seq.current) return;
          setPreview(null);
          setError(String(e));
        });
    }, 120);
    return () => clearTimeout(timer);
  }, [open, ctx, rules]);

  if (!open || !ctx) return <dialog {...dialog} className="dialog" />;
  const set = <K extends keyof RenameRules>(key: K, value: RenameRules[K]) => setRules((r) => ({ ...r, [key]: value }));
  const ready = preview != null && preview.blocked === 0 && preview.ok > 0 && !error && !busy;

  const apply = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    setBusy(true);
    try {
      const done = await toolsApi.renameApply(ctx.listingId, ctx.indices, rules);
      await refresh(ctx.side);
      if (done.error) {
        setCanUndo(done.can_undo);
        setError(done.error.code);
        setBusy(false);
        return;
      }
      toast(t("tools.rename.done", { count: done.renamed }));
      closeTool("rename");
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  };

  const undo = async () => {
    setBusy(true);
    try {
      const undone = await toolsApi.renameUndo();
      setCanUndo(undone.can_undo);
      await refresh(ctx.side);
      if (undone.error) setError(undone.error.code);
      else {
        toast(t("tools.rename.undone", { count: undone.undone }));
        closeTool("rename");
        return;
      }
    } catch (err) {
      setError(String(err));
    }
    setBusy(false);
  };

  return (
    <dialog {...dialog} className="dialog tools-wide" aria-labelledby="tools-rename-title">
      <form className="search-layout" onSubmit={apply}>
        <h2 id="tools-rename-title">{t("tools.rename.title", { count: ctx.indices.length })}</h2>
        <div className="tools-grid">
          <label className="field">
            <span>{t("tools.rename.name")}</span>
            <input autoFocus value={rules.name_template} spellCheck={false} autoComplete="off" onChange={(e) => set("name_template", e.target.value)} />
          </label>
          <label className="field">
            <span>{t("tools.rename.ext")}</span>
            <input value={rules.ext_template} spellCheck={false} autoComplete="off" onChange={(e) => set("ext_template", e.target.value)} />
          </label>
          <label className="field">
            <span>{t("tools.rename.search")}</span>
            <input value={rules.search} spellCheck={false} autoComplete="off" onChange={(e) => set("search", e.target.value)} />
          </label>
          <label className="field">
            <span>{t("tools.rename.replace")}</span>
            <input value={rules.replace} spellCheck={false} autoComplete="off" onChange={(e) => set("replace", e.target.value)} />
          </label>
        </div>
        <p className="muted tools-hint">{t("tools.rename.hint")}</p>
        <div className="search-options">
          <label><input type="checkbox" checked={rules.regex} onChange={(e) => set("regex", e.target.checked)} /> {t("tools.rename.regex")}</label>
          <label><input type="checkbox" checked={rules.case_sensitive} onChange={(e) => set("case_sensitive", e.target.checked)} /> {t("tools.rename.caseSensitive")}</label>
          <label>
            {t("tools.rename.counterStart")}{" "}
            <input className="tools-num" type="number" value={rules.counter_start} onChange={(e) => set("counter_start", int(e.target.value, 1, -1_000_000_000, 1_000_000_000))} />
          </label>
          <label>
            {t("tools.rename.counterStep")}{" "}
            <input className="tools-num" type="number" value={rules.counter_step} onChange={(e) => set("counter_step", int(e.target.value, 1, -1_000_000, 1_000_000))} />
          </label>
          <label>
            {t("tools.rename.counterDigits")}{" "}
            <input className="tools-num" type="number" min={1} max={20} value={rules.counter_digits} onChange={(e) => set("counter_digits", int(e.target.value, 1, 1, 20))} />
          </label>
          <label>
            {t("tools.rename.case")}{" "}
            <select value={rules.case} onChange={(e) => set("case", e.target.value as CaseMode)}>
              {CASES.map((c) => <option key={c} value={c}>{t(`tools.rename.case.${c}`)}</option>)}
            </select>
          </label>
        </div>
        {error && <p className="field-error" role="alert">{errorText(t, error)}</p>}
        <div ref={scroller} className="search-results" tabIndex={0} role="list" aria-label={t("tools.rename.preview")}>
          <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((item) => {
              const row = rows[item.index];
              return (
                <div key={item.key} role="listitem" className="tools-row tools-rename-row" data-status={row.status} style={{ height: ROW_H, transform: `translateY(${item.start}px)` }} title={`${row.from} → ${row.to}`}>
                  <span>{row.from}</span>
                  <span aria-hidden className="muted">→</span>
                  <span className="tools-new">{row.to}</span>
                  <span className="tools-status">
                    {t(`tools.rename.status.${row.status}`)}
                    {row.reason ? ` (${t(`tools.rename.reason.${row.reason}`)})` : ""}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
        <div className="search-foot">
          <span className="muted search-status" aria-live="polite">
            {preview ? t("tools.rename.summary", { ok: preview.ok, blocked: preview.blocked, total: preview.rows.length }) : ""}
          </span>
          <button type="button" className="btn" disabled={!canUndo || busy} onClick={undo}>{t("tools.rename.undo")}</button>
          <button type="button" className="btn" onClick={() => closeTool("rename")}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary" disabled={!ready}>{t("tools.rename.apply")}</button>
        </div>
      </form>
    </dialog>
  );
}
