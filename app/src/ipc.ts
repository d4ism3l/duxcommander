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
  /** Comentario de `descript.ion`, si lo tiene. */
  comment?: string;
}

/** Dónde tiene que estar el texto de la búsqueda rápida dentro del nombre. */
export type MatchMode = "start" | "contains" | "end";

/** Listado filtrado: lo demás (ruta, tipo) es el del listado del que sale. */
export interface FilteredInfo {
  id: number;
  total: number;
  dirs: number;
  files: number;
  bytes: number;
  selected: number[];
  cursor: number | null;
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
  /** El listado es una carpeta de dentro de un comprimido. */
  archive: boolean;
  /** El comprimido se puede editar (ZIP, 7z o TAR de un volumen que no está dentro de otro). */
  archive_writable: boolean;
  rejected: number;
  branch: boolean;
  /** Carpeta de un servidor conectado (`sftp://…`). */
  remote: boolean;
}

/** Sincronización guardada: las dos carpetas y las opciones de comparar. */
export interface SavedSync {
  name: string;
  left: string;
  right: string;
  recursive: boolean;
  by_content: boolean;
  ignore_hidden: boolean;
  mask: string;
  mode: "left_to_right" | "right_to_left" | "both" | "mirror_to_right" | "mirror_to_left";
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
  branch?: boolean;
}

export interface Root {
  path: string;
  label: string;
  kind: "drive" | "removable";
}

export interface TreeNode {
  name: string;
  path: string;
  has_children: boolean;
  hidden: boolean;
  link: boolean;
}

export interface TagDef {
  id: number;
  name: string;
  color: string;
}

export interface GitInfo {
  branch: string | null;
  detached: boolean;
  dir_state: string;
  entries: Record<string, string>;
}

export interface Decor {
  tags: Record<string, number[]>;
  git: GitInfo | null;
}

export type UsageMsg =
  | { kind: "progress"; files: number; dirs: number; bytes: number; errors: number }
  | { kind: "done"; files: number; dirs: number; bytes: number; errors: number }
  | { kind: "cancelled" }
  | { kind: "failed"; code: string };

export interface UsageCell {
  x: number;
  y: number;
  w: number;
  h: number;
  depth: number;
  path: string[];
  size: number;
  kind: "dir" | "file" | "other";
  count: number;
  leaf: boolean;
}

export interface UsageMap {
  path: string;
  size: number;
  files: number;
  dirs: number;
  errors: number;
  cells: UsageCell[];
  volume_total: number | null;
  volume_available: number | null;
}

export type OrgCondition =
  | { type: "name_mask"; mask: string }
  | { type: "name_contains"; text: string }
  | { type: "extension"; list: string[] }
  | { type: "category"; categories: string[] }
  | { type: "size"; cmp: "greater" | "less"; bytes: number }
  | { type: "age"; cmp: "greater" | "less"; days: number };

export type OrgAction = { type: "move_to"; template: string } | { type: "tag"; tag: number };

export interface OrgRule {
  id: number;
  name: string;
  enabled: boolean;
  join: "all" | "any";
  conditions: OrgCondition[];
  action: OrgAction;
  problem?: string | null;
}

export interface OrgArgs {
  path: string;
  utc_offset_secs: number;
  labels: Record<string, string>;
  no_ext_label: string;
}

export interface OrgPlan {
  id: number;
  root: string;
  steps: { name: string; dest: string | null; tag: number | null; conflict: string | null; rule_id: number; size: number }[];
  skipped: { name: string; reason: string }[];
  invalid_rules: [number, string][];
  truncated: boolean;
}

export interface OrgResult {
  moved: number;
  tagged: number;
  left: number;
  errors: { name: string; reason: string }[];
}

export interface SshConn {
  id: string;
  name: string;
  host: string;
  port: number;
  user: string;
  auth: "agent" | "key_file" | "password" | "keyboard_interactive";
  key_path: string;
  initial_dir: string;
  group: string;
  /** `null`: sin decidir, se sigue el `ForwardAgent` de `~/.ssh/config`. */
  forward_agent: boolean | null;
}

export interface FtpConn {
  id: string;
  name: string;
  host: string;
  port: number;
  /** Vacío para acceso anónimo. */
  user: string;
  tls: "explicit" | "implicit" | "none";
  passive: boolean;
  initial_dir: string;
  /** Huella SHA-256 del certificado fijada; vacía si no hay. */
  pinned: string;
  /** Grupo en el gestor de conexiones; vacío = sin grupo. */
  group: string;
}

export interface RemoteInfo {
  authority: string;
  label: string;
  home: string;
  closed: boolean;
  /** El reenvío de agente se activó por el `ForwardAgent` de `~/.ssh/config` (aviso de una vez). */
  forward_agent_auto?: boolean;
}

export interface PromptRequest {
  id: number;
  kind: "host_key" | "tls_cert" | "password" | "passphrase" | "interactive";
  host: string;
  port: number;
  user: string;
  key_type: string;
  fingerprint: string;
  key_path: string;
  name: string;
  instructions: string;
  prompts: { text: string; echo: boolean }[];
  attempt: number;
}

