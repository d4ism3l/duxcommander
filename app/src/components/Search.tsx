import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Copy, FilterX, Replace, Save, Search as SearchIcon, Square, Trash2 } from "lucide-react";

import { errorText } from "../errors";
import { baseName, formatDate, formatSize, safeName } from "../format";
import { api, type AgeUnit, type SizeUnit, type DupBatch, type DupGroup, type SavedSearch, type SearchBatch, type SearchMatch, type SearchQuery } from "../ipc";
import { activeTab, navigate, usePanels } from "../store/panels";
import { localeOf, updateSettings, useSettings, useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";
import { openRenameFiles, type RenameFile } from "../features/tools/store";

type Stats = Omit<SearchBatch, "matches">;
type DupStats = Omit<DupBatch, "groups">;

/** Fila de resultados de duplicados: cabecera de grupo o uno de sus ficheros. */
export type DupRow = { kind: "group"; group: number; size: number; count: number } | { kind: "file"; group: number; size: number; path: string };

/** Campos del formulario que se guardan con una búsqueda. */
export type SearchForm = Omit<SavedSearch, "name">;

const ROW_H = 26;

export const EMPTY_FORM: SearchForm = {
  root: "", mask: "", mask_regex: false, text: "", text_regex: false, text_case: false, whole_word: false,
  invert: false, depth: null, hidden: false, kind: "both", dupes: false, min_size: null, max_size: null, size_unit: "KB",
  date_mode: "any", newer_amount: null, newer_unit: "days", date_from: "", date_to: "", readonly: "any", only_hidden: false, archives: false,
};

const AGE_UNITS: AgeUnit[] = ["minutes", "hours", "days", "weeks", "months", "years"];

/** Milisegundos del comienzo (o del final, con `end`) del día local `AAAA-MM-DD`; `null` si está vacía o no es válida. */
export function dayMs(date: string, end = false): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (!m) return null;
  const day = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + (end ? 1 : 0));
  return Number.isNaN(day.getTime()) ? null : day.getTime() - (end ? 1 : 0);
}

/** Cuántos filtros de «Más filtros» están puestos. */
export function activeFilters(f: SearchForm): number {
  return [
    f.min_size != null || f.max_size != null,
    f.date_mode === "newer" ? !!f.newer_amount : f.date_mode === "between" && !!(f.date_from || f.date_to),
    f.readonly !== "any",
    f.only_hidden,
  ].filter(Boolean).length;
}

const SIZE_UNITS: SizeUnit[] = ["KB", "MB", "GB", "TB"];

/** Bytes de `n` en la unidad dada (KB = 1024 B); `null` si está vacío. */
export function toBytes(n: number | null, unit: SizeUnit): number | null {
  return n == null ? null : Math.round(n * 1024 ** (SIZE_UNITS.indexOf(unit) + 1));
}

/** Error de rango del formulario antes de lanzar la búsqueda, o `null`. */
export function rangeError(f: SearchForm): string | null {
  if (f.dupes) return null;
  if (f.min_size != null && f.max_size != null && f.min_size > f.max_size) return "search_size_range";
  const from = dayMs(f.date_from);
  const to = dayMs(f.date_to, true);
  if (f.date_mode === "between" && from != null && to != null && from > to) return "search_date_range";
  return null;
}

/** Consulta de búsqueda normal a partir del formulario (tamaños en KB → bytes, fechas locales → ms). */
export function buildSearchQuery(f: SearchForm, root: string, useIndex = false): SearchQuery {
  const between = f.date_mode === "between";
  const newer = f.date_mode === "newer" && f.newer_amount ? f.newer_amount : null;
  return {
    root, name: f.mask.trim(), name_regex: f.mask_regex, case_sensitive: false,
    max_depth: f.depth, include_hidden: f.hidden || f.only_hidden, kind: f.text ? "files" : f.kind,
    min_size: toBytes(f.min_size, f.size_unit), max_size: toBytes(f.max_size, f.size_unit),
    modified_from_ms: between ? dayMs(f.date_from) : null, modified_to_ms: between ? dayMs(f.date_to, true) : null,
    text: f.text, text_regex: f.text_regex, text_case_sensitive: f.text_case, whole_word: f.whole_word, text_invert: f.invert,
    newer_amount: newer, newer_unit: f.newer_unit,
    attr_hidden: f.only_hidden ? true : null, attr_readonly: f.readonly === "any" ? null : f.readonly === "yes",
    archives: f.archives && !f.text,
    use_index: useIndex && !f.text && !f.archives,
  };
}

