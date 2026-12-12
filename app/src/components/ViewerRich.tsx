import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useVirtualizer } from "@tanstack/react-virtual";

import { errorText } from "../errors";
import { csvSeparator, highlightLine, languageFor } from "../highlight";
import { api } from "../ipc";
import { useT } from "../store/settings";

/** Lenguajes que el visor sabe mostrar con formato además de como texto. */
export const RICH = new Set(["md", "mermaid", "csv", "tsv", "json"]);

const ROW_H = 22;
const MAX_CELL_CH = 48;

/** Filas de un CSV o TSV completo, con campos entre comillas que pueden llevar saltos de línea. */
export function parseTable(text: string, sep: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') {
        field += '"';
        i++;
      } else if (c === '"') quoted = false;
      else field += c;
    } else if (c === '"' && field === "") quoted = true;
    else if (c === sep) {
      row.push(field);
      field = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(field);
      rows.push(row);
      row = [];
      field = "";
    } else field += c;
  }
  if (field !== "" || row.length > 0) {
    row.push(field);
    rows.push(row);
  }
  return rows;
}

/** JSON indentado a dos espacios; un JSON por línea (JSONL) se indenta objeto a objeto. */
export function prettyJson(text: string): string {
  const body = text.replace(/^﻿/, "");
  try {
    return JSON.stringify(JSON.parse(body), null, 2);
  } catch (whole) {
    const lines = body.split(/\r?\n/).filter((l) => l.trim() !== "");
    if (lines.length < 2) throw whole;
    return lines.map((l) => JSON.stringify(JSON.parse(l), null, 2)).join("\n");
  }
}

let mermaidSeq = 0;

/** Dibuja un diagrama Mermaid como SVG. Mermaid se carga solo la primera vez que hace falta y
 * en modo estricto, que limpia el SVG y desactiva los clics con código. */
async function renderMermaid(source: string): Promise<string> {
  const { default: mermaid } = await import("mermaid");
  const dark = document.documentElement.dataset.theme === "dark";
  mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: dark ? "dark" : "default", fontFamily: "inherit" });
  const { svg } = await mermaid.render(`dux-mermaid-${++mermaidSeq}`, source);
  return svg;
}

function Tokens({ text, language }: { text: string; language: string | null }) {
  if (!language) return <>{text}</>;
  return <>{highlightLine(text, language).map((tok, i) => (tok.kind === "plain" ? tok.text : <span key={i} className={`tok-${tok.kind}`}>{tok.text}</span>))}</>;
}

/** Resalta en el sitio los bloques de código de un Markdown ya pintado, con nodos de texto. */
function highlightBlocks(root: HTMLElement) {
  for (const code of root.querySelectorAll<HTMLElement>("pre > code[class^='language-']")) {
    const lang = languageFor(`x.${code.className.slice("language-".length)}`);
    if (!lang || lang === "mermaid" || code.dataset.done) continue;
    const lines = (code.textContent ?? "").split("\n");
    code.textContent = "";
    lines.forEach((line, n) => {
      if (n > 0) code.append("\n");
      for (const tok of highlightLine(line, lang)) {
        if (tok.kind === "plain") code.append(tok.text);
        else {
          const span = document.createElement("span");
          span.className = `tok-${tok.kind}`;
          span.textContent = tok.text;
          code.append(span);
        }
      }
    });
    code.dataset.done = "1";
  }
}

function MermaidDiagram({ source }: { source: string }) {
  const t = useT();
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    renderMermaid(source)
      .then((s) => alive && setSvg(s))
      .catch((e) => alive && setError(e instanceof Error ? e.message : String(e)));
    return () => {
      alive = false;
    };
  }, [source]);
  if (error)
    return (
      <div className="rich-mermaid-error">
        <p className="field-error">{t("view.mermaidError")}: {error}</p>
        <pre>{source}</pre>
      </div>
    );
  if (svg == null) return <p className="muted rich-pad">{t("view.rendering")}</p>;
  return <div className="rich-mermaid" dangerouslySetInnerHTML={{ __html: svg }} />;
}

function MarkdownView({ html }: { html: string }) {
  const root = useRef<HTMLDivElement>(null);
  const [diagrams, setDiagrams] = useState<{ host: HTMLElement; source: string }[]>([]);
  useEffect(() => {
    const el = root.current;
    if (!el) return;
    highlightBlocks(el);
    const found: { host: HTMLElement; source: string }[] = [];
    for (const code of el.querySelectorAll<HTMLElement>("pre > code.language-mermaid")) {
      const pre = code.parentElement as HTMLElement;
      const host = document.createElement("div");
      pre.replaceWith(host);
      found.push({ host, source: code.textContent ?? "" });
    }
    setDiagrams(found);
  }, [html]);
  const onClick = (e: React.MouseEvent) => {
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    e.preventDefault();
    const href = a.getAttribute("href") ?? "";
    if (href.startsWith("#")) root.current?.querySelector(`[id="${CSS.escape(decodeURIComponent(href.slice(1)))}"]`)?.scrollIntoView({ block: "start" });
    else if (href) void api.openUrl(href);
  };
  return (
    <div className="rich-md" onClick={onClick}>
      <div ref={root} dangerouslySetInnerHTML={{ __html: html }} />
      {diagrams.map((d, i) => (
        <MermaidPortal key={i} host={d.host} source={d.source} />
      ))}
    </div>
  );
}

