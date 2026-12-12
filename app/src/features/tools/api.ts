import { Channel, invoke } from "@tauri-apps/api/core";

import { isTauri, type OpProgress } from "../../ipc";
import { activeTab, getEntry } from "../../store/panels";

export type CaseMode = "unchanged" | "lower" | "upper" | "first_of_each_word" | "first_letter";

export interface RenameRules {
  name_template: string;
  ext_template: string;
  search: string;
  replace: string;
  regex: boolean;
  case_sensitive: boolean;
  counter_start: number;
  counter_step: number;
  counter_digits: number;
  case: CaseMode;
  /** Solo la primera aparición de lo buscado. */
  only_first: boolean;
  /** Buscar y reemplazar también en la extensión. */
  include_ext: boolean;
  /** Nombres editados a mano, en el orden de los elementos; vacío = sin editar. */
  manual_names: string[];
  /** `new Date().getTimezoneOffset()`: lo usa Rust para los marcadores de fecha. */
  tz_offset_min: number;
}

export type RenameStatus = "ok" | "unchanged" | "invalid" | "collision";

export interface RenameRow {
  from: string;
  to: string;
  status: RenameStatus;
  reason: string | null;
}

export interface RenamePreview {
  rows: RenameRow[];
  ok: number;
  blocked: number;
}

export interface ItemError {
  path: string;
  code: string;
}

export interface RenameApplied {
  renamed: number;
  skipped: number;
  error: ItemError | null;
  can_undo: boolean;
}

export interface RenameUndone {
  undone: number;
  error: ItemError | null;
  can_undo: boolean;
}

export interface Marks {
  left: number[];
  right: number[];
  equal: number;
  errors: number;
}

export type SyncMode = "left_to_right" | "right_to_left" | "both" | "mirror_to_right" | "mirror_to_left";
export type SyncAction = "copy_to_right" | "copy_to_left" | "delete_left" | "delete_right" | "skip" | "conflict";
export type SyncClass = "left_only" | "right_only" | "equal" | "left_newer" | "right_newer" | "different" | "type_mismatch";

export interface SyncOptions {
  recursive: boolean;
  by_content: boolean;
  ignore_hidden: boolean;
  mask: string;
  mode: SyncMode;
}

export interface SyncSide {
  kind: "file" | "dir" | "symlink" | "other";
  size: number;
  mtime: number | null;
}

export interface SyncItem {
  rel: string;
  class: SyncClass;
  action: SyncAction;
  left: SyncSide | null;
  right: SyncSide | null;
  content_skipped: boolean;
}

export interface Tally {
  files: number;
  dirs: number;
  bytes: number;
}

export type SyncTotals = Record<SyncAction, Tally>;

export interface SyncPlan {
  id: number;
  left_root: string;
  right_root: string;
  mode: SyncMode;
  items: SyncItem[];
  errors: ItemError[];
  totals: SyncTotals;
}

export type VerifyStatus = "ok" | "mismatch" | "missing" | "invalid_line" | "unsafe_path" | "unreadable";

export interface VerifyRow {
  line: number;
  name: string;
  status: VerifyStatus;
  code: string | null;
}

export interface DiffOptions {
  ignore_case: boolean;
  ignore_space: boolean;
}

export type DiffRowKind = "equal" | "delete" | "insert" | "change";

/** Fila lado a lado; los índices de línea empiezan en 0 y los tramos son caracteres `[inicio, fin)`. */
export interface DiffRow {
  kind: DiffRowKind;
  left: number | null;
  right: number | null;
  left_spans?: [number, number][];
  right_spans?: [number, number][];
}

export interface DiffSide {
  encoding: string;
  size: number;
  lines: string[];
  cut_lines: number;
}

export type DiffResult =
  | { mode: "text"; left: DiffSide; right: DiffSide; rows: DiffRow[]; hunks: number; added: number; removed: number; changed: number; identical: boolean; approximate: boolean }
  | { mode: "binary"; left_size: number; right_size: number; first_difference: number | null; differing_bytes: number };

export type ToolResult =
  | ({ kind: "plan" } & SyncPlan)
  | { kind: "sums"; path: string; count: number }
  | { kind: "verify"; items: VerifyRow[]; ok: number; failed: number }
  | { kind: "split"; parts: number; crc_file: string; size: number; crc32: string }
  | { kind: "join"; path: string; size: number; crc32: string; parts: number; verified: boolean }
  | { kind: "encode"; path: string; size: number }
  | { kind: "decode"; format: DecodedFormat; files: string[]; bytes: number }
  | ({ kind: "diff" } & DiffResult);

