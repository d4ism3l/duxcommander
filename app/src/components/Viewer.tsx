import { useCallback, useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronDown, ChevronUp, X } from "lucide-react";

import { errorText } from "../errors";
import { formatSize, safeName } from "../format";
import { highlightLine, languageFor, sniffLanguage } from "../highlight";
import { api, type HexRow, type ViewInfo } from "../ipc";
import { localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDialog } from "./Chrome";
import { RICH, RichView } from "./ViewerRich";

type Mode = "rich" | "text" | "hex" | "image";

const ROW_H = 20;
const PAGE = 200;
/** Tope de filas en el DOM virtual: los navegadores no admiten alturas de decenas de millones de píxeles. */
const WINDOW_ROWS = 600_000;

export function ViewerDialog() {
  const target = useUi((s) => s.viewer);
  const close = () => useUi.setState({ viewer: null });
  const dialog = useDialog(target != null, close);
  return (
    <dialog {...dialog} className="dialog viewer" aria-label="Visor">
      {target && <Viewer key={`${target.listingId}:${target.index}`} listingId={target.listingId} index={target.index} close={close} />}
    </dialog>
  );
}

export function Viewer({ listingId, index, close }: { listingId: number; index: number; close: () => void }) {
  const t = useT();
  const settings = useSettings((s) => s.settings);
  const locale = localeOf(settings);
  const [info, setInfo] = useState<ViewInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>("text");
  const [lineCount, setLineCount] = useState(0);
  const [complete, setComplete] = useState(false);
  const [base, setBase] = useState(0);
  const [version, setVersion] = useState(0);
  const [image, setImage] = useState<string | null>(null);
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
    api
      .viewOpen(listingId, index)
      .then((v) => {
        if (!alive) {
          void api.viewClose(v.id);
          return;
        }
        opened = v.id;
        setInfo(v);
        setMode(v.kind === "image" ? "image" : v.kind === "text" ? "text" : "hex");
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
  }, [listingId, index]);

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

  useEffect(() => {
    if (id == null || mode !== "image" || image) return;
    api.viewImage(id, 1024).then(setImage).catch((e) => setError(String(e)));
  }, [id, mode, image]);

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

  const modes: Mode[] = info?.kind === "image" ? ["image", "hex"] : language && RICH.has(language) ? ["rich", "text", "hex"] : ["text", "hex"];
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
        {info && <span className="muted">{formatSize(info.size, "short", locale)} · {info.encoding}</span>}
        <div className="seg" role="tablist">
          {modes.map((m) => (
            <button key={m} type="button" role="tab" aria-selected={mode === m} data-on={mode === m || undefined} onClick={() => { setMode(m); setHit(null); setBase(0); setNotice(""); }}>
              {t(`view.mode.${m}`)}
            </button>
          ))}
        </div>
        <span className="tool-spacer" />
        <button type="button" className="btn ghost" aria-label={t("common.close")} onClick={close}><X size={16} aria-hidden /></button>
      </header>

      {mode !== "image" && mode !== "rich" && (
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

      {mode === "rich" && id != null && language ? (
        <RichView viewId={id} language={language} onNotice={setNotice} />
      ) : (
      <div ref={scroller} className="viewer-body" data-mode={mode} tabIndex={0}>
        {error && <p className="field-error viewer-msg" role="alert">{errorText(t, error)}</p>}
        {mode === "image" ? (
          image && <img className="viewer-image" src={image} alt={info?.name ?? ""} draggable={false} />
        ) : (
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
        {mode === "text" && <span>{t(complete ? "view.lines" : "view.indexing", { lines: new Intl.NumberFormat(locale).format(lineCount) })}</span>}
        {(mode === "text" || mode === "hex") && totalRows > WINDOW_ROWS && <span>{t("view.window", { from: base + 1, to: base + rows })}</span>}
      </footer>
    </div>
  );
}