function MermaidPortal({ host, source }: { host: HTMLElement; source: string }) {
  return createPortal(<MermaidDiagram source={source} />, host);
}

function LinesView({ lines, language, scroller }: { lines: string[]; language: string; scroller: React.RefObject<HTMLDivElement | null> }) {
  const virtualizer = useVirtualizer({ count: lines.length, getScrollElement: () => scroller.current, estimateSize: () => 20, overscan: 20 });
  return (
    <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
      {virtualizer.getVirtualItems().map((item) => (
        <div key={item.key} className="viewer-row" style={{ height: 20, transform: `translateY(${item.start}px)` }}>
          <span className="viewer-gutter">{item.index + 1}</span>
          <span className="viewer-text"><Tokens text={lines[item.index]} language={language} /></span>
        </div>
      ))}
    </div>
  );
}

function TableView({ rows, scroller }: { rows: string[][]; scroller: React.RefObject<HTMLDivElement | null> }) {
  const [head, ...body] = rows;
  const columns = Math.max(0, ...rows.slice(0, 500).map((r) => r.length));
  const widths = useMemo(() => {
    const w = Array.from({ length: columns }, () => 4);
    for (const r of rows.slice(0, 500)) r.forEach((c, i) => (w[i] = Math.min(MAX_CELL_CH, Math.max(w[i], c.length + 3))));
    return w;
  }, [rows, columns]);
  const template = `6ch ${widths.map((w) => `${w}ch`).join(" ")}`;
  const virtualizer = useVirtualizer({ count: body.length, getScrollElement: () => scroller.current, estimateSize: () => ROW_H, overscan: 20, paddingStart: ROW_H });
  const cells = (r: string[] | undefined) => Array.from({ length: columns }, (_, i) => <span key={i} className="rich-cell" title={(r?.[i] ?? "").length > MAX_CELL_CH - 2 ? r?.[i] : undefined}>{r?.[i] ?? ""}</span>);
  return (
    <div className="rich-table" style={{ height: virtualizer.getTotalSize(), minWidth: "max-content" }} role="table">
      <div className="rich-row rich-head" style={{ gridTemplateColumns: template, height: ROW_H }} role="row">
        <span className="rich-cell rich-n">#</span>
        {cells(head)}
      </div>
      {virtualizer.getVirtualItems().map((item) => (
        <div key={item.key} className="rich-row" style={{ gridTemplateColumns: template, height: ROW_H, transform: `translateY(${item.start}px)` }} role="row">
          <span className="rich-cell rich-n">{item.index + 1}</span>
          {cells(body[item.index])}
        </div>
      ))}
    </div>
  );
}

type Loaded =
  | { kind: "md"; html: string }
  | { kind: "mermaid"; source: string }
  | { kind: "table"; rows: string[][] }
  | { kind: "lines"; lines: string[] };

/** Vista con formato del visor: Markdown pintado, diagrama Mermaid, tabla CSV/TSV o JSON
 * indentado. Lee el fichero entero hasta el tope de Rust y avisa si se cortó. */
export function RichView({ viewId, language, onNotice }: { viewId: number; language: string; onNotice: (text: string) => void }) {
  const t = useT();
  const scroller = useRef<HTMLDivElement>(null);
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setLoaded(null);
    setError(null);
    const load = async (): Promise<Loaded> => {
      if (language === "md") {
        const r = await api.viewMarkdown(viewId);
        if (r.truncated) onNotice(t("view.richTruncated"));
        return { kind: "md", html: r.text };
      }
      const r = await api.viewText(viewId);
      if (r.truncated) onNotice(t("view.richTruncated"));
      if (language === "mermaid") return { kind: "mermaid", source: r.text };
      if (language === "json") return { kind: "lines", lines: prettyJson(r.text).split("\n") };
      const sep = language === "tsv" ? "\t" : csvSeparator(r.text.split("\n", 1)[0]);
      return { kind: "table", rows: parseTable(r.text.replace(/^﻿/, ""), sep) };
    };
    load()
      .then((l) => alive && setLoaded(l))
      .catch((e) => alive && setError(e instanceof SyntaxError ? `${t("view.jsonError")}: ${e.message}` : errorText(t, e)));
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [viewId, language]);

  return (
    <div ref={scroller} className="viewer-body rich-body" data-mode="rich" data-kind={loaded?.kind} tabIndex={0}>
      {error && <p className="field-error viewer-msg" role="alert">{error}</p>}
      {!error && !loaded && <p className="muted rich-pad">{t("view.rendering")}</p>}
      {loaded?.kind === "md" && <MarkdownView html={loaded.html} />}
      {loaded?.kind === "mermaid" && <MermaidDiagram source={loaded.source} />}
      {loaded?.kind === "lines" && <LinesView lines={loaded.lines} language="json" scroller={scroller} />}
      {loaded?.kind === "table" && <TableView rows={loaded.rows} scroller={scroller} />}
    </div>
  );
}
