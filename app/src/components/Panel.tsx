import { Fragment, useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type RefObject } from "react";
import { ChevronLeft, ChevronRight, Copy, Folder, FolderArchive, GitBranch, Globe, HardDrive, Home, Lock, Plus, SquareTerminal, Terminal, Usb, X, List, Columns2, Rows2 } from "lucide-react";

import { focusTerminal, newLocalTerminal, newTerminal, TermPane } from "../features/term";
import { copyDirPath } from "../commands";

import { errorText } from "../errors";
import { formatSize, baseName, isRemotePath, pathCrumbs, safeName } from "../format";
import {
  activateEntry, activateTab, activeTab, addTab, closeEntry, closeTab, goTo, other, refresh, reorderTab, setActiveSide, setTabWeights,
  copyTab, tabEntries, transferTab, usePanels, type Side, type Tab,
} from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDecor } from "../store/decor";
import { BriefList } from "./BriefList";
import { ThumbList } from "./ThumbList";
import { TreeView } from "./TreeView";
import { QuickView } from "./QuickView";
import { FileList } from "./FileList";
import { PanelLoading, useDelayed } from "./PanelLoading";
import { QuickBar, QuickMenu } from "./QuickMenu";
import { RemoteBar } from "./RemoteBar";

/** Icono del tipo de pestaña: carpeta, comprimido, servidor o terminal (local o SSH). */
function TabIcon({ tab, label }: { tab: Tab; label: string }) {
  if (tab.busy || tab.loading || tab.term?.state === "starting") return <span className="spinner tab-spinner" aria-label={label} />;
  if (tab.term) return <SquareTerminal className="tab-icon" data-kind={tab.term.remote ? "ssh" : "term"} size={14} aria-hidden />;
  if (tab.listing?.archive) return <FolderArchive className="tab-icon" data-kind="archive" size={14} aria-hidden />;
  if (tab.listing?.remote || isRemotePath(tab.path)) return <Globe className="tab-icon" data-kind="remote" size={14} aria-hidden />;
  return <Folder className="tab-icon" size={14} aria-hidden />;
}