/** Formato al codificar un fichero como texto. */
export type Encoding = "mime" | "uue" | "xxe";
/** Formato que se reconoció al decodificar. */
export type DecodedFormat = "mime" | "base64" | "uue" | "xxe" | "bin_hex";

export interface ToolMsg {
  phase: "running" | "done" | "cancelled" | "error";
  files_done: number;
  files_total: number;
  bytes_done: number;
  bytes_total: number;
  error: string | null;
  result: ToolResult | null;
}

export interface AlgorithmInfo {
  id: string;
  name: string;
  extension: string;
  weak: boolean;
}

export interface ToolsBackend {
  renamePreview(id: number, indices: number[], rules: RenameRules): Promise<RenamePreview>;
  renameApply(id: number, indices: number[], rules: RenameRules): Promise<RenameApplied>;
  /** Como `renamePreview`/`renameApply`, con rutas sueltas (resultados de una búsqueda). */
  renamePreviewPaths(paths: string[], rules: RenameRules): Promise<RenamePreview>;
  renameApplyPaths(paths: string[], rules: RenameRules): Promise<RenameApplied>;
  renameUndo(): Promise<RenameUndone>;
  renameCanUndo(): Promise<boolean>;
  comparePanels(leftId: number, rightId: number): Promise<Marks>;
  syncCompare(leftId: number, rightId: number, options: SyncOptions, on: (m: ToolMsg) => void): Promise<number>;
  syncSetAction(plan: number, index: number, action: SyncAction): Promise<SyncTotals>;
  syncSetMode(plan: number, mode: SyncMode): Promise<SyncPlan>;
  syncDiscard(plan: number): Promise<void>;
  syncRun(plan: number, confirmDelete: boolean, on: (p: OpProgress) => void): Promise<number>;
  cancel(id: number): Promise<void>;
  algorithms(): Promise<AlgorithmInfo[]>;
  checksumCreate(id: number, indices: number[], algorithm: string, name: string, overwrite: boolean, on: (m: ToolMsg) => void): Promise<number>;
  checksumVerify(id: number, index: number, on: (m: ToolMsg) => void): Promise<number>;
  split(id: number, index: number, destId: number, partSize: number, overwrite: boolean, on: (m: ToolMsg) => void): Promise<number>;
  join(id: number, index: number, destId: number, overwrite: boolean, on: (m: ToolMsg) => void): Promise<number>;
  encode(id: number, index: number, destId: number, encoding: Encoding, overwrite: boolean, on: (m: ToolMsg) => void): Promise<number>;
  decode(id: number, index: number, destId: number, overwrite: boolean, on: (m: ToolMsg) => void): Promise<number>;
  diff(leftId: number, leftIndex: number, rightId: number, rightIndex: number, options: DiffOptions, on: (m: ToolMsg) => void): Promise<number>;
}

function channel<T>(handler: (message: T) => void): Channel<T> {
  const c = new Channel<T>();
  c.onmessage = handler;
  return c;
}

