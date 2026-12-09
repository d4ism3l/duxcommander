import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type SortKey = "name" | "ext" | "size" | "date";
export type EntryKind = "file" | "dir" | "symlink" | "other";
export type Category =
  | "folder" | "image" | "video" | "audio" | "archive" | "code"
  | "document" | "spreadsheet" | "pdf" | "executable" | "text" | "other";

export interface EntryDto {
  name: string;
  ext: string;
  kind: EntryKind;
  dir: boolean;
  hidden: boolean;
  readonly: boolean;
  size: number;
  mtime: number | null;
  cat: Category;
}

export interface ListingInfo {
  id: number;
  path: string;
  parent: string | null;
  total: number;
  dirs: number;
  files: number;
  bytes: number;
  selected: number[];
  cursor: number | null;
  /** El listado es una carpeta de dentro de un comprimido (solo lectura). */
  archive: boolean;
  rejected: number;
}

export interface Favorite {
  name: string;
  path: string;
}

export interface SelectionSummary {
  bytes: number;
  files: number;
  dirs: number;
}

export interface ListOptions {
  sort: SortKey;
  descending: boolean;
  dirs_first: boolean;
  show_hidden: boolean;
}

export interface Root {
  path: string;
  label: string;
  kind: "drive" | "removable";
}

export interface Roots {
  home: string;
  roots: Root[];
}

export interface Settings {
  appearance: {
    mode: "system" | "light" | "dark";
    palette: string;
    accent: string;
    font_family: string;
    font_size: number;
    icon_size: number;
    row_height: number;
    radius: number;
    colored_icons: boolean;
    show_icons: boolean;
    striped_rows: boolean;
    grid_lines: boolean;
    bold_dirs: boolean;
    animations: boolean;
  };
  panels: {
    layout: "horizontal" | "vertical";
    show_hidden: boolean;
    dirs_first: boolean;
    sort: SortKey;
    descending: boolean;
    show_ext: boolean;
    show_size: boolean;
    show_date: boolean;
    show_attr: boolean;
    size_format: "short" | "bytes";
    date_format: "iso" | "locale" | "relative";
    show_parent_row: boolean;
  };
  interface: {
    language: "es" | "en";
    menu_bar: boolean;
    toolbar: boolean;
    drive_bar: boolean;
    tab_bar: boolean;
    status_line: boolean;
    command_line: boolean;
    fn_bar: boolean;
  };
  behavior: {
    confirm_delete: boolean;
    confirm_overwrite: boolean;
    restore_tabs: boolean;
    quick_search: "typing" | "ctrl_alt" | "off";
    enter_opens_with_system: boolean;
    space_moves_down: boolean;
    delete_to_trash: boolean;
    default_conflict: ConflictPolicy;
    right_click: "menu" | "select";
  };
  keys: Record<string, string>;
  favorites: Favorite[];
  session: {
    left: string[];
    right: string[];
    left_active: number;
    right_active: number;
  };
}

export type OpKind = "copy" | "move" | "delete" | "pack" | "unpack";
export type PackFormat = "zip" | "7z" | "tar.gz" | "tar.xz" | "tar.zst" | "tar.bz2" | "tar";

export interface PackRequest {
  id: number;
  indices: number[];
  destId: number;
  name: string;
  format: PackFormat;
  password?: string;
  level?: number;
}

export interface UnpackRequest {
  id: number;
  index: number;
  destId: number;
  subfolder?: string;
  conflict: ConflictPolicy;
  password?: string;
}
export type ConflictPolicy = "skip" | "overwrite" | "overwrite_older" | "keep_both";
export type OpPhase = "scanning" | "running" | "done" | "cancelled";

export interface OpProgress {
  phase: OpPhase;
  files_total: number;
  files_done: number;
  bytes_total: number;
  bytes_done: number;
  current: string;
  skipped: number;
  errors: { path: string; code: string }[];
  errors_total: number;
}

export interface OpRequest {
  kind: OpKind;
  id: number;
  indices: number[];
  destId?: number;
  destPath?: string;
  conflict: ConflictPolicy;
  toTrash: boolean;
}

export interface SearchQuery {
  root: string;
  name: string;
  name_regex: boolean;
  case_sensitive: boolean;
  max_depth: number | null;
  include_hidden: boolean;
  kind: "both" | "files" | "dirs";
  min_size: number | null;
  max_size: number | null;
  modified_from_ms: number | null;
  modified_to_ms: number | null;
  text: string;
  text_regex: boolean;
  text_case_sensitive: boolean;
  whole_word: boolean;
  text_invert: boolean;
}

