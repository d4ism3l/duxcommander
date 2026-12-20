import { useEffect, useState } from "react";
import { DatabaseZap, Info, Keyboard, Layers, LayoutPanelLeft, MousePointerClick, Paintbrush, PanelsTopLeft, PlugZap, RefreshCw, Search, SquareTerminal, X, type LucideIcon } from "lucide-react";

import { COMMANDS, DESKTOP_KEYS, buildKeymap, keysOf } from "../commands";
import { DEFAULT_SETTINGS } from "../defaults";
import { errorText } from "../errors";
import { comboFromEvent, formatDate, formatSize, safeName } from "../format";
import { api, type IndexStatus, type Settings } from "../ipc";
import { ACCENTS, PALETTES, contrast, resolveTokens } from "../palettes";
import { TERM_THEMES, termFont, termTheme } from "../features/term/themes";
import { QueueMediaView } from "../features/queue/Media";
import { isDark, localeOf, resetSection, setSetting, updateSettings, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDialog } from "./Chrome";
import { ThirdParty } from "./ThirdParty";

type Section = "appearance" | "panels" | "interface" | "behavior" | "queue" | "search" | "terminal" | "connections";

type Item =
  | { kind: "bool"; key: string }
  | { kind: "select"; key: string; options: string[] }
  | { kind: "range"; key: string; min: number; max: number; unit: string; step?: number; manual?: boolean }
  | { kind: "text"; key: string; mono?: boolean }
  | { kind: "lines"; key: string; placeholder?: string }
  | { kind: "indexStatus"; key: string }
  | { kind: "queueMedia"; key: string }
  | { kind: "termTheme"; key: string }
  | { kind: "program"; key: string }
  | { kind: "palette"; key: string }
  | { kind: "accent"; key: string }
  | { kind: "columnSet"; key: string };

interface Page {
  id: Section;
  icon: LucideIcon;
  items: Item[];
}

