import { create } from "zustand";

import { errorText } from "../../errors";
import type { ConflictDecision, ConflictPolicy } from "../../ipc";
import { refresh, other, usePanels, type Side } from "../../store/panels";
import { currentT } from "../../store/settings";
import { toast } from "../../store/ui";
import { queueApi, reorderLocal, type HistoryEntry, type HistorySummary, type ImportPreview, type JobAction, type QueueEdit, type QueueEvent, type QueueItem, type QueueJob, type QueueTarget } from "./api";

export type QueueFilter = "all" | "pending" | "done" | "error";

interface QueueState {
  jobs: QueueJob[];
  /** Elementos por lote (`job:batch`), en su índice. */
  items: Record<string, QueueItem[]>;
  /** Orden de los pendientes por lote. */
  pending: Record<string, number[]>;
  /** Pendientes elegidos por lote, para moverlos o quitarlos juntos. */
  chosen: Record<string, number[]>;
  /** Trabajo abierto en el panel lateral y lado que ocupa; con `history`, `job` es la entrada del historial. */
  panel: { job: number; side: Side; history?: boolean } | null;
  history: HistorySummary[];
  /** Entrada del historial cargada en el panel (`null` mientras se lee). */
  viewing: HistoryEntry | null;
  historyOpen: boolean;
  filter: QueueFilter;
  speed: Record<number, number>;
  importing: (ImportPreview & { recovered: boolean }) | null;
}

export const useQueue = create<QueueState>(() => ({
  jobs: [], items: {}, pending: {}, chosen: {}, panel: null, history: [], viewing: null, historyOpen: false, filter: "all", speed: {}, importing: null,
}));

export const batchKey = (job: number, batch: number) => `${job}:${batch}`;

const samples = new Map<number, { t: number; bytes: number }[]>();

function speedOf(job: QueueJob): number {
  if (job.state !== "running" || job.paused) {
    samples.delete(job.id);
    return 0;
  }
  const now = performance.now();
  const list = samples.get(job.id) ?? [];
  list.push({ t: now, bytes: job.bytes_done });
  while (list.length > 2 && now - list[0].t > 4000) list.shift();
  samples.set(job.id, list);
  const span = (now - list[0].t) / 1000;
  return span > 0.25 ? Math.max(0, (job.bytes_done - list[0].bytes) / span) : 0;
}

/** Aplica un evento de la cola al estado (función pura, para poder probarla). */
export function applyEvent(s: Pick<QueueState, "jobs" | "items" | "pending" | "chosen" | "panel" | "history">, e: QueueEvent): Partial<QueueState> {
  switch (e.kind) {
    case "job": {
      const at = s.jobs.findIndex((j) => j.id === e.job.id);
      const jobs = at < 0 ? [...s.jobs, e.job] : s.jobs.map((j, i) => (i === at ? e.job : j));
      return { jobs };
    }
    case "items": {
      const key = batchKey(e.job, e.batch);
      const list = [...(s.items[key] ?? [])];
      for (const item of e.items) list[item.index] = item;
      const chosen = s.chosen[key]?.filter((i) => list[i]?.state === "wait");
      return { items: { ...s.items, [key]: list }, ...(chosen ? { chosen: { ...s.chosen, [key]: chosen } } : {}) };
    }
    case "order":
      return { pending: { ...s.pending, [batchKey(e.job, e.batch)]: e.pending } };
    case "removed": {
      const prefix = `${e.job}:`;
      const drop = <T,>(r: Record<string, T>) => Object.fromEntries(Object.entries(r).filter(([k]) => !k.startsWith(prefix)));
      return {
        jobs: s.jobs.filter((j) => j.id !== e.job),
        items: drop(s.items),
        pending: drop(s.pending),
        chosen: drop(s.chosen),
        panel: s.panel?.job === e.job && !s.panel.history ? null : s.panel,
      };
    }
    case "history": {
      const history = [e.entry, ...s.history.filter((h) => h.id !== e.entry.id)].slice(0, 50);
      const follow = s.panel && !s.panel.history && s.panel.job === e.entry.job.id;
      return { history, ...(follow ? { panel: { job: e.entry.id, side: s.panel!.side, history: true }, viewing: null } : {}) };
    }
  }
}

/**
 * Filas de un lote en el orden en que se ven: lo empezado por orden de comienzo, luego los
 * pendientes en el orden de la cola. Lo quitado no se muestra.
 */
