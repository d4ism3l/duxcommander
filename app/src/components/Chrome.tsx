import { useEffect, useRef, useState } from "react";
import {
  ArrowLeft, ArrowLeftRight, ArrowRight, ArrowUp, ChevronRight, Columns2, Link, Package, Tag, Wrench, Command as CommandIcon, Eye, EyeOff, FolderPlus,
  Home, Moon, Palette, RefreshCw, Search, PanelRight, Settings as SettingsIcon, SquareTerminal, Sun, Terminal, type LucideIcon, LayoutGrid, List, Pin, RotateCcw, Sparkles,
} from "lucide-react";
import { safeName } from "../format";

import { COMMANDS, FN_BAR, MENUS, command, contextMenuFor, runCommand, shownKey, type ContextItem, type ContextTarget } from "../commands";
import { errorText } from "../errors";
import { activeTab, entryIndexOfRow, getEntry, goTo, usePanels } from "../store/panels";
import { isDark, updateSettings, useSettings, useT } from "../store/settings";
import { hideFrequent, resetFrequent, topFrequent, useFrequent } from "../store/frequent";
import { toast, useUi } from "../store/ui";
import { sideCount, sideVisible, useSidebar } from "../store/sidebar";
import { focusTerminal, sendToTerminal } from "../features/term/sessions";
import { RemoteMenu } from "./Remote";
import { UserButtons, UserMenu } from "../features/user/Bar";
import { commandIcon } from "../commandIcons";

/** Hueco fijo para el icono del comando, así los títulos quedan alineados aunque falte alguno. */
export function MenuIcon({ id, icon }: { id?: string; icon?: LucideIcon }) {
  const Icon = icon ?? (id ? commandIcon(id) : undefined);
  return <span className="menu-icon" aria-hidden>{Icon && <Icon size={15} strokeWidth={1.75} />}</span>;
}

export function MenuBar() {
  const t = useT();
  const open = useUi((s) => s.openMenu);
  const keys = useSettings((s) => s.settings.keys);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open || (open !== "user" && !MENUS.some((m) => m.id === open))) return;
    const close = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) useUi.setState({ openMenu: null });
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [open]);

  return (
    <nav className="menu-bar" ref={ref} aria-label="Menú principal">
      {MENUS.map((menu) => (
        <div key={menu.id} className="menu">
          <button
            className="menu-title"
            aria-haspopup="menu"
            aria-expanded={open === menu.id}
            data-on={open === menu.id || undefined}
            onClick={() => useUi.setState({ openMenu: open === menu.id ? null : menu.id })}
            onMouseEnter={() => open && open !== menu.id && useUi.setState({ openMenu: menu.id })}
          >
            {t(menu.title)}
          </button>
          {open === menu.id && (
            <div className="menu-popup" role="menu">
              {menu.items.map((id, i) => {
                if (id == null) return <div key={`sep${i}`} className="menu-sep" role="separator" />;
                const c = command(id);
                const pending = !c?.run;
                return (
                  <button
                    key={id}
                    role="menuitem"
                    className="menu-item"
                    data-pending={pending || undefined}
                    onClick={() => {
                      useUi.setState({ openMenu: null });
                      runCommand(id);
                    }}
                  >
                    <MenuIcon id={id} />
                    <span className="menu-label">{t(`cmd.${id}`)}</span>
                    <span className="menu-key">{pending ? t("phase.pending", { phase: c?.phase ?? "" }) : shownKey(id, keys)}</span>
                  </button>
                );
              })}
            </div>
          )}
        </div>
      ))}
      <UserMenu />
    </nav>
  );
}

