import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Search as SearchIcon, Square } from "lucide-react";

import { errorText } from "../errors";
import { baseName, formatDate, formatSize, safeName } from "../format";
import { api, type SearchBatch, type SearchMatch, type SearchQuery } from "../ipc";
import { activeTab, navigate, usePanels } from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDialog } from "./Chrome";

type Stats = Omit<SearchBatch, "matches">;

const ROW_H = 26;

function parentOf(path: string): string {
  const i = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  if (i <= 0) return path.slice(0, 1) || "/";
  const parent = path.slice(0, i);
  return /^[A-Za-z]:$/.test(parent) ? `${parent}\\` : parent;
}

export function SearchDialog() {
  const t = useT();
  const open = useUi((s) => s.searchOpen);
  const settings = useSettings((s) => s.settings);
  const locale = localeOf(settings);
  const [name, setName] = useState("");
  const [root, setRoot] = useState("");
  const [text, setText] = useState("");
  const [nameRegex, setNameRegex] = useState(false);
  const [textRegex, setTextRegex] = useState(false);
  const [textCase, setTextCase] = useState(false);
  const [word, setWord] = useState(false);
  const [invert, setInvert] = useState(false);
  const [depth, setDepth] = useState("all");
  const [hidden, setHidden] = useState(false);
  const [kind, setKind] = useState<SearchQuery["kind"]>("both");
  const [results, setResults] = useState<SearchMatch[]>([]);
  const [stats, setStats] = useState<Stats | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cursor, setCursor] = useState(0);
  const running = useRef<number | null>(null);
  const run = useRef(0);
  const [busy, setBusy] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);

  const stop = () => {
    if (running.current != null) void api.searchCancel(running.current);
  };
  const close = () => {
    stop();
    run.current++;
    useUi.setState({ searchOpen: false });
  };
  const dialog = useDialog(open, close);

  useEffect(() => {
    if (!open) return;
    setRoot(activeTab(usePanels.getState().activeSide).path);
    setResults([]);
    setStats(null);
    setError(null);
    if (/^(sftp|ftps?):\/\//.test(root.trim())) {
      setError("remote_unsupported");
      return;
    }
    setBusy(false);
  }, [open]);

  const virtualizer = useVirtualizer({ count: results.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 10 });

  const start = async (e: React.FormEvent) => {
    e.preventDefault();
    stop();
    const mine = ++run.current;
    setResults([]);
    setStats(null);
    setError(null);
    setCursor(0);
    setBusy(true);
    const query: SearchQuery = {
      root: root.trim(), name: name.trim(), name_regex: nameRegex, case_sensitive: false,
      max_depth: depth === "all" ? null : Number(depth), include_hidden: hidden, kind: text ? "files" : kind,
      min_size: null, max_size: null, modified_from_ms: null, modified_to_ms: null,
      text, text_regex: textRegex, text_case_sensitive: textCase, whole_word: word, text_invert: invert,
    };
    try {
      running.current = await api.searchStart(query, (batch) => {
        if (run.current !== mine) return;
        const { matches, ...rest } = batch;
        if (matches.length) setResults((r) => r.concat(matches));
        setStats(rest);
        if (batch.done) {
          running.current = null;
          setBusy(false);
        }
      });
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  };

  const goTo = (m: SearchMatch | undefined) => {
    if (!m) return;
    const side = usePanels.getState().activeSide;
    close();
    void navigate(side, activeTab(side).key, { path: m.dir ? m.path : parentOf(m.path) }, m.dir ? {} : { focusName: baseName(m.path) });
  };

  let status = "";
  if (stats) {
    const vars = { count: results.length, files: stats.files_scanned, dirs: stats.dirs_scanned, current: stats.current };
    status = !stats.done ? t("search.status.running", vars)
      : stats.truncated ? t("search.status.truncated", vars)
      : stats.cancelled ? t("search.status.cancelled", vars)
      : t("search.status.done", vars);
    if (stats.done && stats.errors) status += ` · ${t("search.status.errors", { errors: stats.errors })}`;
  }

  return (
    <dialog {...dialog} className="dialog search" aria-labelledby="search-title">
      {open && (
        <form onSubmit={start} className="search-layout">
          <h2 id="search-title">{t("search.title")}</h2>
          <div className="search-grid">
            <label className="field">
              <span>{t("search.name")}</span>
              <input autoFocus value={name} placeholder={t("search.name.hint")} spellCheck={false} autoComplete="off" onChange={(e) => setName(e.target.value)} />
            </label>
            <label className="field">
              <span>{t("search.in")}</span>
              <input value={root} spellCheck={false} autoComplete="off" onChange={(e) => setRoot(e.target.value)} />
            </label>
            <label className="field wide">
              <span>{t("search.text")}</span>
              <input value={text} spellCheck={false} autoComplete="off" onChange={(e) => setText(e.target.value)} />
            </label>
          </div>
          <div className="search-options">
            <label><input type="checkbox" checked={nameRegex} onChange={(e) => setNameRegex(e.target.checked)} /> {t("search.regex")} ({t("col.name").toLowerCase()})</label>
            <label><input type="checkbox" checked={hidden} onChange={(e) => setHidden(e.target.checked)} /> {t("search.hidden")}</label>
            <label>
              {t("search.subdirs")}{" "}
              <select value={depth} onChange={(e) => setDepth(e.target.value)}>
                <option value="all">{t("search.depth.all")}</option>
                <option value="0">{t("search.depth.none")}</option>
                {[1, 2, 3, 5].map((n) => <option key={n} value={n}>{t("search.depth.n", { n })}</option>)}
              </select>
            </label>
            <label>
              {t("search.kind")}{" "}
              <select value={kind} disabled={!!text} onChange={(e) => setKind(e.target.value as SearchQuery["kind"])}>
                {(["both", "files", "dirs"] as const).map((k) => <option key={k} value={k}>{t(`opt.${k}`)}</option>)}
              </select>
            </label>
            {text && (
              <>
                <label><input type="checkbox" checked={textRegex} onChange={(e) => setTextRegex(e.target.checked)} /> {t("search.regex")}</label>
                <label><input type="checkbox" checked={textCase} onChange={(e) => setTextCase(e.target.checked)} /> {t("search.case")}</label>
                <label><input type="checkbox" checked={word} onChange={(e) => setWord(e.target.checked)} /> {t("search.word")}</label>
                <label><input type="checkbox" checked={invert} onChange={(e) => setInvert(e.target.checked)} /> {t("search.invert")}</label>
              </>
            )}
            <span className="tool-spacer" />
            {busy ? (
              <button type="button" className="btn" onClick={stop}><Square size={13} aria-hidden /> {t("search.stop")}</button>
            ) : null}
            <button type="submit" className="btn primary"><SearchIcon size={14} aria-hidden /> {t("search.start")}</button>
          </div>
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
                const next = Math.max(0, Math.min(results.length - 1, cursor + (e.key === "ArrowDown" ? 1 : -1)));
                setCursor(next);
                virtualizer.scrollToIndex(next);
              }
              if (e.key === "Enter") {
                e.preventDefault();
                goTo(results[cursor]);
              }
            }}
          >
            {stats?.done && results.length === 0 && <p className="muted search-empty">{t("search.empty")}</p>}
            <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
              {virtualizer.getVirtualItems().map((item) => {
                const m = results[item.index];
                return (
                  <div
                    key={item.key}
                    role="option"
                    aria-selected={item.index === cursor}
                    className="search-row"
                    data-on={item.index === cursor || undefined}
                    style={{ height: ROW_H, transform: `translateY(${item.start}px)` }}
                    onMouseDown={() => setCursor(item.index)}
                    onDoubleClick={() => goTo(m)}
                    title={safeName(m.path)}
                  >
                    <span className="search-path">{safeName(m.path)}</span>
                    {m.line && <span className="search-line muted">{m.line[0]}: {m.line[1]}</span>}
                    <span className="muted search-size">{m.dir ? t("size.dir") : formatSize(m.size, "short", locale)}</span>
                    <span className="muted search-date">{formatDate(m.mtime, "iso", locale)}</span>
                  </div>
                );
              })}
            </div>
          </div>
          <div className="search-foot">
            <span className="muted search-status" aria-live="polite">{status}</span>
            <button type="button" className="btn" disabled={!results[cursor]} onClick={() => goTo(results[cursor])}>{t("search.goto")}</button>
            <button type="button" className="btn" onClick={close}>{t("common.close")}</button>
          </div>
        </form>
      )}
    </dialog>
  );
}
