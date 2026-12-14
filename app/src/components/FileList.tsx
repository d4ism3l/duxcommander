import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp } from "lucide-react";

import { commentLine, gridTemplate, resolveColumns } from "../columns";
import { formatDate, formatSize, safeName } from "../format";
import { runCommand } from "../commands";
import type { ColumnField, EntryDto, SortKey } from "../ipc";
import {
  ensurePages, entryIndexOfRow, getEntry, quickOptions, rowCount, selectRange, setActiveSide, setCursor, setSort,
  setVisibleRows, toggleSelectRow, type Side, type Tab,
} from "../store/panels";
import { effectiveRowHeight, localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { armFileDrag } from "../store/dnd";
import { ColumnMenu } from "./Columns";
import { FileIcon, ParentIcon } from "./FileIcon";
import { Marks } from "./Marks";
import { QuickName } from "./QuickMatch";

const HEADER_H = 24;

/** Columnas por las que se puede ordenar haciendo clic en su encabezado. */
const SORTABLE: Partial<Record<ColumnField | "name", SortKey>> = { name: "name", ext: "ext", size: "size", date: "date" };

function fullName(e: EntryDto): string {
  return e.ext ? `${e.name}.${e.ext}` : e.name;
}

interface Props {
  side: Side;
  tab: Tab;
  active: boolean;
}

export function FileList({ side, tab, active }: Props) {
  const t = useT();
  const settings = useSettings((s) => s.settings);
  const { appearance, panels } = settings;
  const locale = localeOf(settings);
  const scrollRef = useRef<HTMLDivElement>(null);
  const count = rowCount(tab);
  const rowHeight = effectiveRowHeight(appearance);

  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: 12,
    paddingStart: HEADER_H,
    scrollPaddingStart: HEADER_H,
  });

  useLayoutEffect(() => {
    virtualizer.measure();
  }, [rowHeight, virtualizer]);

  const items = virtualizer.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;
  const listingId = tab.listing?.id;
  const quickOpts = quickOptions(tab);
  const hit = quickOpts.highlight && tab.quick ? { text: tab.quick, mode: quickOpts.match } : null;
  const { columns } = resolveColumns(settings, tab.path, tab.columnSet);
  const template = { gridTemplateColumns: gridTemplate(columns) };
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);

  useEffect(() => {
    ensurePages(side, tab, entryIndexOfRow(tab, first), entryIndexOfRow(tab, last));
  }, [side, tab, first, last, listingId]);

  useEffect(() => {
    if (count > 0) virtualizer.scrollToIndex(tab.cursor, { align: "auto" });
  }, [tab.cursor, listingId, count, virtualizer]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => setVisibleRows(side, Math.max(1, Math.floor((el.clientHeight - HEADER_H) / rowHeight)), tab.key);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [side, tab.key, rowHeight]);

  const onRowMouseDown = (row: number, e: React.MouseEvent) => {
    setActiveSide(side);
    if (e.button === 2) {
      setCursor(side, row);
      if (settings.behavior.right_click === "select") toggleSelectRow(side, row);
      else useUi.setState({ contextMenu: { x: e.clientX, y: e.clientY } });
      return;
    }
    if (e.shiftKey) selectRange(side, tab.cursor, row);
    else if (e.ctrlKey) toggleSelectRow(side, row);
    setCursor(side, row);
    armFileDrag(side, tab, row, e);
  };

  return (
    <div
      ref={scrollRef}
      className="file-list"
      role="listbox"
      aria-multiselectable
      aria-label={safeName(tab.path)}
      onMouseDown={() => setActiveSide(side)}
      onContextMenu={(e) => e.preventDefault()}
    >
      <div
        className="col-header"
        role="row"
        style={template}
        onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          setActiveSide(side);
          setMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        {(["name", ...columns] as const).map((c) => {
          const key = SORTABLE[c];
          if (!key) return <span key={c} className={`cell ${c}`}>{t(`col.${c}`)}</span>;
          return (
            <button
              key={c}
              className={`cell ${c}`}
              tabIndex={-1}
              onClick={() => setSort(side, key)}
              aria-sort={tab.sort === key ? (tab.descending ? "descending" : "ascending") : "none"}
            >
              {t(`col.${c}`)}
              {tab.sort === key && (tab.descending ? <ArrowDown size={12} aria-hidden /> : <ArrowUp size={12} aria-hidden />)}
            </button>
          );
        })}
      </div>
      {menu && <ColumnMenu side={side} tab={tab} at={menu} onClose={closeMenu} />}
      <div className="file-list-sizer" style={{ height: virtualizer.getTotalSize() }}>
        {items.map((item) => {
          const row = item.index;
          const index = entryIndexOfRow(tab, row);
          const entry = index >= 0 && listingId != null ? getEntry(listingId, index) : undefined;
          const isCursor = row === tab.cursor;
          const isSelected = index >= 0 && tab.selected.has(index);
          return (
            <div
              key={item.key}
              role="option"
              aria-selected={isSelected}
              className="row"
              data-cursor={isCursor && active ? "active" : isCursor ? "inactive" : undefined}
              data-selected={isSelected || undefined}
              data-odd={row % 2 === 1 || undefined}
              data-dir={entry?.dir || index < 0 || undefined}
              data-hidden={entry?.hidden || undefined}
              style={{ ...template, height: item.size, transform: `translateY(${item.start}px)` }}
              onMouseDown={(e) => onRowMouseDown(row, e)}
              onDoubleClick={() => runCommand("dux.entry.open")}
            >
              {index < 0 ? (
                <>
                  <span className="cell name">
                    {appearance.show_icons && <ParentIcon size={appearance.icon_size} />}
                    <span className="label">..</span>
                  </span>
                  {columns.map((c) => <span key={c} className={`cell ${c}`}>{c === "size" ? t("size.dir") : ""}</span>)}
                </>
              ) : entry ? (
                <>
                  <span className="cell name" title={[fullName(entry), ...(entry.comment ? entry.comment.split("\n") : [])].map(safeName).join("\n")}>
                    {appearance.show_icons && <FileIcon entry={entry} size={appearance.icon_size} />}
                    <span className="label">
                      {hit ? (
                        <QuickName full={fullName(entry)} shown={columns.includes("ext") || !entry.ext ? entry.name : fullName(entry)} {...hit} />
                      ) : (
                        safeName(columns.includes("ext") || !entry.ext ? entry.name : fullName(entry))
                      )}
                    </span>
                    {listingId != null && <Marks listingId={listingId} name={fullName(entry)} />}
                  </span>
                  {columns.map((c) => {
                    switch (c) {
                      case "ext":
                        return <span key={c} className="cell ext">{hit && entry.ext ? <QuickName full={fullName(entry)} shown={entry.ext} from={entry.name.length + 1} {...hit} /> : entry.ext}</span>;
                      case "size":
                        return <span key={c} className="cell size">{entry.dir ? t(entry.kind === "symlink" ? "size.link" : "size.dir") : formatSize(entry.size, panels.size_format, locale)}</span>;
                      case "date":
                        return <span key={c} className="cell date">{formatDate(entry.mtime, panels.date_format, locale)}</span>;
                      case "attr":
                        return <span key={c} className="cell attr">{entry.readonly ? "r" : "-"}{entry.hidden ? "h" : "-"}{entry.kind === "symlink" ? "l" : "-"}</span>;
                      case "comment":
                        return <span key={c} className="cell comment">{safeName(commentLine(entry.comment))}</span>;
                    }
                  })}
                </>
              ) : (
                <span className="cell name skeleton" />
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