export interface PromptAnswer {
  cancel?: boolean;
  decision?: "save" | "once" | "reject";
  secrets?: string[];
}

export interface RecentDir {
  path: string;
  visits: number;
  last: number;
}

export interface Roots {
  home: string;
  roots: Root[];
}

export interface SettingsNotes {
  dropped: string[];
  fresh: boolean;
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
    default_view: "full" | "brief" | "thumbs";
    default_columns: string;
    show_ext: boolean;
    show_size: boolean;
    show_date: boolean;
    show_attr: boolean;
    show_comment: boolean;
    size_format: "short" | "bytes";
    date_format: "iso" | "locale" | "relative";
    show_parent_row: boolean;
    show_git: boolean;
    thumbnails: boolean;
    thumb_size: number;
    thumb_external: boolean;
    thumb_cache: boolean;
    thumb_cache_private: boolean;
    thumb_max_mb: number;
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
    toolbar_frequent: number;
    start_maximized: boolean;
    autostart: boolean;
    autostart_mode: "normal" | "maximized" | "minimized" | "tray";
    close_to_tray: boolean;
    side_bar: boolean;
  };
  behavior: {
    confirm_delete: boolean;
    confirm_overwrite: boolean;
    restore_tabs: boolean;
    quick_search: "typing" | "ctrl_alt" | "off";
    quick_match: MatchMode;
    quick_highlight: boolean;
    quick_filter: boolean;
    enter_opens_with_system: boolean;
    space_moves_down: boolean;
    delete_to_trash: boolean;
    default_conflict: ConflictPolicy;
    right_click: "menu" | "select";
    verify_copy: boolean;
    durable_copy: boolean;
    speed_limit_kb: number;
    editor: string;
    max_jobs: number;
    copy_comments: boolean;
  };
  queue: {
    mode: "auto" | "manual";
    parallel_devices: number;
    same_device: number;
    small_workers: number;
    batches_parallel: boolean;
  };
  terminal: TerminalSettings;
  connections: ConnectionSettings;
  keys: Record<string, string>;
  favorites: Favorite[];
  syncs: SavedSync[];
  column_sets: ColumnSet[];
  view_modes: ViewModeRule[];
  buttons: UserItem[];
  user_menu: UserItem[];
  rename_presets: RenamePreset[];
  searches: SavedSearch[];
  search: SearchSettings;
  pinned_files: string[];
  session: {
    left: string[];
    right: string[];
    left_active: number;
    right_active: number;
    /** Por cada pestaña guardada, `""` o `<grupo>:<row|column>` si forma parte de un grupo de vistas divididas. */
    left_groups: string[];
    right_groups: string[];
  };
}

export type TermTheme = "app" | "dark" | "light" | "solarized_dark" | "solarized_light" | "nord" | "gruvbox" | "one_dark" | "high_contrast";

export interface TerminalSettings {
  font_family: string;
  font_size: number;
  /** Interlineado en porcentaje (100 = normal). */
  line_height: number;
  theme: TermTheme;
  cursor_style: "block" | "bar" | "underline";
  cursor_blink: boolean;
  scrollback: number;
  copy_on_select: boolean;
}

export interface ConnectionSettings {
  auto_reconnect: boolean;
  reconnect_attempts: number;
  /** Segundos entre intentos. */
  reconnect_delay: number;
  restore_remote: boolean;
  track_term_dir: boolean;
  restore_terminals: boolean;
  backup_key: string;
}

/** Columnas que se pueden poner en un juego; el nombre siempre va primero. */
export type ColumnField = "ext" | "size" | "date" | "attr" | "comment";
export const COLUMN_FIELDS: ColumnField[] = ["ext", "size", "date", "attr", "comment"];

export interface ColumnSet {
  name: string;
  columns: ColumnField[];
}

/**
 * Botón o entrada del menú de usuario: un comando `dux.*` o un programa con parámetros
 * (`%P %T %N %O %E %S %%`). Con título `-` y sin comando ni programa es un separador.
 */
export interface UserItem {
  title: string;
  command: string;
  program: string;
  args: string;
  dir: string;
  icon: string;
}

/** Configuración guardada del renombrado múltiple. */
export interface RenamePreset {
  name: string;
  name_template: string;
  ext_template: string;
  search: string;
  replace: string;
  regex: boolean;
  case_sensitive: boolean;
  only_first: boolean;
  include_ext: boolean;
  counter_start: number;
  counter_step: number;
  counter_digits: number;
  case: string;
}

export interface UserRunRequest {
  list: "buttons" | "menu";
  index: number;
  program: string;
  args: string;
  source: number | null;
  target: number | null;
  cursor: number | null;
  indices: number[];
}

/** Juego de columnas que se aplica solo al entrar en una ruta que casa con `mask`. */
export interface ViewModeRule {
  mask: string;
  set: string;
}

