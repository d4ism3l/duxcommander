import { useCallback, useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronDown, ChevronUp, Minus, Pin, PinOff, Save, X } from "lucide-react";

import { errorText } from "../errors";
import { formatSize, isRemotePath, safeName } from "../format";
import { highlightLine, languageFor, sniffLanguage } from "../highlight";
import { api, type HexRow, type ViewInfo } from "../ipc";
import { isPinned, minimizeViewer, setViewing, togglePin, type TextDraft, type ViewRestore, type ViewSource } from "../store/sidebar";
import { localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDialog } from "./Chrome";
import { ImageView } from "./ViewerImage";
import { RICH, RichView } from "./ViewerRich";

type Mode = "rich" | "text" | "hex" | "image" | "edit";

const ROW_H = 20;
const PAGE = 200;
/** Tope de filas en el DOM virtual: los navegadores no admiten alturas de decenas de millones de píxeles. */
const WINDOW_ROWS = 600_000;

export function ViewerDialog() {
  const t = useT();
  const target = useUi((s) => s.viewer);
  const [guard, setGuard] = useState<(() => boolean) | null>(null);
  const onGuard = useCallback((g: (() => boolean) | null) => setGuard(() => g), []);
  const close = () => {
    if (guard && !guard()) return;
    useUi.setState({ viewer: null });
  };
  const dialog = useDialog(target != null, close);
  const key = target ? ("path" in target ? `p:${target.path}` : `${target.listingId}:${target.index}`) : "";
  return (
    <dialog {...dialog} className="dialog viewer" aria-label={t("view.dialog")}>
      {target && (
        <Viewer
          key={key}
          source={target}
          restore={target.restore}
          close={close}
          onMinimize={minimizeViewer}
          onGuard={onGuard}
        />
      )}
    </dialog>
  );
}

