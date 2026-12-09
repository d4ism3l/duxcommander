import { create } from "zustand";

import { api, type ConflictPolicy, type OpKind, type OpProgress, type PackRequest, type UnpackRequest } from "../ipc";
import { activeTab, entryIndexOfRow, getEntry, other, refresh, usePanels, type Side } from "./panels";

export interface JobView {
  key: number;
  backendId: number | null;
  kind: OpKind;
  /** Nombre del único elemento, o vacío si son varios. */
  single: string;
  count: number;
  dest: string;
  progress: OpProgress;
  paused: boolean;
  startedAt: number;
  finishedAt: number | null;
  /** Bytes por segundo, media de los últimos segundos. */
  speed: number;
  startError: string | null;
}

export interface OpDialogState {
  kind: OpKind;
  side: Side;
  listingId: number;
  indices: number[];
  single: string;
  dest: string;
  destId: number | null;
  permanent: boolean;
}

interface OpsState {
  jobs: JobView[];
  dialog: OpDialogState | null;
}

export const useOps = create<OpsState>(() => ({ jobs: [], dialog: null }));

const EMPTY: OpProgress = {
  phase: "scanning", files_total: 0, files_done: 0, bytes_total: 0, bytes_done: 0,
  current: "", skipped: 0, errors: [], errors_total: 0,
};

let nextKey = 1;
const samples = new Map<number, { t: number; bytes: number }[]>();

function patch(key: number, change: Partial<JobView>): void {
  useOps.setState((s) => ({ jobs: s.jobs.map((j) => (j.key === key ? { ...j, ...change } : j)) }));
}

/** Entradas sobre las que actúa un comando: las marcadas o, si no hay, la del cursor. */
export function targetsOf(side: Side): { listingId: number; indices: number[]; single: string } | null {
  const tab = activeTab(side);
  if (!tab.listing) return null;
  let indices = [...tab.selected].sort((a, b) => a - b);
  if (!indices.length) {
    const index = entryIndexOfRow(tab, tab.cursor);
    if (index < 0 || index >= tab.listing.total) return null;
    indices = [index];
  }
  const first = indices.length === 1 ? getEntry(tab.listing.id, indices[0]) : undefined;
  const single = first ? (first.ext ? `${first.name}.${first.ext}` : first.name) : "";
  return { listingId: tab.listing.id, indices, single };
}

export function openOpDialog(kind: OpKind, permanent = false): boolean {
  const side = usePanels.getState().activeSide;
  const targets = targetsOf(side);
  if (!targets) return false;
  const destTab = activeTab(other(side));
  useOps.setState({
    dialog: {
      kind, side, ...targets, permanent,
      dest: kind === "delete" ? "" : destTab.path,
      destId: kind === "delete" ? null : (destTab.listing?.id ?? null),
    },
  });
  return true;
}

export function closeOpDialog(): void {
  useOps.setState({ dialog: null });
}

function onProgress(key: number, progress: OpProgress): void {
  const now = performance.now();
  const list = samples.get(key) ?? [];
  list.push({ t: now, bytes: progress.bytes_done });
  while (list.length > 2 && now - list[0].t > 4000) list.shift();
  samples.set(key, list);
  const span = (now - list[0].t) / 1000;
  const speed = span > 0.25 ? (progress.bytes_done - list[0].bytes) / span : 0;
  const finished = progress.phase === "done" || progress.phase === "cancelled";
  patch(key, { progress, speed: finished ? 0 : Math.max(0, speed), finishedAt: finished ? Date.now() : null });
  if (!finished) return;
  samples.delete(key);
  void refresh("left");
  void refresh("right");
  if (progress.phase === "done" && progress.errors_total === 0) setTimeout(() => dismissJob(key), 3500);
}

export async function startJob(d: OpDialogState, dest: string, conflict: ConflictPolicy, toTrash: boolean): Promise<void> {
  const key = nextKey++;
  const job: JobView = {
    key, backendId: null, kind: d.kind, single: d.single, count: d.indices.length, dest,
    progress: EMPTY, paused: false, startedAt: Date.now(), finishedAt: null, speed: 0, startError: null,
  };
  useOps.setState((s) => ({ jobs: [...s.jobs, job], dialog: null }));
  const unchanged = dest === d.dest && d.destId != null;
  try {
    const backendId = await api.opsStart(
      {
        kind: d.kind, id: d.listingId, indices: d.indices, conflict, toTrash,
        destId: unchanged ? (d.destId ?? undefined) : undefined,
        destPath: unchanged ? undefined : dest,
      },
      (p) => onProgress(key, p),
    );
    patch(key, { backendId });
  } catch (e) {
    patch(key, { startError: String(e), finishedAt: Date.now(), progress: { ...EMPTY, phase: "cancelled" } });
  }
}

function track(kind: OpKind, single: string, count: number, dest: string, launch: (cb: (p: OpProgress) => void) => Promise<number>): void {
  const key = nextKey++;
  const job: JobView = {
    key, backendId: null, kind, single, count, dest,
    progress: EMPTY, paused: false, startedAt: Date.now(), finishedAt: null, speed: 0, startError: null,
  };
  useOps.setState((s) => ({ jobs: [...s.jobs, job] }));
  launch((p) => onProgress(key, p))
    .then((backendId) => patch(key, { backendId }))
    .catch((e) => patch(key, { startError: String(e), finishedAt: Date.now(), progress: { ...EMPTY, phase: "cancelled" } }));
}

export function startPack(request: PackRequest, count: number, dest: string): void {
  track("pack", request.name, count, dest, (cb) => api.archiveCreate(request, cb));
}

export function startUnpack(request: UnpackRequest, name: string, dest: string): void {
  track("unpack", name, 1, dest, (cb) => api.archiveExtractAll(request, cb));
}

export function controlJob(key: number, action: "pause" | "resume" | "cancel"): void {
  const job = useOps.getState().jobs.find((j) => j.key === key);
  if (!job || job.backendId == null) return;
  api
    .opsControl(job.backendId, action)
    .then(() => {
      if (action !== "cancel") patch(key, { paused: action === "pause", speed: 0 });
      if (action !== "pause") samples.delete(key);
    })
    .catch(() => undefined);
}

export function dismissJob(key: number): void {
  useOps.setState((s) => ({ jobs: s.jobs.filter((j) => j.key !== key) }));
}