const tauriBackend: ToolsBackend = {
  renamePreview: (id, indices, rules) => invoke("dux_tools_rename_preview", { id, indices, rules }),
  renameApply: (id, indices, rules) => invoke("dux_tools_rename_apply", { id, indices, rules }),
  renamePreviewPaths: (paths, rules) => invoke("dux_tools_rename_preview_paths", { paths, rules }),
  renameApplyPaths: (paths, rules) => invoke("dux_tools_rename_apply_paths", { paths, rules }),
  renameUndo: () => invoke("dux_tools_rename_undo"),
  renameCanUndo: () => invoke("dux_tools_rename_can_undo"),
  comparePanels: (leftId, rightId) => invoke("dux_tools_compare_panels", { leftId, rightId }),
  syncCompare: (leftId, rightId, options, on) => invoke("dux_tools_sync_compare", { leftId, rightId, options, onProgress: channel(on) }),
  syncSetAction: (plan, index, action) => invoke("dux_tools_sync_set_action", { plan, index, action }),
  syncSetMode: (plan, mode) => invoke("dux_tools_sync_set_mode", { plan, mode }),
  syncDiscard: (plan) => invoke("dux_tools_sync_discard", { plan }),
  syncRun: (plan, confirmDelete, on) => invoke("dux_tools_sync_run", { plan, confirmDelete, onProgress: channel(on) }),
  cancel: (id) => invoke("dux_tools_cancel", { id }),
  algorithms: () => invoke("dux_tools_algorithms"),
  checksumCreate: (id, indices, algorithm, name, overwrite, on) =>
    invoke("dux_tools_checksum_create", { id, indices, algorithm, name, overwrite, onProgress: channel(on) }),
  checksumVerify: (id, index, on) => invoke("dux_tools_checksum_verify", { id, index, onProgress: channel(on) }),
  split: (id, index, destId, partSize, overwrite, on) =>
    invoke("dux_tools_split", { id, index, destId, partSize, overwrite, onProgress: channel(on) }),
  join: (id, index, destId, overwrite, on) => invoke("dux_tools_join", { id, index, destId, overwrite, onProgress: channel(on) }),
  encode: (id, index, destId, encoding, overwrite, on) => invoke("dux_tools_encode", { id, index, destId, encoding, overwrite, onProgress: channel(on) }),
  decode: (id, index, destId, overwrite, on) => invoke("dux_tools_decode", { id, index, destId, overwrite, onProgress: channel(on) }),
  diff: (leftId, leftIndex, rightId, rightIndex, options, on) => invoke("dux_tools_diff", { leftId, leftIndex, rightId, rightIndex, options, onProgress: channel(on) }),
};

// ---------------------------------------------------------------- rama simulada (sin Tauri)

const nameOf = (id: number, index: number): string => {
  const e = getEntry(id, index);
  return e ? (e.ext ? `${e.name}.${e.ext}` : e.name) : `fichero-${index}.txt`;
};

function mockPreview(id: number, indices: number[], rules: RenameRules): RenamePreview {
  return mockPreviewNames(indices.map((index) => nameOf(id, index)), rules);
}

function mockPreviewNames(names: string[], rules: RenameRules): RenamePreview {
  let pattern: RegExp | null = null;
  if (rules.search && rules.regex) {
    try {
      pattern = new RegExp(rules.search, rules.case_sensitive ? "g" : "gi");
    } catch {
      throw "invalid_regex";
    }
  }
  if (/\[[^\]]*$/.test(rules.name_template)) throw "invalid_template";
  const rows: RenameRow[] = names.map((from, i) => {
    const manual = rules.manual_names[i]?.trim();
    if (manual) return { from, to: manual, status: manual === from ? "unchanged" : /[/\\]/.test(manual) ? "invalid" : "ok", reason: /[/\\]/.test(manual) ? "separator" : null };
    const dot = from.lastIndexOf(".");
    const [n, e] = dot > 0 ? [from.slice(0, dot), from.slice(dot + 1)] : [from, ""];
    const counter = String(rules.counter_start + i * rules.counter_step).padStart(rules.counter_digits, "0");
    const fill = (t: string) => t.replaceAll("[N]", n).replaceAll("[E]", e).replaceAll("[C]", counter).replaceAll("[Y]", "2026");
    const ext = fill(rules.ext_template);
    let to = fill(rules.name_template) + (ext ? `.${ext}` : "");
    const fillCase = (s: string) => s.replace(/\[U\](.*)$/, (_, r: string) => r.toUpperCase()).replace(/\[L\](.*)$/, (_, r: string) => r.toLowerCase()).replace(/\[[Fn]\]/g, "");
    to = fillCase(to);
    if (pattern) to = rules.only_first ? to.replace(new RegExp(pattern.source, pattern.flags.replace("g", "")), rules.replace) : to.replace(pattern, rules.replace);
    else if (rules.search) to = rules.only_first ? to.replace(rules.search, rules.replace) : to.split(rules.search).join(rules.replace);
    if (rules.case === "lower") to = to.toLowerCase();
    if (rules.case === "upper") to = to.toUpperCase();
    const invalid = !to || /[/\\]/.test(to);
    return { from, to, status: invalid ? "invalid" : to === from ? "unchanged" : "ok", reason: invalid ? (to ? "separator" : "empty") : null };
  });
  const seen = new Map<string, number>();
  for (const r of rows) seen.set(r.to, (seen.get(r.to) ?? 0) + 1);
  for (const r of rows) if (r.status !== "invalid" && (seen.get(r.to) ?? 0) > 1) Object.assign(r, { status: "collision", reason: "batch" });
  return { rows, ok: rows.filter((r) => r.status === "ok").length, blocked: rows.filter((r) => r.status === "invalid" || r.status === "collision").length };
}