/** Esquema de los ajustes: cada fase añade aquí sus entradas y el diálogo las pinta solo. */
const PAGES: Page[] = [
  {
    id: "appearance", icon: Paintbrush,
    items: [
      { kind: "select", key: "mode", options: ["system", "light", "dark"] },
      { kind: "palette", key: "palette" },
      { kind: "accent", key: "accent" },
      { kind: "text", key: "font_family" },
      { kind: "range", key: "font_size", min: 10, max: 22, unit: "px" },
      { kind: "range", key: "icon_size", min: 12, max: 32, unit: "px" },
      { kind: "range", key: "row_height", min: 18, max: 44, unit: "px" },
      { kind: "range", key: "radius", min: 0, max: 14, unit: "px" },
      { kind: "bool", key: "show_icons" },
      { kind: "bool", key: "colored_icons" },
      { kind: "bool", key: "bold_dirs" },
      { kind: "bool", key: "striped_rows" },
      { kind: "bool", key: "grid_lines" },
      { kind: "bool", key: "animations" },
    ],
  },
  {
    id: "panels", icon: PanelsTopLeft,
    items: [
      { kind: "select", key: "layout", options: ["horizontal", "vertical"] },
      { kind: "bool", key: "show_hidden" },
      { kind: "bool", key: "dirs_first" },
      { kind: "select", key: "sort", options: ["name", "ext", "size", "date"] },
      { kind: "bool", key: "descending" },
      { kind: "select", key: "default_view", options: ["full", "brief", "thumbs"] },
      { kind: "columnSet", key: "default_columns" },
      { kind: "bool", key: "show_parent_row" },
      { kind: "bool", key: "show_git" },
      { kind: "bool", key: "thumbnails" },
      { kind: "range", key: "thumb_size", min: 64, max: 256, unit: "px", step: 32 },
      { kind: "bool", key: "thumb_external" },
      { kind: "bool", key: "thumb_cache" },
      { kind: "bool", key: "thumb_cache_private" },
      { kind: "range", key: "thumb_max_mb", min: 1, max: 500, unit: "MB" },
      { kind: "bool", key: "show_ext" },
      { kind: "bool", key: "show_size" },
      { kind: "bool", key: "show_date" },
      { kind: "bool", key: "show_attr" },
      { kind: "bool", key: "show_comment" },
      { kind: "select", key: "size_format", options: ["short", "bytes"] },
      { kind: "select", key: "date_format", options: ["iso", "locale", "relative"] },
    ],
  },
  {
    id: "interface", icon: LayoutPanelLeft,
    items: [
      { kind: "select", key: "language", options: ["es", "en"] },
      { kind: "bool", key: "menu_bar" },
      { kind: "bool", key: "toolbar" },
      { kind: "range", key: "toolbar_frequent", min: 0, max: 8, unit: "" },
      { kind: "bool", key: "drive_bar" },
      { kind: "bool", key: "tab_bar" },
      { kind: "bool", key: "status_line" },
      { kind: "bool", key: "command_line" },
      { kind: "bool", key: "fn_bar" },
      { kind: "bool", key: "side_bar" },
      { kind: "bool", key: "start_maximized" },
      { kind: "bool", key: "autostart" },
      { kind: "select", key: "autostart_mode", options: ["tray", "minimized", "maximized", "normal"] },
      { kind: "bool", key: "close_to_tray" },
    ],
  },
  {
    id: "behavior", icon: MousePointerClick,
    items: [
      { kind: "select", key: "quick_search", options: ["typing", "ctrl_alt", "off"] },
      { kind: "select", key: "quick_match", options: ["start", "contains", "end"] },
      { kind: "bool", key: "quick_highlight" },
      { kind: "bool", key: "quick_filter" },
      { kind: "bool", key: "enter_opens_with_system" },
      { kind: "bool", key: "space_moves_down" },
      { kind: "select", key: "right_click", options: ["menu", "select"] },
      { kind: "bool", key: "restore_tabs" },
      { kind: "bool", key: "delete_to_trash" },
      { kind: "select", key: "default_conflict", options: ["ask", "skip", "overwrite", "overwrite_older", "keep_both"] },
      { kind: "bool", key: "verify_copy" },
      { kind: "bool", key: "durable_copy" },
      { kind: "range", key: "speed_limit_kb", min: 0, max: 102400, unit: "kB/s" },
      { kind: "range", key: "max_jobs", min: 0, max: 16, unit: "" },
      { kind: "bool", key: "copy_comments" },
      { kind: "program", key: "editor" },
      { kind: "bool", key: "confirm_delete" },
      { kind: "bool", key: "confirm_overwrite" },
    ],
  },
  {
    id: "queue", icon: Layers,
    items: [
      { kind: "select", key: "mode", options: ["auto", "manual"] },
      { kind: "range", key: "parallel_devices", min: 1, max: 8, unit: "", manual: true },
      { kind: "range", key: "small_workers", min: 1, max: 32, unit: "", manual: true },
      { kind: "bool", key: "batches_parallel" },
      { kind: "range", key: "same_device", min: 1, max: 8, unit: "", manual: true },
      { kind: "queueMedia", key: "media" },
    ],
  },
  {
    id: "search", icon: DatabaseZap,
    items: [
      { kind: "bool", key: "index_enabled" },
      { kind: "indexStatus", key: "index_status" },
      { kind: "lines", key: "index_roots" },
      { kind: "lines", key: "index_excluded" },
      { kind: "range", key: "index_refresh_hours", min: 1, max: 168, unit: "h" },
    ],
  },
  {
    id: "terminal", icon: SquareTerminal,
    items: [
      { kind: "termTheme", key: "theme" },
      { kind: "text", key: "font_family", mono: true },
      { kind: "range", key: "font_size", min: 8, max: 32, unit: "px" },
      { kind: "range", key: "line_height", min: 100, max: 200, unit: "%", step: 5 },
      { kind: "select", key: "cursor_style", options: ["block", "bar", "underline"] },
      { kind: "bool", key: "cursor_blink" },
      { kind: "range", key: "scrollback", min: 500, max: 100000, unit: "", step: 500 },
      { kind: "bool", key: "copy_on_select" },
    ],
  },
  {
    id: "connections", icon: PlugZap,
    items: [
      { kind: "bool", key: "auto_reconnect" },
      { kind: "range", key: "reconnect_attempts", min: 1, max: 20, unit: "" },
      { kind: "range", key: "reconnect_delay", min: 1, max: 60, unit: "s" },
      { kind: "bool", key: "restore_remote" },
      { kind: "bool", key: "track_term_dir" },
      { kind: "bool", key: "restore_terminals" },
      { kind: "text", key: "backup_key", mono: true },
    ],
  },
];

