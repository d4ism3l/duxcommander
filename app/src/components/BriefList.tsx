import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { safeName } from "../format";

import { runCommand } from "../commands";
import {
  ensurePages, entryIndexOfRow, getEntry, quickOptions, rowCount, selectRange, setActiveSide, setCursor, setVisibleRows,
  toggleSelectRow, type Side, type Tab,
} from "../store/panels";
import { effectiveRowHeight, useSettings } from "../store/settings";
import { useUi } from "../store/ui";
import { armFileDrag } from "../store/dnd";
import { FileIcon, ParentIcon } from "./FileIcon";
import { Marks } from "./Marks";
import { QuickName } from "./QuickMatch";

interface Props {
  side: Side;
  tab: Tab;
  active: boolean;
}

/** Vista breve: solo nombres, repartidos en columnas que se recorren en horizontal. */
export function BriefList({ side, tab, active }: Props) {
  const settings = useSettings((s) => s.settings);
  const { appearance } = settings;
  const scrollRef = useRef<HTMLDivElement>(null);
  const rowHeight = effectiveRowHeight(appearance);
  const colWidth = Math.round(appearance.font_size * 16 + (appearance.show_icons ? appearance.icon_size : 0) + 16);
  const [rows, setRows] = useState(20);
  const count = rowCount(tab);
  const columns = Math.max(1, Math.ceil(count / rows));
  const listingId = tab.listing?.id;
  const quickOpts = quickOptions(tab);
  const hit = quickOpts.highlight && tab.quick ? { text: tab.quick, mode: quickOpts.match } : null;

  const virtualizer = useVirtualizer({
    horizontal: true,
    count: columns,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => colWidth,
    overscan: 2,
  });

  useLayoutEffect(() => {
    virtualizer.measure();
  }, [colWidth, rows, virtualizer]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => {
      const r = Math.max(1, Math.floor(el.clientHeight / rowHeight));
      setRows(r);
      setVisibleRows(side, r, tab.key);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [side, tab.key, rowHeight]);

  const items = virtualizer.getVirtualItems();
  const firstRow = (items[0]?.index ?? 0) * rows;
  const lastRow = Math.min(count - 1, ((items[items.length - 1]?.index ?? 0) + 1) * rows - 1);

  useEffect(() => {
    ensurePages(side, tab, entryIndexOfRow(tab, firstRow), entryIndexOfRow(tab, Math.max(firstRow, lastRow)));
  }, [side, tab, firstRow, lastRow, listingId]);

  useEffect(() => {
    if (count > 0) virtualizer.scrollToIndex(Math.floor(tab.cursor / rows), { align: "auto" });
  }, [tab.cursor, listingId, count, rows, virtualizer]);

  const onMouseDown = (row: number, e: React.MouseEvent) => {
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

  const cells = [];
  for (const col of items) {
    for (let r = 0; r < rows; r++) {
      const row = col.index * rows + r;
      if (row >= count) break;
      const index = entryIndexOfRow(tab, row);
      const entry = index >= 0 && listingId != null ? getEntry(listingId, index) : undefined;
      const isCursor = row === tab.cursor;
      const isSelected = index >= 0 && tab.selected.has(index);
      const full = entry ? safeName(entry.ext ? `${entry.name}.${entry.ext}` : entry.name) : "";
      cells.push(
        <div
          key={row}
          role="option"
          aria-selected={isSelected}
          className="row brief"
          data-cursor={isCursor && active ? "active" : isCursor ? "inactive" : undefined}
          data-selected={isSelected || undefined}
          data-dir={entry?.dir || index < 0 || undefined}
          data-hidden={entry?.hidden || undefined}
          style={{ width: col.size - 4, height: rowHeight, transform: `translate(${col.start}px, ${r * rowHeight}px)` }}
          onMouseDown={(e) => onMouseDown(row, e)}
          onDoubleClick={() => runCommand("dux.entry.open")}
          title={full || undefined}
        >
          <span className={`cell name${index >= 0 && !entry ? " skeleton" : ""}`}>
            {appearance.show_icons && (index < 0 ? <ParentIcon size={appearance.icon_size} /> : entry && <FileIcon entry={entry} size={appearance.icon_size} />)}
            <span className="label">{index < 0 ? ".." : entry && hit ? <QuickName full={entry.ext ? `${entry.name}.${entry.ext}` : entry.name} shown={entry.ext ? `${entry.name}.${entry.ext}` : entry.name} {...hit} /> : full}</span>
            {entry && listingId != null && <Marks listingId={listingId} name={entry.ext ? `${entry.name}.${entry.ext}` : entry.name} />}
          </span>
        </div>,
      );
    }
  }

  return (
    <div
      ref={scrollRef}
      className="file-list brief"
      role="listbox"
      aria-multiselectable
      aria-label={safeName(tab.path)}
      onMouseDown={() => setActiveSide(side)}
      onContextMenu={(e) => e.preventDefault()}
      onWheel={(e) => {
        const el = scrollRef.current;
        if (el && e.deltaY !== 0 && e.deltaX === 0) el.scrollLeft += e.deltaY;
      }}
    >
      <div className="file-list-sizer" style={{ width: virtualizer.getTotalSize(), height: "100%" }}>
        {cells}
      </div>
    </div>
  );
}