/** Qué hay bajo el cursor del panel activo, para decidir qué enseña el menú contextual. */
function contextTarget(): ContextTarget {
  const tab = activeTab(usePanels.getState().activeSide);
  const listing = tab.listing;
  const index = listing ? entryIndexOfRow(tab, tab.cursor) : -1;
  const entry = listing && index >= 0 ? getEntry(listing.id, index) : undefined;
  return {
    entry: !!entry,
    dir: !!entry?.dir,
    archive: !!entry && !entry.dir && entry.cat === "archive",
    inArchive: !!listing?.archive,
    archiveWritable: !!listing?.archive_writable,
    remote: !!listing?.remote,
  };
}

/** Lleva el foco entre los botones de un menú con las flechas; Izquierda y Derecha abren y cierran submenús. */
function menuArrows(e: React.KeyboardEvent<HTMLDivElement>, onLeft?: () => void): void {
  if (e.key === "ArrowLeft" && onLeft) {
    e.preventDefault();
    e.stopPropagation();
    onLeft();
    return;
  }
  if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
  e.preventDefault();
  e.stopPropagation();
  const items = [...e.currentTarget.querySelectorAll<HTMLElement>(":scope > button, :scope > .menu-sub > button")];
  const i = items.indexOf(document.activeElement as HTMLElement);
  items[(i + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
}

export function ContextMenu() {
  const t = useT();
  const at = useUi((s) => s.contextMenu);
  const keys = useSettings((s) => s.settings.keys);
  const ref = useRef<HTMLDivElement>(null);
  const [openSub, setOpenSub] = useState<string | null>(null);
  const [items, setItems] = useState<ContextItem[]>([]);

  useEffect(() => {
    if (!at) return;
    setItems(contextMenuFor(contextTarget()));
    setOpenSub(null);
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent ? e.key === "Escape" : !ref.current?.contains(e.target as Node)) useUi.setState({ contextMenu: null });
    };
    window.addEventListener("mousedown", close, true);
    window.addEventListener("keydown", close, true);
    window.addEventListener("blur", close);
    requestAnimationFrame(() => ref.current?.querySelector<HTMLElement>("button")?.focus());
    return () => {
      window.removeEventListener("mousedown", close, true);
      window.removeEventListener("keydown", close, true);
      window.removeEventListener("blur", close);
    };
  }, [at]);

  if (!at) return null;
  const run = (id: string) => {
    useUi.setState({ contextMenu: null });
    runCommand(id);
  };
  const entry = (id: string) => {
    const c = command(id);
    return (
      <button key={id} role="menuitem" className="menu-item" data-pending={!c?.run || undefined} onClick={() => run(id)}>
        <MenuIcon id={id} />
        <span className="menu-label">{t(`cmd.${id}`)}</span>
        <span className="menu-key">{c?.run ? shownKey(id, keys) : t("phase.pending", { phase: c?.phase ?? "" })}</span>
      </button>
    );
  };
  const openAndFocus = (sub: string, el: HTMLElement | null) => {
    setOpenSub(sub);
    requestAnimationFrame(() => el?.parentElement?.querySelector<HTMLElement>(".menu-popup button")?.focus());
  };
  const left = Math.min(at.x, window.innerWidth - 330);
  const top = Math.min(at.y, window.innerHeight - 30 * items.length - 8);
  const subLeft = left + 290 + 300 > window.innerWidth;
  return (
    <div
      ref={ref}
      className="menu-popup context-menu"
      role="menu"
      style={{ left: Math.max(4, left), top: Math.max(4, top) }}
      onKeyDown={(e) => menuArrows(e)}
    >
      {items.map((item, i) => {
        if (item == null) return <div key={`sep${i}`} className="menu-sep" role="separator" />;
        if (typeof item === "string") return entry(item);
        const open = openSub === item.sub;
        return (
          <div key={item.sub} className="menu-sub" onMouseEnter={() => setOpenSub(item.sub)}>
            <button
              role="menuitem"
              className="menu-item"
              aria-haspopup="menu"
              aria-expanded={open}
              data-open={open || undefined}
              onClick={(e) => openAndFocus(item.sub, e.currentTarget)}
              onKeyDown={(e) => {
                if (e.key === "ArrowRight" || e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  e.stopPropagation();
                  openAndFocus(item.sub, e.currentTarget);
                }
              }}
            >
              <MenuIcon icon={SUB_ICONS[item.sub]} />
              <span className="menu-label">{t(item.sub)}</span>
              <ChevronRight className="menu-key" size={14} aria-hidden />
            </button>
            {open && (
              <div
                className="menu-popup menu-subpopup"
                role="menu"
                data-left={subLeft || undefined}
                onKeyDown={(e) => menuArrows(e, () => {
                  setOpenSub(null);
                  (e.currentTarget.parentElement?.querySelector(":scope > button") as HTMLElement | null)?.focus();
                })}
              >
                {item.items.map(entry)}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

const SUB_ICONS: Record<string, LucideIcon> = { "ctx.archive": Package, "ctx.tools": Wrench, "ctx.links": Link, "ctx.tags": Tag };

function ToolButton({ id, icon: Icon, on }: { id: string; icon: LucideIcon; on?: boolean }) {
  const t = useT();
  const keys = useSettings((s) => s.settings.keys);
  const c = command(id);
  const key = shownKey(id, keys);
  const title = `${t(`cmd.${id}`)}${key ? ` (${key})` : ""}${c?.run ? "" : ` · ${t("phase.pending", { phase: c?.phase ?? "" })}`}`;
  return (
    <button className="tool" title={title} aria-label={title} data-pending={!c?.run || undefined} data-on={on || undefined} onClick={() => runCommand(id)}>
      <Icon size={17} strokeWidth={1.75} aria-hidden />
    </button>
  );
}

/** Comandos con botón fijo en la barra: nunca se repiten entre los frecuentes. */
const FIXED_TOOLS = new Set([
  "dux.nav.back", "dux.nav.forward", "dux.nav.parent", "dux.nav.home", "dux.view.refresh", "dux.ops.mkdir", "dux.view.toggleHidden",
  "dux.view.thumbs", "dux.view.swapPanels", "dux.view.toggleLayout", "dux.search.files", "dux.term.new", "dux.term.newLocal",
  "dux.app.palette", "dux.theme.nextPalette", "dux.theme.toggle", "dux.app.settings", "dux.side.toggle",
]);

/** Botón de la barra lateral: la muestra u oculta y enseña cuántos visores y ficheros guarda. */
function SideBarButton() {
  const t = useT();
  const keys = useSettings((s) => s.settings.keys);
  const enabled = useSettings((s) => s.settings.interface.side_bar);
  const count = sideCount(useSidebar((s) => s.minimized), useSettings((s) => s.settings.pinned_files));
  const shown = sideVisible(enabled, count, useSidebar((s) => s.forced));
  const key = shownKey("dux.side.toggle", keys);
  const title = `${t("cmd.dux.side.toggle")}${key ? ` (${key})` : ""}${count ? "" : ` · ${t("side.empty")}`}`;
  return (
    <button className="tool tool-badged" title={title} aria-label={title} aria-pressed={shown} data-on={shown || undefined} onClick={() => runCommand("dux.side.toggle")}>
      <PanelRight size={17} strokeWidth={1.75} aria-hidden />
      {count > 0 && <span className="tool-badge">{count}</span>}
    </button>
  );
}

/** Botones de los comandos más usados que no están ya en la barra; clic derecho para fijarlos u ocultarlos. */
function FrequentButtons() {
  const t = useT();
  const n = useSettings((s) => s.settings.interface.toolbar_frequent);
  const buttons = useSettings((s) => s.settings.buttons);
  const counts = useFrequent((s) => s.counts);
  const hidden = useFrequent((s) => s.hidden);
  const [menu, setMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menu) return;
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent ? e.key === "Escape" : !ref.current?.contains(e.target as Node)) setMenu(null);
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
  }, [menu]);

  const pinned = new Set(buttons.map((b) => b.command).filter(Boolean));
  const exclude = new Set([...FIXED_TOOLS, ...pinned]);
  const ids = topFrequent({ counts, hidden }, n, exclude, (id) => !!command(id)?.run);
  if (!ids.length) return null;

  const pin = (id: string) => {
    updateSettings((d) => {
      d.buttons.push({ title: t(`cmd.${id}`), command: id, program: "", args: "", dir: "", icon: "" });
    });
    setMenu(null);
  };
  const act = (run: () => void) => {
    run();
    setMenu(null);
  };

  return (
    <>
      <span className="tool-sep" />
      <span className="tool-frequent" role="group" aria-label={t("frequent.title")}>
        {ids.map((id) => (
          <span key={id} onContextMenu={(e) => {
            e.preventDefault();
            setMenu({ id, x: e.clientX, y: e.clientY });
          }}>
            <ToolButton id={id} icon={commandIcon(id) ?? Sparkles} />
          </span>
        ))}
      </span>
      {menu && (
        <div
          ref={ref}
          className="menu-popup context-menu"
          role="menu"
          aria-label={t("frequent.title")}
          style={{ left: Math.max(4, Math.min(menu.x, window.innerWidth - 240)), top: Math.max(4, Math.min(menu.y, window.innerHeight - 140)) }}
        >
          <button role="menuitem" className="menu-item" onClick={() => pin(menu.id)}>
            <MenuIcon icon={Pin} />
            <span className="menu-label">{t("frequent.pin")}</span>
            <span className="menu-key" />
          </button>
          <button role="menuitem" className="menu-item" onClick={() => act(() => hideFrequent(menu.id))}>
            <MenuIcon icon={EyeOff} />
            <span className="menu-label">{t("frequent.hide")}</span>
            <span className="menu-key" />
          </button>
          <div className="menu-sep" role="separator" />
          <button role="menuitem" className="menu-item" onClick={() => act(resetFrequent)}>
            <MenuIcon icon={RotateCcw} />
            <span className="menu-label">{t("frequent.reset")}</span>
            <span className="menu-key" />
          </button>
        </div>
      )}
    </>
  );
}

export function Toolbar() {
  const dark = useSettings(isDark);
  const hidden = useSettings((s) => s.settings.panels.show_hidden);
  const thumbView = usePanels((s) => activeTab(s.activeSide, s).view === "thumbs");
  const thumbsOn = useSettings((s) => s.settings.panels.thumbnails);
  const thumbs = thumbView && thumbsOn;
  return (
    <div className="toolbar" role="toolbar">
      <ToolButton id="dux.nav.back" icon={ArrowLeft} />
      <ToolButton id="dux.nav.forward" icon={ArrowRight} />
      <ToolButton id="dux.nav.parent" icon={ArrowUp} />
      <ToolButton id="dux.nav.home" icon={Home} />
      <ToolButton id="dux.view.refresh" icon={RefreshCw} />
      <span className="tool-sep" />
      <ToolButton id="dux.ops.mkdir" icon={FolderPlus} />
      <ToolButton id="dux.view.toggleHidden" icon={hidden ? Eye : EyeOff} on={hidden} />
      <ToolButton id="dux.view.thumbs" icon={thumbs ? List : LayoutGrid} on={thumbs} />
      <ToolButton id="dux.view.swapPanels" icon={ArrowLeftRight} />
      <ToolButton id="dux.view.toggleLayout" icon={Columns2} />
      <span className="tool-sep" />
      <ToolButton id="dux.search.files" icon={Search} />
      <ToolButton id="dux.term.new" icon={SquareTerminal} />
      <ToolButton id="dux.term.newLocal" icon={Terminal} />
      <RemoteMenu />
      <UserButtons />
      <FrequentButtons />
      <span className="tool-spacer" />
      <ToolButton id="dux.app.palette" icon={CommandIcon} />
      <ToolButton id="dux.theme.nextPalette" icon={Palette} />
      <ToolButton id="dux.theme.toggle" icon={dark ? Sun : Moon} />
      <SideBarButton />
      <ToolButton id="dux.app.settings" icon={SettingsIcon} />
    </div>
  );
}

export function CommandLine() {
  const t = useT();
  const side = usePanels((s) => s.activeSide);
  const path = usePanels((s) => activeTab(side, s).path);
  const termKey = usePanels((s) => (activeTab(side, s).term ? activeTab(side, s).key : null));
  const termDir = usePanels((s) => activeTab(side, s).term?.cwd ?? null);
  const shown = termKey != null ? (termDir ?? path) : path;
  const focusTick = useUi((s) => s.cmdlineFocus);
  const [value, setValue] = useState("");
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (focusTick > 0) input.current?.focus();
  }, [focusTick]);

  const submit = async () => {
    if (termKey != null) {
      if (!value.trim()) return;
      if (!sendToTerminal(termKey, value)) {
        toast(t("cmdline.termClosed"), "error");
        return;
      }
      setValue("");
      focusTerminal(termKey);
      return;
    }
    const text = value.trim();
    if (!text) return;
    const target = text.startsWith("cd ") ? text.slice(3).trim() : text;
    const sep = path.includes("\\") ? "\\" : "/";
    const absolute = /^([A-Za-z]:[\\/]|[\\/]|~)/.test(target);
    const home = usePanels.getState().roots?.home ?? "";
    const full = target.startsWith("~") ? home + target.slice(1) : absolute ? target : `${path.replace(/[\\/]+$/, "")}${sep}${target}`;
    const ok = await goTo(side, full);
    if (ok) {
      setValue("");
      input.current?.blur();
    } else {
      toast(errorText(t, activeTab(side).error ?? "not_found"), "error");
    }
  };

  return (
    <div className="command-line">
      <label htmlFor="dux-cmdline" className="cmd-path" title={safeName(shown)} data-term={termKey != null || undefined}>{safeName(shown)}{termKey != null ? "$" : ">"}</label>
      <input
        id="dux-cmdline"
        ref={input}
        value={value}
        placeholder={t(termKey != null ? "cmdline.termHint" : "cmdline.hint")}
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void submit();
          if (e.key === "Escape") {
            setValue("");
            e.currentTarget.blur();
          }
        }}
      />
    </div>
  );
}

export function FnBar() {
  const t = useT();
  return (
    <div className="fn-bar">
      {FN_BAR.map(({ key, id }) => {
        const c = command(id);
        return (
          <button key={id} className="fn" data-pending={!c?.run || undefined} onClick={() => runCommand(id)} title={c?.run ? undefined : t("phase.pending", { phase: c?.phase ?? "" })}>
            <kbd>{key}</kbd>
            {t(`cmd.${id}`)}
          </button>
        );
      })}
    </div>
  );
}

export function Toasts() {
  const toasts = useUi((s) => s.toasts);
  return (
    <div className="toasts" aria-live="polite">
      {toasts.map((x) => (
        <div key={x.id} className="toast" data-kind={x.kind} role={x.kind === "error" ? "alert" : "status"}>
          {x.text}
        </div>
      ))}
    </div>
  );
}

function useDialog(open: boolean, onClose: () => void) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  return {
    ref,
    onClose,
    onCancel: (e: React.SyntheticEvent) => {
      e.preventDefault();
      onClose();
    },
    onMouseDown: (e: React.MouseEvent<HTMLDialogElement>) => {
      if (e.target === ref.current) onClose();
    },
  };
}

