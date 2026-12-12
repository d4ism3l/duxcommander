import { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { CaseSensitive, ChevronDown, FilePenLine, ListFilter, Regex, Repeat1, Save, Trash2, Undo2, X } from "lucide-react";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { formatDate, formatSize, safeName } from "../../format";
import { getEntry, refresh } from "../../store/panels";
import { updateSettings, useSettings, useT } from "../../store/settings";
import { toast, useUi } from "../../store/ui";
import { toolsApi, type CaseMode, type RenamePreview, type RenameRules } from "./api";
import { CASES, changedSpan, initialRules, insertMarker, parseNameList, presetFromRules, rangeMarker, rulesFromPreset } from "./renameUi";
import { closeTool, useTools } from "./store";

const ROW_H = 26;

type MaskField = "name_template" | "ext_template";

interface Marker {
  code: string;
  label: string;
}

const int = (text: string, fallback: number, min: number, max: number): number => {
  const n = Number.parseInt(text, 10);
  return Number.isFinite(n) ? Math.max(min, Math.min(max, n)) : fallback;
};

/** Selector de rango: se pulsan el primer y el último carácter del nombre de ejemplo. */
function RangePicker({ sample, field, onPick, onClose }: { sample: string; field: "N" | "E"; onPick: (m: string) => void; onClose: () => void }) {
  const t = useT();
  const chars = [...sample];
  const [first, setFirst] = useState<number | null>(null);
  const [hover, setHover] = useState<number | null>(null);
  const lo = first != null && hover != null ? Math.min(first, hover) : first;
  const hi = first != null && hover != null ? Math.max(first, hover) : first;
  return (
    <div className="rn-range" role="dialog" aria-label={t("tools.rename.range.title")}>
      <div className="rn-range-head">
        <span>{first == null ? t("tools.rename.range.first") : t("tools.rename.range.last")}</span>
        <button type="button" className="btn ghost icon" aria-label={t("common.close")} onClick={onClose}><X size={14} aria-hidden /></button>
      </div>
      <div className="rn-range-chars">
        {chars.length === 0 && <span className="muted">{t("tools.rename.range.empty")}</span>}
        {chars.map((c, i) => (
          <button
            key={i}
            type="button"
            data-on={(lo != null && hi != null && i >= lo && i <= hi) || undefined}
            onMouseEnter={() => setHover(i)}
            onClick={() => {
              if (first == null) setFirst(i);
              else onPick(rangeMarker(field, first + 1, i + 1));
            }}
          >
            <span>{safeName(c)}</span>
            <small>{i + 1}</small>
          </button>
        ))}
      </div>
    </div>
  );
}

/** Caja de máscara con sus botones de marcadores (como la fila de botones de TC). */
function MaskBox({ field, label, value, markers, sample, rangeField, onChange }: {
  field: MaskField; label: string; value: string; markers: Marker[]; sample: string; rangeField: "N" | "E"; onChange: (v: string) => void;
}) {
  const t = useT();
  const input = useRef<HTMLInputElement>(null);
  const [picking, setPicking] = useState(false);
  const insert = (marker: string) => {
    const el = input.current;
    const r = insertMarker(value, el?.selectionStart ?? value.length, el?.selectionEnd ?? value.length, marker);
    onChange(r.text);
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(r.caret, r.caret);
    });
  };
  return (
    <section className={`rn-card rn-mask rn-area-${field === "name_template" ? "name" : "ext"}`}>
      <label className="rn-card-title" htmlFor={`rn-${field}`}>{label}</label>
      <input id={`rn-${field}`} ref={input} className="mono" value={value} spellCheck={false} autoComplete="off" autoFocus={field === "name_template"} onChange={(e) => onChange(e.target.value)} />
      <div className="rn-markers">
        {markers.map((m) => (
          <button key={m.code} type="button" className="rn-marker" title={m.label} onClick={() => insert(m.code)}>
            <code>{m.code}</code>
            <span>{m.label}</span>
          </button>
        ))}
        <button type="button" className="rn-marker" data-on={picking || undefined} title={t("tools.rename.range.title")} onClick={() => setPicking(!picking)}>
          <code>[{rangeField}#-#]</code>
          <span>{t("tools.rename.marker.range")}</span>
        </button>
      </div>
      {picking && <RangePicker sample={sample} field={rangeField} onPick={(m) => { insert(m); setPicking(false); }} onClose={() => setPicking(false)} />}
    </section>
  );
}