const ZERO: Tally = { files: 0, dirs: 0, bytes: 0 };

function totalsOf(items: SyncItem[]): SyncTotals {
  const totals: SyncTotals = {
    copy_to_right: { ...ZERO }, copy_to_left: { ...ZERO }, delete_left: { ...ZERO }, delete_right: { ...ZERO }, skip: { ...ZERO }, conflict: { ...ZERO },
  };
  for (const item of items) {
    const fromLeft = item.action === "copy_to_right" || item.action === "delete_left";
    const side = (fromLeft ? item.left : item.right) ?? item.left ?? item.right;
    const tally = totals[item.action];
    if (side?.kind === "dir") tally.dirs++;
    else tally.files++;
    if (item.action !== "skip" && item.action !== "conflict") tally.bytes += side?.size ?? 0;
  }
  return totals;
}

function defaultAction(c: SyncClass, mode: SyncMode): SyncAction {
  const toRight = mode === "left_to_right" || mode === "mirror_to_right" || mode === "both";
  const toLeft = mode === "right_to_left" || mode === "mirror_to_left" || mode === "both";
  if (c === "equal") return "skip";
  if (c === "type_mismatch") return "conflict";
  if (mode === "mirror_to_right") return c === "right_only" ? "delete_right" : "copy_to_right";
  if (mode === "mirror_to_left") return c === "left_only" ? "delete_left" : "copy_to_left";
  if (c === "different") return "conflict";
  if ((c === "left_only" || c === "left_newer") && toRight) return "copy_to_right";
  if ((c === "right_only" || c === "right_newer") && toLeft) return "copy_to_left";
  return "skip";
}

const mockPlans = new Map<number, SyncPlan>();
let mockId = 1;
const mockTimers = new Map<number, ReturnType<typeof setInterval>>();

function mockPlan(options: SyncOptions): SyncPlan {
  const classes: SyncClass[] = ["left_only", "right_only", "equal", "left_newer", "right_newer", "different", "equal", "type_mismatch"];
  const now = Date.now();
  const items: SyncItem[] = Array.from({ length: 400 }, (_, i) => {
    const c = classes[i % classes.length];
    const side = (delta: number): SyncSide => ({ kind: "file", size: 1024 * (1 + ((i * 37) % 900)), mtime: now - (i + delta) * 3_600_000 });
    const rel = `${options.recursive ? `carpeta-${String(Math.floor(i / 25)).padStart(2, "0")}/` : ""}documento-${String(i).padStart(3, "0")}.txt`;
    return {
      rel, class: c, action: defaultAction(c, options.mode), content_skipped: options.by_content && i % 90 === 2,
      left: c === "right_only" ? null : side(c === "left_newer" ? 0 : 5),
      right: c === "left_only" ? null : c === "type_mismatch" ? { kind: "dir", size: 0, mtime: null } : side(c === "right_newer" ? 0 : 5),
    };
  });
  const id = mockId++;
  const plan: SyncPlan = { id, left_root: activeTab("left").listing?.path ?? "/home/demo/izquierda", right_root: activeTab("right").listing?.path ?? "/home/demo/derecha", mode: options.mode, items, errors: [], totals: totalsOf(items) };
  mockPlans.set(id, plan);
  return plan;
}

function mockBinaryDiff(): ToolResult {
  return { kind: "diff", mode: "binary", left_size: 4096, right_size: 4100, first_difference: 1234, differing_bytes: 17 };
}

