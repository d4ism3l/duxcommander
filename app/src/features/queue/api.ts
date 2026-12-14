import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { isTauri, type ConflictAsk, type ConflictDecision, type ConflictPolicy } from "../../ipc";

export type BatchKind = "copy" | "move";
export type ItemState = "wait" | "run" | "done" | "skipped" | "error" | "cancelled" | "removed";
export type BatchState = "planning" | "wait" | "run" | "done" | "cancelled";
export type JobState = "queued" | "running" | "done" | "cancelled";
export type QueueEdit = "remove" | "top" | "up" | "down" | "bottom" | "before";
export type MediaKind = "nvme" | "ssd" | "hdd" | "usb" | "network" | "memory" | "unknown";
export const MEDIA_KINDS: MediaKind[] = ["nvme", "ssd", "hdd", "usb", "network", "memory", "unknown"];

export interface MediaInfo {
  kind: MediaKind;
  disk: string;
  fs: string;
  mount: string;
}

export interface Recommendation {
  same_device: number;
  small_workers: number;
}

export interface QueueLimits extends Recommendation {
  parallel_devices: number;
}

/** Resultado del botón «Medir». */
export interface MediaMeasure {
  media: MediaInfo;
  small: { threads: number; files_per_s: number }[];
  small_workers: number;
  big_mb_s: number;
  parallel_mb_s: number;
  same_device: number;
  seconds: number;
}

export interface MediaReport {
  machine: { cpus: number; memory: number | null; parallel_devices: number };
  paths: MediaInfo[];
  table: { kind: MediaKind; recommended: Recommendation }[];
  limits: QueueLimits | null;
}
export type JobAction = "pause" | "resume" | "cancel" | "start_now" | "skip_batch";

export interface QueueItem {
  index: number;
  name: string;
  path: string;
  files: number;
  bytes: number;
  done: number;
  state: ItemState;
  code: string | null;
  seq: number;
}

export interface QueueBatch {
  id: number;
  kind: BatchKind;
  source_dir: string;
  dest_dir: string;
  conflict: ConflictPolicy;
  state: BatchState;
  items_total: number;
  items_done: number;
  bytes_total: number;
  bytes_done: number;
  errors: { path: string; code: string }[];
  errors_total: number;
  skipped: number;
  warning: string | null;
}

export interface QueueJob {
  id: number;
  label: string;
  dest: string;
  device: string;
  /** Ausente en los historiales anteriores a la detección del medio. */
  media?: MediaKind;
  state: JobState;
  paused: boolean;
  bytes_total: number;
  bytes_done: number;
  files_total: number;
  files_done: number;
  items_total: number;
  items_done: number;
  errors_total: number;
  skipped: number;
  current: string;
  current_done: number;
  current_total: number;
  free: number | null;
  ask: ConflictAsk | null;
  started_ms: number;
  finished_ms: number | null;
  batches: QueueBatch[];
}

export interface JobFull {
  job: QueueJob;
  items: { batch: number; items: QueueItem[]; pending: number[] }[];
}

export interface HistorySummary {
  id: number;
  job: QueueJob;
  /** Elementos que fallaron o se cancelaron y se pueden reintentar. */
  failed: number;
}

export interface HistoryEntry {
  id: number;
  job: QueueJob;
  items: { batch: number; items: QueueItem[]; pending: number[] }[];
  /** Solo se guardó lo que no se copió (trabajo muy largo de una sesión anterior). */
  truncated: boolean;
}

export type QueueEvent =
  | { kind: "job"; job: QueueJob }
  | { kind: "items"; job: number; batch: number; items: QueueItem[] }
  | { kind: "order"; job: number; batch: number; pending: number[] }
  | { kind: "removed"; job: number }
  | { kind: "history"; entry: HistorySummary };

export interface QueueProbe {
  /** Motivo para hacerlo como trabajo normal (`queue_unsupported`, `same_device`). */
  direct: string | null;
  job: number | null;
  label: string;
  batches: number;
  media: MediaKind;
}

export interface QueueAdded {
  job: number;
  batch: number;
  appended: boolean;
}

export type ImportCheck = "ok" | "changed" | "missing" | "rejected" | "into_itself";