const FONT_SUGGESTIONS = [
  "Inter", "Segoe UI", "Ubuntu", "Noto Sans", "Cantarell", "Roboto", "DejaVu Sans", "Liberation Sans", "Open Sans",
  "JetBrains Mono", "Cascadia Mono", "Fira Code", "DejaVu Sans Mono", "Ubuntu Mono", "Consolas",
];

const MONO_SUGGESTIONS = [
  "JetBrains Mono", "Cascadia Code", "Cascadia Mono", "Fira Code", "Fira Mono", "Source Code Pro", "Hack", "Iosevka",
  "DejaVu Sans Mono", "Ubuntu Mono", "Liberation Mono", "Noto Sans Mono", "Menlo", "Consolas", "monospace",
];

const LANGUAGE_NAMES: Record<string, string> = { es: "Español", en: "English" };

function PalettePicker({ value, onPick }: { value: string; onPick: (id: string) => void }) {
  const dark = useSettings(isDark);
  return (
    <div className="palette-grid" role="radiogroup">
      {PALETTES.map((p) => {
        const k = p[dark ? "dark" : "light"];
        return (
          <button key={p.id} type="button" role="radio" aria-checked={value === p.id} className="palette-card" data-on={value === p.id || undefined} onClick={() => onPick(p.id)}>
            <span className="swatch" style={{ background: k.bg, borderColor: k.border }}>
              <span className="swatch-bar" style={{ background: k.bar }} />
              <span className="swatch-panel" style={{ background: k.panel }}>
                <span className="swatch-line" style={{ background: k.text }} />
                <span className="swatch-line short" style={{ background: k.text2 }} />
                <span className="swatch-line sel" style={{ background: k.accent }} />
              </span>
            </span>
            <span className="palette-name">{p.name}</span>
          </button>
        );
      })}
    </div>
  );
}

function AccentPicker({ value, onPick }: { value: string; onPick: (hex: string) => void }) {
  const t = useT();
  const state = useSettings();
  const tokens = resolveTokens(state.settings.appearance.palette, isDark(state), value);
  const panelHex = /^#[0-9a-f]{6}$/i.test(tokens.panel) ? tokens.panel : null;
  const ratio = value && panelHex ? contrast(value, panelHex) : null;
  return (
    <div className="accent-row">
      <button type="button" className="chip" data-on={!value || undefined} onClick={() => onPick("")}>{t("common.default")}</button>
      {ACCENTS.map((hex) => (
        <button key={hex} type="button" className="accent-dot" aria-label={hex} title={hex} data-on={value.toLowerCase() === hex.toLowerCase() || undefined} style={{ background: hex }} onClick={() => onPick(hex)} />
      ))}
      <input type="color" aria-label={t("set.appearance.accent")} value={value || tokens.accent.slice(0, 7)} onChange={(e) => onPick(e.target.value)} />
      {ratio != null && <span className="muted" title="WCAG">{ratio.toFixed(1)}:1</span>}
    </div>
  );
}

/** Elección del esquema de color con una muestra de cada uno y una vista previa con la fuente y el tamaño. */
function TermThemePicker({ value, onPick }: { value: string; onPick: (id: string) => void }) {
  const t = useT();
  const term = useSettings((s) => s.settings.terminal);
  useSettings(isDark);
  const current = termTheme(term.theme);
  const ansi = ["red", "green", "yellow", "blue", "magenta", "cyan"] as const;
  return (
    <div className="term-themes">
      <div className="term-theme-grid" role="radiogroup">
        {TERM_THEMES.map((id) => {
          const k = termTheme(id);
          return (
            <button key={id} type="button" role="radio" aria-checked={value === id} className="term-theme" data-on={value === id || undefined} onClick={() => onPick(id)}>
              <span className="term-swatch" style={{ background: k.background, color: k.foreground }}>
                <span>$_</span>
                <span className="term-dots">
                  {ansi.map((c) => <i key={c} style={{ background: k[c] }} />)}
                </span>
              </span>
              <span className="palette-name">{t(`opt.term.${id}`)}</span>
            </button>
          );
        })}
      </div>
      <pre
        className="term-preview"
        aria-label={t("set.terminal.preview")}
        style={{ background: current.background, color: current.foreground, fontFamily: termFont(term), fontSize: term.font_size, lineHeight: term.line_height / 100 }}
      >
        <span style={{ color: current.green }}>yo@servidor</span>:<span style={{ color: current.blue }}>~/proyectos</span>$ ls -la{"\n"}
        <span style={{ color: current.blue }}>docs</span>  <span style={{ color: current.green }}>build.sh</span>  notas.txt  <span style={{ color: current.red }}>error.log</span>{"\n"}
        <span style={{ color: current.green }}>yo@servidor</span>:<span style={{ color: current.blue }}>~/proyectos</span>$ <span className="term-preview-cursor" data-style={term.cursor_style} style={{ background: term.cursor_style === "block" ? current.cursor : undefined, borderColor: current.cursor }}>{" "}</span>
      </pre>
    </div>
  );
}