/** Dos versiones de un fichero de configuración con cambios, altas y bajas repartidas. */
function mockDiff(options: DiffOptions): DiffResult {
  const left: string[] = [];
  const right: string[] = [];
  const rows: DiffRow[] = [];
  let hunks = 0, added = 0, removed = 0, changed = 0;
  for (let i = 0; i < 400; i++) {
    const base = `linea ${i}: valor = ${i * 3};`;
    const l = left.length, r = right.length;
    if (i % 53 === 7) {
      left.push(base);
      const other = options.ignore_case ? base : `Linea ${i}: valor = ${i * 3 + 1};`;
      right.push(other);
      if (other === base) { rows.push({ kind: "equal", left: l, right: r }); continue; }
      hunks++; changed++;
      rows.push({ kind: "change", left: l, right: r, left_spans: [[0, 1], [base.length - 2, base.length - 1]], right_spans: [[0, 1], [other.length - 2, other.length - 1]] });
    } else if (i % 71 === 20) {
      left.push(base);
      hunks++; removed++;
      rows.push({ kind: "delete", left: l, right: null });
    } else if (i % 89 === 40) {
      right.push(`nueva ${i}\tcon tabulador`);
      hunks++; added++;
      rows.push({ kind: "insert", left: null, right: r });
    } else {
      left.push(base);
      right.push(base);
      rows.push({ kind: "equal", left: l, right: r });
    }
  }
  return { mode: "text", left: { encoding: "utf-8", size: 9_000, lines: left, cut_lines: 0 }, right: { encoding: "windows-1252", size: 9_100, lines: right, cut_lines: 0 }, rows, hunks, added, removed, changed, identical: false, approximate: false };
}

/** Simula un trabajo con progreso: diez pasos y un mensaje final con `result`. */
function mockJob(on: (m: ToolMsg) => void, result: () => ToolResult, bytes = 50_000_000): number {
  const id = mockId++;
  let step = 0;
  const msg = (phase: ToolMsg["phase"]): ToolMsg => ({ phase, files_done: step, files_total: 10, bytes_done: (bytes / 10) * step, bytes_total: bytes, error: null, result: null });
  const timer = setInterval(() => {
    step++;
    if (step < 10) return on(msg("running"));
    clearInterval(timer);
    mockTimers.delete(id);
    on({ ...msg("done"), result: result() });
  }, 120);
  mockTimers.set(id, timer);
  mockCancel.set(id, () => on(msg("cancelled")));
  return id;
}

const mockCancel = new Map<number, () => void>();
const baseOf = (path: string) => path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
let mockUndo = false;