export interface ImportPreview {
  token: number;
  path: string;
  jobs: {
    dest: string;
    free: number | null;
    needed: number;
    no_space: boolean;
    batches: { kind: BatchKind; dest_dir: string; conflict: ConflictPolicy; dest_error: string | null; items: { path: string; bytes: number; check: ImportCheck }[] }[];
  }[];
  ok: number;
  changed: number;
  bad: number;
  bytes: number;
}

export interface QueueTarget {
  kind: BatchKind;
  id: number;
  destId?: number;
  destPath?: string;
}

export interface QueueBackend {
  probe(t: QueueTarget): Promise<QueueProbe>;
  add(t: QueueTarget, indices: number[], conflict: ConflictPolicy): Promise<QueueAdded>;
  list(): Promise<JobFull[]>;
  control(job: number, action: JobAction): Promise<void>;
  answer(job: number, decision: ConflictDecision, applyToAll: boolean): Promise<void>;
  batch(job: number, batch: number, action: QueueEdit): Promise<void>;
  items(job: number, batch: number, indices: number[], action: QueueEdit, before?: number): Promise<void>;
  history(): Promise<HistorySummary[]>;
  historyEntry(id: number): Promise<HistoryEntry>;
  historyRemove(id: number | null): Promise<void>;
  retry(id: number): Promise<number>;
  exportTo(job: number | null, path: string, overwrite: boolean): Promise<number>;
  importFrom(path: string): Promise<ImportPreview>;
  importCommit(token: number, withWarnings: boolean): Promise<number>;
  importDiscard(token: number): Promise<void>;
  recovered(): Promise<ImportPreview | null>;
  mediaReport(paths: string[]): Promise<MediaReport>;
  measure(path: string): Promise<MediaMeasure>;
  onEvent(handler: (e: QueueEvent) => void): Promise<() => void>;
}

const target = (t: QueueTarget) => ({ kind: t.kind, id: t.id, destId: t.destId ?? null, destPath: t.destPath ?? null });

const tauriBackend: QueueBackend = {
  probe: (t) => invoke("dux_queue_probe", target(t)),
  add: (t, indices, conflict) => invoke("dux_queue_add", { ...target(t), indices, conflict }),
  list: () => invoke("dux_queue_list"),
  control: (job, action) => invoke("dux_queue_control", { job, action }),
  answer: (job, decision, applyToAll) => invoke("dux_queue_answer", { job, decision, applyToAll }),
  batch: (job, batch, action) => invoke("dux_queue_batch", { job, batch, action }),
  items: (job, batch, indices, action, before) => invoke("dux_queue_items", { job, batch, indices, action, before: before ?? null }),
  history: () => invoke("dux_queue_history"),
  historyEntry: (id) => invoke("dux_queue_history_entry", { id }),
  historyRemove: (id) => invoke("dux_queue_history_remove", { id }),
  retry: (id) => invoke("dux_queue_retry", { id }),
  exportTo: (job, path, overwrite) => invoke("dux_queue_export", { job, path, overwrite }),
  importFrom: (path) => invoke("dux_queue_import", { path }),
  importCommit: (token, withWarnings) => invoke("dux_queue_import_commit", { token, withWarnings }),
  importDiscard: (token) => invoke("dux_queue_import_discard", { token }),
  recovered: () => invoke("dux_queue_recovered"),
  mediaReport: (paths) => invoke("dux_media_report", { paths }),
  measure: (path) => invoke("dux_media_measure", { path }),
  onEvent: (handler) => listen<QueueEvent>("dux://queue", (e) => handler(e.payload)),
};

interface MockJob {
  job: QueueJob;
  items: Map<number, QueueItem[]>;
  pending: Map<number, number[]>;
  timer: ReturnType<typeof setInterval> | null;
  seq: number;
}

const mockJobs = new Map<number, MockJob>();
const mockHistory: { summary: HistorySummary; entry: HistoryEntry }[] = [];
let mockHistoryNext = 0;