function parentOf(path: string): string {
  const i = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  if (i <= 0) return path.slice(0, 1) || "/";
  const parent = path.slice(0, i);
  return /^[A-Za-z]:$/.test(parent) ? `${parent}\\` : parent;
}

/** Ficheros de la lista de resultados que se pueden renombrar (las carpetas no). */
export function renamableFiles(results: SearchMatch[], groups: DupGroup[] | null): RenameFile[] {
  if (groups) return groups.flatMap((g) => g.files.map((path) => ({ path, dir: false, size: g.size, mtime: null })));
  return results.filter((m) => !m.dir).map((m) => ({ path: m.path, dir: false, size: m.size, mtime: m.mtime }));
}

/** Aplana los grupos de duplicados en filas: una cabecera por grupo seguida de sus ficheros. */
export function flattenGroups(groups: DupGroup[]): DupRow[] {
  const rows: DupRow[] = [];
  groups.forEach((g, group) => {
    rows.push({ kind: "group", group, size: g.size, count: g.files.length });
    for (const path of g.files) rows.push({ kind: "file", group, size: g.size, path });
  });
  return rows;
}

/** Bytes que se liberarían dejando una sola copia de cada grupo. */
export function wastedBytes(groups: DupGroup[]): number {
  return groups.reduce((n, g) => n + g.size * Math.max(0, g.files.length - 1), 0);
}

