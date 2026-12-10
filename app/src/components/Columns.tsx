import { ArrowDown, ArrowUp, Check, Plus, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { pathMatches, resolveColumns } from "../columns";
import { safeName } from "../format";
import { COLUMN_FIELDS, type ColumnField, type ColumnSet, type ViewModeRule } from "../ipc";
import { openColumnSets, useColumnsUi } from "../store/columnsUi";
import { setColumnSet, type Side, type Tab } from "../store/panels";
import { updateSettings, useSettings, useT } from "../store/settings";
import { useDialog } from "./Chrome";

/** Menú del encabezado de columnas: juego de la pestaña y acceso al editor. */
export function ColumnMenu({ side, tab, at, onClose }: { side: Side; tab: Tab; at: { x: number; y: number }; onClose: () => void }) {
  const t = useT();
  const ref = useRef<HTMLDivElement>(null);
  const settings = useSettings((s) => s.settings);
  const resolved = resolveColumns(settings, tab.path, tab.columnSet);

  useEffect(() => {
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent ? e.key === "Escape" : !ref.current?.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", close, true);
    window.addEventListener("keydown", close, true);
    window.addEventListener("blur", close);
    ref.current?.querySelector<HTMLElement>("button")?.focus();
    return () => {
      window.removeEventListener("mousedown", close, true);
      window.removeEventListener("keydown", close, true);
      window.removeEventListener("blur", close);
    };
  }, [onClose]);

  const pick = (choice: string | null) => {
    setColumnSet(side, tab.key, choice);
    onClose();
  };
  const item = (key: string, label: string, on: boolean, run: () => void) => (
    <button key={key} role="menuitemradio" aria-checked={on} className="menu-item quick-item" onClick={run}>
      <span className="quick-check">{on && <Check size={13} aria-hidden />}</span>
      <span className="quick-label">{label}</span>
    </button>
  );
  const autoLabel = resolved.auto && resolved.set ? t("cols.autoWith", { name: safeName(resolved.set) }) : t("cols.auto");

  return (
    <div
      ref={ref}
      className="menu-popup context-menu quick-menu"
      role="menu"
      aria-label={t("cols.menu")}
      style={{ left: Math.max(4, Math.min(at.x, window.innerWidth - 300)), top: Math.max(4, Math.min(at.y, window.innerHeight - 320)) }}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
        e.preventDefault();
        const items = [...(ref.current?.querySelectorAll<HTMLElement>("button:not(:disabled)") ?? [])];
        const i = items.indexOf(document.activeElement as HTMLElement);
        items[(i + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
      }}
    >
      <div className="menu-heading">{t("cols.menu")}</div>
      {item("auto", autoLabel, tab.columnSet == null, () => pick(null))}
      {item("default", t("cols.default"), tab.columnSet === "", () => pick(""))}
      {settings.column_sets.map((c) => item(`set-${c.name}`, safeName(c.name), tab.columnSet === c.name, () => pick(c.name)))}
      <div className="menu-sep" role="separator" />
      <button
        role="menuitem"
        className="menu-item quick-item"
        onClick={() => {
          onClose();
          openColumnSets();
        }}
      >
        <span className="quick-check" />
        <span className="quick-label">{t("cols.edit")}</span>
      </button>
    </div>
  );
}

/** Problemas que impiden guardar los juegos y modos de vista, como claves de texto. */
export function columnProblems(sets: ColumnSet[], modes: ViewModeRule[]): string[] {
  const out: string[] = [];
  const names = sets.map((c) => c.name.trim().toLowerCase());
  if (names.some((n) => !n)) out.push("cols.err.noName");
  if (new Set(names).size !== names.length) out.push("cols.err.dupName");
  if (modes.some((m) => !m.mask.trim())) out.push("cols.err.noMask");
  if (modes.some((m) => !sets.some((c) => c.name === m.set))) out.push("cols.err.noSet");
  return out;
}

/** Editor de juegos de columnas y de modos de vista (juego que se aplica solo según la ruta). */
export function ColumnSetsDialog() {
  const t = useT();
  const { editing, path } = useColumnsUi();
  const settings = useSettings((s) => s.settings);
  const [sets, setSets] = useState<ColumnSet[]>([]);
  const [modes, setModes] = useState<ViewModeRule[]>([]);
  const [current, setCurrent] = useState(0);
  const close = () => useColumnsUi.setState({ editing: false });
  const dialog = useDialog(editing, close);

  useEffect(() => {
    if (!editing) return;
    setSets(structuredClone(settings.column_sets));
    setModes(structuredClone(settings.view_modes));
    setCurrent(0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editing]);

  if (!editing) return <dialog {...dialog} className="dialog" />;
  const set = sets[current];
  const problems = columnProblems(sets, modes);

  const patchSet = (patch: Partial<ColumnSet>) => {
    if (!set) return;
    if (patch.name != null && patch.name !== set.name) {
      const [from, to] = [set.name, patch.name];
      setModes(modes.map((m) => (m.set === from ? { ...m, set: to } : m)));
    }
    setSets(sets.map((c, i) => (i === current ? { ...c, ...patch } : c)));
  };
  const addSet = () => {
    let n = sets.length + 1;
    while (sets.some((c) => c.name === t("cols.newName", { n }))) n++;
    setSets([...sets, { name: t("cols.newName", { n }), columns: ["size", "date", "comment"] }]);
    setCurrent(sets.length);
  };
  const removeSet = () => {
    if (!set) return;
    setModes(modes.filter((m) => m.set !== set.name));
    setSets(sets.filter((_, i) => i !== current));
    setCurrent(Math.max(0, current - 1));
  };
  const move = (i: number, delta: number) => {
    if (!set) return;
    const cols = [...set.columns];
    const j = i + delta;
    if (j < 0 || j >= cols.length) return;
    [cols[i], cols[j]] = [cols[j], cols[i]];
    patchSet({ columns: cols });
  };
  const missing = set ? COLUMN_FIELDS.filter((f) => !set.columns.includes(f)) : [];
  const save = (e: React.FormEvent) => {
    e.preventDefault();
    if (problems.length) return;
    updateSettings((d) => {
      d.column_sets = sets.map((c) => ({ name: c.name.trim(), columns: c.columns }));
      d.view_modes = modes.map((m) => ({ mask: m.mask.trim(), set: m.set.trim() }));
    });
    close();
  };
  const matching = modes.findIndex((m) => m.mask.trim() && pathMatches(m.mask, path));

  return (
    <dialog {...dialog} className="dialog columns-dialog" aria-labelledby="cols-title">
      <form onSubmit={save}>
        <h2 id="cols-title">{t("cols.title")}</h2>
        <div className="columns-grid">
          <div className="columns-sets">
            <div className="columns-list" role="listbox" aria-label={t("cols.sets")}>
              {sets.length === 0 && <p className="muted">{t("cols.none")}</p>}
              {sets.map((c, i) => (
                <button key={i} type="button" role="option" aria-selected={i === current} className="columns-item" data-on={i === current || undefined} onClick={() => setCurrent(i)}>
                  {safeName(c.name) || "—"}
                </button>
              ))}
            </div>
            <div className="columns-actions">
              <button type="button" className="btn" onClick={addSet}><Plus size={14} aria-hidden /> {t("cols.add")}</button>
              <button type="button" className="btn" disabled={!set} onClick={removeSet}>{t("cols.remove")}</button>
            </div>
          </div>
          {set ? (
            <div className="columns-edit">
              <label className="field">
                <span>{t("cols.name")}</span>
                <input value={set.name} maxLength={60} onChange={(e) => patchSet({ name: e.target.value })} />
              </label>
              <p className="muted tools-hint">{t("cols.nameFirst")}</p>
              <ol className="columns-fields">
                {set.columns.map((f, i) => (
                  <li key={f}>
                    <span>{t(`col.${f}`)}</span>
                    <button type="button" className="btn ghost" disabled={i === 0} aria-label={t("cols.up")} title={t("cols.up")} onClick={() => move(i, -1)}><ArrowUp size={14} aria-hidden /></button>
                    <button type="button" className="btn ghost" disabled={i === set.columns.length - 1} aria-label={t("cols.down")} title={t("cols.down")} onClick={() => move(i, 1)}><ArrowDown size={14} aria-hidden /></button>
                    <button type="button" className="btn ghost" aria-label={t("cols.drop")} title={t("cols.drop")} onClick={() => patchSet({ columns: set.columns.filter((x) => x !== f) })}><X size={14} aria-hidden /></button>
                  </li>
                ))}
              </ol>
              {missing.length > 0 && (
                <label className="field">
                  <span>{t("cols.addColumn")}</span>
                  <select value="" onChange={(e) => e.target.value && patchSet({ columns: [...set.columns, e.target.value as ColumnField] })}>
                    <option value="">—</option>
                    {missing.map((f) => <option key={f} value={f}>{t(`col.${f}`)}</option>)}
                  </select>
                </label>
              )}
            </div>
          ) : (
            <p className="muted">{t("cols.pick")}</p>
          )}
        </div>
        <h3 className="columns-sub">{t("cols.modes")}</h3>
        <p className="muted tools-hint">{t("cols.modesHint")}</p>
        <div className="columns-modes">
          {modes.map((m, i) => (
            <div key={i} className="columns-mode" data-hit={i === matching || undefined}>
              <input aria-label={t("cols.mask")} placeholder="/home/*/Fotos/**" value={m.mask} onChange={(e) => setModes(modes.map((x, k) => (k === i ? { ...x, mask: e.target.value } : x)))} />
              <select aria-label={t("cols.set")} value={m.set} onChange={(e) => setModes(modes.map((x, k) => (k === i ? { ...x, set: e.target.value } : x)))}>
                <option value="">—</option>
                {sets.map((c, k) => <option key={k} value={c.name}>{safeName(c.name)}</option>)}
              </select>
              <button type="button" className="btn ghost" aria-label={t("cols.dropMode")} title={t("cols.dropMode")} onClick={() => setModes(modes.filter((_, k) => k !== i))}><X size={14} aria-hidden /></button>
            </div>
          ))}
          <button type="button" className="btn" disabled={!sets.length} onClick={() => setModes([...modes, { mask: path ? `${path.replace(/\/+$/, "")}/**` : "", set: set?.name ?? sets[0]?.name ?? "" }])}>
            <Plus size={14} aria-hidden /> {t("cols.addMode")}
          </button>
          {matching >= 0 && <p className="muted tools-hint">{t("cols.matchesHere", { n: matching + 1 })}</p>}
        </div>
        {problems.map((p) => <p key={p} className="field-error" role="alert">{t(p)}</p>)}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary" disabled={problems.length > 0}>{t("cols.save")}</button>
        </div>
      </form>
    </dialog>
  );
}