function mockArchive(m: MockJob): void {
  const id = ++mockHistoryNext;
  const job = structuredClone({ ...m.job, current: "", free: null });
  const items = m.job.batches.map((b) => ({ batch: b.id, items: structuredClone(m.items.get(b.id) ?? []), pending: [] }));
  const failed = items.reduce((s, b) => s + b.items.filter((i) => i.state === "error" || i.state === "cancelled").length, 0);
  const summary = { id, job, failed };
  mockHistory.unshift({ summary, entry: { id, job, items, truncated: false } });
  mockHistory.splice(50);
  mockJobs.delete(m.job.id);
  mockEmit({ kind: "history", entry: structuredClone(summary) });
  mockEmit({ kind: "removed", job: m.job.id });
}
const listeners = new Set<(e: QueueEvent) => void>();
let mockNext = 100;

function mockEmit(e: QueueEvent): void {
  for (const l of listeners) l(e);
}

function mockDest(t: QueueTarget): string {
  return t.destPath || (t.destId != null ? "/media/dux/USB" : "/media/dux/USB");
}

/** Clave de dispositivo del simulador: los dos primeros niveles de la ruta. */
function mockKey(path: string): string {
  return path.split("/").slice(0, 4).join("/");
}

function summarize(m: MockJob): void {
  const j = m.job;
  for (const b of j.batches) {
    const items = (m.items.get(b.id) ?? []).filter((i) => i.state !== "removed");
    b.items_total = items.length;
    b.items_done = items.filter((i) => i.state !== "wait" && i.state !== "run").length;
    b.bytes_total = items.reduce((s, i) => s + i.bytes, 0);
    b.bytes_done = items.reduce((s, i) => s + Math.min(i.done, i.bytes), 0);
    b.errors_total = items.filter((i) => i.state === "error").length;
  }
  const sum = (f: (b: QueueBatch) => number) => j.batches.reduce((s, b) => s + f(b), 0);
  j.items_total = sum((b) => b.items_total);
  j.items_done = sum((b) => b.items_done);
  j.bytes_total = sum((b) => b.bytes_total);
  j.bytes_done = sum((b) => b.bytes_done);
  j.files_total = j.items_total;
  j.files_done = j.items_done;
  j.errors_total = sum((b) => b.errors_total);
}

function mockTick(m: MockJob): void {
  const j = m.job;
  if (j.paused || j.state !== "running") return;
  const batch = j.batches.find((b) => b.state === "run") ?? j.batches.find((b) => b.state === "wait");
  if (!batch) {
    j.state = "done";
    j.finished_ms = Date.now();
    j.current = "";
    if (m.timer) clearInterval(m.timer);
    m.timer = null;
    summarize(m);
    mockEmit({ kind: "job", job: structuredClone(j) });
    mockArchive(m);
    return;
  }
  batch.state = "run";
  const items = m.items.get(batch.id) ?? [];
  let item = items.find((i) => i.state === "run");
  if (!item) {
    const order = m.pending.get(batch.id) ?? [];
    const next = order.shift();
    mockEmit({ kind: "order", job: j.id, batch: batch.id, pending: [...order] });
    if (next == null) {
      batch.state = "done";
      summarize(m);
      mockEmit({ kind: "job", job: structuredClone(j) });
      return;
    }
    item = items[next];
    item.state = "run";
    item.seq = ++m.seq;
  }
  item.done = Math.min(item.bytes, item.done + Math.max(item.bytes / 12, 1));
  j.current = item.path;
  j.current_done = item.done;
  j.current_total = item.bytes;
  if (item.done >= item.bytes) {
    const failed = item.name.startsWith("notas");
    item.state = failed ? "error" : "done";
    item.code = failed ? "permission_denied" : null;
  }
  summarize(m);
  mockEmit({ kind: "items", job: j.id, batch: batch.id, items: [structuredClone(item)] });
  mockEmit({ kind: "job", job: structuredClone(j) });
}

async function mockEntries(t: QueueTarget, indices: number[]) {
  const { mockBackend } = await import("../../mock");
  const entries = await mockBackend.listPage(t.id, 0, 100_000);
  return indices.map((i) => entries[i]).filter(Boolean);
}