export function SearchDialog() {
  const t = useT();
  const open = useUi((s) => s.searchOpen);
  const settings = useSettings((s) => s.settings);
  const saved = settings.searches;
  const locale = localeOf(settings);
  const [form, setForm] = useState<SearchForm>(EMPTY_FORM);
  const [chosen, setChosen] = useState("");
  const [showFilters, setShowFilters] = useState(false);
  const [useIndex, setUseIndex] = useState(true);
  const indexOn = settings.search.index_enabled;
  const [results, setResults] = useState<SearchMatch[]>([]);
  const [stats, setStats] = useState<Stats | null>(null);
  const [groups, setGroups] = useState<DupGroup[]>([]);
  const [dupStats, setDupStats] = useState<DupStats | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cursor, setCursor] = useState(0);
  const running = useRef<number | null>(null);
  const run = useRef(0);
  const [busy, setBusy] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const set = <K extends keyof SearchForm>(key: K, value: SearchForm[K]) => setForm((f) => ({ ...f, [key]: value }));
  const setNumber = (key: "min_size" | "max_size" | "newer_amount", raw: string) => {
    const n = Number(raw);
    set(key, raw === "" || !Number.isFinite(n) ? null : Math.max(0, key === "newer_amount" ? Math.floor(n) : n));
  };
  const unitSelect = (
    <select className="search-unit" aria-label={t("search.size.unit")} value={form.size_unit} onChange={(e) => set("size_unit", e.target.value as SizeUnit)}>
      {SIZE_UNITS.map((u) => <option key={u} value={u}>{u}</option>)}
    </select>
  );
  const filters = activeFilters(form);
  const clearFilters = () => setForm((f) => ({
    ...f, min_size: null, max_size: null, date_mode: "any", newer_amount: null, date_from: "", date_to: "", readonly: "any", only_hidden: false,
  }));

  const stop = () => {
    if (running.current != null) void api.searchCancel(running.current);
  };
  const close = () => {
    stop();
    run.current++;
    useUi.setState({ searchOpen: false });
  };
  const dialog = useDialog(open, close);

  const clearResults = () => {
    setResults([]);
    setStats(null);
    setGroups([]);
    setDupStats(null);
    setError(null);
    setCursor(0);
  };

  useEffect(() => {
    if (!open) return;
    setForm((f) => ({ ...f, root: activeTab(usePanels.getState().activeSide).path }));
    clearResults();
    setBusy(false);
  }, [open]);

  const dupRows = form.dupes || dupStats ? flattenGroups(groups) : [];
  const showingDupes = dupStats != null;
  const count = showingDupes ? dupRows.length : results.length;
  const virtualizer = useVirtualizer({ count, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 10 });

  const start = async (e: React.FormEvent) => {
    e.preventDefault();
    stop();
    const mine = ++run.current;
    clearResults();
    const root = form.root.trim();
    const invalid = rangeError(form);
    if (invalid) {
      setError(invalid);
      return;
    }
    if (/^(sftp|ftps?):\/\//.test(root)) {
      setError("remote_unsupported");
      return;
    }
    setBusy(true);
    const finish = () => {
      running.current = null;
      setBusy(false);
    };
    try {
      if (form.dupes) {
        running.current = await api.dupesStart(
          { root, name: form.mask.trim(), include_hidden: form.hidden, max_depth: form.depth, min_size: toBytes(form.min_size, form.size_unit) },
          (batch) => {
            if (run.current !== mine) return;
            const { groups: found, ...rest } = batch;
            setDupStats(rest);
            if (batch.done) {
              setGroups(found);
              finish();
            }
          },
        );
        return;
      }
      running.current = await api.searchStart(buildSearchQuery(form, root, indexOn && useIndex), (batch) => {
        if (run.current !== mine) return;
        const { matches, ...rest } = batch;
        if (matches.length) setResults((r) => r.concat(matches));
        setStats(rest);
        if (batch.done) finish();
      });
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  };

  const goTo = (path: string | undefined, dir = false) => {
    if (!path) return;
    const side = usePanels.getState().activeSide;
    close();
    void navigate(side, activeTab(side).key, { path: dir ? path : parentOf(path) }, dir ? {} : { focusName: baseName(path) });
  };
  const goToCursor = () => {
    if (showingDupes) {
      const row = dupRows[cursor];
      if (row?.kind === "file") goTo(row.path);
    } else {
      const m = results[cursor];
      if (m) goTo(m.path, m.dir);
    }
  };
  const cursorIsFile = showingDupes ? dupRows[cursor]?.kind === "file" : results[cursor] != null;

  const loadSaved = (name: string) => {
    setChosen(name);
    const q = saved.find((x) => x.name === name);
    if (!q) return;
    const { name: _name, ...rest } = q;
    const next = { ...EMPTY_FORM, ...rest, root: rest.root || form.root };
    setForm(next);
    if (activeFilters(next) > 0) setShowFilters(true);
    clearResults();
  };
  const saveCurrent = () => {
    useUi.setState({
      prompt: {
        title: t("search.saved.saveTitle"),
        label: t("search.saved.name"),
        initial: chosen,
        submit: async (value) => {
          const name = value.trim();
          if (!name) return "search_no_name";
          updateSettings((d) => {
            const next: SavedSearch = { ...form, name };
            const i = d.searches.findIndex((x) => x.name.toLowerCase() === name.toLowerCase());
            if (i >= 0) d.searches[i] = next;
            else d.searches.push(next);
          });
          setChosen(name);
          toast(t("search.saved.saved", { name: safeName(name) }));
          return null;
        },
      },
    });
  };
  const deleteSaved = () => {
    if (!chosen) return;
    updateSettings((d) => {
      d.searches = d.searches.filter((x) => x.name !== chosen);
    });
    setChosen("");
  };
  const renameList = () => {
    openRenameFiles(renamableFiles(results, showingDupes ? groups : null), (moves) => {
      const to = new Map(moves);
      setResults((r) => r.map((m) => (to.has(m.path) ? { ...m, path: to.get(m.path)! } : m)));
      setGroups((g) => g.map((x) => ({ ...x, files: x.files.map((f) => to.get(f) ?? f) })));
    });
  };
  const copyList = () => {
    const text = showingDupes ? groups.map((g) => g.files.join("\n")).join("\n\n") : results.map((m) => m.path).join("\n");
    void navigator.clipboard?.writeText(text).then(() => toast(t("search.copied", { count: showingDupes ? groups.reduce((n, g) => n + g.files.length, 0) : results.length })));
  };

  let status = "";
  if (dupStats) {
    const files = groups.reduce((n, g) => n + g.files.length, 0);
    const vars = {
      files: dupStats.phase === "done" ? files : dupStats.files_scanned,
      current: dupStats.current,
      candidates: dupStats.candidates,
      percent: dupStats.bytes_total ? Math.floor((dupStats.bytes_hashed / dupStats.bytes_total) * 100) : 0,
      groups: groups.length,
      wasted: formatSize(wastedBytes(groups), "short", locale),
    };
    status = dupStats.truncated && dupStats.done ? t("search.dupes.truncated", vars) : t(`search.dupes.${dupStats.phase}`, vars);
    if (dupStats.done && dupStats.errors) status += ` · ${t("search.status.errors", { errors: dupStats.errors })}`;
  } else if (stats) {
    const vars = { count: results.length, files: stats.files_scanned, dirs: stats.dirs_scanned, current: stats.current };
    status = !stats.done ? t("search.status.running", vars)
      : stats.truncated ? t("search.status.truncated", vars)
      : stats.cancelled ? t("search.status.cancelled", vars)
      : t("search.status.done", vars);
    if (stats.done && stats.errors) status += ` · ${t("search.status.errors", { errors: stats.errors })}`;
    if (stats.indexed_ms != null && stats.done && !stats.truncated && !stats.cancelled) {
      status = t("search.status.indexed", { count: results.length, time: formatDate(stats.indexed_ms, "relative", locale) });
    }
  }
  const empty = showingDupes ? dupStats.done && !dupStats.cancelled && groups.length === 0 : stats?.done && results.length === 0;

  return (
    <dialog {...dialog} className="dialog search" aria-labelledby="search-title">
      {open && (
        <form onSubmit={start} className="search-layout">
          <div className="search-head">
            <h2 id="search-title">{t("search.title")}</h2>
            <span className="tool-spacer" />
            <select className="search-saved" value={chosen} aria-label={t("search.saved.label")} onChange={(e) => loadSaved(e.target.value)}>
              <option value="">{saved.length ? t("search.saved.pick") : t("search.saved.none")}</option>
              {saved.map((q) => <option key={q.name} value={q.name}>{q.name}</option>)}
            </select>
            <button type="button" className="btn ghost" title={t("search.saved.save")} aria-label={t("search.saved.save")} onClick={saveCurrent}><Save size={15} aria-hidden /></button>
            <button type="button" className="btn ghost" title={t("search.saved.delete")} aria-label={t("search.saved.delete")} disabled={!chosen} onClick={deleteSaved}><Trash2 size={15} aria-hidden /></button>
          </div>
          <div className="search-grid">
            <label className="field">
              <span>{t("search.name")}</span>
              <input autoFocus value={form.mask} placeholder={t("search.name.hint")} spellCheck={false} autoComplete="off" onChange={(e) => set("mask", e.target.value)} />
            </label>
            <label className="field">
              <span>{t("search.in")}</span>
              <input value={form.root} spellCheck={false} autoComplete="off" onChange={(e) => set("root", e.target.value)} />
            </label>
            {form.dupes ? (
              <label className="field">
                <span>{t("search.minSize")}</span>
                <span className="search-size-input">
                  <input type="number" min={0} step="any" value={form.min_size ?? ""} onChange={(e) => setNumber("min_size", e.target.value)} />
                  {unitSelect}
                </span>
              </label>
            ) : (
              <label className="field wide">
                <span>{t("search.text")}</span>
                <input value={form.text} spellCheck={false} autoComplete="off" onChange={(e) => set("text", e.target.value)} />
              </label>
            )}
          </div>
          <div className="search-options">
            <label><input type="checkbox" checked={form.dupes} onChange={(e) => set("dupes", e.target.checked)} /> {t("search.dupes")}</label>
            {!form.dupes && <label><input type="checkbox" checked={form.mask_regex} onChange={(e) => set("mask_regex", e.target.checked)} /> {t("search.regex")} ({t("col.name").toLowerCase()})</label>}
            <label><input type="checkbox" checked={form.hidden} onChange={(e) => set("hidden", e.target.checked)} /> {t("search.hidden")}</label>
            <label>
              {t("search.subdirs")}{" "}
              <select value={form.depth == null ? "all" : String(form.depth)} onChange={(e) => set("depth", e.target.value === "all" ? null : Number(e.target.value))}>
                <option value="all">{t("search.depth.all")}</option>
                <option value="0">{t("search.depth.none")}</option>
                {[1, 2, 3, 5].map((n) => <option key={n} value={n}>{t("search.depth.n", { n })}</option>)}
              </select>
            </label>
            {!form.dupes && (
              <label title={form.text ? t("search.archives.noText") : undefined}>
                <input type="checkbox" checked={form.archives && !form.text} disabled={!!form.text} onChange={(e) => set("archives", e.target.checked)} /> {t("search.archives")}
              </label>
            )}
            {!form.dupes && indexOn && (
              <label title={form.text || form.archives ? t("search.index.walk") : t("search.index.hint")}>
                <input type="checkbox" checked={useIndex && !form.text && !form.archives} disabled={!!form.text || form.archives} onChange={(e) => setUseIndex(e.target.checked)} /> {t("search.index")}
              </label>
            )}
            {!form.dupes && (
              <label>
                {t("search.kind")}{" "}
                <select value={form.kind} disabled={!!form.text} onChange={(e) => set("kind", e.target.value as SearchQuery["kind"])}>
                  {(["both", "files", "dirs"] as const).map((k) => <option key={k} value={k}>{t(`opt.${k}`)}</option>)}
                </select>
              </label>
            )}
            {!form.dupes && form.text && (
              <>
                <label><input type="checkbox" checked={form.text_regex} onChange={(e) => set("text_regex", e.target.checked)} /> {t("search.regex")}</label>
                <label><input type="checkbox" checked={form.text_case} onChange={(e) => set("text_case", e.target.checked)} /> {t("search.case")}</label>
                <label><input type="checkbox" checked={form.whole_word} onChange={(e) => set("whole_word", e.target.checked)} /> {t("search.word")}</label>
                <label><input type="checkbox" checked={form.invert} onChange={(e) => set("invert", e.target.checked)} /> {t("search.invert")}</label>
              </>
            )}
            <span className="tool-spacer" />
            {busy ? (
              <button type="button" className="btn" onClick={stop}><Square size={13} aria-hidden /> {t("search.stop")}</button>
            ) : null}
            <button type="submit" className="btn primary"><SearchIcon size={14} aria-hidden /> {t("search.start")}</button>
          </div>
          {!form.dupes && (
            <details className="search-filters" open={showFilters} onToggle={(e) => setShowFilters(e.currentTarget.open)}>
              <summary>{t("search.filters")}{filters > 0 && <span className="search-badge">{filters}</span>}</summary>
              <div className="search-filter-row">
                <span className="search-filter">
                  {t("search.size")}{" "}
                  <input type="number" min={0} aria-label={t("search.size.from")} placeholder={t("search.size.from")} step="any" value={form.min_size ?? ""} onChange={(e) => setNumber("min_size", e.target.value)} />
                  {" – "}
                  <input type="number" min={0} aria-label={t("search.size.to")} placeholder={t("search.size.to")} step="any" value={form.max_size ?? ""} onChange={(e) => setNumber("max_size", e.target.value)} />
                  {unitSelect}
                </span>
                <span className="search-filter">
                  {t("search.date")}{" "}
                  <select aria-label={t("search.date")} value={form.date_mode} onChange={(e) => set("date_mode", e.target.value as SearchForm["date_mode"])}>
                    <option value="any">{t("search.date.any")}</option>
                    <option value="newer">{t("search.date.newer")}</option>
                    <option value="between">{t("search.date.between")}</option>
                  </select>
                  {form.date_mode === "newer" && (
                    <>
                      {" "}
                      <input type="number" min={1} aria-label={t("search.date.amount")} value={form.newer_amount ?? ""} onChange={(e) => setNumber("newer_amount", e.target.value)} />
                      {" "}
                      <select aria-label={t("search.date.unit")} value={form.newer_unit} onChange={(e) => set("newer_unit", e.target.value as AgeUnit)}>
                        {AGE_UNITS.map((u) => <option key={u} value={u}>{t(`search.unit.${u}`)}</option>)}
                      </select>
                    </>
                  )}
                  {form.date_mode === "between" && (
                    <>
                      {" "}
                      <input type="date" aria-label={t("search.date.from")} value={form.date_from} onChange={(e) => set("date_from", e.target.value)} />
                      {" – "}
                      <input type="date" aria-label={t("search.date.to")} value={form.date_to} onChange={(e) => set("date_to", e.target.value)} />
                    </>
                  )}
                </span>
                <span className="search-filter">
                  {t("search.readonly")}{" "}
                  <select value={form.readonly} aria-label={t("search.readonly")} onChange={(e) => set("readonly", e.target.value as SearchForm["readonly"])}>
                    <option value="any">{t("search.attr.any")}</option>
                    <option value="yes">{t("search.attr.yes")}</option>
                    <option value="no">{t("search.attr.no")}</option>
                  </select>
                </span>
                <label className="search-filter"><input type="checkbox" checked={form.only_hidden} onChange={(e) => set("only_hidden", e.target.checked)} /> {t("search.onlyHidden")}</label>
                <button type="button" className="btn search-clear" disabled={filters === 0} onClick={clearFilters}><FilterX size={14} aria-hidden /> {t("search.filters.clear")}</button>
              </div>
            </details>
          )}
          {error && <p className="field-error" role="alert">{errorText(t, error)}</p>}
          <div
            ref={scroller}
            className="search-results"
            role="listbox"
            tabIndex={0}
            aria-label={t("search.title")}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                const next = Math.max(0, Math.min(count - 1, cursor + (e.key === "ArrowDown" ? 1 : -1)));
                setCursor(next);
                virtualizer.scrollToIndex(next);
              }
              if (e.key === "Enter") {
                e.preventDefault();
                goToCursor();
              }
            }}
          >
            {empty && <p className="muted search-empty">{showingDupes ? t("search.dupes.empty") : t("search.empty")}</p>}
            <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
              {virtualizer.getVirtualItems().map((item) => {
                const style = { height: ROW_H, transform: `translateY(${item.start}px)` };
                const on = item.index === cursor;
                if (showingDupes) {
                  const row = dupRows[item.index];
                  if (row.kind === "group") {
                    return (
                      <div key={item.key} role="option" aria-selected={on} className="search-row search-group" data-on={on || undefined} style={style} onMouseDown={() => setCursor(item.index)}>
                        <span>{t("search.dupes.group", { count: row.count, size: formatSize(row.size, "short", locale) })}</span>
                      </div>
                    );
                  }
                  return (
                    <div key={item.key} role="option" aria-selected={on} className="search-row search-dup" data-on={on || undefined} style={style} onMouseDown={() => setCursor(item.index)} onDoubleClick={() => goTo(row.path)} title={safeName(row.path)}>
                      <span className="search-path">{safeName(row.path)}</span>
                      <span />
                      <span className="muted search-size">{formatSize(row.size, "short", locale)}</span>
                      <span />
                    </div>
                  );
                }
                const m = results[item.index];
                return (
                  <div
                    key={item.key}
                    role="option"
                    aria-selected={on}
                    className="search-row"
                    data-on={on || undefined}
                    style={style}
                    onMouseDown={() => setCursor(item.index)}
                    onDoubleClick={() => goTo(m.path, m.dir)}
                    title={safeName(m.path)}
                  >
                    <span className="search-path">{safeName(m.path)}</span>
                    {m.line ? <span className="search-line muted">{m.line[0]}: {m.line[1]}</span> : <span />}
                    <span className="muted search-size">{m.dir ? t("size.dir") : formatSize(m.size, "short", locale)}</span>
                    <span className="muted search-date">{formatDate(m.mtime, "iso", locale)}</span>
                  </div>
                );
              })}
            </div>
          </div>
          <div className="search-foot">
            <span className="muted search-status" aria-live="polite">{status}</span>
            <button type="button" className="btn" disabled={count === 0 || busy} title={t("search.rename.hint")} onClick={renameList}><Replace size={13} aria-hidden /> {t("search.rename")}</button>
            <button type="button" className="btn" disabled={count === 0 || busy} onClick={copyList}><Copy size={13} aria-hidden /> {t("search.copy")}</button>
            <button type="button" className="btn" disabled={!cursorIsFile} onClick={goToCursor}>{t("search.goto")}</button>
            <button type="button" className="btn" onClick={close}>{t("common.close")}</button>
          </div>
        </form>
      )}
    </dialog>
  );
}
