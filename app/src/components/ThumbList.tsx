import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { convertFileSrc } from "@tauri-apps/api/core";

import { runCommand } from "../commands";
import { safeName } from "../format";
import { isTauri, type EntryDto, type Settings } from "../ipc";
import {
  ensurePages, entryIndexOfRow, getEntry, rowCount, selectRange, setActiveSide, setCursor, setGridColumns, setVisibleRows,
  toggleSelectRow, type Side, type Tab,
} from "../store/panels";
import { useSettings } from "../store/settings";
import { useUi } from "../store/ui";
import { armFileDrag } from "../store/dnd";
import { FileIcon, ParentIcon } from "./FileIcon";
import { Marks } from "./Marks";

interface Props {
  side: Side;
  tab: Tab;
  active: boolean;
}

const NATIVE = new Set(["image"]);
const EXTERNAL = new Set(["image", "video", "audio", "pdf", "document", "spreadsheet"]);

/** Si merece la pena pedir miniatura: imágenes siempre; vídeo y otros solo con los programas del sistema. */
function wantsThumb(entry: EntryDto, panels: Settings["panels"]): boolean {
  if (entry.dir) return false;
  return panels.thumb_external ? EXTERNAL.has(entry.cat) : NATIVE.has(entry.cat);
}

const MOCK_COLORS = ["#4f8cc9", "#c96f4f", "#58a55c", "#a35bb5", "#c9a64f"];