export { useDialog };

export function PromptDialog() {
  const t = useT();
  const request = useUi((s) => s.prompt);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const dialog = useDialog(request != null, () => useUi.setState({ prompt: null }));

  useEffect(() => {
    setValue(request?.initial ?? "");
    setError(null);
    setBusy(false);
  }, [request]);

  if (!request) return <dialog {...dialog} className="dialog" />;
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    const code = await request.submit(value);
    setBusy(false);
    if (code) setError(errorText(t, code));
    else useUi.setState({ prompt: null });
  };
  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="prompt-title">
      <form onSubmit={submit}>
        <h2 id="prompt-title">{request.translate ? t(request.title) : request.title}</h2>
        <label className="field">
          <span>{request.translate ? t(request.label) : request.label}</span>
          {request.multiline ? (
            <textarea
              autoFocus
              rows={request.readOnly ? Math.min(16, value.split("\n").length + 3) : 5}
              value={value}
              readOnly={request.readOnly}
              onChange={(e) => setValue(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.ctrlKey || e.metaKey || request.readOnly)) {
                  e.preventDefault();
                  e.currentTarget.form?.requestSubmit();
                }
              }}
              aria-invalid={error != null}
            />
          ) : (
            <input autoFocus type={request.secret ? "password" : "text"} value={value} readOnly={request.readOnly} spellCheck={false} autoComplete="off" onChange={(e) => setValue(e.target.value)} onFocus={(e) => e.currentTarget.select()} aria-invalid={error != null} />
          )}
        </label>
        {request.multiline && !request.readOnly && <p className="muted tools-hint">{t("prompt.multilineHint")}</p>}
        {error && <p className="field-error" role="alert">{error}</p>}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={() => useUi.setState({ prompt: null })}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary" disabled={busy}>{t("common.ok")}</button>
        </div>
      </form>
    </dialog>
  );
}