export interface SearchMatch {
  path: string;
  dir: boolean;
  size: number;
  mtime: number | null;
  line: [number, string] | null;
}

export interface SearchBatch {
  matches: SearchMatch[];
  dirs_scanned: number;
  files_scanned: number;
  current: string;
  errors: number;
  done: boolean;
  cancelled: boolean;
  truncated: boolean;
}

export interface ViewInfo {
  id: number;
  name: string;
  path: string;
  size: number;
  kind: "text" | "image" | "binary" | "audio" | "video" | "pdf" | "archive";
  mime: string;
  encoding: string;
}

export interface ViewLines {
  lines: { n: number; text: string; truncated: boolean }[];
  line_count: number;
  complete: boolean;
}

export interface HexRow {
  offset: number;
  hex: string;
  ascii: string;
}

export interface ViewMatch {
  offset: number;
  len: number;
  line: number | null;
}

export interface ViewSearch {
  pattern: string;
  regex: boolean;
  caseSensitive: boolean;
  hexMode: boolean;
  from: number;
  backward: boolean;
}

export interface OpenTarget {
  path?: string;
  fromId?: number;
  fromIndex?: number;
  replace?: number;
  /** Marcas y cursor (índices de entrada) que conservar al releer la misma carpeta. */
  carry?: { id: number; selected: number[]; cursor: number | null };
  /** Contraseña del comprimido, si la pide. */
  password?: string;
}

export interface Backend {
  listOpen(target: OpenTarget, options: ListOptions): Promise<ListingInfo>;
  listPage(id: number, offset: number, limit: number): Promise<EntryDto[]>;
  listClose(id: number): Promise<void>;
  listFind(id: number, prefix: string, start: number): Promise<number | null>;
  listIndexOf(id: number, name: string): Promise<number | null>;
  listSum(id: number, indices: number[]): Promise<SelectionSummary>;
  listMatch(id: number, mask: string, includeDirs: boolean): Promise<number[]>;
  watchSet(paths: string[]): Promise<void>;
  clipboardCopy(id: number, indices: number[], full: boolean): Promise<number>;
  searchStart(query: SearchQuery, onBatch: (b: SearchBatch) => void): Promise<number>;
  searchCancel(id: number): Promise<void>;
  viewOpen(id: number, index: number, encoding?: string): Promise<ViewInfo>;
  viewLines(id: number, first: number, count: number): Promise<ViewLines>;
  viewHex(id: number, offset: number, len: number): Promise<HexRow[]>;
  viewSearch(id: number, search: ViewSearch): Promise<ViewMatch | null>;
  viewImage(id: number, maxPx: number): Promise<string>;
  viewClose(id: number): Promise<void>;
  onChanged(handler: (paths: string[]) => void): void;
  entryOpen(id: number, index: number): Promise<void>;
  makeDir(id: number, name: string): Promise<string>;
  rename(id: number, index: number, name: string): Promise<string>;
  opsStart(request: OpRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  opsControl(id: number, action: "pause" | "resume" | "cancel"): Promise<void>;
  archiveCreate(request: PackRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  archiveExtractAll(request: UnpackRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  roots(): Promise<Roots>;
  settingsLoad(): Promise<Settings>;
  settingsSave(settings: Settings): Promise<Settings>;
}

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

const tauriBackend: Backend = {
  listOpen: (t, options) =>
    invoke("dux_list_open", {
      path: t.path ?? null,
      fromId: t.fromId ?? null,
      fromIndex: t.fromIndex ?? null,
      options,
      replace: t.replace ?? null,
      carry: t.carry ?? null,
      password: t.password ?? null,
    }),
  listPage: (id, offset, limit) => invoke("dux_list_page", { id, offset, limit }),
  listClose: (id) => invoke("dux_list_close", { id }),
  listFind: (id, prefix, start) => invoke("dux_list_find", { id, prefix, start }),
  listIndexOf: (id, name) => invoke("dux_list_index_of", { id, name }),
  listSum: (id, indices) => invoke("dux_list_sum", { id, indices }),
  listMatch: (id, mask, includeDirs) => invoke("dux_list_match", { id, mask, includeDirs }),
  watchSet: (paths) => invoke("dux_watch_set", { paths }),
  clipboardCopy: (id, indices, full) => invoke("dux_clipboard_copy", { id, indices, full }),
  searchStart: (query, onBatch) => {
    const channel = new Channel<SearchBatch>();
    channel.onmessage = onBatch;
    return invoke("dux_search_start", { query, onBatch: channel });
  },
  searchCancel: (id) => invoke("dux_search_cancel", { id }),
  viewOpen: (id, index, encoding) => invoke("dux_view_open", { id, index, encoding: encoding ?? null }),
  viewLines: (id, first, count) => invoke("dux_view_lines", { id, first, count }),
  viewHex: (id, offset, len) => invoke("dux_view_hex", { id, offset, len }),
  viewSearch: (id, s) => invoke("dux_view_search", { id, ...s }),
  viewImage: (id, maxPx) => invoke("dux_view_image", { id, maxPx }),
  viewClose: (id) => invoke("dux_view_close", { id }),
  onChanged: (handler) => {
    void listen<string[]>("dux://changed", (e) => handler(e.payload));
  },
  entryOpen: (id, index) => invoke("dux_entry_open", { id, index }),
  makeDir: (id, name) => invoke("dux_make_dir", { id, name }),
  rename: (id, index, name) => invoke("dux_rename", { id, index, name }),
  opsStart: (r, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_ops_start", {
      kind: r.kind, id: r.id, indices: r.indices, destId: r.destId ?? null, destPath: r.destPath ?? null,
      conflict: r.conflict, toTrash: r.toTrash, onProgress: channel,
    });
  },
  opsControl: (id, action) => invoke("dux_ops_control", { id, action }),
  archiveCreate: (r, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_archive_create", {
      id: r.id, indices: r.indices, destId: r.destId, name: r.name, format: r.format,
      password: r.password ?? null, level: r.level ?? null, onProgress: channel,
    });
  },
  archiveExtractAll: (r, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_archive_extract_all", {
      id: r.id, index: r.index, destId: r.destId, subfolder: r.subfolder ?? null, conflict: r.conflict,
      password: r.password ?? null, onProgress: channel,
    });
  },
  roots: () => invoke("dux_roots"),
  settingsLoad: () => invoke("dux_settings_load"),
  settingsSave: (settings) => invoke("dux_settings_save", { settings }),
};