/** Medio simulado: `/media` y `/run/media` son USB, `/mnt/nas` red, `/mnt` disco duro y el resto NVMe. */
export function mockMedia(path: string): MediaInfo {
  const kind: MediaKind = /^\/(run\/)?media\//.test(path) ? "usb" : path.startsWith("/mnt/nas") ? "network" : path.startsWith("/mnt") ? "hdd" : path.startsWith("/tmp") ? "memory" : "nvme";
  const disk = { usb: "sdb", network: "nas.local", hdd: "sda", memory: "", nvme: "nvme0n1", ssd: "", unknown: "" }[kind];
  return { kind, disk, fs: kind === "network" ? "nfs4" : kind === "usb" ? "vfat" : kind === "memory" ? "tmpfs" : "ext4", mount: path.split("/").slice(0, 3).join("/") || "/" };
}

const MOCK_BASE: Record<MediaKind, Recommendation> = {
  nvme: { same_device: 2, small_workers: 32 }, memory: { same_device: 2, small_workers: 8 }, ssd: { same_device: 2, small_workers: 8 },
  hdd: { same_device: 1, small_workers: 2 }, usb: { same_device: 1, small_workers: 3 }, network: { same_device: 1, small_workers: 16 }, unknown: { same_device: 1, small_workers: 4 },
};