export function batchRows(items: QueueItem[], pending: number[], filter: QueueFilter): QueueItem[] {
  const started = items.filter((i) => i && i.seq > 0 && i.state !== "removed").sort((a, b) => a.seq - b.seq);
  const waiting = pending.map((i) => items[i]).filter((i): i is QueueItem => !!i && i.state === "wait");
  const rows = [...started, ...waiting];
  switch (filter) {
    case "pending":
      return rows.filter((i) => i.state === "wait" || i.state === "run");
    case "done":
      return rows.filter((i) => i.state === "done" || i.state === "skipped");
    case "error":
      return rows.filter((i) => i.state === "error" || i.state === "cancelled");
    default:
      return rows;
  }
}

/** Trabajos que siguen en la cola (los terminados pasan al historial). */
export function activeJobs(jobs: QueueJob[]): QueueJob[] {
  return jobs.filter((j) => j.state === "queued" || j.state === "running");
}

/** Color de estado de un trabajo en el dock. */
export function jobTone(job: QueueJob): "run" | "wait" | "pause" | "error" | "done" {
  if (job.errors_total > 0 && (job.state === "done" || job.state === "cancelled")) return "error";
  if (job.state === "done") return "done";
  if (job.state === "cancelled") return "wait";
  if (job.paused) return "pause";
  return job.state === "running" ? "run" : "wait";
}

let started = false;

/** Carga la cola, escucha sus eventos y ofrece lo pendiente de la sesión anterior. */
export function initQueue(): void {
  if (started) return;
  started = true;
  void queueApi.onEvent((e) => {
    useQueue.setState((s) => applyEvent(s, e));
    if (e.kind === "history") {
      const panel = useQueue.getState().panel;
      if (panel?.history && panel.job === e.entry.id) void loadViewing(e.entry.id);
    }
    if (e.kind === "job") {
      useQueue.setState((s) => ({ speed: { ...s.speed, [e.job.id]: speedOf(e.job) } }));
      if (e.job.state === "done" || e.job.state === "cancelled") {
        void refresh("left");
        void refresh("right");
      }
    }
  });
  void queueApi.list().then((full) => {
    useQueue.setState((s) => {
      let next: Partial<QueueState> = s;
      for (const f of full) {
        next = { ...next, ...applyEvent(next as QueueState, { kind: "job", job: f.job }) };
        for (const b of f.items) {
          next = { ...next, ...applyEvent(next as QueueState, { kind: "items", job: f.job.id, batch: b.batch, items: b.items }) };
          next = { ...next, ...applyEvent(next as QueueState, { kind: "order", job: f.job.id, batch: b.batch, pending: b.pending }) };
        }
      }
      return next;
    });
  });
  void queueApi.history().then((history) => useQueue.setState({ history }), () => undefined);
  void queueApi.recovered().then((preview) => {
    if (preview) useQueue.setState({ importing: { ...preview, recovered: true } });
  });
  usePanels.subscribe((p) => {
    const panel = useQueue.getState().panel;
    if (panel && p.activeSide === panel.side) useQueue.setState({ panel: null });
  });
}

const fail = (e: unknown) => toast(errorText(currentT(), e), "error");

const panelSide = () => useQueue.getState().panel?.side ?? other(usePanels.getState().activeSide);

export function openPanel(job: number): void {
  const current = useQueue.getState().panel;
  if (current?.job === job && !current.history) {
    useQueue.setState({ panel: null });
    return;
  }
  useQueue.setState({ panel: { job, side: panelSide() }, filter: "all", historyOpen: false });
}

async function loadViewing(id: number): Promise<void> {
  try {
    const entry = await queueApi.historyEntry(id);
    const panel = useQueue.getState().panel;
    if (panel?.history && panel.job === id) useQueue.setState({ viewing: entry });
  } catch (e) {
    useQueue.setState({ panel: null, viewing: null });
    fail(e);
  }
}

/** Carga un trabajo terminado del historial en el panel lateral. */
export function openHistory(id: number): void {
  useQueue.setState({ panel: { job: id, side: panelSide(), history: true }, viewing: null, filter: "all", historyOpen: false });
  void loadViewing(id);
}

export function toggleHistory(): void {
  const open = !useQueue.getState().historyOpen;
  useQueue.setState({ historyOpen: open });
  if (open) void queueApi.history().then((history) => useQueue.setState({ history }), fail);
}