/** Lista editable de una entrada por línea; se guarda al salir del campo. */
function LinesInput({ id, value, placeholder, onSave }: { id: string; value: string[]; placeholder?: string; onSave: (lines: string[]) => void }) {
  const [text, setText] = useState(value.join("\n"));
  useEffect(() => setText(value.join("\n")), [value]);
  const save = () => onSave(text.split("\n").map((l) => l.trim()).filter(Boolean));
  return <textarea id={id} rows={4} value={text} spellCheck={false} placeholder={placeholder} onChange={(e) => setText(e.target.value)} onBlur={save} />;
}

/** Estado de los índices de nombres, consultado cada segundo mientras se ve. */
function IndexStatusView() {
  const t = useT();
  const enabled = useSettings((s) => s.settings.search.index_enabled);
  const locale = useSettings((s) => localeOf(s.settings));
  const [list, setList] = useState<IndexStatus[]>([]);
  useEffect(() => {
    let alive = true;
    const poll = () => api.indexStatus().then((l) => alive && setList(l)).catch(() => {});
    poll();
    const timer = setInterval(poll, 1000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [enabled]);
  if (!enabled) return <p className="muted">{t("set.search.index_status.off")}</p>;
  return (
    <div className="index-status">
      {list.map((s) => (
        <div key={s.root} className="index-row">
          <span className="index-root" title={s.root}>{s.root}</span>
          <span className="muted">
            {s.error ? errorText(t, s.error)
              : s.building ? t("set.search.index_status.building", { n: s.scanned.toLocaleString(locale) })
              : s.built_ms == null ? t("set.search.index_status.waiting")
              : t("set.search.index_status.ready", {
                n: s.entries.toLocaleString(locale), size: formatSize(s.memory, "short", locale), time: formatDate(s.updated_ms, "relative", locale),
              })}
          </span>
        </div>
      ))}
      <button type="button" className="btn" disabled={!list.length || list.some((s) => s.building)} onClick={() => api.indexRebuild()}>
        <RefreshCw size={13} aria-hidden /> {t("set.search.index_status.rebuild")}
      </button>
    </div>
  );
}

function ItemRow({ page, item }: { page: Section; item: Item }) {
  const t = useT();
  const section = useSettings((s) => s.settings[page]) as unknown as Record<string, string | number | boolean | string[]>;
  const value = section[item.key];
  const columnSets = useSettings((s) => s.settings.column_sets);
  const label = t(`set.${page}.${item.key}`);
  const hintKey = `set.${page}.${item.key}.hint`;
  const hint = t(hintKey);
  const id = `set-${page}-${item.key}`;
  const set = (v: string | number | boolean | string[]) =>
    setSetting(page, item.key as keyof Settings[Section], v as never);
  const stacked = item.kind === "palette" || item.kind === "accent" || item.kind === "termTheme" || item.kind === "lines" || item.kind === "indexStatus" || item.kind === "queueMedia";
  const locked = item.kind === "range" && item.manual && section.mode !== "manual";

  return (
    <div className="setting" data-stacked={stacked || undefined} data-locked={locked || undefined}>
      <div className="setting-text">
        <label htmlFor={id}>{label}</label>
        {hint !== hintKey && <p className="muted">{hint}</p>}
      </div>
      <div className="setting-control">
        {item.kind === "bool" && (
          <input id={id} type="checkbox" role="switch" className="switch" checked={Boolean(value)} onChange={(e) => set(e.target.checked)} />
        )}
        {item.kind === "select" && (
          <select id={id} value={String(value)} onChange={(e) => set(e.target.value)}>
            {item.options.map((o) => (
              <option key={o} value={o}>{item.key === "language" ? LANGUAGE_NAMES[o] : t(`opt.${page === "terminal" ? "cursor." : ""}${o}`)}</option>
            ))}
          </select>
        )}
        {item.kind === "columnSet" && (
          <select id={id} value={String(value)} onChange={(e) => set(e.target.value)}>
            <option value="">{t("set.panels.default_columns.none")}</option>
            {columnSets.map((c) => (
              <option key={c.name} value={c.name}>{safeName(c.name)}</option>
            ))}
          </select>
        )}
        {item.kind === "range" && (
          <>
            <input id={id} type="range" min={item.min} max={item.max} step={item.step ?? 1} value={Number(value)} disabled={locked} onChange={(e) => set(Number(e.target.value))} />
            <output htmlFor={id}>{String(value)} {item.unit}</output>
          </>
        )}
        {item.kind === "text" && (
          <>
            <input id={id} type="text" list={`${id}-list`} value={String(value)} maxLength={120} spellCheck={false} placeholder={item.mono ? t("set.terminal.font_family.placeholder") : "system-ui"} onChange={(e) => set(e.target.value.replace(/[;{}<>"]/g, ""))} />
            <datalist id={`${id}-list`}>
              {(item.mono ? MONO_SUGGESTIONS : FONT_SUGGESTIONS).map((f) => <option key={f} value={f} />)}
            </datalist>
          </>
        )}
        {item.kind === "program" && (
          <input id={id} type="text" value={String(value)} maxLength={4096} spellCheck={false} placeholder={t("set.program.system")} onChange={(e) => set(e.target.value.replace(/[\u0000-\u001f]/g, ""))} />
        )}
        {item.kind === "palette" && <PalettePicker value={String(value)} onPick={set} />}
        {item.kind === "accent" && <AccentPicker value={String(value)} onPick={set} />}
        {item.kind === "termTheme" && <TermThemePicker value={String(value)} onPick={set} />}
        {item.kind === "lines" && <LinesInput id={id} value={value as string[]} placeholder={t(`set.${page}.${item.key}.placeholder`)} onSave={set} />}
        {item.kind === "indexStatus" && <IndexStatusView />}
        {item.kind === "queueMedia" && <QueueMediaView />}
      </div>
    </div>
  );
}

function KeysPage({ query }: { query: string }) {
  const t = useT();
  const keys = useSettings((s) => s.settings.keys);
  const [capturing, setCapturing] = useState<string | null>(null);
  const [conflict, setConflict] = useState<string | null>(null);

  useEffect(() => {
    if (!capturing) return;
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setCapturing(null);
        return;
      }
      const combo = comboFromEvent(e);
      if (!combo) return;
      const owner = buildKeymap(keys).get(combo);
      if (owner && owner !== capturing) {
        setConflict(t("keys.conflict", { title: t(`cmd.${owner}`) }));
        return;
      }
      updateSettings((d) => {
        d.keys[capturing] = combo;
      });
      setCapturing(null);
      setConflict(null);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [capturing, keys, t]);

  const list = COMMANDS.filter((c) => !c.internal && c.run).filter((c) => !query || t(`cmd.${c.id}`).toLowerCase().includes(query) || c.id.includes(query));
  return (
    <>
      <p className="muted">{t("keys.hint")}</p>
      {conflict && <p className="field-error" role="alert">{conflict}</p>}
      <div className="keys-list">
        {list.map((c) => {
          const current = keysOf(c.id, keys);
          const changed = c.id in keys;
          return (
            <div key={c.id} className="key-row">
              <span className="key-title">
                {t(`cmd.${c.id}`)}<span className="palette-id">{c.id}</span>
                {current.some((k) => DESKTOP_KEYS.has(k)) && (
                  <span className="key-desktop" title={t("keys.desktop.hint")}>{t("keys.desktop", { keys: current.filter((k) => DESKTOP_KEYS.has(k)).join(", ") })}</span>
                )}
              </span>
              <button type="button" className="key-combo" data-on={capturing === c.id || undefined} onClick={() => { setConflict(null); setCapturing(c.id); }}>
                {capturing === c.id ? t("keys.press") : current.join("  ·  ") || t("keys.none")}
              </button>
              <button
                type="button"
                className="btn ghost"
                disabled={!changed}
                aria-label={t("common.default")}
                title={t("common.default")}
                onClick={() => updateSettings((d) => { delete d.keys[c.id]; })}
              >
                <X size={13} aria-hidden />
              </button>
            </div>
          );
        })}
      </div>
      <button type="button" className="btn" onClick={() => updateSettings((d) => { d.keys = {}; })}>{t("keys.resetAll")}</button>
    </>
  );
}

export function SettingsDialog() {
  const t = useT();
  const open = useUi((s) => s.settingsOpen);
  const pageId = useUi((s) => s.settingsPage);
  const settings = useSettings((s) => s.settings);
  const [query, setQuery] = useState("");
  const close = () => useUi.setState({ settingsOpen: false });
  const dialog = useDialog(open, close);
  const q = query.trim().toLowerCase();

  const matches = (page: Page) => page.items.filter((i) => t(`set.${page.id}.${i.key}`).toLowerCase().includes(q));
  const searchResults = q ? PAGES.map((p) => ({ page: p, items: matches(p) })).filter((r) => r.items.length) : [];
  const page = PAGES.find((p) => p.id === pageId);
  const nav: { id: string; icon: LucideIcon }[] = [...PAGES, { id: "keys", icon: Keyboard }, { id: "about", icon: Info }];

  return (
    <dialog {...dialog} className="dialog settings" aria-labelledby="settings-title">
      {open && (
        <div className="settings-layout">
          <aside className="settings-nav">
            <h2 id="settings-title">{t("settings.title")}</h2>
            <label className="settings-search">
              <Search size={14} aria-hidden />
              <input type="search" placeholder={t("settings.search")} aria-label={t("settings.search")} value={query} onChange={(e) => setQuery(e.target.value)} />
            </label>
            {nav.map(({ id, icon: Icon }) => (
              <button key={id} type="button" className="nav-item" data-on={(!q && pageId === id) || undefined} onClick={() => { setQuery(""); useUi.setState({ settingsPage: id }); }}>
                <Icon size={16} aria-hidden />
                {t(`settings.page.${id}`)}
              </button>
            ))}
          </aside>
          <div className="settings-body">
            <header className="settings-head">
              <h3>{q ? t("common.search") : t(`settings.page.${pageId}`)}</h3>
              <button type="button" className="btn ghost" aria-label={t("common.close")} onClick={close}><X size={16} aria-hidden /></button>
            </header>
            <div className="settings-scroll">
              {q && pageId !== "keys" ? (
                searchResults.length ? (
                  searchResults.map(({ page: p, items }) => (
                    <section key={p.id}>
                      <h4>{t(`settings.page.${p.id}`)}</h4>
                      {items.map((i) => <ItemRow key={i.key} page={p.id} item={i} />)}
                    </section>
                  ))
                ) : (
                  <p className="muted">{t("settings.noResults")}</p>
                )
              ) : page ? (
                <>
                  {page.items.map((i) => <ItemRow key={i.key} page={page.id} item={i} />)}
                  <button
                    type="button"
                    className="btn"
                    disabled={JSON.stringify(settings[page.id]) === JSON.stringify(DEFAULT_SETTINGS[page.id])}
                    onClick={() => resetSection(page.id)}
                  >
                    {t("common.reset")}
                  </button>
                </>
              ) : pageId === "keys" ? (
                <KeysPage query={q} />
              ) : (
                <div className="about">
                  <img className="about-logo" src="/logo-128.png" width={72} height={72} alt="" />
                  <h4>DuxCommander</h4>
                  <p>{t("about.text")}</p>
                  <p className="muted">{t("about.version", { version: __APP_VERSION__ })}</p>
                  <p className="muted">{t("about.credits")}</p>
                  <ThirdParty />
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </dialog>
  );
}