const mockBackend: QueueBackend = {
  async probe(t) {
    const key = mockKey(mockDest(t));
    const live = [...mockJobs.values()].find((m) => mockKey(m.job.dest) === key && (m.job.state === "queued" || m.job.state === "running"));
    return {
      direct: null, job: live?.job.id ?? null, label: live?.job.label ?? mockDest(t).split("/").pop() ?? "", batches: live?.job.batches.length ?? 0,
      media: live?.job.media ?? mockMedia(mockDest(t)).kind,
    };
  },
  async add(t, indices, conflict) {
    const entries = await mockEntries(t, indices);
    if (!entries.length) throw "nothing_selected";
    const dest = mockDest(t);
    const key = mockKey(dest);
    let m = [...mockJobs.values()].find((x) => mockKey(x.job.dest) === key && (x.job.state === "queued" || x.job.state === "running"));
    const appended = !!m;
    if (!m) {
      const id = ++mockNext;
      m = {
        job: {
          id, label: dest.split("/").pop() || dest, dest, device: `${key} · ext4`, media: mockMedia(dest).kind, state: "running", paused: false,
          bytes_total: 0, bytes_done: 0, files_total: 0, files_done: 0, items_total: 0, items_done: 0, errors_total: 0, skipped: 0,
          current: "", current_done: 0, current_total: 0, free: 812e9, ask: null, started_ms: Date.now(), finished_ms: null, batches: [],
        },
        items: new Map(), pending: new Map(), timer: null, seq: 0,
      };
      mockJobs.set(id, m);
    }
    const batchId = ++mockNext;
    const items: QueueItem[] = entries.map((e, index) => {
      const name = e.ext ? `${e.name}.${e.ext}` : e.name;
      return { index, name, path: `/home/dux/${name}`, files: e.dir ? 24 : 1, bytes: e.dir ? 40_000_000 : Math.max(e.size, 1), done: 0, state: "wait", code: null, seq: 0 };
    });
    m.items.set(batchId, items);
    m.pending.set(batchId, items.map((i) => i.index));
    m.job.batches.push({
      id: batchId, kind: t.kind, source_dir: "/home/dux", dest_dir: dest, conflict, state: "wait",
      items_total: 0, items_done: 0, bytes_total: 0, bytes_done: 0, errors: [], errors_total: 0, skipped: 0, warning: null,
    });
    m.job.state = "running";
    m.job.finished_ms = null;
    summarize(m);
    mockEmit({ kind: "items", job: m.job.id, batch: batchId, items: structuredClone(items) });
    mockEmit({ kind: "order", job: m.job.id, batch: batchId, pending: items.map((i) => i.index) });
    mockEmit({ kind: "job", job: structuredClone(m.job) });
    const job = m;
    if (!job.timer) job.timer = setInterval(() => mockTick(job), 120);
    return { job: m.job.id, batch: batchId, appended };
  },
  async list() {
    return [...mockJobs.values()].map((m) => ({
      job: structuredClone(m.job),
      items: m.job.batches.map((b) => ({ batch: b.id, items: structuredClone(m.items.get(b.id) ?? []), pending: [...(m.pending.get(b.id) ?? [])] })),
    }));
  },
  async control(id, action) {
    const m = mockJobs.get(id);
    if (!m) throw "job_gone";
    if (action === "pause" || action === "resume") m.job.paused = action === "pause";
    if (action === "cancel") {
      m.job.state = "cancelled";
      m.job.finished_ms = Date.now();
      if (m.timer) clearInterval(m.timer);
      m.timer = null;
      for (const b of m.job.batches) {
        if (b.state !== "done") b.state = "cancelled";
        for (const i of m.items.get(b.id) ?? []) if (i.state === "wait" || i.state === "run") i.state = "cancelled";
      }
      summarize(m);
    }
    mockEmit({ kind: "job", job: structuredClone(m.job) });
    if (action === "cancel") mockArchive(m);
  },
  async answer() {},
  async batch(id, batchId, action) {
    const m = mockJobs.get(id);
    if (!m) throw "job_gone";
    if (action === "remove") m.job.batches = m.job.batches.filter((b) => b.id !== batchId || b.state !== "wait");
    summarize(m);
    mockEmit({ kind: "job", job: structuredClone(m.job) });
  },
  async items(id, batchId, indices, action, before) {
    const m = mockJobs.get(id);
    const order = m?.pending.get(batchId);
    if (!m || !order) throw "job_gone";
    const next = reorderLocal(order, indices, action, before);
    m.pending.set(batchId, next);
    if (action === "remove") {
      const items = m.items.get(batchId) ?? [];
      for (const i of indices) if (items[i]?.state === "wait") items[i].state = "removed";
      mockEmit({ kind: "items", job: id, batch: batchId, items: indices.map((i) => structuredClone(items[i])).filter(Boolean) });
      summarize(m);
      mockEmit({ kind: "job", job: structuredClone(m.job) });
    }
    mockEmit({ kind: "order", job: id, batch: batchId, pending: [...next] });
  },
  async history() {
    return mockHistory.map((h) => structuredClone(h.summary));
  },
  async historyEntry(id) {
    const h = mockHistory.find((x) => x.summary.id === id);
    if (!h) throw "history_gone";
    return structuredClone(h.entry);
  },
  async historyRemove(id) {
    for (let i = mockHistory.length - 1; i >= 0; i--) if (id == null || mockHistory[i].summary.id === id) mockHistory.splice(i, 1);
  },
  async retry(id) {
    const h = mockHistory.find((x) => x.summary.id === id);
    if (!h) throw "history_gone";
    if (!h.summary.failed) throw "nothing_to_retry";
    return 1;
  },
  async mediaReport(paths) {
    const cpus = navigator.hardwareConcurrency || 8;
    const found = paths.slice(0, 8).map(mockMedia);
    const workers = (r: Recommendation) => ({ ...r, small_workers: Math.max(1, Math.min(r.small_workers, cpus * 2, 32)) });
    const parallel_devices = Math.min(4, Math.max(2, Math.floor(cpus / 4)));
    const { useSettings } = await import("../../store/settings");
    const q = useSettings.getState().settings.queue;
    let limits: QueueLimits | null = null;
    if (found.length >= 2) {
      const [src, dst] = found;
      const to = MOCK_BASE[dst.kind];
      const reads = src.kind === "hdd" || src.kind === "usb" ? MOCK_BASE[src.kind].small_workers : Infinity;
      const sameDisk = !!dst.disk && src.disk === dst.disk && (dst.kind === "hdd" || dst.kind === "usb");
      const rec = workers({ same_device: sameDisk ? 1 : to.same_device, small_workers: Math.min(to.small_workers, reads) });
      const one = (n: number) => (q.batches_parallel ? n : 1);
      limits = q.mode === "manual"
        ? { parallel_devices: q.parallel_devices, same_device: one(q.same_device), small_workers: q.small_workers }
        : { parallel_devices, same_device: one(rec.same_device), small_workers: rec.small_workers };
    }
    return {
      machine: { cpus, memory: 16 * 2 ** 30, parallel_devices },
      paths: found,
      table: MEDIA_KINDS.map((kind) => ({ kind, recommended: workers(MOCK_BASE[kind]) })),
      limits,
    };
  },
  async measure(path) {
    await new Promise((r) => setTimeout(r, 400));
    const media = mockMedia(path);
    const slow = media.kind === "hdd" || media.kind === "usb";
    const small = [1, 2, 4, 8, 16].map((threads) => ({ threads, files_per_s: slow ? 90 + threads * 2 : 360 * Math.min(threads, 8) }));
    const big = slow ? 110 : 1040;
    return { media, small, small_workers: slow ? 1 : 8, big_mb_s: big, parallel_mb_s: slow ? 104 : 1900, same_device: slow ? 1 : 2, seconds: 2.3 };
  },
  async exportTo(_job, path) {
    if (!path.startsWith("/")) throw "path_not_absolute";
    return [...mockJobs.values()].reduce((s, m) => s + [...m.pending.values()].reduce((t, p) => t + p.length, 0), 0);
  },
  async importFrom(path) {
    if (!path.startsWith("/")) throw "path_not_absolute";
    return MOCK_PREVIEW(path);
  },
  async importCommit() {
    return 3;
  },
  async importDiscard() {},
  async recovered() {
    return location.hash.includes("cola") ? MOCK_PREVIEW("/home/dux/.local/share/duxcommander/queue.recovered.duxqueue") : null;
  },
  async onEvent(handler) {
    listeners.add(handler);
    return () => listeners.delete(handler);
  },
};