export function Viewer({
  listingId,
  index,
  source,
  restore,
  close,
  onMinimize,
  onGuard,
}: {
  listingId?: number;
  index?: number;
  source?: ViewSource;
  restore?: ViewRestore;
  close: () => void;
  onMinimize?: (item: { name: string; path: string; source: ViewSource; restore: ViewRestore }) => void;
  onGuard?: (guard: (() => boolean) | null) => void;
}) {
  const from: ViewSource = source ?? { listingId: listingId ?? -1, index: index ?? -1 };
  const t = useT();
  const settings = useSettings((s) => s.settings);
  const locale = localeOf(settings);
  const [info, setInfo] = useState<ViewInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>("text");
  const [draft, setDraft] = useState<TextDraft | null>(restore?.draft ?? null);
  const [saving, setSaving] = useState(false);
  const [confirmLeave, setConfirmLeave] = useState(false);
  const [reopen, setReopen] = useState(0);
  const editor = useRef<HTMLTextAreaElement>(null);
  const original = useRef<string | null>(null);
  const afterReopen = useRef<Mode | null>(null);
  const [stale, setStale] = useState(false);
  const [conflict, setConflict] = useState(false);
  const [lineCount, setLineCount] = useState(0);
  const [complete, setComplete] = useState(false);
  const [base, setBase] = useState(0);
  const [version, setVersion] = useState(0);
  const [query, setQuery] = useState("");
  const [regex, setRegex] = useState(false);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [hit, setHit] = useState<{ offset: number; len: number; row: number } | null>(null);
  const [notice, setNotice] = useState("");
  const [goto, setGoto] = useState("");
  const [colorize, setColorize] = useState(true);
  const [language, setLanguage] = useState<string | null>(null);
  const pages = useRef(new Map<string, { n: number; text: string; truncated: boolean }[] | HexRow[]>());
  const pending = useRef(new Set<string>());
  const scroller = useRef<HTMLDivElement>(null);
  const findInput = useRef<HTMLInputElement>(null);
  const id = info?.id;

  useEffect(() => {
    let opened: number | null = null;
    let alive = true;
    ("path" in from ? api.viewOpenPath(from.path) : api.viewOpen(from.listingId, from.index))
      .then((v) => {
        if (!alive) {
          void api.viewClose(v.id);
          return;
        }
        opened = v.id;
        setInfo(v);
        const wanted = (afterReopen.current ?? restore?.mode) as Mode | undefined;
        afterReopen.current = null;
        setMode(restore?.draft ? "edit" : wanted && wanted !== "edit" ? wanted : v.kind === "image" ? "image" : v.kind === "text" ? "text" : "hex");
        if (restore?.line) setBase(0);
        if (v.kind !== "text" && v.kind !== "image") setNotice(t("view.binaryHint"));
        if (v.kind !== "text") return;
        const byName = languageFor(v.name);
        const sniffed = byName ? Promise.resolve(byName) : api.viewLines(v.id, 0, 40).then((r) => sniffLanguage(r.lines.map((l) => l.text)));
        void sniffed.then((lang) => {
          if (!alive) return;
          setLanguage(lang);
          if (lang && RICH.has(lang)) setMode((m) => (m === "text" ? "rich" : m));
        }).catch(() => undefined);
      })
      .catch((e) => setError(String(e)));
    return () => {
      alive = false;
      if (opened != null) void api.viewClose(opened);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, ["path" in from ? from.path : `${from.listingId}:${from.index}`, reopen]);

  useEffect(() => {
    if (id == null || complete) return;
    let stop = false;
    const poll = async () => {
      while (!stop) {
        try {
          const r = await api.viewLines(id, 0, 1);
          setLineCount(r.line_count);
          if (r.complete) {
            setComplete(true);
            return;
          }
        } catch {
          return;
        }
        await new Promise((r) => setTimeout(r, 300));
      }
    };
    void poll();
    return () => {
      stop = true;
    };
  }, [id, complete]);

  const totalRows = mode === "hex" ? Math.ceil((info?.size ?? 0) / 16) : lineCount;
  const rows = Math.max(0, Math.min(WINDOW_ROWS, totalRows - base));
  const virtualizer = useVirtualizer({ count: mode === "image" || mode === "rich" ? 0 : rows, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 20 });
  const items = virtualizer.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;

  useEffect(() => {
    if (id == null || mode === "image" || mode === "rich" || rows === 0) return;
    for (let page = Math.floor((base + first) / PAGE); page <= Math.floor((base + last) / PAGE); page++) {
      const key = `${mode}:${page}`;
      if (pages.current.has(key) || pending.current.has(key)) continue;
      pending.current.add(key);
      const load = mode === "hex" ? api.viewHex(id, page * PAGE * 16, PAGE * 16) : api.viewLines(id, page * PAGE, PAGE).then((r) => r.lines);
      load
        .then((data) => {
          pages.current.set(key, data);
          setVersion((v) => v + 1);
        })
        .catch(() => undefined)
        .finally(() => pending.current.delete(key));
    }
  }, [id, mode, base, first, last, rows, version]);

  const jumpToRow = useCallback(
    (row: number) => {
      const max = Math.max(0, totalRows - 1);
      const r = Math.max(0, Math.min(row, max));
      const newBase = r < base || r >= base + WINDOW_ROWS ? Math.max(0, r - Math.floor(WINDOW_ROWS / 2)) : base;
      setBase(newBase);
      requestAnimationFrame(() => virtualizer.scrollToIndex(r - newBase, { align: "center" }));
    },
    [base, totalRows, virtualizer],
  );

  const find = async (backward: boolean) => {
    if (id == null || !query) return;
    setNotice("");
    const from = hit ? (backward ? hit.offset : hit.offset + 1) : backward ? (info?.size ?? 0) : 0;
    try {
      const m = await api.viewSearch(id, { pattern: query, regex, caseSensitive, hexMode: mode === "hex", from, backward });
      if (!m) {
        setNotice(t("view.notFound"));
        return;
      }
      const row = mode === "hex" ? Math.floor(m.offset / 16) : (m.line ?? 0);
      setHit({ offset: m.offset, len: m.len, row });
      jumpToRow(row);
    } catch (e) {
      setNotice(errorText(t, e));
    }
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "F3") {
      e.preventDefault();
      void find(e.shiftKey);
    } else if ((e.key === "f" && e.ctrlKey) || e.key === "F7") {
      e.preventDefault();
      findInput.current?.focus();
    } else if (e.key === "Escape" || (e.key === "q" && (e.target as HTMLElement).tagName !== "INPUT")) {
      e.preventDefault();
      close();
    }
  };

  const editable = info?.kind === "text" && !isRemotePath(info.path);
  const baseModes: Mode[] = info?.kind === "image" ? ["image", "hex"] : language && RICH.has(language) ? ["rich", "text", "hex"] : ["text", "hex"];
  const modes: Mode[] = editable ? [...baseModes, "edit"] : baseModes;
  const dirty = draft != null && (original.current === null || draft.text !== original.current);

  const loadDraft = async () => {
    const doc = "path" in from ? await api.textReadPath(from.path) : await api.textRead(from.listingId, from.index);
    original.current = doc.text;
    setDraft(doc);
    setConflict(false);
    return doc;
  };

  const enterEdit = async () => {
    setNotice("");
    try {
      if (!draft) await loadDraft();
      setMode("edit");
      requestAnimationFrame(() => editor.current?.focus());
    } catch (e) {
      setNotice(errorText(t, e));
    }
  };

  const switchMode = (m: Mode) => {
    if (m === "edit") {
      void enterEdit();
      return;
    }
    setHit(null);
    setNotice("");
    if (stale) {
      setStale(false);
      pages.current.clear();
      afterReopen.current = m;
      setComplete(false);
      setReopen((n) => n + 1);
      return;
    }
    setMode(m);
    setBase(0);
  };

  const save = async () => {
    if (!draft || saving) return;
    setSaving(true);
    try {
      const mtime = await api.textSave(draft.path, draft.text, draft.mtime_ms, draft.bom);
      original.current = draft.text;
      setDraft({ ...draft, mtime_ms: mtime });
      setStale(true);
      setConfirmLeave(false);
      setNotice(t("view.edit.saved"));
    } catch (e) {
      setConflict(e === "changed_on_disk");
      setNotice(errorText(t, e));
    } finally {
      setSaving(false);
    }
  };

  const reloadFromDisk = async () => {
    try {
      await loadDraft();
      setNotice(t("view.edit.reloaded"));
    } catch (e) {
      setNotice(errorText(t, e));
    }
  };

  useEffect(() => {
    if (!onGuard) return;
    onGuard(
      dirty
        ? () => {
            if (confirmLeave) return true;
            setConfirmLeave(true);
            setNotice(t("view.edit.unsaved"));
            return false;
          }
        : null,
    );
    return () => onGuard(null);
  }, [dirty, confirmLeave, onGuard, t]);

  useEffect(() => {
    if (!onMinimize || !info) return;
    setViewing(info.path);
    return () => setViewing(null);
  }, [info, onMinimize]);

  const minimize = () => {
    if (!info || !onMinimize) return;
    onMinimize({ name: info.name, path: info.path, source: from, restore: { mode, line: 0, draft: dirty ? draft : null } });
  };
  const renderText = (text: string) =>
    colorize && language
      ? highlightLine(text, language).map((tok, i) => (tok.kind === "plain" ? tok.text : <span key={i} className={`tok-${tok.kind}`}>{tok.text}</span>))
      : text;
  const row = (i: number) => {
    const abs = base + i;
    const page = pages.current.get(`${mode}:${Math.floor(abs / PAGE)}`);
    return page?.[abs % PAGE];
  };

  return (
    <div className="viewer-layout" onKeyDown={onKeyDown}>
      <header className="viewer-head">
        <strong className="viewer-name" title={info?.path ? safeName(info.path) : undefined}>{info?.name ? safeName(info.name) : "…"}</strong>
        {info && <span className="muted">{formatSize(info.size, "short", locale)}{info.kind === "text" ? ` · ${info.encoding}` : ""}</span>}
        <div className="seg" role="tablist">
          {modes.map((m) => (
            <button key={m} type="button" role="tab" aria-selected={mode === m} data-on={mode === m || undefined} onClick={() => switchMode(m)}>
              {t(`view.mode.${m}`)}
            </button>
          ))}
        </div>
        {mode === "edit" && (
          <button type="button" className="btn primary" disabled={!dirty || saving} title={`${t("view.edit.save")} (Ctrl+S)`} onClick={() => void save()}>
            <Save size={14} aria-hidden /> {t("view.edit.save")}
          </button>
        )}
        {dirty && <span className="viewer-dirty" title={t("view.edit.dirty")}>● {t("view.edit.dirty")}</span>}
        <span className="tool-spacer" />
        {info && !isRemotePath(info.path) && (
          <button
            type="button"
            className="btn ghost"
            title={t(isPinned(info.path) ? "side.unpin" : "side.pin")}
            aria-label={t(isPinned(info.path) ? "side.unpin" : "side.pin")}
            aria-pressed={isPinned(info.path)}
            onClick={() => togglePin(info.path)}
          >
            {isPinned(info.path) ? <PinOff size={15} aria-hidden /> : <Pin size={15} aria-hidden />}
          </button>
        )}
        {onMinimize && (
          <button type="button" className="btn ghost" title={t("side.minimize")} aria-label={t("side.minimize")} onClick={minimize}>
            <Minus size={16} aria-hidden />
          </button>
        )}
        <button type="button" className="btn ghost" aria-label={t("common.close")} onClick={close}><X size={16} aria-hidden /></button>
      </header>

      {mode !== "image" && mode !== "rich" && mode !== "edit" && (
        <div className="viewer-tools">
          <input
            ref={findInput}
            className="viewer-find"
            value={query}
            placeholder={mode === "hex" ? t("view.find.hex") : t("view.find")}
            aria-label={t("view.find")}
            spellCheck={false}
            onChange={(e) => { setQuery(e.target.value); setHit(null); }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void find(e.shiftKey);
              }
            }}
          />
          <button type="button" className="btn ghost" title={t("view.prev")} aria-label={t("view.prev")} onClick={() => void find(true)}><ChevronUp size={16} aria-hidden /></button>
          <button type="button" className="btn ghost" title={t("view.next")} aria-label={t("view.next")} onClick={() => void find(false)}><ChevronDown size={16} aria-hidden /></button>
          {mode === "text" && (
            <>
              <label><input type="checkbox" checked={regex} onChange={(e) => setRegex(e.target.checked)} /> {t("search.regex")}</label>
              <label><input type="checkbox" checked={caseSensitive} onChange={(e) => setCaseSensitive(e.target.checked)} /> {t("search.case")}</label>
              {language && <label><input type="checkbox" checked={colorize} onChange={(e) => setColorize(e.target.checked)} /> {t("view.syntax")}</label>}
            </>
          )}
          <span className="tool-spacer" />
          <input
            className="viewer-goto"
            value={goto}
            inputMode="numeric"
            placeholder={mode === "hex" ? t("view.goto.offset") : t("view.goto")}
            aria-label={mode === "hex" ? t("view.goto.offset") : t("view.goto")}
            onChange={(e) => setGoto(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return;
              e.preventDefault();
              const n = mode === "hex" && /^0x/i.test(goto) ? parseInt(goto, 16) : Number(goto);
              if (Number.isFinite(n) && n >= 0) jumpToRow(mode === "hex" ? Math.floor(n / 16) : n - 1);
            }}
          />
        </div>
      )}

      {mode === "edit" && draft ? (
        <textarea
          ref={editor}
          className="viewer-editor"
          value={draft.text}
          spellCheck={false}
          aria-label={t("view.mode.edit")}
          onChange={(e) => {
            setDraft({ ...draft, text: e.target.value });
            setConfirmLeave(false);
          }}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key === "s" && e.ctrlKey) {
              e.preventDefault();
              void save();
            } else if (e.key === "Escape") {
              e.preventDefault();
              close();
            } else if (e.key === "Tab" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
              e.preventDefault();
              const el = e.currentTarget;
              const { selectionStart: a, selectionEnd: b } = el;
              setDraft({ ...draft, text: `${draft.text.slice(0, a)}\t${draft.text.slice(b)}` });
              requestAnimationFrame(() => el.setSelectionRange(a + 1, a + 1));
            }
          }}
        />
      ) : mode === "image" && id != null ? (
        <ImageView viewId={id} name={info?.name ?? ""} />
      ) : mode === "rich" && id != null && language ? (
        <RichView viewId={id} language={language} onNotice={setNotice} />
      ) : (
      <div ref={scroller} className="viewer-body" data-mode={mode} tabIndex={0}>
        {error && <p className="field-error viewer-msg" role="alert">{errorText(t, error)}</p>}
        {(
          <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
            {items.map((item) => {
              const data = row(item.index);
              const isHit = hit?.row === base + item.index;
              return (
                <div key={item.key} className="viewer-row" data-hit={isHit || undefined} style={{ height: ROW_H, transform: `translateY(${item.start}px)` }}>
                  {mode === "hex" ? (
                    <>
                      <span className="viewer-gutter">{(data as HexRow | undefined)?.offset.toString(16).padStart(8, "0") ?? ""}</span>
                      <span className="viewer-hex">{(data as HexRow | undefined)?.hex ?? ""}</span>
                      <span className="viewer-ascii">{(data as HexRow | undefined)?.ascii ?? ""}</span>
                    </>
                  ) : (
                    <>
                      <span className="viewer-gutter">{base + item.index + 1}</span>
                      <span className="viewer-text">
                        {renderText((data as { text: string } | undefined)?.text ?? "")}
                        {(data as { truncated: boolean } | undefined)?.truncated && <em className="muted"> … {t("view.truncated")}</em>}
                      </span>
                    </>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
      )}

      <footer className="viewer-foot muted" aria-live="polite">
        {notice && <span className="viewer-notice">{notice}</span>}
        {conflict && mode === "edit" && (
          <button type="button" className="btn ghost" onClick={() => void reloadFromDisk()}>{t("view.edit.reload")}</button>
        )}
        {mode === "edit" && draft && <span>{t("view.lines", { lines: new Intl.NumberFormat(locale).format(draft.text.split("\n").length) })}</span>}
        {mode === "text" && <span>{t(complete ? "view.lines" : "view.indexing", { lines: new Intl.NumberFormat(locale).format(lineCount) })}</span>}
        {(mode === "text" || mode === "hex") && totalRows > WINDOW_ROWS && <span>{t("view.window", { from: base + 1, to: base + rows })}</span>}
      </footer>
    </div>
  );
}