let backend: Backend = tauriBackend;

/** Fuera de Tauri (navegador en desarrollo o compilación `mock`) se usa un backend simulado. */
export async function initBackend(): Promise<void> {
  if (isTauri) return;
  if (import.meta.env.DEV || import.meta.env.MODE === "mock") {
    backend = (await import("./mock")).mockBackend;
  }
}

export const api: Backend = {
  listOpen: (...a) => backend.listOpen(...a),
  listPage: (...a) => backend.listPage(...a),
  listClose: (...a) => backend.listClose(...a),
  listFind: (...a) => backend.listFind(...a),
  listIndexOf: (...a) => backend.listIndexOf(...a),
  listSum: (...a) => backend.listSum(...a),
  listMatch: (...a) => backend.listMatch(...a),
  watchSet: (...a) => backend.watchSet(...a),
  clipboardCopy: (...a) => backend.clipboardCopy(...a),
  searchStart: (...a) => backend.searchStart(...a),
  searchCancel: (...a) => backend.searchCancel(...a),
  viewOpen: (...a) => backend.viewOpen(...a),
  viewLines: (...a) => backend.viewLines(...a),
  viewHex: (...a) => backend.viewHex(...a),
  viewSearch: (...a) => backend.viewSearch(...a),
  viewImage: (...a) => backend.viewImage(...a),
  viewClose: (...a) => backend.viewClose(...a),
  onChanged: (...a) => backend.onChanged(...a),
  entryOpen: (...a) => backend.entryOpen(...a),
  makeDir: (...a) => backend.makeDir(...a),
  rename: (...a) => backend.rename(...a),
  opsStart: (...a) => backend.opsStart(...a),
  opsControl: (...a) => backend.opsControl(...a),
  archiveCreate: (...a) => backend.archiveCreate(...a),
  archiveExtractAll: (...a) => backend.archiveExtractAll(...a),
  roots: () => backend.roots(),
  settingsLoad: () => backend.settingsLoad(),
  settingsSave: (...a) => backend.settingsSave(...a),
};
