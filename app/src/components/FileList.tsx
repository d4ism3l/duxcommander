import { useEffect, useLayoutEffect, useRef } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp } from "lucide-react";

import { formatDate, formatSize, safeName } from "../format";
import { runCommand } from "../commands";
import type { SortKey } from "../ipc";
import {
  ensurePages, entryIndexOfRow, getEntry, quickOptions, rowCount, selectRange, setActiveSide, setCursor, setSort,
  setVisibleRows, toggleSelectRow, type Side, type Tab,
} from "../store/panels";
import { effectiveRowHeight, localeOf, useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { FileIcon, ParentIcon } from "./FileIcon";
import { Marks } from "./Marks";
import { QuickName } from "./QuickMatch";

const HEADER_H = 24;

const COLUMNS: { key: SortKey; cls: string; label: string; flag: "show_ext" | "show_size" | "show_date" | null }[] = [
  { key: "name", cls: "name", label: "col.name", flag: null },
  { key: "ext", cls: "ext", label: "col.ext", flag: "show_ext" },
  { key: "size", cls: "size", label: "col.size", flag: "show_size" },
  { key: "date", cls: "date", label: "col.date", flag: "show_date" },
];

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

  useEffect(() => {
    ensurePages(side, tab, entryIndexOfRow(tab, first), entryIndexOfRow(tab, last));
  }, [side, tab, first, last, listingId]);

  useEffect(() => {
    if (count > 0) virtualizer.scrollToIndex(tab.cursor, { align: "auto" });
  }, [tab.cursor, listingId, count, virtualizer]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => setVisibleRows(side, Math.max(1, Math.floor((el.clientHeight - HEADER_H) / rowHeight)));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [side, rowHeight]);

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
      <div className="col-header" role="row">
        {COLUMNS.filter((c) => c.flag == null || panels[c.flag]).map((c) => (
          <button
            key={c.key}
            className={`cell ${c.cls}`}
            tabIndex={-1}
            onClick={() => setSort(side, c.key)}
            aria-sort={tab.sort === c.key ? (tab.descending ? "descending" : "ascending") : "none"}
          >
            {t(c.label)}
            {tab.sort === c.key && (tab.descending ? <ArrowDown size={12} aria-hidden /> : <ArrowUp size={12} aria-hidden />)}
          </button>
        ))}
        {panels.show_attr && <span className="cell attr">{t("col.attr")}</span>}
      </div>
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
              style={{ height: item.size, transform: `translateY(${item.start}px)` }}
              onMouseDown={(e) => onRowMouseDown(row, e)}
              onDoubleClick={() => runCommand("dux.entry.open")}
            >
              {index < 0 ? (
                <>
                  <span className="cell name">
                    {appearance.show_icons && <ParentIcon size={appearance.icon_size} />}
                    <span className="label">..</span>
                  </span>
                  {panels.show_ext && <span className="cell ext" />}
                  {panels.show_size && <span className="cell size">{t("size.dir")}</span>}
                  {panels.show_date && <span className="cell date" />}
                  {panels.show_attr && <span className="cell attr" />}
                </>
              ) : entry ? (
                <>
                  <span className="cell name" title={safeName(entry.ext ? `${entry.name}.${entry.ext}` : entry.name)}>
                    {appearance.show_icons && <FileIcon entry={entry} size={appearance.icon_size} />}
                    <span className="label">
                      {hit ? (
                        <QuickName full={entry.ext ? `${entry.name}.${entry.ext}` : entry.name} shown={panels.show_ext || !entry.ext ? entry.name : `${entry.name}.${entry.ext}`} {...hit} />
                      ) : (
                        safeName(panels.show_ext || !entry.ext ? entry.name : `${entry.name}.${entry.ext}`)
                      )}
                    </span>
                    {listingId != null && <Marks listingId={listingId} name={entry.ext ? `${entry.name}.${entry.ext}` : entry.name} />}
                  </span>
                  {panels.show_ext && (
                    <span className="cell ext">
                      {hit && entry.ext ? <QuickName full={`${entry.name}.${entry.ext}`} shown={entry.ext} from={entry.name.length + 1} {...hit} /> : entry.ext}
                    </span>
                  )}
                  {panels.show_size && (
                    <span className="cell size">
                      {entry.dir ? t(entry.kind === "symlink" ? "size.link" : "size.dir") : formatSize(entry.size, panels.size_format, locale)}
                    </span>
                  )}
                  {panels.show_date && <span className="cell date">{formatDate(entry.mtime, panels.date_format, locale)}</span>}
                  {panels.show_attr && (
                    <span className="cell attr">
                      {entry.readonly ? "r" : "-"}
                      {entry.hidden ? "h" : "-"}
                      {entry.kind === "symlink" ? "l" : "-"}
                    </span>
                  )}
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