const mockBackend: ToolsBackend = {
  renamePreview: async (id, indices, rules) => mockPreview(id, indices, rules),
  renameApply: async (id, indices, rules) => {
    const preview = mockPreview(id, indices, rules);
    if (preview.blocked) throw "rename_blocked";
    mockUndo = preview.ok > 0;
    return { renamed: preview.ok, skipped: preview.rows.length - preview.ok, error: null, can_undo: mockUndo };
  },
  renamePreviewPaths: async (paths, rules) => mockPreviewNames(paths.map(baseOf), rules),
  renameApplyPaths: async (paths, rules) => {
    const preview = mockPreviewNames(paths.map(baseOf), rules);
    if (preview.blocked) throw "rename_blocked";
    mockUndo = preview.ok > 0;
    return { renamed: preview.ok, skipped: preview.rows.length - preview.ok, error: null, can_undo: mockUndo };
  },
  renameUndo: async () => {
    if (!mockUndo) throw "nothing_to_undo";
    mockUndo = false;
    return { undone: 1, error: null, can_undo: false };
  },
  renameCanUndo: async () => mockUndo,
  comparePanels: async () => ({ left: [1, 2, 4], right: [0, 3], equal: 5, errors: 0 }),
  syncCompare: async (_l, _r, options, on) => mockJob(on, () => ({ kind: "plan", ...mockPlan(options) }), 0),
  syncSetAction: async (plan, index, action) => {
    const p = mockPlans.get(plan);
    if (!p) throw "plan_gone";
    p.items[index] = { ...p.items[index], action };
    p.totals = totalsOf(p.items);
    return p.totals;
  },
  syncSetMode: async (plan, mode) => {
    const p = mockPlans.get(plan);
    if (!p) throw "plan_gone";
    p.mode = mode;
    p.items = p.items.map((i) => ({ ...i, action: defaultAction(i.class, mode) }));
    p.totals = totalsOf(p.items);
    return { ...p };
  },
  syncDiscard: async (plan) => void mockPlans.delete(plan),
  syncRun: async (plan, confirmDelete, on) => {
    const p = mockPlans.get(plan);
    if (!p) throw "plan_gone";
    const t = p.totals;
    if (!confirmDelete && t.delete_left.files + t.delete_right.files + t.delete_left.dirs + t.delete_right.dirs > 0) throw "delete_not_confirmed";
    mockPlans.delete(plan);
    const bytes = t.copy_to_left.bytes + t.copy_to_right.bytes;
    const files = p.items.filter((i) => i.action !== "skip" && i.action !== "conflict").length;
    const id = mockId++;
    let step = 0;
    const msg = (phase: OpProgress["phase"]): OpProgress => ({
      phase, files_total: files, files_done: Math.round((files * step) / 12), bytes_total: bytes, bytes_done: Math.round((bytes * step) / 12),
      current: p.items[Math.min(p.items.length - 1, step * 20)].rel, skipped: p.items.length - files, errors: [], errors_total: 0,
    });
    const timer = setInterval(() => {
      step++;
      if (step < 12) return on(msg("running"));
      clearInterval(timer);
      mockTimers.delete(id);
      on(msg("done"));
    }, 150);
    mockTimers.set(id, timer);
    mockCancel.set(id, () => on(msg("cancelled")));
    return id;
  },
  cancel: async (id) => {
    const timer = mockTimers.get(id);
    if (timer == null) return;
    clearInterval(timer);
    mockTimers.delete(id);
    mockCancel.get(id)?.();
    mockCancel.delete(id);
  },
  algorithms: async () => [
    { id: "crc32", name: "CRC32", extension: "sfv", weak: true },
    { id: "md5", name: "MD5", extension: "md5", weak: true },
    { id: "sha1", name: "SHA-1", extension: "sha1", weak: true },
    { id: "sha256", name: "SHA-256", extension: "sha256", weak: false },
    { id: "sha512", name: "SHA-512", extension: "sha512", weak: false },
    { id: "sha3_256", name: "SHA3-256", extension: "sha3", weak: false },
    { id: "blake3", name: "BLAKE3", extension: "b3", weak: false },
  ],
  checksumCreate: async (_id, indices, _algorithm, name, _overwrite, on) => mockJob(on, () => ({ kind: "sums", path: `/home/demo/${name}`, count: indices.length })),
  checksumVerify: async (_id, _index, on) =>
    mockJob(on, () => {
      const statuses: VerifyStatus[] = ["ok", "ok", "ok", "mismatch", "ok", "missing", "ok", "invalid_line", "unsafe_path", "unreadable"];
      const items: VerifyRow[] = Array.from({ length: 120 }, (_, i) => {
        const status = i < 110 ? "ok" : statuses[i - 110];
        return { line: i + 1, name: status === "unsafe_path" ? "../../etc/passwd" : `carpeta/fichero-${i}.bin`, status, code: status === "unreadable" ? "permission_denied" : null };
      });
      const ok = items.filter((i) => i.status === "ok").length;
      return { kind: "verify", items, ok, failed: items.length - ok };
    }),
  split: async (_id, _index, _dest, partSize, _overwrite, on) =>
    mockJob(on, () => ({ kind: "split", parts: Math.max(1, Math.ceil(50_000_000 / partSize)), crc_file: "/home/demo/derecha/datos.crc", size: 50_000_000, crc32: "1A2B3C4D" })),
  join: async (_id, _index, _dest, _overwrite, on) =>
    mockJob(on, () => ({ kind: "join", path: "/home/demo/derecha/datos.bin", size: 50_000_000, crc32: "1A2B3C4D", parts: 5, verified: true })),
  encode: async (_id, _index, _dest, encoding, _overwrite, on) =>
    mockJob(on, () => ({ kind: "encode", path: `/home/demo/derecha/datos.bin.${encoding === "mime" ? "b64" : encoding}`, size: 4_000_000 }), 3_000_000),
  decode: async (_id, _index, _dest, _overwrite, on) =>
    mockJob(on, () => ({ kind: "decode", format: "mime", files: ["/home/demo/derecha/informe.pdf", "/home/demo/derecha/foto.jpg"], bytes: 2_900_000 }), 4_000_000),
  diff: async (_l, leftIndex, _r, _ri, options, on) => mockJob(on, () => (leftIndex % 2 === 1 ? mockBinaryDiff() : { kind: "diff", ...mockDiff(options) }), 2_000_000),
};

export const toolsApi: ToolsBackend = isTauri ? tauriBackend : mockBackend;