function NewName({ from, to }: { from: string; to: string }) {
  const { head, tail } = changedSpan(from, to);
  const chars = [...to];
  const mid = chars.slice(head, chars.length - tail).join("");
  if (from === to || !mid) return <>{safeName(to)}</>;
  return (
    <>
      {safeName(chars.slice(0, head).join(""))}
      <mark>{safeName(mid)}</mark>
      {safeName(chars.slice(chars.length - tail).join(""))}
    </>
  );
}

/**
 * Pares (ruta antigua, ruta nueva) de lo que se renombró: las filas `ok` de la vista previa,
 * en orden. Si el renombrado se quedó a medias (`renamed` menor) no se devuelve nada, porque no
 * se sabe cuáles se hicieron.
 */
export function renamedPairs(paths: string[], rows: { to: string; status: string }[], renamed: number): [string, string][] {
  const pairs: [string, string][] = [];
  rows.forEach((row, i) => {
    if (row.status !== "ok" || !paths[i]) return;
    const cut = Math.max(paths[i].lastIndexOf("/"), paths[i].lastIndexOf("\\"));
    pairs.push([paths[i], paths[i].slice(0, cut + 1) + row.to]);
  });
  return pairs.length === renamed ? pairs : [];
}

export function RenameDialog() {
  const t = useT();
  const open = useTools((s) => s.open === "rename");
  const ctx = useTools((s) => s.ctx);
  const presets = useSettings((s) => s.settings.rename_presets);
  const panelsCfg = useSettings((s) => s.settings.panels);
  const locale = useSettings((s) => s.settings.interface.language);
  const [rules, setRules] = useState<RenameRules>(initialRules);
  const [preview, setPreview] = useState<RenamePreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [canUndo, setCanUndo] = useState(false);
  const [onlyChanges, setOnlyChanges] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [editError, setEditError] = useState<string | null>(null);
  const [preset, setPreset] = useState("");
  const scroller = useRef<HTMLDivElement>(null);
  const seq = useRef(0);
  const dialog = useDialog(open, () => closeTool("rename"));

  const allRows = preview?.rows ?? [];
  const rows = useMemo(
    () => allRows.map((row, i) => ({ row, i })).filter(({ row }) => !onlyChanges || row.status !== "unchanged"),
    [allRows, onlyChanges],
  );
  const virtualizer = useVirtualizer({ count: rows.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 12 });

  useEffect(() => {
    if (!open) return;
    setRules(initialRules());
    setPreview(null);
    setError(null);
    setBusy(false);
    setEditing(null);
    setEditError(null);
    setOnlyChanges(false);
    setPreset("");
    toolsApi.renameCanUndo().then(setCanUndo).catch(() => setCanUndo(false));
    requestAnimationFrame(() => document.getElementById("rn-name_template")?.focus());
  }, [open]);

  useEffect(() => {
    if (!open || !ctx) return;
    const mine = ++seq.current;
    const timer = setTimeout(() => {
      (ctx.files ? toolsApi.renamePreviewPaths(ctx.files.map((f) => f.path), rules) : toolsApi.renamePreview(ctx.listingId, ctx.indices, rules))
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
  const ready = preview != null && preview.blocked === 0 && preview.ok > 0 && !error && !busy && editing == null;
  const manual = rules.manual_names.some((n) => n.trim());
  const sample = allRows[0]?.from ?? "";
  const dot = sample.lastIndexOf(".");
  const sampleName = dot > 0 ? sample.slice(0, dot) : sample;
  const sampleExt = dot > 0 ? sample.slice(dot + 1) : "";

  const nameMarkers: Marker[] = [
    { code: "[N]", label: t("tools.rename.marker.N") },
    { code: "[C]", label: t("tools.rename.marker.C") },
    { code: "[YMD]", label: t("tools.rename.marker.YMD") },
    { code: "[hms]", label: t("tools.rename.marker.hms") },
    { code: "[P]", label: t("tools.rename.marker.P") },
    { code: "[G]", label: t("tools.rename.marker.G") },
    { code: "[U]", label: t("tools.rename.marker.U") },
    { code: "[L]", label: t("tools.rename.marker.L") },
    { code: "[F]", label: t("tools.rename.marker.F") },
    { code: "[n]", label: t("tools.rename.marker.n") },
  ];
  const extMarkers: Marker[] = [
    { code: "[E]", label: t("tools.rename.marker.E") },
    { code: "[C]", label: t("tools.rename.marker.C") },
    { code: "[U]", label: t("tools.rename.marker.U") },
    { code: "[L]", label: t("tools.rename.marker.L") },
  ];

  const loadPreset = (name: string) => {
    setPreset(name);
    const p = presets.find((x) => x.name === name);
    if (p) setRules(rulesFromPreset(p));
  };
  const savePreset = () => {
    useUi.setState({
      prompt: {
        title: t("tools.rename.preset.saveTitle"),
        label: t("tools.rename.preset.name"),
        initial: preset,
        submit: async (value) => {
          const name = value.trim();
          if (!name) return "rename_preset_no_name";
          updateSettings((d) => {
            const next = presetFromRules(name, rules);
            const i = d.rename_presets.findIndex((x) => x.name.toLowerCase() === name.toLowerCase());
            if (i >= 0) d.rename_presets[i] = next;
            else d.rename_presets.push(next);
          });
          setPreset(name);
          toast(t("tools.rename.preset.saved", { name: safeName(name) }));
          return null;
        },
      },
    });
  };
  const deletePreset = () => {
    if (!preset) return;
    updateSettings((d) => {
      d.rename_presets = d.rename_presets.filter((x) => x.name !== preset);
    });
    setPreset("");
  };

  const startEditing = () => {
    setEditError(null);
    setEditing(allRows.map((r) => r.to).join("\n"));
  };
  const finishEditing = () => {
    if (editing == null) return;
    const parsed = parseNameList(editing, allRows.length);
    if ("error" in parsed) {
      setEditError(t("tools.rename.edit.lines", { got: parsed.got, want: allRows.length }));
      return;
    }
    set("manual_names", parsed.names.map((n, i) => (n === allRows[i].to && !rules.manual_names[i] ? "" : n)));
    setEditing(null);
  };

  const apply = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    setBusy(true);
    try {
      const files = ctx.files;
      const done = files ? await toolsApi.renameApplyPaths(files.map((f) => f.path), rules) : await toolsApi.renameApply(ctx.listingId, ctx.indices, rules);
      if (files) {
        ctx.onRenamed?.(renamedPairs(files.map((f) => f.path), allRows, done.renamed));
        await Promise.all([refresh("left"), refresh("right")]);
      } else await refresh(ctx.side);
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
      if (ctx.files) await Promise.all([refresh("left"), refresh("right")]);
      else await refresh(ctx.side);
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

  const toggle = (key: "regex" | "case_sensitive" | "only_first" | "include_ext", Icon: typeof Regex, label: string) => (
    <button type="button" className="rn-toggle" aria-pressed={rules[key]} data-on={rules[key] || undefined} title={label} onClick={() => set(key, !rules[key])}>
      <Icon size={15} aria-hidden />
      <span>{label}</span>
    </button>
  );

  return (
    <dialog {...dialog} className="dialog rn-dialog" aria-labelledby="tools-rename-title">
      <form onSubmit={apply}>
        <header className="rn-head">
          <h2 id="tools-rename-title">
            {t("tools.rename.heading")}
            <span className="rn-count">{t("tools.rename.items", { count: ctx.files?.length ?? ctx.indices.length })}</span>
          </h2>
          <div className="rn-presets">
            <label className="rn-select">
              <select value={preset} onChange={(e) => loadPreset(e.target.value)} aria-label={t("tools.rename.preset.label")}>
                <option value="">{presets.length ? t("tools.rename.preset.pick") : t("tools.rename.preset.none")}</option>
                {presets.map((p) => <option key={p.name} value={p.name}>{p.name}</option>)}
              </select>
              <ChevronDown size={14} aria-hidden />
            </label>
            <button type="button" className="btn ghost icon" title={t("tools.rename.preset.save")} aria-label={t("tools.rename.preset.save")} onClick={savePreset}><Save size={15} aria-hidden /></button>
            <button type="button" className="btn ghost icon" title={t("tools.rename.preset.delete")} aria-label={t("tools.rename.preset.delete")} disabled={!preset} onClick={deletePreset}><Trash2 size={15} aria-hidden /></button>
            <button type="button" className="btn ghost icon" title={t("tools.rename.reset")} aria-label={t("tools.rename.reset")} onClick={() => { setRules(initialRules()); setPreset(""); }}><Undo2 size={15} aria-hidden /></button>
            <button type="button" className="btn ghost icon" aria-label={t("common.close")} onClick={() => closeTool("rename")}><X size={16} aria-hidden /></button>
          </div>
        </header>

        <div className="rn-top">
          <MaskBox field="name_template" label={t("tools.rename.name")} value={rules.name_template} markers={nameMarkers} sample={sampleName} rangeField="N" onChange={(v) => set("name_template", v)} />
          <MaskBox field="ext_template" label={t("tools.rename.ext")} value={rules.ext_template} markers={extMarkers} sample={sampleExt} rangeField="E" onChange={(v) => set("ext_template", v)} />

          <section className="rn-card rn-search">
            <span className="rn-card-title">{t("tools.rename.searchReplace")}</span>
            <div className="rn-pair">
              <input className="mono" value={rules.search} spellCheck={false} autoComplete="off" placeholder={t("tools.rename.search")} aria-label={t("tools.rename.search")} onChange={(e) => set("search", e.target.value)} />
              <input className="mono" value={rules.replace} spellCheck={false} autoComplete="off" placeholder={t("tools.rename.replace")} aria-label={t("tools.rename.replace")} onChange={(e) => set("replace", e.target.value)} />
            </div>
            <div className="rn-toggles">
              {toggle("case_sensitive", CaseSensitive, t("tools.rename.caseSensitive"))}
              {toggle("regex", Regex, t("tools.rename.regex"))}
              {toggle("only_first", Repeat1, t("tools.rename.onlyFirst"))}
              {toggle("include_ext", FilePenLine, t("tools.rename.includeExt"))}
            </div>
            <small className="muted">{t(rules.regex ? "tools.rename.searchHint.regex" : "tools.rename.searchHint.plain")}</small>
          </section>

          <section className="rn-card rn-side">
            <div>
              <label className="rn-card-title" htmlFor="rn-case">{t("tools.rename.case")}</label>
              <select id="rn-case" value={rules.case} onChange={(e) => set("case", e.target.value as CaseMode)}>
                {CASES.map((c) => <option key={c} value={c}>{t(`tools.rename.case.${c}`)}</option>)}
              </select>
            </div>
            <div>
              <span className="rn-card-title">{t("tools.rename.counter")}</span>
              <div className="rn-counter">
                <label><span>{t("tools.rename.counterStart")}</span><input type="number" value={rules.counter_start} onChange={(e) => set("counter_start", int(e.target.value, 1, -1_000_000_000, 1_000_000_000))} /></label>
                <label><span>{t("tools.rename.counterStep")}</span><input type="number" value={rules.counter_step} onChange={(e) => set("counter_step", int(e.target.value, 1, -1_000_000, 1_000_000))} /></label>
                <label><span>{t("tools.rename.counterDigits")}</span><input type="number" min={1} max={20} value={rules.counter_digits} onChange={(e) => set("counter_digits", int(e.target.value, 1, 1, 20))} /></label>
              </div>
            </div>
          </section>
        </div>

        <div className="rn-bar">
          <span className="rn-bar-title">{t("tools.rename.preview")}</span>
          {manual && editing == null && (
            <span className="rn-badge">
              {t("tools.rename.edit.active")}
              <button type="button" className="btn ghost icon" title={t("tools.rename.edit.clear")} aria-label={t("tools.rename.edit.clear")} onClick={() => set("manual_names", [])}><X size={12} aria-hidden /></button>
            </span>
          )}
          <span className="rn-bar-gap" />
          <button type="button" className="rn-toggle" aria-pressed={onlyChanges} data-on={onlyChanges || undefined} disabled={editing != null} onClick={() => setOnlyChanges(!onlyChanges)}>
            <ListFilter size={15} aria-hidden />
            <span>{t("tools.rename.onlyChanges")}</span>
          </button>
          {editing == null ? (
            <button type="button" className="btn" disabled={!allRows.length} onClick={startEditing}><FilePenLine size={14} aria-hidden /> {t("tools.rename.edit.start")}</button>
          ) : (
            <>
              <button type="button" className="btn" onClick={() => setEditing(null)}>{t("common.cancel")}</button>
              <button type="button" className="btn primary" onClick={finishEditing}>{t("tools.rename.edit.done")}</button>
            </>
          )}
        </div>

        {error && <p className="field-error rn-error" role="alert">{errorText(t, error)}</p>}

        {editing != null ? (
          <div className="rn-editor">
            <textarea className="mono" value={editing} spellCheck={false} wrap="off" autoFocus aria-label={t("tools.rename.edit.start")} onChange={(e) => { setEditing(e.target.value); setEditError(null); }} />
            <p className={editError ? "field-error" : "muted"} role={editError ? "alert" : undefined}>{editError ?? t("tools.rename.edit.hint", { count: allRows.length })}</p>
          </div>
        ) : (
          <div className="rn-table" role="table" aria-label={t("tools.rename.preview")}>
            <div className="rn-row rn-row-head" role="row">
              <span role="columnheader">{t("tools.rename.col.old")}</span>
              <span role="columnheader">{t("tools.rename.col.new")}</span>
              <span role="columnheader" className="num">{t("col.size")}</span>
              <span role="columnheader">{t("col.date")}</span>
              <span role="columnheader">{t("tools.rename.col.status")}</span>
            </div>
            <div ref={scroller} className="rn-scroll" tabIndex={0}>
              <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
                {virtualizer.getVirtualItems().map((v) => {
                  const { row, i } = rows[v.index];
                  const entry = ctx.files ? ctx.files[i] : getEntry(ctx.listingId, ctx.indices[i]);
                  return (
                    <div key={v.key} role="row" className="rn-row" data-status={row.status} data-manual={rules.manual_names[i]?.trim() ? true : undefined} style={{ height: ROW_H, transform: `translateY(${v.start}px)` }}>
                      <span role="cell" title={safeName(ctx.files ? ctx.files[i].path : row.from)}>{safeName(row.from)}</span>
                      <span role="cell" className="rn-new" title={safeName(row.to)}><NewName from={row.from} to={row.to} /></span>
                      <span role="cell" className="num muted">{entry ? (entry.dir ? t("size.dir") : formatSize(entry.size, panelsCfg.size_format, locale)) : ""}</span>
                      <span role="cell" className="muted">{entry ? formatDate(entry.mtime, panelsCfg.date_format, locale) : ""}</span>
                      <span role="cell" className="rn-status">
                        <i aria-hidden />
                        {t(`tools.rename.status.${row.status}`)}
                        {row.reason ? ` · ${t(`tools.rename.reason.${row.reason}`)}` : ""}
                      </span>
                    </div>
                  );
                })}
              </div>
              {rows.length === 0 && preview && <p className="muted rn-empty">{t("tools.rename.nothingChanges")}</p>}
            </div>
          </div>
        )}

        <footer className="rn-foot">
          <span className="rn-summary" aria-live="polite">
            {preview && (
              <>
                <b className="ok">{preview.ok}</b> {t("tools.rename.sum.ok")}
                <span className="rn-dot">·</span>
                <b className={preview.blocked ? "bad" : ""}>{preview.blocked}</b> {t("tools.rename.sum.blocked")}
                <span className="rn-dot">·</span>
                <b>{preview.rows.length}</b> {t("tools.rename.sum.total")}
              </>
            )}
          </span>
          <button type="button" className="btn" disabled={!canUndo || busy} onClick={undo}><Undo2 size={14} aria-hidden /> {t("tools.rename.undo")}</button>
          <button type="button" className="btn" onClick={() => closeTool("rename")}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary" disabled={!ready}>{t("tools.rename.apply")}</button>
        </footer>
      </form>
    </dialog>
  );
}