export function removeHistory(id: number | null): void {
  useQueue.setState((s) => ({
    history: id == null ? [] : s.history.filter((h) => h.id !== id),
    ...(s.panel?.history && (id == null || s.panel.job === id) ? { panel: null, viewing: null } : {}),
  }));
  queueApi.historyRemove(id).catch(fail);
}

export async function retryHistory(id: number): Promise<void> {
  try {
    const batches = await queueApi.retry(id);
    toast(currentT()("queue.toast.retried", { count: batches }));
  } catch (e) {
    fail(e);
  }
}

export function togglePanel(): void {
  const { panel, jobs, history } = useQueue.getState();
  const active = activeJobs(jobs);
  if (panel) useQueue.setState({ panel: null });
  else if (active.length) openPanel(active[active.length - 1].id);
  else if (history.length) openHistory(history[0].id);
  else toast(currentT()("queue.empty"));
}

export function closePanel(): void {
  useQueue.setState({ panel: null, viewing: null });
}

export async function enqueue(t: QueueTarget, indices: number[], conflict: ConflictPolicy): Promise<void> {
  try {
    const added = await queueApi.add(t, indices, conflict);
    toast(currentT()(added.appended ? "queue.toast.appended" : "queue.toast.created"));
  } catch (e) {
    fail(e);
  }
}

export function control(job: number, action: JobAction): void {
  queueApi.control(job, action).catch(fail);
}

export function answer(job: number, decision: ConflictDecision, applyToAll: boolean): void {
  queueApi.answer(job, decision, applyToAll).catch(fail);
}

export function editBatch(job: number, batch: number, action: QueueEdit): void {
  queueApi.batch(job, batch, action).catch(fail);
}

/** Mueve o quita pendientes; la vista cambia ya y la cola lo confirma con su evento. */
export function editItems(job: number, batch: number, indices: number[], action: QueueEdit, before?: number): void {
  if (!indices.length) return;
  const key = batchKey(job, batch);
  useQueue.setState((s) => ({ pending: { ...s.pending, [key]: reorderLocal(s.pending[key] ?? [], indices, action, before) } }));
  queueApi.items(job, batch, indices, action, before).catch(fail);
}

/** Elige pendientes: clic solo, Ctrl añade o quita, Mayús elige el tramo desde el último. */
export function choose(job: number, batch: number, index: number, mode: "only" | "toggle" | "range", visible: number[]): void {
  const key = batchKey(job, batch);
  useQueue.setState((s) => {
    const current = s.chosen[key] ?? [];
    let next: number[];
    if (mode === "toggle") next = current.includes(index) ? current.filter((i) => i !== index) : [...current, index];
    else if (mode === "range" && current.length) {
      const from = visible.indexOf(current[current.length - 1]);
      const to = visible.indexOf(index);
      const [a, b] = from < to ? [from, to] : [to, from];
      next = from < 0 || to < 0 ? [index] : visible.slice(a, b + 1);
    } else next = [index];
    return { chosen: { ...s.chosen, [key]: next } };
  });
}


export async function importQueue(path: string): Promise<string | null> {
  try {
    const preview = await queueApi.importFrom(path);
    useQueue.setState({ importing: { ...preview, recovered: false } });
    return null;
  } catch (e) {
    return String(e);
  }
}

export async function commitImport(withWarnings: boolean): Promise<void> {
  const preview = useQueue.getState().importing;
  if (!preview) return;
  useQueue.setState({ importing: null });
  try {
    const added = await queueApi.importCommit(preview.token, withWarnings);
    toast(currentT()("queue.toast.imported", { count: added }));
  } catch (e) {
    fail(e);
  }
}

export function discardImport(): void {
  const preview = useQueue.getState().importing;
  useQueue.setState({ importing: null });
  if (preview) queueApi.importDiscard(preview.token).catch(() => undefined);
}

/** Destino del diálogo de copiar o mover tal como lo pide la cola (como `startJob`). */
export function dialogTarget(d: { kind: string; listingId: number; dest: string; destId: number | null }, dest: string): QueueTarget {
  const unchanged = dest === d.dest && d.destId != null;
  return {
    kind: d.kind === "move" ? "move" : "copy",
    id: d.listingId,
    destId: unchanged ? (d.destId ?? undefined) : undefined,
    destPath: unchanged ? undefined : dest,
  };
}

export function probe(t: QueueTarget) {
  return queueApi.probe(t);
}