/** Botón al final de la tira de pestañas: lista todas las pestañas abiertas en este lado para saltar a cualquiera o cerrarla. */
function TabListMenu({ side }: { side: Side }) {
  const t = useT();
  const tabs = usePanels((s) => s.panels[side].tabs);
  const current = usePanels((s) => s.panels[side].active);
  const menu = `tabs-${side}`;
  const open = useUi((s) => s.openMenu === menu);
  const ref = useRef<HTMLDivElement>(null);
  const close = () => useUi.setState({ openMenu: null });

  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) useUi.setState({ openMenu: null });
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key === "Escape") useUi.setState({ openMenu: null });
    };
    window.addEventListener("mousedown", outside);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("mousedown", outside);
      window.removeEventListener("keydown", esc);
    };
  }, [open]);

  const title = t("tabs.list", { count: tabs.length });
  return (
    <div className="menu tab-list" ref={ref}>
      <button
        type="button"
        className="tab-add tab-list-btn"
        title={title}
        aria-label={title}
        aria-haspopup="menu"
        aria-expanded={open}
        data-on={open || undefined}
        onClick={() => useUi.setState({ openMenu: open ? null : menu })}
      >
        <List size={14} aria-hidden />
        <span className="tab-list-count">{tabs.length}</span>
      </button>
      {open && (
        <div className="menu-popup remote-popup tab-list-popup" role="menu" aria-label={title}>
          <div className="menu-group">{title}</div>
          {tabs.map((tb, i) => (
            <div key={tb.key} className="remote-menu-row" data-on={i === current || undefined}>
              <button
                type="button"
                role="menuitem"
                className="menu-item"
                onClick={() => {
                  close();
                  setActiveSide(side);
                  activateTab(side, i);
                  revealActiveTab(side);
                }}
              >
                <TabIcon tab={tb} label={t("status.loading")} />
                <span className="remote-text">
                  <span className="remote-name">{tabTitle(tb)}</span>
                  <span className="remote-sub">{safeName(tb.term ? (tb.term.cwd ?? tb.path) : tb.path)}</span>
                </span>
              </button>
              {tabs.length > 1 && (
                <button
                  type="button"
                  className="btn ghost icon"
                  title={t("cmd.dux.tab.close")}
                  aria-label={`${t("cmd.dux.tab.close")} ${safeName(tb.path)}`}
                  onClick={() => closeTab(side, i)}
                >
                  <X size={14} aria-hidden />
                </button>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/** Hueco (0..n) de la tira de pestañas donde caería un puntero en la coordenada `x` del contenido de la tira. */
function dropSlot(mids: number[], x: number): number {
  const i = mids.findIndex((m) => x < m);
  return i < 0 ? mids.length : i;
}

/**
 * Reordenar pestañas arrastrándolas con el ratón dentro de su panel, o pasarlas al otro soltándolas sobre su tira; con
 * Ctrl pulsado al soltar se crea una copia (en el otro panel o en el mismo) y la original se queda.
 * Usa eventos de puntero, no el arrastre HTML5, para no chocar con el soltado de ficheros de la ventana. Escape cancela
 * el arrastre.
 */
function useTabDrag(side: Side) {
  const strip = useRef<HTMLDivElement>(null);
  const [drag, setDrag] = useState<{ from: number; slot: number; dx: number; copy: boolean } | null>(null);
  const incoming = useUi((s) => (s.tabDrop?.side === side ? s.tabDrop.slot : null));
  const incomingCopy = useUi((s) => s.tabDrop?.side === side && s.tabDrop.copy);

  const start = useCallback((e: ReactPointerEvent<HTMLDivElement>, from: number) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest(".tab-close")) return;
    const box = strip.current;
    if (!box) return;
    const mids = tabMids(box);
    const x0 = e.clientX;
    const scroll0 = box.scrollLeft;
    const id = e.pointerId;
    const to = other(side);
    let moving = false;
    let slot = from;
    let across = false;
    let copy = false;
    let lastX = e.clientX;
    let lastY = e.clientY;
    const contentX = (clientX: number) => clientX - box.getBoundingClientRect().left + box.scrollLeft;
    const edge = edgeScroller(box, () => moving && place(lastX, lastY));
    const stop = () => {
      edge.stop();
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("keyup", onKey, true);
      setDrag(null);
      useUi.setState({ tabDrop: null });
    };
    const place = (clientX: number, clientY: number) => {
      lastX = clientX;
      lastY = clientY;
      const dx = clientX - x0 + box.scrollLeft - scroll0;
      const target = document.querySelector<HTMLElement>(`.panel[data-side="${to}"] .tab-strip`);
      const r = target?.getBoundingClientRect();
      across = !!target && !!r && clientX >= r.left && clientX <= r.right && clientY >= r.top - 12 && clientY <= r.bottom + 12;
      if (across && target && r) {
        slot = dropSlot(tabMids(target), clientX - r.left + target.scrollLeft);
        setDrag({ from, slot: -1, dx, copy });
        useUi.setState({ tabDrop: { side: to, slot, copy } });
        return;
      }
      slot = dropSlot(mids, contentX(clientX));
      setDrag({ from, slot, dx, copy });
      if (useUi.getState().tabDrop) useUi.setState({ tabDrop: null });
    };
    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== id) return;
      if (!moving && Math.abs(ev.clientX - x0) < 5 && Math.abs(ev.clientY - e.clientY) < 5) return;
      moving = true;
      copy = ev.ctrlKey;
      place(ev.clientX, ev.clientY);
      edge.at(across ? Number.NaN : ev.clientX);
    };
    const onUp = (ev: PointerEvent) => {
      if (ev.pointerId !== id) return;
      stop();
      if (!moving) return;
      if (ev.ctrlKey) copyTab(side, from, across ? to : side, slot);
      else if (across) transferTab(side, from, slot);
      else reorderTab(side, from, slot > from ? slot - 1 : slot);
    };
    const onCancel = (ev: PointerEvent) => {
      if (ev.pointerId === id) stop();
    };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Control" && moving) {
        copy = ev.type === "keydown";
        place(lastX, lastY);
        return;
      }
      if (ev.type !== "keydown" || ev.key !== "Escape" || !moving) return;
      ev.preventDefault();
      ev.stopPropagation();
      moving = false;
      stop();
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("keyup", onKey, true);
  }, [side]);

  const dropMark = (i: number, count: number): "before" | "after" | undefined => {
    if (incoming != null) {
      if (incoming === i) return "before";
      if (incoming >= count && i === count - 1) return "after";
      return undefined;
    }
    if (!drag || drag.slot < 0 || (!drag.copy && (drag.slot === drag.from || drag.slot === drag.from + 1))) return undefined;
    if (drag.slot === i) return "before";
    if (drag.slot === count && i === count - 1) return "after";
    return undefined;
  };

  const copying = incomingCopy || !!drag?.copy;
  return { strip, drag, start, dropMark, copying };
}

/** Centro horizontal de cada pestaña de una tira, en coordenadas de su contenido. */
function tabMids(box: HTMLElement): number[] {
  const left = box.getBoundingClientRect().left - box.scrollLeft;
  return Array.from(box.querySelectorAll<HTMLElement>(":scope > .tab")).map((el) => {
    const r = el.getBoundingClientRect();
    return r.left - left + r.width / 2;
  });
}

/** Paso de las flechas: tres cuartas partes de lo que se ve de la tira. */
const SCROLL_STEP = 0.75;
/** Distancia al borde de la tira a la que un arrastre la desplaza sola, y cuánto por fotograma. */
const EDGE = 28;
const EDGE_SPEED = 10;

/**
 * Desplazamiento de una tira de pestañas que no cabe: la rueda vertical la mueve en horizontal, las flechas avanzan
 * (manteniéndolas pulsadas, sin parar) y la pestaña `active` (índice de entrada) se muestra entera cada vez que cambia.
 */
function useStripScroll(strip: RefObject<HTMLDivElement | null>, active: number, count: number, shown: boolean) {
  const [edges, setEdges] = useState({ overflow: false, left: false, right: false });

  useEffect(() => {
    const box = strip.current;
    if (!box) return;
    const update = () => {
      const max = box.scrollWidth - box.clientWidth;
      const next = { overflow: max > 1, left: box.scrollLeft > 1, right: box.scrollLeft < max - 1 };
      setEdges((e) => (e.overflow === next.overflow && e.left === next.left && e.right === next.right ? e : next));
    };
    const wheel = (e: WheelEvent) => {
      if (box.scrollWidth <= box.clientWidth || Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.ctrlKey) return;
      e.preventDefault();
      box.scrollLeft += e.deltaMode === 1 ? e.deltaY * 16 : e.deltaMode === 2 ? e.deltaY * box.clientWidth : e.deltaY;
    };
    update();
    box.addEventListener("scroll", update, { passive: true });
    box.addEventListener("wheel", wheel, { passive: false });
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
    ro?.observe(box);
    return () => {
      box.removeEventListener("scroll", update);
      box.removeEventListener("wheel", wheel);
      ro?.disconnect();
    };
  }, [strip, count, shown]);

  useEffect(() => {
    const box = strip.current;
    const el = box?.querySelectorAll<HTMLElement>(":scope > .tab")[active];
    if (!box || !el) return;
    const frame = requestAnimationFrame(() => reveal(box, el));
    return () => cancelAnimationFrame(frame);
  }, [strip, active, count, shown]);

  const timer = useRef<{ delay?: number; repeat?: number }>({});
  const release = useCallback(() => {
    window.clearTimeout(timer.current.delay);
    window.clearInterval(timer.current.repeat);
    timer.current = {};
  }, []);
  useEffect(() => release, [release]);

  const press = useCallback(
    (dir: -1 | 1) => (e: ReactPointerEvent<HTMLButtonElement>) => {
      if (e.button !== 0) return;
      const box = strip.current;
      if (!box) return;
      release();
      const step = () => box.scrollBy({ left: dir * Math.max(80, box.clientWidth * SCROLL_STEP), behavior: "smooth" });
      step();
      timer.current.delay = window.setTimeout(() => {
        timer.current.repeat = window.setInterval(step, 220);
      }, 400);
    },
    [strip, release],
  );

  return { edges, press, release };
}

/** Desplaza la tira lo justo para que `el` se vea entero (con el relleno de la tira, al llegar a un extremo). */
function reveal(box: HTMLElement, el: HTMLElement) {
  const b = box.getBoundingClientRect();
  const r = el.getBoundingClientRect();
  if (r.left < b.left) box.scrollBy({ left: r.left - b.left - 8, behavior: "smooth" });
  else if (r.right > b.right) box.scrollBy({ left: r.right - b.right + 8, behavior: "smooth" });
}

/** Muestra entera la pestaña activa de un panel, también si ya lo era (al elegirla en el listado). */
function revealActiveTab(side: Side) {
  window.setTimeout(() => {
    const box = document.querySelector<HTMLElement>(`.panel[data-side="${side}"] .tab-strip`);
    const el = box?.querySelector<HTMLElement>(":scope > .tab[data-on]");
    if (box && el) reveal(box, el);
  }, 0);
}

/** Mientras se arrastra una pestaña cerca de un borde de su tira, la tira se desplaza sola hacia ese lado. */
function edgeScroller(box: HTMLElement, onScroll: () => void) {
  let dir = 0;
  let frame = 0;
  const tick = () => {
    const before = box.scrollLeft;
    box.scrollLeft += dir * EDGE_SPEED;
    if (box.scrollLeft !== before) onScroll();
    frame = dir ? requestAnimationFrame(tick) : 0;
  };
  return {
    at(clientX: number) {
      const r = box.getBoundingClientRect();
      const next = clientX < r.left + EDGE && clientX >= r.left - EDGE ? -1 : clientX > r.right - EDGE && clientX <= r.right + EDGE ? 1 : 0;
      if (next === dir) return;
      dir = next;
      if (dir && !frame) frame = requestAnimationFrame(tick);
    },
    stop() {
      dir = 0;
      cancelAnimationFrame(frame);
      frame = 0;
    },
  };
}

function tabTitle(tab: Tab): string {
  return safeName(tab.term?.title ?? (baseName(tab.path) || tab.path)) || "…";
}

/** Contenido de una pestaña (terminal, vista rápida, error o lista de ficheros) con sus avisos de carga y su barra de búsqueda. */
function TabBody({ side, tab, focused, panelActive }: { side: Side; tab: Tab; focused: boolean; panelActive: boolean }) {
  const t = useT();
  const thumbnails = useSettings((s) => s.settings.panels.thumbnails);
  const roots = usePanels((s) => s.roots);
  const quick = useUi((s) => s.quickView === side) && focused;
  const listing = tab.listing;
  const busyText = tab.busy?.text ?? (tab.loading === "nav" ? t("status.loading") : null);
  const showLoading = useDelayed(busyText != null);
  const showBar = useDelayed(tab.loading === "refresh" && !tab.busy, 300);
  const active = panelActive && focused;
  return (
    <>
      {tab.term ? (
        <TermPane side={side} tab={tab} focused={active} />
      ) : quick ? (
        <QuickView source={side === "left" ? "right" : "left"} />
      ) : tab.error ? (
        <div className="panel-message" role="alert">
          <p>{errorText(t, tab.error)}</p>
          <p className="muted">{safeName(tab.path)}</p>
          <div className="row-actions">
            <button className="btn" onClick={() => void refresh(side)}>{t("error.retry")}</button>
            <button className="btn" onClick={() => void goTo(side, roots?.home ?? "")}>{t("error.goHome")}</button>
          </div>
        </div>
      ) : tab.view === "thumbs" && thumbnails ? (
        <ThumbList side={side} tab={tab} active={active} />
      ) : tab.view === "brief" ? (
        <BriefList side={side} tab={tab} active={active} />
      ) : (
        <FileList side={side} tab={tab} active={active} />
      )}
      {!tab.term && !quick && !tab.error && listing?.total === 0 && !showLoading && <div className="panel-message empty muted">{t(tab.base ? "quick.noMatch" : "status.empty")}</div>}
      {!quick && showLoading && busyText && <PanelLoading text={busyText} onCancel={tab.busy?.cancel} />}
      {!quick && !showLoading && showBar && <PanelLoading text={t("status.loading")} bar />}
      {!tab.term && !quick && <QuickBar side={side} tab={tab} />}
    </>
  );
}

function indexOfKey(side: Side, key: number): number {
  return usePanels.getState().panels[side].tabs.findIndex((x) => x.key === key);
}

/** Vistas de un grupo, lado a lado o una encima de otra, con separadores que se arrastran para repartir el espacio. */
function TabGroup({ side, tabs, focusedKey, panelActive }: { side: Side; tabs: readonly Tab[]; focusedKey: number; panelActive: boolean }) {
  const t = useT();
  const group = tabs.find((tb) => tb.key === focusedKey)?.group;
  const members = tabs.filter((tb) => tb.group === group);
  const split = members[0]?.split ?? "row";
  const box = useRef<HTMLDivElement>(null);

  const resize = (e: ReactPointerEvent<HTMLDivElement>, at: number) => {
    const els = box.current ? Array.from(box.current.querySelectorAll<HTMLElement>(":scope > .group-member")) : [];
    const a = members[at];
    const b = members[at + 1];
    if (e.button !== 0 || !a || !b || els.length !== members.length) return;
    e.preventDefault();
    e.stopPropagation();
    const size = (el: HTMLElement) => (split === "row" ? el.offsetWidth : el.offsetHeight);
    const pa = size(els[at]);
    const pb = size(els[at + 1]);
    const start = split === "row" ? e.clientX : e.clientY;
    const weight = a.weight + b.weight;
    const min = Math.min(120, (pa + pb) / 3);
    const target = e.currentTarget;
    target.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const d = (split === "row" ? ev.clientX : ev.clientY) - start;
      const na = Math.min(Math.max(pa + d, min), pa + pb - min);
      setTabWeights(side, new Map([[a.key, (weight * na) / (pa + pb)], [b.key, (weight * (pa + pb - na)) / (pa + pb)]]));
    };
    const up = () => {
      target.removeEventListener("pointermove", move);
      target.removeEventListener("pointerup", up);
      target.removeEventListener("pointercancel", up);
    };
    target.addEventListener("pointermove", move);
    target.addEventListener("pointerup", up);
    target.addEventListener("pointercancel", up);
  };

  return (
    <div className="tab-group" data-split={split} ref={box}>
      {members.map((tb, n) => (
        <Fragment key={tb.key}>
          {n > 0 && (
            <div
              className="group-divider"
              role="separator"
              aria-orientation={split === "row" ? "vertical" : "horizontal"}
              onPointerDown={(e) => resize(e, n - 1)}
            />
          )}
          <div
            className="group-member"
            data-focused={tb.key === focusedKey || undefined}
            style={{ flexGrow: tb.weight }}
            onMouseDownCapture={() => {
              if (activeTab(side).key !== tb.key) activateTab(side, indexOfKey(side, tb.key));
            }}
          >
            <div className="member-head" title={safeName(tb.path)}>
              <TabIcon tab={tb} label={t("status.loading")} />
              <span className="member-title">{tabTitle(tb)}</span>
              <span className="member-path">{safeName(tb.term ? (tb.term.cwd ?? tb.path) : tb.path)}</span>
              <button
                className="tab-close"
                aria-label={`${t("cmd.dux.tab.close")} ${tabTitle(tb)}`}
                title={t("cmd.dux.tab.close")}
                onClick={() => closeTab(side, indexOfKey(side, tb.key))}
              >
                <X size={12} aria-hidden />
              </button>
            </div>
            <div className="member-body">
              <TabBody side={side} tab={tb} focused={tb.key === focusedKey} panelActive={panelActive} />
            </div>
          </div>
        </Fragment>
      ))}
    </div>
  );
}

export function Panel({ side }: { side: Side }) {
  const t = useT();
  const settings = useSettings((s) => s.settings);
  const panel = usePanels((s) => s.panels[side]);
  const active = usePanels((s) => s.activeSide === side);
  const roots = usePanels((s) => s.roots);
  const tab = panel.tabs[panel.active];
  const locale = localeOf(settings);
  const ui = settings.interface;
  const listing = tab.listing;
  const crumbs = pathCrumbs(tab.path);
  const showTree = useUi((s) => s.tree[side]);
  const busyText = tab.busy?.text ?? (tab.loading === "nav" ? t("status.loading") : null);
  const showLoading = useDelayed(busyText != null);
  const [quickMenu, setQuickMenu] = useState<{ x: number; y: number } | null>(null);
  const closeQuickMenu = useCallback(() => setQuickMenu(null), []);
  const gitBranch = useDecor((s) => (listing ? s.byListing[listing.id]?.git?.branch ?? null : null));
  const tabDrag = useTabDrag(side);
  const fileDrop = useUi((s) => s.fileDrop === side);
  const entries = tabEntries(panel.tabs);
  const activeEntry = entries.findIndex((m) => m.includes(panel.active));
  const stripScroll = useStripScroll(tabDrag.strip, activeEntry, entries.length, !!ui.tab_bar);

  return (
    <section className="panel" data-active={active || undefined} data-side={side} data-file-drop={fileDrop || undefined} onMouseDown={() => setActiveSide(side)}>
      {ui.drive_bar && (
        <div className="drive-bar">
          {roots?.roots.map((r) => (
            <button
              key={r.path}
              className="chip"
              data-on={tab.path === r.path || (r.path !== "/" && tab.path.startsWith(r.path)) || undefined}
              title={r.path}
              onClick={() => void goTo(side, r.path)}
            >
              {r.kind === "removable" ? <Usb size={14} aria-hidden /> : <HardDrive size={14} aria-hidden />}
              {r.label}
            </button>
          ))}
          <button className="chip" title={roots?.home} onClick={() => void goTo(side, roots?.home ?? "")}>
            <Home size={14} aria-hidden />~
          </button>
          <span className="drive-info">
            {listing ? formatSize(listing.bytes, "short", locale) : ""}
          </span>
        </div>
      )}

      {ui.tab_bar && (
        <div className="tab-bar" data-overflow={stripScroll.edges.overflow || undefined}>
        {stripScroll.edges.overflow && (
          <button
            type="button"
            className="tab-add tab-scroll"
            aria-label={t("tabs.scrollLeft")}
            title={t("tabs.scrollLeft")}
            disabled={!stripScroll.edges.left}
            onPointerDown={stripScroll.press(-1)}
            onPointerUp={stripScroll.release}
            onPointerLeave={stripScroll.release}
          >
            <ChevronLeft size={15} aria-hidden />
          </button>
        )}
        <div className="tab-strip" role="tablist" ref={tabDrag.strip} data-dragging={tabDrag.drag ? true : undefined} data-copying={tabDrag.copying || undefined}>
          {entries.map((members, i) => {
            const on = members.includes(panel.active);
            const tb = panel.tabs[on ? panel.active : members[0]];
            const grouped = members.length > 1;
            return (
              <div
                key={panel.tabs[members[0]].key}
                role="tab"
                aria-selected={on}
                className="tab"
                data-on={on || undefined}
                data-group={grouped || undefined}
                title={members.map((m) => safeName(panel.tabs[m].path)).join("\n")}
                data-ended={(!grouped && tb.term?.state === "closed") || undefined}
                data-dragging={tabDrag.drag?.from === i || undefined}
                data-drop={tabDrag.dropMark(i, entries.length)}
                style={tabDrag.drag?.from === i && !tabDrag.drag.copy ? { transform: `translateX(${tabDrag.drag.dx}px)` } : undefined}
                onPointerDown={(e) => tabDrag.start(e, i)}
                onMouseDown={(e) => {
                  if (e.button === 1) {
                    closeEntry(side, i);
                    return;
                  }
                  activateEntry(side, i);
                  const now = activeTab(side);
                  if (e.button === 0 && now.term) {
                    e.preventDefault();
                    requestAnimationFrame(() => focusTerminal(now.key));
                  }
                }}
              >
                {grouped ? (
                  tb.split === "row" ? <Columns2 className="tab-icon" data-kind="group" size={14} aria-hidden /> : <Rows2 className="tab-icon" data-kind="group" size={14} aria-hidden />
                ) : (
                  <TabIcon tab={tb} label={t("status.loading")} />
                )}
                <span className="tab-label">{grouped ? members.map((m) => tabTitle(panel.tabs[m])).join(" · ") : tabTitle(tb)}</span>
                {grouped && <span className="tab-count" aria-label={t("group.count", { count: members.length })}>{members.length}</span>}
                {!grouped && tb.locked && <Lock className="tab-lock" size={11} aria-label={t("tab.locked")} />}
                {panel.tabs.length > members.length && (
                  <button
                    className="tab-close"
                    aria-label={t(grouped ? "cmd.dux.group.close" : "cmd.dux.tab.close")}
                    onMouseDown={(e) => e.stopPropagation()}
                    onClick={() => closeEntry(side, i)}
                  >
                    <X size={12} aria-hidden />
                  </button>
                )}
              </div>
            );
          })}
        </div>
        {stripScroll.edges.overflow && (
          <button
            type="button"
            className="tab-add tab-scroll"
            aria-label={t("tabs.scrollRight")}
            title={t("tabs.scrollRight")}
            disabled={!stripScroll.edges.right}
            onPointerDown={stripScroll.press(1)}
            onPointerUp={stripScroll.release}
            onPointerLeave={stripScroll.release}
          >
            <ChevronRight size={15} aria-hidden />
          </button>
        )}
        <div className="tab-tools">
          <button className="tab-add" aria-label={t("cmd.dux.tab.new")} title={t("cmd.dux.tab.new")} onClick={() => addTab(side)}>
            <Plus size={14} aria-hidden />
          </button>
          <button
            className="tab-add"
            aria-label={t("cmd.dux.term.new")}
            title={`${t("cmd.dux.term.new")} (Ctrl+Shift+T)`}
            onClick={() => {
              setActiveSide(side);
              newTerminal();
            }}
          >
            <SquareTerminal size={14} aria-hidden />
          </button>
          {(tab.listing?.remote || tab.term?.remote) && (
            <button
              className="tab-add"
              aria-label={t("cmd.dux.term.newLocal")}
              title={`${t("cmd.dux.term.newLocal")} (Alt+Shift+T)`}
              onClick={() => {
                setActiveSide(side);
                newLocalTerminal();
              }}
            >
              <Terminal size={14} aria-hidden />
            </button>
          )}
        </div>
        <TabListMenu side={side} />
        </div>
      )}

      <RemoteBar side={side} tab={tab} />

      <div
        className="path-bar"
        title={tab.term ? undefined : t("quick.pathHint")}
        onContextMenu={(e) => {
          if (tab.term) return;
          e.preventDefault();
          setActiveSide(side);
          setQuickMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        {tab.branch && <span className="branch-badge" title={t("cmd.dux.view.branch")}>{t("panel.branch")}</span>}
        {crumbs.map((c, i) => (
          <span key={c.path} className="crumb-wrap">
            {i > 0 && <ChevronRight className="crumb-sep" size={12} aria-hidden />}
            <button className="crumb" onClick={() => void goTo(side, c.path)}>
              {safeName(c.label)}
            </button>
          </span>
        ))}
        {!tab.term && (
          <button
            className="path-copy"
            aria-label={t("cmd.dux.clip.copyDir")}
            title={t("cmd.dux.clip.copyDir")}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => {
              setActiveSide(side);
              void copyDirPath(side);
            }}
          >
            <Copy size={13} aria-hidden />
          </button>
        )}
      </div>

      <div className="panel-main">
      {showTree && <TreeView side={side} path={tab.path} />}
      <div className="panel-body">
        {tab.group != null ? (
          <TabGroup side={side} tabs={panel.tabs} focusedKey={tab.key} panelActive={active} />
        ) : (
          <TabBody side={side} tab={tab} focused panelActive={active} />
        )}
      </div>
      </div>

      {ui.status_line && (
        <div className="status-line">
          {tab.term ? (
            <span>{t(tab.term.remote ? "term.ssh" : "term.local")} · {safeName(tab.path)}</span>
          ) : (listing?.archive || listing?.remote) && listing.rejected > 0 ? (
            <span className="quick">{t(listing.remote ? "remote.rejected" : "archive.rejected", { count: listing.rejected })}</span>
          ) : busyText && (showLoading || !listing) ? (
            busyText
          ) : listing ? (
            t("status.summary", {
              selBytes: formatSize(tab.summary.bytes, "short", locale),
              bytes: formatSize(listing.bytes, "short", locale),
              selFiles: tab.summary.files,
              files: listing.files,
              selDirs: tab.summary.dirs,
              dirs: listing.dirs,
            })
          ) : (
            ""
          )}
          {gitBranch && <span className="git-branch" title={t("git.branch", { branch: gitBranch })}><GitBranch size={12} aria-hidden /> {safeName(gitBranch)}</span>}
        </div>
      )}
      {quickMenu && !tab.term && <QuickMenu side={side} tab={tab} at={quickMenu} onClose={closeQuickMenu} />}
    </section>
  );
}