function MOCK_PREVIEW(path: string): ImportPreview {
  return {
    token: 1, path, ok: 3, changed: 1, bad: 3, bytes: 18.6e9,
    jobs: [
      {
        dest: "/media/dux/BACKUP", free: 812e9, needed: 14.2e9, no_space: false,
        batches: [
          { kind: "copy", dest_dir: "/media/dux/BACKUP/Series", conflict: "skip", dest_error: null, items: [
            { path: "/home/dux/Vídeos/Serie 1x01.mp4", bytes: 278e6, check: "ok" },
            { path: "/home/dux/Vídeos/Serie 1x04.mp4", bytes: 372e6, check: "changed" },
            { path: "/home/dux/Vídeos/Documental-final.mp4", bytes: 1.1e9, check: "missing" },
            { path: "/home/dux/Vídeos/PROCESADO", bytes: 6e9, check: "ok" },
          ] },
        ],
      },
      {
        dest: "/mnt/nas/Videos", free: null, needed: 0, no_space: false,
        batches: [
          { kind: "copy", dest_dir: "/mnt/nas/Videos", conflict: "keep_both", dest_error: "dest_missing", items: [{ path: "/home/dux/Vídeos/Pelicula A.mp4", bytes: 1.4e9, check: "ok" }] },
          { kind: "copy", dest_dir: "/home/dux", conflict: "skip", dest_error: null, items: [{ path: "../../etc/passwd", bytes: 0, check: "rejected" }] },
        ],
      },
    ],
  };
}

/** Mueve `selected` dentro de `order` como hace la cola en Rust (misma regla para la vista optimista). */
export function reorderLocal(order: number[], selected: number[], action: QueueEdit, before?: number): number[] {
  const chosen = new Set(selected);
  if (action === "remove") return order.filter((i) => !chosen.has(i));
  if (action === "before") {
    const moved = order.filter((i) => chosen.has(i));
    const rest = order.filter((i) => !chosen.has(i));
    const at = before == null ? -1 : rest.indexOf(before);
    rest.splice(at < 0 ? rest.length : at, 0, ...moved);
    return rest;
  }
  if (action === "top" || action === "bottom") {
    const moved = order.filter((i) => chosen.has(i));
    const rest = order.filter((i) => !chosen.has(i));
    return action === "top" ? [...moved, ...rest] : [...rest, ...moved];
  }
  const next = [...order];
  if (action === "up") {
    for (let pos = 1; pos < next.length; pos++) {
      if (chosen.has(next[pos]) && !chosen.has(next[pos - 1])) [next[pos - 1], next[pos]] = [next[pos], next[pos - 1]];
    }
  } else {
    for (let pos = next.length - 2; pos >= 0; pos--) {
      if (chosen.has(next[pos]) && !chosen.has(next[pos + 1])) [next[pos], next[pos + 1]] = [next[pos + 1], next[pos]];
    }
  }
  return next;
}

export const queueApi: QueueBackend = isTauri ? tauriBackend : mockBackend;
