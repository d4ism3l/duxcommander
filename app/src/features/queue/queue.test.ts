import { describe, expect, it } from "vitest";

import { reorderLocal, type QueueItem, type QueueJob } from "./api";
import { applyEvent, batchRows, jobTone } from "./store";

type State = Parameters<typeof applyEvent>[0];

const item = (index: number, state: QueueItem["state"], seq = 0): QueueItem => ({ index, name: `f${index}`, path: `/a/f${index}`, files: 1, bytes: 10, done: 0, state, code: null, seq });

const job = (over: Partial<QueueJob> = {}): QueueJob => ({
  id: 1, label: "USB", dest: "/media/usb", device: "", state: "running", paused: false, bytes_total: 0, bytes_done: 0, files_total: 0, files_done: 0,
  items_total: 0, items_done: 0, errors_total: 0, skipped: 0, current: "", current_done: 0, current_total: 0, free: null, ask: null,
  started_ms: 0, finished_ms: null, batches: [], ...over,
});

describe("reorderLocal", () => {
  const order = [0, 1, 2, 3, 4, 5];
  it("sube y baja sin saltar por encima de otro elegido", () => {
    expect(reorderLocal(order, [2, 3], "up")).toEqual([0, 2, 3, 1, 4, 5]);
    expect(reorderLocal(order, [0, 1], "up")).toEqual(order);
    expect(reorderLocal(order, [4, 5], "down")).toEqual(order);
    expect(reorderLocal(order, [1], "down")).toEqual([0, 2, 1, 3, 4, 5]);
  });
  it("arriba, abajo, quitar y delante de", () => {
    expect(reorderLocal(order, [4, 2], "top")).toEqual([2, 4, 0, 1, 3, 5]);
    expect(reorderLocal(order, [0], "bottom")).toEqual([1, 2, 3, 4, 5, 0]);
    expect(reorderLocal(order, [1, 3], "remove")).toEqual([0, 2, 4, 5]);
    expect(reorderLocal(order, [5, 0], "before", 3)).toEqual([1, 2, 0, 5, 3, 4]);
    expect(reorderLocal(order, [1], "before", 99)).toEqual([0, 2, 3, 4, 5, 1]);
  });
});

describe("batchRows", () => {
  const items = [item(0, "done", 2), item(1, "wait"), item(2, "run", 3), item(3, "error", 1), item(4, "removed"), item(5, "wait")];
  it("lo empezado por orden de comienzo y después los pendientes en su orden", () => {
    expect(batchRows(items, [5, 1], "all").map((i) => i.index)).toEqual([3, 0, 2, 5, 1]);
  });
  it("filtra", () => {
    expect(batchRows(items, [5, 1], "pending").map((i) => i.index)).toEqual([2, 5, 1]);
    expect(batchRows(items, [5, 1], "done").map((i) => i.index)).toEqual([0]);
    expect(batchRows(items, [5, 1], "error").map((i) => i.index)).toEqual([3]);
  });
});

describe("applyEvent", () => {
  const empty: State = { jobs: [], items: {}, pending: {}, chosen: {}, panel: null, history: [] };
  it("añade y reemplaza trabajos, mezcla elementos y limpia lo elegido que ya empezó", () => {
    let s: State = { ...empty, ...applyEvent(empty, { kind: "job", job: job() }) };
    s = { ...s, ...applyEvent(s, { kind: "job", job: job({ bytes_done: 5 }) }) };
    expect(s.jobs).toHaveLength(1);
    expect(s.jobs[0].bytes_done).toBe(5);
    s = { ...s, ...applyEvent(s, { kind: "items", job: 1, batch: 7, items: [item(0, "wait"), item(1, "wait")] }), chosen: { "1:7": [0, 1] } };
    s = { ...s, ...applyEvent(s, { kind: "items", job: 1, batch: 7, items: [item(1, "run", 1)] }) };
    expect(s.items["1:7"].map((i) => i.state)).toEqual(["wait", "run"]);
    expect(s.chosen["1:7"]).toEqual([0]);
  });
  it("al quitar un trabajo borra sus lotes y cierra su panel", () => {
    const s: State = { jobs: [job()], items: { "1:7": [], "2:8": [] }, pending: { "1:7": [] }, chosen: {}, panel: { job: 1, side: "right" }, history: [] };
    const next = applyEvent(s, { kind: "removed", job: 1 });
    expect(next.jobs).toEqual([]);
    expect(Object.keys(next.items ?? {})).toEqual(["2:8"]);
    expect(next.panel).toBeNull();
  });
  it("al pasar al historial, el panel abierto sigue al trabajo y quitarlo de la cola no lo cierra", () => {
    let s: State = { ...empty, jobs: [job({ state: "done" })], panel: { job: 1, side: "left" } };
    s = { ...s, ...applyEvent(s, { kind: "history", entry: { id: 9, job: job({ state: "done" }), failed: 2 } }) };
    expect(s.panel).toEqual({ job: 9, side: "left", history: true });
    expect(s.history.map((h) => h.id)).toEqual([9]);
    s = { ...s, ...applyEvent(s, { kind: "removed", job: 1 }) };
    expect(s.jobs).toEqual([]);
    expect(s.panel).toEqual({ job: 9, side: "left", history: true });
  });
});

describe("jobTone", () => {
  it("verde en curso, ámbar en pausa, gris en espera y rojo si acabó con errores", () => {
    expect(jobTone(job())).toBe("run");
    expect(jobTone(job({ paused: true }))).toBe("pause");
    expect(jobTone(job({ state: "queued" }))).toBe("wait");
    expect(jobTone(job({ state: "done", errors_total: 2 }))).toBe("error");
    expect(jobTone(job({ state: "done" }))).toBe("done");
  });
});