/** En el navegador (simulador) no hay backend: un dibujo con la proporción y el nombre basta para ver la vista. */
function mockThumb(entry: EntryDto, size: number): string {
  let hash = 0;
  for (const c of entry.name) hash = (hash * 31 + c.charCodeAt(0)) >>> 0;
  const wide = hash % 3 !== 0;
  const w = wide ? size : Math.round(size * 0.7);
  const h = wide ? Math.round(size * 0.66) : size;
  const color = MOCK_COLORS[hash % MOCK_COLORS.length];
  const play = entry.cat === "video" ? `<polygon points="${w / 2 - 10},${h / 2 - 12} ${w / 2 - 10},${h / 2 + 12} ${w / 2 + 12},${h / 2}" fill="white" opacity="0.85"/>` : "";
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${color}"/><stop offset="1" stop-color="#1d2733"/></linearGradient></defs><rect width="100%" height="100%" fill="url(#g)"/>${play}</svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

/** URL `thumb://` de una entrada; la fecha y el tamaño van en la URL para que el navegador la guarde mientras no cambie. */
function thumbUrl(listingId: number, index: number, entry: EntryDto, panels: Settings["panels"]): string {
  if (!isTauri) return mockThumb(entry, panels.thumb_size);
  const query = `s=${panels.thumb_size}&x=${panels.thumb_external ? 1 : 0}&c=${panels.thumb_cache ? 1 : 0}&p=${panels.thumb_cache_private ? 1 : 0}&m=${panels.thumb_max_mb}&k=${entry.mtime ?? 0}-${entry.size}`;
  return `${convertFileSrc(`${listingId}/${index}`, "thumb")}?${query}`;
}

/** Vista de miniaturas: cuadrícula virtualizada; solo se piden las miniaturas de las filas visibles. */
export function ThumbList({ side, tab, active }: Props) {
  const settings = useSettings((s) => s.settings);
  const { appearance, panels } = settings;
  const scrollRef = useRef<HTMLDivElement>(null);
  const size = panels.thumb_size;
  const cellWidth = size + 28;
  const lineHeight = Math.round(appearance.font_size * 1.35);
  const cellHeight = size + lineHeight * 2 + 18;
  const [columns, setColumns] = useState(4);
  const count = rowCount(tab);
  const gridRows = Math.ceil(count / columns);
  const listingId = tab.listing?.id;

  const virtualizer = useVirtualizer({
    count: gridRows,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => cellHeight,
    overscan: 2,
  });

  useLayoutEffect(() => {
    virtualizer.measure();
  }, [cellHeight, columns, virtualizer]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => {
      const cols = Math.max(1, Math.floor(el.clientWidth / cellWidth));
      const rows = Math.max(1, Math.floor(el.clientHeight / cellHeight));
      setColumns(cols);
      setGridColumns(side, cols, tab.key);
      setVisibleRows(side, rows * cols + 1, tab.key);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [side, tab.key, cellWidth, cellHeight]);

  const items = virtualizer.getVirtualItems();
  const firstRow = (items[0]?.index ?? 0) * columns;
  const lastRow = Math.min(count - 1, ((items[items.length - 1]?.index ?? 0) + 1) * columns - 1);

  useEffect(() => {
    ensurePages(side, tab, entryIndexOfRow(tab, firstRow), entryIndexOfRow(tab, Math.max(firstRow, lastRow)));
  }, [side, tab, firstRow, lastRow, listingId]);

  useEffect(() => {
    if (count > 0) virtualizer.scrollToIndex(Math.floor(tab.cursor / columns), { align: "auto" });
  }, [tab.cursor, listingId, count, columns, virtualizer]);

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
  for (const line of items) {
    for (let c = 0; c < columns; c++) {
      const row = line.index * columns + c;
      if (row >= count) break;
      const index = entryIndexOfRow(tab, row);
      const entry = index >= 0 && listingId != null ? getEntry(listingId, index) : undefined;
      const isCursor = row === tab.cursor;
      const isSelected = index >= 0 && tab.selected.has(index);
      const full = entry ? safeName(entry.ext ? `${entry.name}.${entry.ext}` : entry.name) : "";
      const local = tab.listing && !tab.listing.archive && !tab.listing.remote;
      const url = entry && listingId != null && local && wantsThumb(entry, panels) ? thumbUrl(listingId, index, entry, panels) : null;
      cells.push(
        <div
          key={row}
          role="option"
          aria-selected={isSelected}
          className="row thumb"
          data-cursor={isCursor && active ? "active" : isCursor ? "inactive" : undefined}
          data-selected={isSelected || undefined}
          data-dir={entry?.dir || index < 0 || undefined}
          data-hidden={entry?.hidden || undefined}
          style={{ width: cellWidth - 6, height: cellHeight - 6, transform: `translate(${c * cellWidth}px, ${line.start}px)` }}
          onMouseDown={(e) => onMouseDown(row, e)}
          onDoubleClick={() => runCommand("dux.entry.open")}
          title={full || undefined}
        >
          <div className={`thumb-box${index >= 0 && !entry ? " skeleton" : ""}`} style={{ width: size, height: size }}>
            {index < 0 ? <ParentIcon size={Math.round(size / 2)} /> : entry && <FileIcon entry={entry} size={Math.round(size / 2)} />}
            {url && (
              <img
                key={url}
                src={url}
                alt=""
                draggable={false}
                decoding="async"
                onError={(e) => {
                  e.currentTarget.style.display = "none";
                }}
              />
            )}
          </div>
          <span className="thumb-name" style={{ lineHeight: `${lineHeight}px`, maxHeight: lineHeight * 2 }}>
            {index < 0 ? ".." : full}
          </span>
          {entry && listingId != null && <Marks listingId={listingId} name={entry.ext ? `${entry.name}.${entry.ext}` : entry.name} />}
        </div>,
      );
    }
  }

  return (
    <div
      ref={scrollRef}
      className="file-list thumbs"
      role="listbox"
      aria-multiselectable
      aria-label={safeName(tab.path)}
      onMouseDown={() => setActiveSide(side)}
      onContextMenu={(e) => e.preventDefault()}
    >
      <div className="file-list-sizer" style={{ width: "100%", height: virtualizer.getTotalSize() }}>
        {cells}
      </div>
    </div>
  );
}