export function CommandPalette() {
  const t = useT();
  const open = useUi((s) => s.paletteOpen);
  const keys = useSettings((s) => s.settings.keys);
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const close = () => useUi.setState({ paletteOpen: false });
  const dialog = useDialog(open, close);

  useEffect(() => {
    if (open) {
      setQuery("");
      setIndex(0);
    }
  }, [open]);

  const q = query.trim().toLowerCase();
  const list = COMMANDS.filter((c) => !c.internal && c.id !== "dux.app.palette")
    .map((c) => ({ c, title: t(`cmd.${c.id}`) }))
    .filter(({ c, title }) => !q || title.toLowerCase().includes(q) || c.id.includes(q));
  const current = Math.min(index, Math.max(0, list.length - 1));

  const run = (id: string) => {
    close();
    runCommand(id);
  };

  return (
    <dialog {...dialog} className="dialog palette" aria-label={t("cmd.dux.app.palette")}>
      {open && (
        <>
          <input
            autoFocus
            className="palette-input"
            placeholder={t("palette.placeholder")}
            value={query}
            spellCheck={false}
            onChange={(e) => {
              setQuery(e.target.value);
              setIndex(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") { e.preventDefault(); setIndex(Math.min(current + 1, list.length - 1)); }
              if (e.key === "ArrowUp") { e.preventDefault(); setIndex(Math.max(current - 1, 0)); }
              if (e.key === "Enter" && list[current]) run(list[current].c.id);
            }}
          />
          <div className="palette-list" role="listbox">
            {list.map(({ c, title }, i) => (
              <button
                key={c.id}
                role="option"
                aria-selected={i === current}
                className="palette-item"
                data-on={i === current || undefined}
                data-pending={!c.run || undefined}
                ref={(el) => { if (i === current) el?.scrollIntoView({ block: "nearest" }); }}
                onMouseEnter={() => setIndex(i)}
                onClick={() => run(c.id)}
              >
                <span>{title}</span>
                <span className="palette-id">{c.id}</span>
                <span className="menu-key">{c.run ? shownKey(c.id, keys) : t("phase.pending", { phase: c.phase ?? "" })}</span>
              </button>
            ))}
          </div>
        </>
      )}
    </dialog>
  );
}