export type OpKind = "copy" | "move" | "delete" | "pack" | "unpack" | "test" | "undo" | "redo" | "resume";
export type PackFormat = "zip" | "7z" | "tar.gz" | "tar.xz" | "tar.zst" | "tar.bz2" | "tar";

export interface AttrChange {
  readonly: boolean | null;
  executable: boolean | null;
  modified_ms: number | null;
}

export interface AttrError {
  path: string;
  code: string;
}

/** Datos de una entrada local; lo que el sistema no da llega a `null`. */
export interface EntryProps {
  name: string;
  path: string;
  kind: "file" | "dir" | "link" | "other";
  link_target: string | null;
  link_broken: boolean;
  target_kind: "file" | "dir" | "link" | "other" | null;
  size: number;
  allocated: number | null;
  modified_ms: number | null;
  accessed_ms: number | null;
  created_ms: number | null;
  changed_ms: number | null;
  mode: number | null;
  uid: number | null;
  gid: number | null;
  owner: string | null;
  group: string | null;
  inode: number | null;
  links: number | null;
  readonly: boolean;
  hidden: boolean;
}

/** Aplicación instalada que puede abrir un fichero. */
export interface OpenWithApp {
  id: string;
  name: string;
  comment: string | null;
  default: boolean;
}

export interface OpenWithList {
  mime: string;
  apps: OpenWithApp[];
}

export interface PropsInfo {
  single: EntryProps | null;
  count: number;
  dir: string;
  volume_total: number | null;
  volume_available: number | null;
}

export interface PropsTotals {
  files: number;
  dirs: number;
  bytes: number;
  allocated: number;
  errors: number;
}

export type PropsCountMsg =
  | { kind: "progress"; totals: PropsTotals }
  | { kind: "done"; totals: PropsTotals }
  | { kind: "cancelled" };

export interface PackRequest {
  id: number;
  indices: number[];
  destId: number;
  name: string;
  format: PackFormat;
  password?: string;
  level?: number;
  /** Partir en volúmenes `.001`, `.002`… de este tamaño en MiB. */
  volumeMib?: number;
}

export interface ArchiveTestRequest {
  id: number;
  index: number;
  password?: string;
}

export interface UnpackRequest {
  id: number;
  index: number;
  destId: number;
  subfolder?: string;
  conflict: ConflictPolicy;
  password?: string;
}
export type ConflictPolicy = "ask" | "skip" | "overwrite" | "overwrite_older" | "keep_both";
export type ConflictDecision = "skip" | "overwrite" | "keep_both" | "cancel";

export interface ConflictAsk {
  src: string;
  dst: string;
  src_size: number;
  dst_size: number;
  src_mtime: number | null;
  dst_mtime: number | null;
}

export interface PendingJob {
  journal: string;
  kind: "copy" | "move" | "delete";
  sources: number;
  first: string;
  dest: string;
  items_done: number;
  bytes_done: number;
  damaged: boolean;
}
export type OpPhase = "scanning" | "running" | "done" | "cancelled" | "queued";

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
  /** Bytes hechos y tamaño del fichero en curso (0 y 0 si no hay uno). */
  current_done?: number;
  current_total?: number;
  /** Bytes que no hubo que reenviar por reanudar un parcial. */
  resumed?: number;
  ask?: ConflictAsk | null;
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
  newer_amount: number | null;
  newer_unit: AgeUnit;
  attr_hidden: boolean | null;
  attr_readonly: boolean | null;
  archives: boolean;
  /** Responder con el índice de nombres si cubre la carpeta (se ignora con texto o comprimidos). */
  use_index: boolean;
}

export type SizeUnit = "KB" | "MB" | "GB" | "TB";

export type AgeUnit = "minutes" | "hours" | "days" | "weeks" | "months" | "years";

/** Búsqueda guardada: campos y opciones del diálogo de búsqueda. */
export interface SavedSearch {
  name: string;
  root: string;
  mask: string;
  mask_regex: boolean;
  text: string;
  text_regex: boolean;
  text_case: boolean;
  whole_word: boolean;
  invert: boolean;
  depth: number | null;
  hidden: boolean;
  kind: "both" | "files" | "dirs";
  dupes: boolean;
  /** Tamaños en `size_unit`; admiten decimales. */
  min_size: number | null;
  max_size: number | null;
  size_unit: SizeUnit;
  date_mode: "any" | "newer" | "between";
  newer_amount: number | null;
  newer_unit: AgeUnit;
  /** `AAAA-MM-DD` o vacía. */
  date_from: string;
  date_to: string;
  readonly: "any" | "yes" | "no";
  only_hidden: boolean;
  /** Buscar también dentro de los comprimidos (por nombre, no por contenido). */
  archives: boolean;
}

export interface DupesQuery {
  root: string;
  name: string;
  include_hidden: boolean;
  max_depth: number | null;
  min_size: number | null;
}

export interface DupGroup {
  size: number;
  files: string[];
}

export interface DupBatch {
  phase: "scanning" | "partial" | "full" | "done" | "cancelled";
  files_scanned: number;
  candidates: number;
  bytes_hashed: number;
  bytes_total: number;
  current: string;
  groups: DupGroup[];
  errors: number;
  done: boolean;
  cancelled: boolean;
  truncated: boolean;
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
  /** Última puesta al día del índice de nombres usado; `null` si se recorrió el disco. */
  indexed_ms: number | null;
}

/** Estado de un índice de nombres (Ajustes → Búsqueda). */
export interface IndexStatus {
  root: string;
  entries: number;
  names: number;
  memory: number;
  built_ms: number | null;
  updated_ms: number | null;
  building: boolean;
  scanned: number;
  error: string | null;
}

export interface SearchSettings {
  index_enabled: boolean;
  /** Vacía = la carpeta personal. */
  index_roots: string[];
  index_excluded: string[];
  index_refresh_hours: number;
}

export interface Picture {
  url: string;
  width: number;
  height: number;
  shown_width: number;
  shown_height: number;
  format: string;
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

/** Texto de un fichero para editarlo en el visor. */
export interface TextFile {
  path: string;
  text: string;
  mtime_ms: number;
  bom: boolean;
}

export interface ViewLines {
  lines: { n: number; text: string; truncated: boolean }[];
  line_count: number;
  complete: boolean;
}

export interface FullText {
  text: string;
  truncated: boolean;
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

/** Fin de un arrastre de ficheros hacia otra aplicación. */
export interface DragEnd {
  outcome: "copy" | "move" | "link" | "none";
  error: string | null;
}

/** Ficheros soltados en la ventana, ya como listado con solo ellos. */
export interface DroppedInfo {
  info: ListingInfo;
  indices: number[];
  /** Rutas que no se incluyeron por estar en otra carpeta. */
  skipped: number;
}

/** Ficheros arrastrados sobre la ventana desde fuera; posición en píxeles CSS. */
export type FileDropEvent = { type: "over"; x: number; y: number } | { type: "drop"; paths: string[]; x: number; y: number } | { type: "leave" };

export interface Backend {
  listOpen(target: OpenTarget, options: ListOptions): Promise<ListingInfo>;
  dragStart(id: number, indices: number[]): Promise<void>;
  onDragEnd(handler: (e: DragEnd) => void): Promise<() => void>;
  dropSource(paths: string[], options: ListOptions): Promise<DroppedInfo>;
  onFileDrop(handler: (e: FileDropEvent) => void): Promise<() => void>;
  listPage(id: number, offset: number, limit: number): Promise<EntryDto[]>;
  listClose(id: number): Promise<void>;
  listFind(id: number, prefix: string, start: number, mode?: MatchMode): Promise<number | null>;
  listFilter(base: number, text: string, mode: MatchMode, carry?: { id: number; selected: number[]; cursor: number | null }): Promise<FilteredInfo>;
  listIndexOf(id: number, name: string): Promise<number | null>;
  listSum(id: number, indices: number[]): Promise<SelectionSummary>;
  listMatch(id: number, mask: string, includeDirs: boolean): Promise<number[]>;
  watchSet(paths: string[]): Promise<void>;
  clipboardCopy(id: number, indices: number[], full: boolean): Promise<number>;
  clipboardRead(): Promise<string>;
  appQuit(): Promise<void>;
  clipboardFiles(): Promise<string[]>;
  clipboardWrite(text: string): Promise<void>;
  selectionSave(id: number, indices: number[], path: string, overwrite: boolean): Promise<number>;
  commentSet(id: number, indices: number[], comment: string | null): Promise<number>;
  userRun(req: UserRunRequest): Promise<void>;
  selectionLoad(id: number, path: string): Promise<number[]>;
  searchStart(query: SearchQuery, onBatch: (b: SearchBatch) => void): Promise<number>;
  searchCancel(id: number): Promise<void>;
  indexStatus(): Promise<IndexStatus[]>;
  indexRebuild(): Promise<void>;
  dupesStart(query: DupesQuery, onBatch: (b: DupBatch) => void): Promise<number>;
  viewOpen(id: number, index: number, encoding?: string): Promise<ViewInfo>;
  viewOpenPath(path: string, encoding?: string): Promise<ViewInfo>;
  textRead(id: number, index: number): Promise<TextFile>;
  textReadPath(path: string): Promise<TextFile>;
  textSave(path: string, text: string, mtimeMs: number, bom: boolean): Promise<number>;
  viewLines(id: number, first: number, count: number): Promise<ViewLines>;
  viewHex(id: number, offset: number, len: number): Promise<HexRow[]>;
  viewSearch(id: number, search: ViewSearch): Promise<ViewMatch | null>;
  viewImage(id: number, maxPx: number): Promise<Picture>;
  viewText(id: number): Promise<FullText>;
  viewMarkdown(id: number): Promise<FullText>;
  openUrl(url: string): Promise<void>;
  quickWindowOpen(title: string): Promise<void>;
  viewClose(id: number): Promise<void>;
  onChanged(handler: (paths: string[]) => void): void;
  entryOpen(id: number, index: number): Promise<void>;
  entryEdit(id: number, index: number): Promise<void>;
  attrsSet(id: number, indices: number[], change: AttrChange): Promise<AttrError[]>;
  propsGet(id: number, indices: number[]): Promise<PropsInfo>;
  propsCount(id: number, indices: number[], onEvent: (m: PropsCountMsg) => void): Promise<number>;
  propsCancel(id: number): Promise<void>;
  openWithList(id: number, indices: number[]): Promise<OpenWithList>;
  openWith(id: number, indices: number[], appId: string): Promise<void>;
  linkCreate(id: number, index: number, destId: number, name: string, symbolic: boolean): Promise<string>;
  makeDir(id: number, name: string): Promise<string>;
  rename(id: number, index: number, name: string): Promise<string>;
  opsStart(request: OpRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  opsControl(id: number, action: "pause" | "resume" | "cancel" | "start_now"): Promise<void>;
  opsAnswer(id: number, decision: ConflictDecision, applyToAll: boolean): Promise<void>;
  opsUndo(redo: boolean, onProgress: (p: OpProgress) => void): Promise<number>;
  opsPending(): Promise<PendingJob[]>;
  opsResume(journal: string, onProgress: (p: OpProgress) => void): Promise<number>;
  opsDiscard(journal: string): Promise<number>;
  archiveCreate(request: PackRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  archiveExtractAll(request: UnpackRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  archiveTest(request: ArchiveTestRequest, onProgress: (p: OpProgress) => void): Promise<number>;
  roots(): Promise<Roots>;
  treeChildren(path: string, showHidden: boolean): Promise<TreeNode[]>;
  decor(path: string, git: boolean): Promise<Decor>;
  sshCatalog(): Promise<SshConn[]>;
  sshSave(conn: SshConn): Promise<SshConn[]>;
  sshDelete(id: string): Promise<SshConn[]>;
  sshImport(): Promise<number>;
  sshConnect(id: string): Promise<RemoteInfo>;
  sshCancel(id: string): Promise<void>;
  ftpCatalog(): Promise<FtpConn[]>;
  ftpSave(conn: FtpConn): Promise<FtpConn[]>;
  ftpDelete(id: string): Promise<FtpConn[]>;
  ftpConnect(id: string): Promise<RemoteInfo>;
  promptAnswer(id: number, answer: PromptAnswer): Promise<void>;
  onPrompt(handler: (p: PromptRequest) => void): Promise<() => void>;
  remoteList(): Promise<RemoteInfo[]>;
  remoteDisconnect(authority: string): Promise<boolean>;
  remoteReconnect(authority: string): Promise<RemoteInfo>;
  organizeRules(): Promise<OrgRule[]>;
  organizeSetRules(rules: OrgRule[]): Promise<OrgRule[]>;
  organizeReset(): Promise<OrgRule[]>;
  organizePreview(args: OrgArgs): Promise<OrgPlan>;
  organizeApply(id: number, args: OrgArgs): Promise<OrgResult>;
  organizeUndo(): Promise<OrgResult>;
  organizeCanUndo(): Promise<boolean>;
  usageScan(path: string, onEvent: (m: UsageMsg) => void): Promise<number>;
  usageMap(id: number, sub: string[], width: number, height: number, depth: number): Promise<UsageMap>;
  usageCancel(id: number, discard: boolean): Promise<void>;
  recentRecord(path: string): Promise<void>;
  recentDirs(limit: number): Promise<RecentDir[]>;
  shelfList(): Promise<string[]>;
  shelfAdd(id: number, indices: number[]): Promise<number>;
  shelfRemove(paths: string[]): Promise<number>;
  tagsDefs(): Promise<TagDef[]>;
  tagsSet(id: number, indices: number[], tag: number, on: boolean): Promise<number>;
  settingsLoad(): Promise<Settings>;
  /** De la última carga de `settings.toml`: claves descartadas (`*` si no era TOML) y si no existía. */
  settingsNotes(): Promise<SettingsNotes>;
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
  dragStart: (id, indices) => invoke("dux_drag_start", { id, indices }),
  onDragEnd: (handler) => listen<DragEnd>("dux://drag-end", (e) => handler(e.payload)),
  dropSource: (paths, options) => invoke("dux_drop_source", { paths, options }),
  onFileDrop: async (handler) => {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    return getCurrentWebview().onDragDropEvent((e) => {
      const p = e.payload;
      if (p.type === "leave") return handler({ type: "leave" });
      const ratio = window.devicePixelRatio || 1;
      const x = p.position.x / ratio;
      const y = p.position.y / ratio;
      handler(p.type === "drop" ? { type: "drop", paths: p.paths, x, y } : { type: "over", x, y });
    });
  },
  listFind: (id, prefix, start, mode) => invoke("dux_list_find", { id, prefix, start, mode }),
  listFilter: (base, text, mode, carry) => invoke("dux_list_filter", { base, text, mode, carry }),
  listIndexOf: (id, name) => invoke("dux_list_index_of", { id, name }),
  listSum: (id, indices) => invoke("dux_list_sum", { id, indices }),
  listMatch: (id, mask, includeDirs) => invoke("dux_list_match", { id, mask, includeDirs }),
  watchSet: (paths) => invoke("dux_watch_set", { paths }),
  clipboardCopy: (id, indices, full) => invoke("dux_clipboard_copy", { id, indices, full }),
  clipboardRead: () => invoke("dux_clipboard_read"),
  appQuit: () => invoke("dux_app_quit"),
  clipboardFiles: () => invoke("dux_clipboard_files"),
  clipboardWrite: (text) => invoke("dux_clipboard_write", { text }),
  selectionSave: (id, indices, path, overwrite) => invoke("dux_selection_save", { id, indices, path, overwrite }),
  commentSet: (id, indices, comment) => invoke("dux_comment_set", { id, indices, comment }),
  userRun: (req) => invoke("dux_user_run", { ...req }),
  selectionLoad: (id, path) => invoke("dux_selection_load", { id, path }),
  searchStart: (query, onBatch) => {
    const channel = new Channel<SearchBatch>();
    channel.onmessage = onBatch;
    return invoke("dux_search_start", { query, onBatch: channel });
  },
  searchCancel: (id) => invoke("dux_search_cancel", { id }),
  indexStatus: () => invoke("dux_index_status"),
  indexRebuild: () => invoke("dux_index_rebuild"),
  dupesStart: (query, onBatch) => {
    const channel = new Channel<DupBatch>();
    channel.onmessage = onBatch;
    return invoke("dux_dupes_start", { query, onBatch: channel });
  },
  viewOpen: (id, index, encoding) => invoke("dux_view_open", { id, index, encoding: encoding ?? null }),
  viewOpenPath: (path, encoding) => invoke("dux_view_open_path", { path, encoding: encoding ?? null }),
  textRead: (id, index) => invoke("dux_text_read", { id, index }),
  textReadPath: (path) => invoke("dux_text_read_path", { path }),
  textSave: (path, text, mtimeMs, bom) => invoke("dux_text_save", { path, text, mtimeMs, bom }),
  viewLines: (id, first, count) => invoke("dux_view_lines", { id, first, count }),
  viewHex: (id, offset, len) => invoke("dux_view_hex", { id, offset, len }),
  viewSearch: (id, s) => invoke("dux_view_search", { id, ...s }),
  viewImage: (id, maxPx) => invoke("dux_view_image", { id, maxPx }),
  viewText: (id) => invoke("dux_view_text", { id }),
  viewMarkdown: (id) => invoke("dux_view_markdown", { id }),
  openUrl: (url) => invoke("dux_open_url", { url }),
  quickWindowOpen: (title) => invoke("dux_quick_window", { title }),
  viewClose: (id) => invoke("dux_view_close", { id }),
  onChanged: (handler) => {
    void listen<string[]>("dux://changed", (e) => handler(e.payload));
  },
  entryOpen: (id, index) => invoke("dux_entry_open", { id, index }),
  entryEdit: (id, index) => invoke("dux_entry_edit", { id, index }),
  attrsSet: (id, indices, change) => invoke("dux_attrs_set", { id, indices, change }),
  propsGet: (id, indices) => invoke("dux_props_get", { id, indices }),
  propsCount: (id, indices, onEvent) => {
    const channel = new Channel<PropsCountMsg>();
    channel.onmessage = onEvent;
    return invoke("dux_props_count", { id, indices, onEvent: channel });
  },
  propsCancel: (id) => invoke("dux_props_cancel", { id }),
  openWithList: (id, indices) => invoke("dux_open_with_list", { id, indices }),
  openWith: (id, indices, appId) => invoke("dux_open_with", { id, indices, appId }),
  linkCreate: (id, index, destId, name, symbolic) => invoke("dux_link_create", { id, index, destId, name, symbolic }),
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
  opsAnswer: (id, decision, applyToAll) => invoke("dux_ops_answer", { id, decision, applyToAll, newName: null }),
  opsUndo: (redo, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_ops_undo", { redo, onProgress: channel });
  },
  opsPending: () => invoke("dux_ops_pending"),
  opsResume: (journal, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_ops_resume", { journal, onProgress: channel });
  },
  opsDiscard: (journal) => invoke("dux_ops_discard", { journal }),
  archiveCreate: (r, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_archive_create", {
      id: r.id, indices: r.indices, destId: r.destId, name: r.name, format: r.format,
      password: r.password ?? null, level: r.level ?? null, volumeMib: r.volumeMib ?? null, onProgress: channel,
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
  archiveTest: (r, onProgress) => {
    const channel = new Channel<OpProgress>();
    channel.onmessage = onProgress;
    return invoke("dux_archive_test", { id: r.id, index: r.index, password: r.password ?? null, onProgress: channel });
  },
  roots: () => invoke("dux_roots"),
  treeChildren: (path, showHidden) => invoke("dux_tree_children", { path, showHidden }),
  decor: (path, git) => invoke("dux_decor", { path, git }),
  sshCatalog: () => invoke("dux_ssh_catalog"),
  sshSave: (conn) => invoke("dux_ssh_save", { conn }),
  sshDelete: (id) => invoke("dux_ssh_delete", { id }),
  sshImport: () => invoke("dux_ssh_import"),
  sshConnect: (id) => invoke("dux_ssh_connect", { id }),
  sshCancel: (id) => invoke("dux_ssh_cancel", { id }),
  ftpCatalog: () => invoke("dux_ftp_catalog"),
  ftpSave: (conn) => invoke("dux_ftp_save", { conn }),
  ftpDelete: (id) => invoke("dux_ftp_delete", { id }),
  ftpConnect: (id) => invoke("dux_ftp_connect", { id }),
  promptAnswer: (id, answer) => invoke("dux_prompt_answer", { id, answer }),
  onPrompt: async (handler) => (await import("@tauri-apps/api/event")).listen<PromptRequest>("dux://prompt", (e) => handler(e.payload)),
  remoteList: () => invoke("dux_remote_list"),
  remoteDisconnect: (authority) => invoke("dux_remote_disconnect", { authority }),
  remoteReconnect: (authority) => invoke("dux_remote_reconnect", { authority }),
  organizeRules: () => invoke("dux_organize_rules"),
  organizeSetRules: (rules) => invoke("dux_organize_set_rules", { rules: rules.map(({ problem: _p, ...r }) => r) }),
  organizeReset: () => invoke("dux_organize_reset"),
  organizePreview: (args) => invoke("dux_organize_preview", { args }),
  organizeApply: (id, args) => invoke("dux_organize_apply", { id, args }),
  organizeUndo: () => invoke("dux_organize_undo"),
  organizeCanUndo: () => invoke("dux_organize_can_undo"),
  usageScan: (path, onEvent) => {
    const channel = new Channel<UsageMsg>();
    channel.onmessage = onEvent;
    return invoke("dux_usage_scan", { path, onEvent: channel });
  },
  usageMap: (id, sub, width, height, depth) => invoke("dux_usage_map", { id, sub, width, height, depth }),
  usageCancel: (id, discard) => invoke("dux_usage_cancel", { id, discard }),
  recentRecord: (path) => invoke("dux_recent_record", { path }),
  recentDirs: (limit) => invoke("dux_recent_dirs", { limit }),
  shelfList: () => invoke("dux_shelf_list"),
  shelfAdd: (id, indices) => invoke("dux_shelf_add", { id, indices }),
  shelfRemove: (paths) => invoke("dux_shelf_remove", { paths }),
  tagsDefs: () => invoke("dux_tags_defs"),
  tagsSet: (id, indices, tag, on) => invoke("dux_tags_set", { id, indices, tag, on }),
  settingsLoad: () => invoke("dux_settings_load"),
  settingsNotes: () => invoke("dux_settings_notes"),
  settingsSave: (settings) => invoke("dux_settings_save", { settings }),
};

let backend: Backend = tauriBackend;

/** Fuera de Tauri (navegador en desarrollo o compilación `mock`) se usa un backend simulado. */
export async function initBackend(): Promise<void> {
  if (isTauri) return;
  if (import.meta.env.DEV || import.meta.env.MODE === "mock") {
    const shared = (window.opener as { __duxMock?: Backend } | null)?.__duxMock;
    backend = shared ?? (await import("./mock")).mockBackend;
    (window as { __duxMock?: Backend }).__duxMock = backend;
  }
}

export const api: Backend = {
  listOpen: (...a) => backend.listOpen(...a),
  listPage: (...a) => backend.listPage(...a),
  listClose: (...a) => backend.listClose(...a),
  dragStart: (...a) => backend.dragStart(...a),
  onDragEnd: (...a) => backend.onDragEnd(...a),
  dropSource: (...a) => backend.dropSource(...a),
  onFileDrop: (...a) => backend.onFileDrop(...a),
  listFind: (...a) => backend.listFind(...a),
  listFilter: (...a) => backend.listFilter(...a),
  listIndexOf: (...a) => backend.listIndexOf(...a),
  listSum: (...a) => backend.listSum(...a),
  listMatch: (...a) => backend.listMatch(...a),
  watchSet: (...a) => backend.watchSet(...a),
  clipboardCopy: (...a) => backend.clipboardCopy(...a),
  clipboardRead: () => backend.clipboardRead(),
  appQuit: () => backend.appQuit(),
  clipboardFiles: () => backend.clipboardFiles(),
  clipboardWrite: (...a) => backend.clipboardWrite(...a),
  selectionSave: (...a) => backend.selectionSave(...a),
  commentSet: (...a) => backend.commentSet(...a),
  userRun: (...a) => backend.userRun(...a),
  selectionLoad: (...a) => backend.selectionLoad(...a),
  searchStart: (...a) => backend.searchStart(...a),
  searchCancel: (...a) => backend.searchCancel(...a),
  indexStatus: (...a) => backend.indexStatus(...a),
  indexRebuild: (...a) => backend.indexRebuild(...a),
  dupesStart: (...a) => backend.dupesStart(...a),
  viewOpen: (...a) => backend.viewOpen(...a),
  viewOpenPath: (...a) => backend.viewOpenPath(...a),
  textRead: (...a) => backend.textRead(...a),
  textReadPath: (...a) => backend.textReadPath(...a),
  textSave: (...a) => backend.textSave(...a),
  viewLines: (...a) => backend.viewLines(...a),
  viewHex: (...a) => backend.viewHex(...a),
  viewSearch: (...a) => backend.viewSearch(...a),
  viewImage: (...a) => backend.viewImage(...a),
  viewText: (...a) => backend.viewText(...a),
  viewMarkdown: (...a) => backend.viewMarkdown(...a),
  openUrl: (...a) => backend.openUrl(...a),
  quickWindowOpen: (...a) => backend.quickWindowOpen(...a),
  viewClose: (...a) => backend.viewClose(...a),
  onChanged: (...a) => backend.onChanged(...a),
  entryOpen: (...a) => backend.entryOpen(...a),
  entryEdit: (...a) => backend.entryEdit(...a),
  attrsSet: (...a) => backend.attrsSet(...a),
  propsGet: (...a) => backend.propsGet(...a),
  propsCount: (...a) => backend.propsCount(...a),
  propsCancel: (...a) => backend.propsCancel(...a),
  openWithList: (...a) => backend.openWithList(...a),
  openWith: (...a) => backend.openWith(...a),
  linkCreate: (...a) => backend.linkCreate(...a),
  makeDir: (...a) => backend.makeDir(...a),
  rename: (...a) => backend.rename(...a),
  opsStart: (...a) => backend.opsStart(...a),
  opsControl: (...a) => backend.opsControl(...a),
  opsAnswer: (...a) => backend.opsAnswer(...a),
  opsUndo: (...a) => backend.opsUndo(...a),
  opsPending: () => backend.opsPending(),
  opsResume: (...a) => backend.opsResume(...a),
  opsDiscard: (...a) => backend.opsDiscard(...a),
  archiveCreate: (...a) => backend.archiveCreate(...a),
  archiveExtractAll: (...a) => backend.archiveExtractAll(...a),
  archiveTest: (...a) => backend.archiveTest(...a),
  roots: () => backend.roots(),
  treeChildren: (...a) => backend.treeChildren(...a),
  decor: (...a) => backend.decor(...a),
  sshCatalog: () => backend.sshCatalog(),
  sshSave: (...a) => backend.sshSave(...a),
  sshDelete: (...a) => backend.sshDelete(...a),
  sshImport: () => backend.sshImport(),
  sshConnect: (...a) => backend.sshConnect(...a),
  sshCancel: (...a) => backend.sshCancel(...a),
  ftpCatalog: () => backend.ftpCatalog(),
  ftpSave: (...a) => backend.ftpSave(...a),
  ftpDelete: (...a) => backend.ftpDelete(...a),
  ftpConnect: (...a) => backend.ftpConnect(...a),
  promptAnswer: (...a) => backend.promptAnswer(...a),
  onPrompt: (...a) => backend.onPrompt(...a),
  remoteList: () => backend.remoteList(),
  remoteDisconnect: (...a) => backend.remoteDisconnect(...a),
  remoteReconnect: (...a) => backend.remoteReconnect(...a),
  organizeRules: () => backend.organizeRules(),
  organizeSetRules: (...a) => backend.organizeSetRules(...a),
  organizeReset: () => backend.organizeReset(),
  organizePreview: (...a) => backend.organizePreview(...a),
  organizeApply: (...a) => backend.organizeApply(...a),
  organizeUndo: () => backend.organizeUndo(),
  organizeCanUndo: () => backend.organizeCanUndo(),
  usageScan: (...a) => backend.usageScan(...a),
  usageMap: (...a) => backend.usageMap(...a),
  usageCancel: (...a) => backend.usageCancel(...a),
  recentRecord: (...a) => backend.recentRecord(...a),
  recentDirs: (...a) => backend.recentDirs(...a),
  shelfList: () => backend.shelfList(),
  shelfAdd: (...a) => backend.shelfAdd(...a),
  shelfRemove: (...a) => backend.shelfRemove(...a),
  tagsDefs: () => backend.tagsDefs(),
  tagsSet: (...a) => backend.tagsSet(...a),
  settingsLoad: () => backend.settingsLoad(),
  settingsNotes: () => backend.settingsNotes(),
  settingsSave: (...a) => backend.settingsSave(...a),
};
