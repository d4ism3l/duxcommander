import { DEFAULT_SETTINGS } from "./defaults";
import type { Backend, Category, DragEnd, DupBatch, EntryDto, FileDropEvent, ListOptions, ListingInfo, OpProgress, Settings } from "./ipc";

/** Backend simulado para trabajar la interfaz en el navegador. No toca el disco. */

const EXTS: [string, Category][] = [
  ["rs", "code"], ["ts", "code"], ["md", "text"], ["png", "image"], ["mp4", "video"],
  ["flac", "audio"], ["zip", "archive"], ["pdf", "pdf"], ["xlsx", "spreadsheet"],
  ["docx", "document"], ["AppImage", "executable"], ["dat", "other"],
];

interface MockListing {
  path: string;
  entries: EntryDto[];
}

const listings = new Map<number, MockListing>();
/** Comentarios (`descript.ion`) por carpeta, con el nombre en minúsculas. */
const mockComments = new Map<string, Map<string, string>>([
  ["/home/dux", new Map([["documentos", "Papeles del banco y contratos"], ["proyectos", "Código en curso\nRevisar cada lunes"], ["música", "Copia del NAS"]])],
]);
const remotePath = (p: string) => /^(sftp|ftps?):\/\//.test(p);
const mockSelFiles = new Map<string, string[]>();
let mockClipboard = "";
const mockTexts = new Map<string, string>();
const mockMtimes = new Map<string, number>();
const mockTags = new Map<string, number[]>();
const mockUsageRoot = new Map<number, string>();
const mockCounts = new Set<number>();
let mockSsh: import("./ipc").SshConn[] = [
  { id: "c-demo", name: "Servidor demo", host: "servidor.local", port: 22, user: "demo", auth: "password", key_path: "", initial_dir: "", group: "Pruebas", forward_agent: null },
  { id: "c-caido", name: "Servidor caído", host: "caido.example", port: 2222, user: "root", auth: "agent", key_path: "", initial_dir: "", group: "", forward_agent: null },
];
let mockFtp: import("./ipc").FtpConn[] = [
  { id: "ftp-demo", name: "Web corporativa", host: "ftp.demo.local", port: 21, user: "web", tls: "explicit", passive: true, initial_dir: "/public_html", pinned: "", group: "Clientes" },
  { id: "ftp-anon", name: "Réplica pública", host: "mirror.demo.local", port: 21, user: "", tls: "none", passive: true, initial_dir: "/pub", pinned: "", group: "" },
];
const mockKnownHosts = new Set<string>();
const mockRemotes = new Map<string, string>();

/** Simula la caída de una conexión (para probar la reconexión en el navegador). */
if (typeof window !== "undefined") {
  (window as unknown as { __duxDrop: (authority: string) => void }).__duxDrop = (authority) => {
    mockRemotes.delete(authority);
    window.dispatchEvent(new CustomEvent("dux-mock-drop", { detail: authority }));
  };
}
const mockPrompts = new Map<number, (a: import("./ipc").PromptAnswer) => void>();
let mockPromptHandler: ((p: import("./ipc").PromptRequest) => void) | null = null;
let mockDragEnd: ((e: DragEnd) => void) | null = null;
function mockAsk(p: Partial<import("./ipc").PromptRequest>): Promise<import("./ipc").PromptAnswer | null> {
  if (!mockPromptHandler) return Promise.resolve(null);
  const id = ++nextId;
  const full: import("./ipc").PromptRequest = { id, kind: "password", host: "", port: 22, user: "", key_type: "", fingerprint: "", key_path: "", name: "", instructions: "", prompts: [], attempt: 1, ...p };
  return new Promise((resolve) => {
    mockPrompts.set(id, resolve);
    mockPromptHandler?.(full);
  });
}
const FACTORY_RULES: import("./ipc").OrgRule[] = (
  [["image", "Images"], ["document", "Documents"], ["video", "Videos"], ["audio", "Audio"], ["archive", "Archives"], ["installer", "Installers"]] as const
).map(([c, name], i) => ({ id: i + 1, name, enabled: true, join: "all", conditions: [{ type: "category", categories: [c] }], action: { type: "move_to", template: "{category}" } }));
let mockRules = FACTORY_RULES.map((r) => ({ ...r }));
let mockPlan = 0;
let mockOrgUndo = false;
const mockShelf: string[] = [];
const mockRecent = new Map<string, { visits: number; last: number }>();
const TAG_DEFS = [
  { id: 1, name: "red", color: "#ff453a" }, { id: 2, name: "orange", color: "#ff9f0a" }, { id: 3, name: "yellow", color: "#ffd60a" },
  { id: 4, name: "green", color: "#30d158" }, { id: 5, name: "blue", color: "#0a84ff" }, { id: 6, name: "purple", color: "#bf5af2" },
  { id: 7, name: "gray", color: "#8e8e93" },
];
const join = (dir: string, name: string) => `${dir === "/" ? "" : dir}/${name}`;
const mockJobs = new Map<number, { paused: boolean; cancelled: boolean; answer?: () => void }>();
let nextId = 0;

/** Ficheros de ejemplo con contenido real, en `Documentos`, para probar el visor con formato. */
const SAMPLES: Record<string, string> = {
  "README.md": "# DuxCommander\n\nGestor de ficheros de **doble panel** con `Rust` y *Tauri*.\n\n- [x] Pestañas\n- [ ] Visor con formato\n\n> Nota: el HTML <b>no</b> se interpreta.\n\n```rust\nfn main() {\n    println!(\"hola\");\n}\n```\n\n```mermaid\ngraph LR\n  A[Panel] --> B{Visor}\n  B --> C[Texto]\n  B --> D[Formato]\n```\n\n| Fase | Estado |\n|---|---|\n| F4 | en curso |\n\n[Web](https://example.org)\n",
  "ventas.csv": "fecha,producto,unidades,importe\n2026-12-01,\"Teclado, mecánico\",3,149.70\n2026-12-02,Ratón,5,99.95\n2026-12-03,\"Monitor 27\"\"\",1,329.00\n",
  "medidas.tsv": "sensor\thora\tvalor\nT1\t10:00\t21.5\nT2\t10:00\t19.8\n",
  "datos.json": '{"nombre":"dux","versión":1,"activo":true,"pestañas":[{"lado":"izquierdo","ruta":"/home"},{"lado":"derecho","ruta":null}]}',
  "flujo.mmd": "sequenceDiagram\n  participant U as Usuario\n  participant V as Visor\n  U->>V: F3\n  V-->>U: Texto con formato\n",
  "config.yaml": "# Ajustes\nservidor:\n  host: localhost\n  puerto: 8080\n  tls: true\nusuarios:\n  - nombre: \"ana\"\n    rol: admin\n",
  "despliegue": "#!/usr/bin/env bash\nset -e\n# Despliega la app\nfor f in *.deb; do\n  echo \"instalando $f\"\ndone\n",
};
const mockViews = new Map<number, string>();
let stored: Settings = structuredClone(DEFAULT_SETTINGS);

/** Índice de nombres simulado: tarda 2,5 s en construirse desde que se activa. */
const mockIndex = { started: 0, updated: 0 };
const indexReady = () => mockIndex.started > 0 && Date.now() - mockIndex.started >= 2500;

function hash(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return h >>> 0;
}

function generate(path: string): EntryDto[] {
  const big = path.endsWith("/enorme");
  const seed = hash(path);
  const out: EntryDto[] = [];
  const dirNames = path === "/home/dux"
    ? ["Descargas", "Documentos", "Imágenes", "Proyectos", "enorme", ".config", "Música", "Vídeos"]
    : ["src", "docs", "target", "assets", ".git"];
  const base = Date.UTC(2026, 11, 9, 14, 0, 0);
  if (!big) {
    dirNames.forEach((name, i) =>
      out.push({
        name, ext: "", kind: "dir", dir: true, hidden: name.startsWith("."), readonly: false,
        size: 0, mtime: base - (seed % 9000 + i * 7919) * 60000, cat: "folder",
      }),
    );
  }
  const count = big ? 100000 : 40 + (seed % 25);
  for (let i = 0; i < count; i++) {
    const [ext, cat] = EXTS[(seed + i * 7) % EXTS.length];
    const h = hash(path + i);
    out.push({
      name: big ? `fichero_${String(i).padStart(6, "0")}` : `${["informe", "captura", "notas", "build", "datos", "tema"][h % 6]}_${i + 1}`,
      ext, kind: "file", dir: false, hidden: false, readonly: h % 11 === 0,
      size: (h % 5_000_000) * (1 + (h % 40)), mtime: base - (h % 500000) * 60000, cat,
    });
  }
  if (path.endsWith("/Documentos")) {
    for (const full of Object.keys(SAMPLES)) {
      const dot = full.lastIndexOf(".");
      out.push({
        name: dot > 0 ? full.slice(0, dot) : full, ext: dot > 0 ? full.slice(dot + 1) : "", kind: "file", dir: false, hidden: false, readonly: false,
        size: SAMPLES[full].length, mtime: base, cat: "text",
      });
    }
  }
  return out;
}

function sortEntries(entries: EntryDto[], o: ListOptions): EntryDto[] {
  const full = (e: EntryDto) => (e.ext ? `${e.name}.${e.ext}` : e.name);
  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const byName = (a: EntryDto, b: EntryDto) => collator.compare(full(a), full(b));
  return [...entries].sort((a, b) => {
    if (o.dirs_first && a.dir !== b.dir) return a.dir ? -1 : 1;
    let c = 0;
    if (o.sort === "ext") c = collator.compare(a.ext, b.ext);
    else if (o.sort === "size") c = a.size - b.size;
    else if (o.sort === "date") c = (a.mtime ?? 0) - (b.mtime ?? 0);
    if (c === 0) c = byName(a, b);
    return o.descending ? -c : c;
  });
}

function fold(text: string): string {
  return text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

function nameMatches(name: string, needle: string, mode: import("./ipc").MatchMode): boolean {
  const n = fold(name);
  return mode === "contains" ? n.includes(needle) : mode === "end" ? n.endsWith(needle) : n.startsWith(needle);
}

function need(id: number): MockListing {
  const l = listings.get(id);
  if (!l) throw "listing_gone";
  return l;
}

const fullName = (e: EntryDto) => (e.ext ? `${e.name}.${e.ext}` : e.name);

export const mockBackend: Backend = {
  async listOpen(target, options) {
    let path = target.path || "/home/dux";
    if (target.fromId != null && target.fromIndex != null) {
      const from = need(target.fromId);
      const e = from.entries[target.fromIndex];
      if (!e) throw "index_out_of_range";
      path = `${from.path === "/" ? "" : from.path}/${fullName(e)}`;
    }
    if (path.includes("prohibido")) throw "permission_denied";
    const remote = /^(sftp|ftps?):\/\/[^/]+/.exec(path);
    if (remote && !mockRemotes.has(remote[0])) throw "remote_not_connected";
    if (remote || path.endsWith("/enorme")) await new Promise((r) => setTimeout(r, remote ? 700 : 900));
    if (/secreto[^/]*\.zip/.test(path) && target.password !== "1234") throw target.password ? "bad_password" : "need_password";
    path = path.replace(/\/+$/, "") || "/";
    let entries = generate(path);
    if (options.branch && !path.endsWith("/enorme")) {
      entries = entries.flatMap((e) =>
        e.dir ? (e.hidden && !options.show_hidden ? [] : generate(`${path === "/" ? "" : path}/${e.name}`)).filter((c) => !c.dir).map((c) => ({ ...c, name: `${e.name}/${c.name}` })) : [e],
      );
    }
    if (!options.show_hidden) entries = entries.filter((e) => !e.hidden);
    entries = sortEntries(entries, options);
    const id = ++nextId;
    listings.set(id, { path, entries });
    if (target.replace != null) listings.delete(target.replace);
    const dirs = entries.filter((e) => e.dir).length;
    const info: ListingInfo = {
      id, path,
      parent: remote
        ? path.length <= remote[0].length + 1 ? null : path.slice(0, path.lastIndexOf("/")).length > remote[0].length ? path.slice(0, path.lastIndexOf("/")) : `${remote[0]}/`
        : path === "/" ? null : path.slice(0, path.lastIndexOf("/")) || "/",
      total: entries.length, dirs, files: entries.length - dirs,
      bytes: entries.reduce((s, e) => s + e.size, 0),
      selected: target.carry?.selected ?? [],
      cursor: target.carry?.cursor ?? null,
      archive: /\.(zip|7z|rar|tar|gz)(\/|$)/i.test(path),
      archive_writable: /\.(zip|7z|tar|gz)(\/|$)/i.test(path),
      rejected: 0,
      branch: !!options.branch,
      remote: !!remote,
    };
    return info;
  },
  async listPage(id, offset, limit) {
    const { path, entries } = need(id);
    const notes = mockComments.get(path);
    return entries.slice(offset, offset + Math.min(limit, 2000)).map((e) => {
      const comment = notes?.get(fullName(e).toLowerCase());
      return comment ? { ...e, comment } : e;
    });
  },
  async listClose(id) {
    listings.delete(id);
  },
  async dragStart(id, indices) {
    const { path, entries } = need(id);
    const paths = indices.map((i) => entries[i]).filter((e) => e != null).map((e) => `${path === "/" ? "" : path}/${fullName(e)}`);
    (window as unknown as { __duxDragged?: string[] }).__duxDragged = paths;
    setTimeout(() => mockDragEnd?.({ outcome: "none", error: null }), 30);
  },
  async onDragEnd(handler) {
    mockDragEnd = handler;
    return () => { if (mockDragEnd === handler) mockDragEnd = null; };
  },
  async dropSource(paths, options) {
    const dirOf = (p: string) => p.slice(0, p.lastIndexOf("/")) || "/";
    const parent = dirOf(paths[0] ?? "");
    const names = new Set(paths.filter((p) => dirOf(p) === parent).map((p) => p.slice(p.lastIndexOf("/") + 1)));
    const entries = sortEntries(generate(parent).filter((e) => names.has(fullName(e))), { ...options, show_hidden: true });
    if (!entries.length) throw "not_found";
    const id = ++nextId;
    listings.set(id, { path: parent, entries });
    const dirs = entries.filter((e) => e.dir).length;
    return {
      info: {
        id, path: parent, parent: parent === "/" ? null : dirOf(parent), total: entries.length, dirs, files: entries.length - dirs,
        bytes: entries.reduce((n, e) => n + e.size, 0), selected: [], cursor: null, archive: false, archive_writable: false, rejected: 0, branch: false, remote: false,
      },
      indices: entries.map((_, i) => i),
      skipped: paths.length - names.size,
    };
  },
  async onFileDrop(handler) {
    const listener = (e: Event) => handler((e as CustomEvent<FileDropEvent>).detail);
    window.addEventListener("dux-mock-filedrop", listener);
    return () => window.removeEventListener("dux-mock-filedrop", listener);
  },
  async listFind(id, prefix, start, mode = "start") {
    const { entries } = need(id);
    const p = fold(prefix);
    for (let i = 0; i < entries.length; i++) {
      const j = (start + i) % entries.length;
      if (nameMatches(fullName(entries[j]), p, mode)) return j;
    }
    return null;
  },
  async listFilter(base, text, mode, carry) {
    const source = need(base);
    const p = fold(text);
    const entries = source.entries.filter((e) => !p || nameMatches(fullName(e), p, mode));
    const id = ++nextId;
    listings.set(id, { path: source.path, entries });
    const old = carry ? listings.get(carry.id) : undefined;
    const at = (i: number) => {
      const name = old?.entries[i] ? fullName(old.entries[i]) : null;
      const j = name == null ? -1 : entries.findIndex((e) => fullName(e) === name);
      return j < 0 ? null : j;
    };
    const selected = (carry?.selected ?? []).map(at).filter((i): i is number => i != null).sort((a, b) => a - b);
    const dirs = entries.filter((e) => e.dir).length;
    return {
      id, total: entries.length, dirs, files: entries.length - dirs, bytes: entries.reduce((s, e) => s + e.size, 0),
      selected, cursor: carry?.cursor != null ? at(carry.cursor) : null,
    };
  },
  async listIndexOf(id, name) {
    const i = need(id).entries.findIndex((e) => fullName(e) === name);
    return i < 0 ? null : i;
  },
  async listSum(id, indices) {
    const { entries } = need(id);
    const out = { bytes: 0, files: 0, dirs: 0 };
    for (const i of indices) {
      const e = entries[i];
      if (!e) continue;
      out.bytes += e.size;
      if (e.dir) out.dirs++;
      else out.files++;
    }
    return out;
  },
  async listMatch(id, mask, includeDirs) {
    const patterns = mask.split(";").map((p) => p.trim().toLowerCase()).filter(Boolean);
    if (!patterns.length) throw "invalid_mask";
    const regs = patterns.map((p) => new RegExp(`^${p.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")}$`));
    return need(id).entries.flatMap((e, i) => ((includeDirs || !e.dir) && regs.some((r) => r.test(fullName(e).toLowerCase())) ? [i] : []));
  },
  async searchStart(query, onBatch) {
    const id = ++nextId;
    const state = { paused: false, cancelled: false };
    mockJobs.set(id, state);
    const all = generate(query.root).filter((e) => !e.dir);
    const needle = query.name.replace(/[*?]/g, "").toLowerCase();
    const unitMs = { minutes: 6e4, hours: 36e5, days: 864e5, weeks: 6048e5, months: 2592e6, years: 31536e6 };
    const since = query.newer_amount ? Date.now() - query.newer_amount * unitMs[query.newer_unit] : null;
    const hits = all.filter((e) => fullName(e).toLowerCase().includes(needle)
      && (query.min_size == null || e.size >= query.min_size) && (query.max_size == null || e.size <= query.max_size)
      && (query.modified_from_ms == null || (e.mtime ?? 0) >= query.modified_from_ms) && (query.modified_to_ms == null || (e.mtime ?? 0) <= query.modified_to_ms)
      && (since == null || (e.mtime ?? 0) >= since));
    const indexed = query.use_index && !query.text && !query.archives && stored.search.index_enabled && indexReady() ? mockIndex.updated : null;
    if (indexed != null) {
      setTimeout(() => {
        onBatch({
          matches: hits.map((e, i) => ({ path: `${query.root}/sub${i % 3}/${fullName(e)}`, dir: false, size: e.size, mtime: e.mtime, line: null })),
          dirs_scanned: 1, files_scanned: hits.length, current: query.root, errors: 0, done: true, cancelled: false, truncated: false, indexed_ms: indexed,
        });
        mockJobs.delete(id);
      }, 30);
      return id;
    }
    let sent = 0;
    const timer = setInterval(() => {
      const chunk = hits.slice(sent, sent + 15);
      sent += chunk.length;
      const done = sent >= hits.length || state.cancelled;
      onBatch({
        matches: state.cancelled ? [] : chunk.map((e, i) => ({
          path: `${query.root}/sub${i % 3}/${fullName(e)}`, dir: false, size: e.size, mtime: e.mtime,
          line: query.text ? [i + 1, `… ${query.text} …`] : null,
        })),
        dirs_scanned: Math.ceil(sent / 5), files_scanned: sent * 3, current: `${query.root}/sub${sent % 3}`,
        errors: 0, done, cancelled: state.cancelled, truncated: false, indexed_ms: null,
      });
      if (done) {
        clearInterval(timer);
        mockJobs.delete(id);
      }
    }, 120);
    if (query.archives && !query.text) {
      const inside = ["fotos.zip/2026/playa.jpg", "fotos.zip/2026/notas.md", "copia.7z/src/main.rs", "copia.7z/docs/leeme.md"]
        .filter((p) => p.toLowerCase().includes(needle));
      if (inside.length) {
        onBatch({
          matches: inside.map((p, i) => ({ path: `${query.root}/sub${i % 2}/${p}`, dir: false, size: 2048 * (i + 1), mtime: Date.now() - i * 864e5, line: null })),
          dirs_scanned: 0, files_scanned: 0, current: query.root, errors: 0, done: false, cancelled: false, truncated: false, indexed_ms: null,
        });
      }
    }
    return id;
  },
  async dupesStart(query, onBatch) {
    const id = ++nextId;
    const state = { paused: false, cancelled: false };
    mockJobs.set(id, state);
    const files = generate(query.root).filter((e) => !e.dir && e.size >= (query.min_size ?? 0)).slice(0, 18);
    const steps: DupBatch["phase"][] = ["scanning", "partial", "full"];
    let step = 0;
    const timer = setInterval(() => {
      const done = step >= steps.length || state.cancelled;
      const base = { files_scanned: 120 * (step + 1), candidates: 40 - step * 10, bytes_hashed: step * 4_000_000, bytes_total: 12_000_000, current: `${query.root}/sub${step}`, errors: 0, truncated: false };
      if (!done) {
        onBatch({ ...base, phase: steps[step], groups: [], done: false, cancelled: false });
        step++;
        return;
      }
      const groups = state.cancelled ? [] : [0, 1, 2, 3, 4, 5].map((g) => {
        const e = files[g * 3];
        const n = 2 + (g % 3);
        return { size: e?.size ?? 1000, files: Array.from({ length: n }, (_, k) => `${query.root}/${["fotos", "copia", "viejo", "backup"][k]}/${e ? fullName(e) : "x.bin"}`) };
      });
      onBatch({ ...base, phase: state.cancelled ? "cancelled" : "done", groups, done: true, cancelled: state.cancelled, candidates: groups.reduce((n, g) => n + g.files.length, 0) });
      clearInterval(timer);
      mockJobs.delete(id);
    }, 300);
    return id;
  },
  async searchCancel(id) {
    const job = mockJobs.get(id);
    if (job) job.cancelled = true;
  },
  async indexStatus() {
    if (!stored.search.index_enabled) {
      mockIndex.started = 0;
      return [];
    }
    if (!mockIndex.started) mockIndex.started = Date.now();
    const roots = stored.search.index_roots.length ? stored.search.index_roots : ["/home/usuario"];
    const ready = indexReady();
    if (ready && !mockIndex.updated) mockIndex.updated = mockIndex.started + 2500;
    return roots.map((root) => ({
      root, entries: ready ? 1_899_255 : 0, names: ready ? 657_553 : 0, memory: ready ? 81_056_440 : 0,
      built_ms: ready ? mockIndex.updated : null, updated_ms: ready ? mockIndex.updated : null,
      building: !ready, scanned: ready ? 0 : Math.round(((Date.now() - mockIndex.started) / 2500) * 1_899_255), error: null,
    }));
  },
  async indexRebuild() {
    mockIndex.started = Date.now();
    mockIndex.updated = 0;
  },
  async viewOpen(id, index) {
    const e = need(id).entries[index];
    if (!e || e.dir) throw "is_a_directory";
    const kind = e.cat === "image" ? "image" : ["archive", "executable", "video", "audio", "other"].includes(e.cat) ? "binary" : "text";
    const viewId = ++nextId;
    mockViews.set(viewId, fullName(e));
    const sample = SAMPLES[fullName(e)];
    return { id: viewId, name: fullName(e), path: `/home/dux/${fullName(e)}`, size: sample?.length ?? 250_000 * 24, kind, mime: "text/plain", encoding: "UTF-8" };
  },
  async viewOpenPath(path) {
    const name = path.split("/").pop() ?? path;
    const viewId = ++nextId;
    mockViews.set(viewId, name);
    const kind = /\.(png|jpe?g|gif|webp|svg)$/i.test(name) ? "image" : "text";
    return { id: viewId, name, path, size: (mockTexts.get(path) ?? SAMPLES[name] ?? "").length, kind, mime: "text/plain", encoding: "UTF-8" };
  },
  async textRead(id, index) {
    const e = need(id).entries[index];
    if (!e || e.dir) throw "is_a_directory";
    return this.textReadPath(`/home/dux/${fullName(e)}`);
  },
  async textReadPath(path) {
    const name = path.split("/").pop() ?? path;
    return { path, text: mockTexts.get(path) ?? SAMPLES[name] ?? "Texto de ejemplo\n", mtime_ms: mockMtimes.get(path) ?? 1, bom: false };
  },
  async textSave(path, text, mtimeMs) {
    if ((mockMtimes.get(path) ?? 1) !== mtimeMs) throw "changed_on_disk";
    mockTexts.set(path, text);
    const next = mtimeMs + 1;
    mockMtimes.set(path, next);
    const name = path.split("/").pop() ?? path;
    SAMPLES[name] = text;
    return next;
  },
  async viewText(id) {
    return { text: SAMPLES[mockViews.get(id) ?? ""] ?? "", truncated: false };
  },
  async viewMarkdown() {
    return {
      text: '<h1>DuxCommander</h1>\n<p>Gestor de ficheros de <strong>doble panel</strong> con <code>Rust</code> y <em>Tauri</em>.</p>\n<ul>\n<li><input disabled="" type="checkbox" checked=""/>\nPestañas</li>\n<li><input disabled="" type="checkbox"/>\nVisor con formato</li>\n</ul>\n<blockquote>\n<p>Nota: el HTML &lt;b&gt;no&lt;/b&gt; se interpreta.</p>\n</blockquote>\n<pre><code class="language-rust">fn main() {\n    println!(&quot;hola&quot;);\n}\n</code></pre>\n<pre><code class="language-mermaid">graph LR\n  A[Panel] --&gt; B{Visor}\n  B --&gt; C[Texto]\n  B --&gt; D[Formato]\n</code></pre>\n<table><thead><tr><th>Fase</th><th>Estado</th></tr></thead><tbody>\n<tr><td>F4</td><td>en curso</td></tr>\n</tbody></table>\n<p><a href="https://example.org">Web</a></p>\n',
      truncated: false,
    };
  },
  async openUrl() {},
  async quickWindowOpen() {
    window.open(`${location.pathname}?quick=1`, "dux-quick", "popup,width=760,height=560");
  },
  async viewLines(id, first, count) {
    const sample = SAMPLES[mockViews.get(id) ?? ""];
    if (sample != null) {
      const all = sample.replace(/\n$/, "").split("\n");
      return { lines: all.slice(first, first + count).map((text, i) => ({ n: first + i, text, truncated: false })), line_count: all.length, complete: true };
    }
    const total = 250_000;
    const lines = [];
    for (let n = first; n < Math.min(total, first + count); n++) {
      lines.push({ n, text: n % 97 === 0 ? `// aguja en la línea ${n + 1}` : `línea ${n + 1}: let valor_${n} = calcular(${n * 7});`, truncated: false });
    }
    return { lines, line_count: total, complete: true };
  },
  async viewHex(_id, offset, len) {
    const rows = [];
    for (let o = offset; o < offset + len; o += 16) {
      const bytes = Array.from({ length: 16 }, (_, i) => (o + i * 7) % 256);
      rows.push({
        offset: o, hex: bytes.map((b) => b.toString(16).padStart(2, "0")).join(" "),
        ascii: bytes.map((b) => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".")).join(""),
      });
    }
    return rows;
  },
  async viewSearch(_id, s) {
    if (!s.pattern) return null;
    const line = s.backward ? Math.max(0, Math.floor(s.from / 24 / 97) * 97 - 97) : (Math.floor(s.from / 24 / 97) + 1) * 97;
    return { offset: line * 24, len: s.pattern.length, line };
  },
  async viewImage(_id, maxPx) {
    const [w, h] = [1600, 1000];
    const k = Math.min(1, maxPx / Math.max(w, h));
    const [sw, sh] = [Math.round(w * k), Math.round(h * k)];
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${sw}" height="${sh}" viewBox="0 0 ${w} ${h}"><rect width="${w}" height="${h}" fill="#6a8"/><circle cx="800" cy="500" r="300" fill="#fc5"/><rect x="40" y="40" width="200" height="120" fill="#c33"/><text x="60" y="115" font-size="56" fill="#fff">${sw}px</text></svg>`;
    return { url: "data:image/svg+xml;utf8," + encodeURIComponent(svg), width: w, height: h, shown_width: sw, shown_height: sh, format: "image/png" };
  },
  async viewClose() {},
  async watchSet() {},
  async userRun(req) {
    const s = await this.settingsLoad();
    const item = (req.list === "buttons" ? s.buttons : s.user_menu)[req.index];
    if (!item || item.program !== req.program || item.args !== req.args) throw "user_cmd_stale";
    if (/"/.test(item.args) && (item.args.match(/"/g)?.length ?? 0) % 2) throw "user_cmd_bad_args";
    console.info("[dux mock] lanzar", item.program, item.args, req);
  },
  async commentSet(id, indices, comment) {
    const { path, entries } = need(id);
    if (remotePath(path)) throw "remote_unsupported";
    const notes = mockComments.get(path) ?? new Map<string, string>();
    for (const i of indices) {
      const e = entries[i];
      if (!e) throw "index_out_of_range";
      if (comment && comment.trim()) notes.set(fullName(e).toLowerCase(), comment.replace(/\s+$/, ""));
      else notes.delete(fullName(e).toLowerCase());
    }
    mockComments.set(path, notes);
    return indices.length;
  },
  async selectionSave(id, indices, path, overwrite) {
    const { entries } = need(id);
    const names = indices.map((i) => entries[i]).filter(Boolean).map(fullName);
    if (!names.length) throw "nothing_selected";
    if (!path.startsWith("/")) throw "path_not_absolute";
    if (mockSelFiles.has(path) && !overwrite) throw "selfile_exists";
    mockSelFiles.set(path, names);
    return names.length;
  },
  async selectionLoad(id, path) {
    const names = mockSelFiles.get(path);
    if (!names) throw "not_found";
    const wanted = new Set(names);
    return need(id).entries.flatMap((e, i) => (wanted.has(fullName(e)) ? [i] : []));
  },
  async clipboardCopy(_id, indices) {
    return indices.length;
  },
  async appQuit() {},
  async clipboardFiles() {
    const text = navigator.clipboard ? await navigator.clipboard.readText().catch(() => mockClipboard) : mockClipboard;
    const lines = text.split("\n").map((l) => l.trim()).filter((l) => l && l !== "copy" && l !== "cut");
    return lines.length && lines.every((l) => l.startsWith("/")) ? lines : [];
  },
  async clipboardRead() {
    return navigator.clipboard ? navigator.clipboard.readText() : mockClipboard;
  },
  async clipboardWrite(text) {
    mockClipboard = text;
    if (navigator.clipboard) await navigator.clipboard.writeText(text);
  },
  onChanged() {},
  async entryOpen() {},
  async entryEdit() {},
  async attrsSet(id, indices, change) {
    const l = need(id);
    for (const i of indices) {
      const e = l.entries[i];
      if (!e) continue;
      if (change.readonly != null) e.readonly = change.readonly;
      if (change.modified_ms != null) e.mtime = change.modified_ms;
    }
    return [];
  },
  async propsGet(id, indices) {
    const l = need(id);
    const e = indices.length === 1 ? l.entries[indices[0]] : undefined;
    if (indices.length === 1 && !e) throw "index_out_of_range";
    const name = e ? (e.ext ? `${e.name}.${e.ext}` : e.name) : "";
    const isLink = e?.kind === "symlink";
    return {
      single: e ? {
        name, path: `${l.path.replace(/\/$/, "")}/${name}`,
        kind: e.dir ? "dir" : isLink ? "link" : "file",
        link_target: isLink ? "../destino" : null, link_broken: false, target_kind: isLink ? "file" : null,
        size: e.size, allocated: Math.ceil(e.size / 4096) * 4096,
        modified_ms: e.mtime, accessed_ms: e.mtime, created_ms: e.mtime, changed_ms: e.mtime,
        mode: e.readonly ? 0o444 : e.dir ? 0o755 : 0o644, uid: 1000, gid: 1000, owner: "dux", group: "dux",
        inode: 1048576 + indices[0], links: 1, readonly: e.readonly, hidden: e.hidden,
      } : null,
      count: indices.length, dir: l.path, volume_total: 512e9, volume_available: 187e9,
    };
  },
  async propsCount(id, indices, onEvent) {
    const l = need(id);
    const picked = indices.map((i) => l.entries[i]).filter(Boolean);
    const dirs = picked.filter((e) => e.dir).length;
    const files = picked.length - dirs;
    const bytes = picked.reduce((a, e) => a + e.size, 0);
    const job = ++nextId;
    let n = 0;
    const tick = () => {
      if (!mockCounts.has(job)) return onEvent({ kind: "cancelled" });
      n++;
      const totals = { files: files + n * 310 * dirs, dirs: n * 12 * dirs, bytes: bytes + n * 2.1e8 * dirs, allocated: bytes + n * 2.2e8 * dirs, errors: 0 };
      if (n < 4 && dirs) {
        onEvent({ kind: "progress", totals });
        setTimeout(tick, 200);
      } else {
        mockCounts.delete(job);
        onEvent({ kind: "done", totals });
      }
    };
    mockCounts.add(job);
    setTimeout(tick, 60);
    return job;
  },
  async openWithList(id, indices) {
    const e = need(id).entries[indices[0]];
    if (!e) throw "index_out_of_range";
    if (e.dir) return { mime: "inode/directory", apps: [{ id: "nemo.desktop", name: "Archivos", comment: "Acceder y organizar los archivos", default: true }] };
    return {
      mime: e.cat === "image" ? "image/png" : "text/plain",
      apps: [
        { id: "xed.desktop", name: "Editor de texto", comment: "Editar archivos de texto", default: true },
        { id: "code.desktop", name: "Visual Studio Code", comment: "Editor de código", default: false },
        { id: "libreoffice-writer.desktop", name: "LibreOffice Writer", comment: null, default: false },
        { id: "firefox.desktop", name: "Navegador web Firefox", comment: "Navegar por la web", default: false },
      ],
    };
  },
  async openWith() {},
  async propsCancel(id) {
    mockCounts.delete(id);
  },
  async linkCreate(_id, _index, destId, name) {
    if (!name.trim() || /[\\/]/.test(name)) throw "invalid_name:name_separator";
    const d = need(destId);
    if (d.entries.some((e) => fullName(e) === name)) throw "already_exists";
    return name;
  },
  async makeDir(_id, name) {
    if (!name.trim() || /[\\/]/.test(name)) throw "invalid_name:name_separator";
    return name;
  },
  async rename(_id, _index, name) {
    if (!name.trim() || /[\\/]/.test(name)) throw "invalid_name:name_separator";
    return name;
  },
  async opsStart(request, onProgress) {
    const { entries } = need(request.id);
    const items = request.indices.map((i) => entries[i]).filter(Boolean);
    if (!items.length) throw "nothing_selected";
    const id = ++nextId;
    const state: { paused: boolean; cancelled: boolean; answer?: () => void } = { paused: false, cancelled: false };
    mockJobs.set(id, state);
    let asked = request.conflict !== "ask" || request.kind === "delete";
    const total = request.kind === "delete" ? 0 : items.reduce((s, e) => s + (e.dir ? 40_000_000 : e.size), 0);
    const p: OpProgress = {
      phase: "running", files_total: items.length, files_done: 0, bytes_total: total, bytes_done: 0,
      current: "", skipped: 0, errors: [], errors_total: 0,
    };
    const step = Math.max(total / 60, 1);
    const timer = setInterval(() => {
      if (state.cancelled) {
        clearInterval(timer);
        mockJobs.delete(id);
        onProgress({ ...p, phase: "cancelled", current: "" });
        return;
      }
      if (state.paused) return;
      if (!asked && p.bytes_done > total * 0.3) {
        asked = true;
        state.paused = true;
        state.answer = () => {
          state.paused = false;
        };
        onProgress({
          ...p,
          ask: { src: `/home/dux/${fullName(items[0])}`, dst: `/media/dux/USB/${fullName(items[0])}`, src_size: items[0].size, dst_size: 1234, src_mtime: items[0].mtime, dst_mtime: Date.UTC(2026, 5, 1) },
        });
        return;
      }
      p.bytes_done = Math.min(total, p.bytes_done + step);
      const ratio = total ? p.bytes_done / total : (p.files_done + 1) / items.length;
      let start = 0;
      let index = 0;
      const sizeOf = (e: (typeof items)[number]) => (e.dir ? 40_000_000 : e.size);
      while (index < items.length - 1 && start + sizeOf(items[index]) <= p.bytes_done) start += sizeOf(items[index++]);
      p.files_done = total ? index : Math.min(items.length, Math.floor(ratio * items.length));
      p.current = fullName(items[Math.min(items.length - 1, p.files_done)]);
      p.current_total = total ? sizeOf(items[index]) : 0;
      p.current_done = total ? Math.min(p.current_total, p.bytes_done - start) : 0;
      if (ratio >= 1) {
        clearInterval(timer);
        mockJobs.delete(id);
        const failed = items.find((e) => e.name.startsWith("notas"));
        const errors = failed ? [{ path: fullName(failed), code: "permission_denied" }] : [];
        onProgress({ ...p, phase: "done", files_done: items.length, current: "", errors, errors_total: errors.length });
        return;
      }
      onProgress({ ...p });
    }, 80);
    return id;
  },
  async opsAnswer(id, decision) {
    const job = mockJobs.get(id);
    if (!job) throw "job_gone";
    if (decision === "cancel") job.cancelled = true;
    job.paused = false;
    job.answer?.();
  },
  async opsUndo(_redo, onProgress) {
    const id = ++nextId;
    setTimeout(() => onProgress({ phase: "done", files_total: 3, files_done: 3, bytes_total: 0, bytes_done: 0, current: "", skipped: 0, errors: [], errors_total: 0 }), 400);
    return id;
  },
  async opsPending() {
    return location.hash.includes("pendiente")
      ? [{ journal: "/x/1.duxjournal", kind: "copy" as const, sources: 12, first: "/home/dux/Proyectos", dest: "/media/dux/USB", items_done: 340, bytes_done: 734_003_200, damaged: false }]
      : [];
  },
  async opsResume(_journal, onProgress) {
    return mockBackend.opsUndo(false, onProgress);
  },
  async opsDiscard() {
    return 1;
  },
  async archiveCreate(r, onProgress) {
    return mockBackend.opsStart({ kind: "copy", id: r.id, indices: r.indices, conflict: "skip", toTrash: false }, onProgress);
  },
  async archiveExtractAll(r, onProgress) {
    return mockBackend.opsStart({ kind: "copy", id: r.id, indices: [r.index], conflict: r.conflict, toTrash: false }, onProgress);
  },
  async archiveTest(r, onProgress) {
    return mockBackend.opsStart({ kind: "copy", id: r.id, indices: [r.index], conflict: "skip", toTrash: false }, onProgress);
  },
  async opsControl(id, action) {
    const job = mockJobs.get(id);
    if (!job) throw "job_gone";
    if (action === "cancel") job.cancelled = true;
    else if (action !== "start_now") job.paused = action === "pause";
  },
  async usageScan(path, onEvent) {
    const id = ++nextId;
    let n = 0;
    const tick = () => {
      n++;
      if (n < 4) {
        onEvent({ kind: "progress", files: n * 1200, dirs: n * 40, bytes: n * 3e9, errors: 0 });
        setTimeout(tick, 120);
      } else onEvent({ kind: "done", files: 5300, dirs: 180, bytes: 12.4e9, errors: 1 });
    };
    setTimeout(tick, 50);
    mockUsageRoot.set(id, path);
    return id;
  },
  async usageMap(id, sub, width, height) {
    const root = mockUsageRoot.get(id);
    if (root == null) throw "scan_gone";
    const names = ["Documentos", "Vídeos", "Proyectos", "Música", "Imágenes", "cache", "pelicula.mkv", "backup.tar"];
    const sizes = [5e9, 3e9, 2e9, 1e9, 6e8, 4e8, 3e8, 1e8].map((v) => v / (sub.length + 1));
    const total = sizes.reduce((a, b) => a + b, 0);
    const cells: import("./ipc").UsageCell[] = [];
    let x = 0;
    sizes.forEach((sz, i) => {
      const w = (sz / total) * width;
      const dir = !names[i].includes(".");
      cells.push({ x, y: 0, w, h: height, depth: 1, path: [names[i]], size: sz, kind: dir ? "dir" : "file", count: 0, leaf: !dir || w < 60 });
      if (dir && w >= 60) {
        cells.push({ x: x + 1, y: 18, w: w - 2, h: (height - 19) * 0.6, depth: 2, path: [names[i], "a.bin"], size: sz * 0.6, kind: "file", count: 0, leaf: true });
        cells.push({ x: x + 1, y: 18 + (height - 19) * 0.6, w: w - 2, h: (height - 19) * 0.4, depth: 2, path: [names[i]], size: sz * 0.4, kind: "other", count: 37, leaf: true });
      }
      x += w;
    });
    return { path: [root, ...sub].join("/").replace("//", "/"), size: total, files: 5300, dirs: 180, errors: 1, cells, volume_total: 512e9, volume_available: 140e9 };
  },
  async usageCancel(id, discard) {
    if (discard) mockUsageRoot.delete(id);
  },
  async organizeRules() {
    return mockRules.map((r) => ({ ...r, problem: r.conditions.length ? null : "no_conditions" }));
  },
  async organizeSetRules(rules) {
    mockRules = rules.map((r) => ({ ...r }));
    return this.organizeRules();
  },
  async organizeReset() {
    mockRules = FACTORY_RULES.map((r) => ({ ...r }));
    return this.organizeRules();
  },
  async organizePreview(args) {
    if (args.path === "/" || args.path === "/home/dux") throw args.path === "/" ? "organize_filesystem_root" : "organize_home_folder";
    const l = [...listings.values()].reverse().find((x) => x.path === args.path);
    const cat: Record<string, string> = { png: "image", jpg: "image", pdf: "document", docx: "document", md: "document", xlsx: "document", mkv: "video", flac: "audio", zip: "archive", AppImage: "installer" };
    const steps: import("./ipc").OrgPlan["steps"] = [];
    const skipped: import("./ipc").OrgPlan["skipped"] = [];
    for (const e of l?.entries ?? []) {
      if (e.dir) continue;
      const name = fullName(e);
      if (name.startsWith(".")) { skipped.push({ name, reason: "hidden" }); continue; }
      const c = cat[e.ext];
      const rule = mockRules.find((r) => r.enabled && r.conditions.some((k) => k.type === "category" && k.categories.includes(c)));
      if (!rule || rule.action.type !== "move_to") continue;
      const folder = args.labels[c] ?? c;
      steps.push({ name, dest: `${rule.action.template.replace("{category}", folder)}/${name}`, tag: null, conflict: steps.length === 1 ? "exists" : null, rule_id: rule.id, size: e.size });
    }
    mockPlan = ++nextId;
    return { id: mockPlan, root: args.path, steps, skipped, invalid_rules: [], truncated: false };
  },
  async organizeApply(id) {
    if (id !== mockPlan) throw "plan_gone";
    mockPlan = 0;
    mockOrgUndo = true;
    return { moved: 5, tagged: 0, left: 1, errors: [] };
  },
  async organizeUndo() {
    mockOrgUndo = false;
    return { moved: 5, tagged: 0, left: 0, errors: [] };
  },
  async organizeCanUndo() {
    return mockOrgUndo;
  },
  async sshCatalog() {
    return mockSsh.map((c) => ({ ...c }));
  },
  async sshSave(conn) {
    if (!conn.host.trim()) throw "catalog_invalid:host";
    if (conn.id) mockSsh = mockSsh.map((c) => (c.id === conn.id ? { ...conn } : c));
    else mockSsh.push({ ...conn, id: `c${++nextId}` });
    return this.sshCatalog();
  },
  async sshDelete(id) {
    mockSsh = mockSsh.filter((c) => c.id !== id);
    return this.sshCatalog();
  },
  async sshImport() {
    if (mockSsh.some((c) => c.id === "sshconfig-bastion")) return 0;
    mockSsh.push({ id: "sshconfig-bastion", name: "bastion", host: "bastion.example", port: 22, user: "dux", auth: "agent", key_path: "", initial_dir: "", group: "", forward_agent: true });
    return 1;
  },
  async sshConnect(id) {
    const c = mockSsh.find((x) => x.id === id);
    if (!c) throw "catalog_not_found";
    if (c.host.includes("caido")) throw "unreachable";
    const authority = c.port === 22 ? `sftp://${c.user}@${c.host}` : `sftp://${c.user}@${c.host}:${c.port}`;
    await new Promise((r) => setTimeout(r, c.host.includes("caido") ? 2500 : 900));
    if (!mockKnownHosts.has(c.host)) {
      const decision = await mockAsk({ kind: "host_key", host: c.host, port: c.port, key_type: "ssh-ed25519", fingerprint: "SHA256:q9Xb3kG0fVdemoKEYdemoKEYdemoKEY1234567890" });
      if (!decision || decision.cancel || decision.decision === "reject" || !decision.decision) throw "host_key_rejected";
      if (decision.decision === "save") mockKnownHosts.add(c.host);
    }
    if (c.auth === "password") {
      const a = await mockAsk({ kind: "password", host: c.host, port: c.port, user: c.user, attempt: 1 });
      if (!a || a.cancel) throw "auth_cancelled";
      if (a.secrets?.[0] !== "demo") throw "auth_failed";
    }
    mockRemotes.set(authority, c.name);
    return { authority, label: c.name, home: `${authority}${c.initial_dir || `/home/${c.user}`}`, closed: false };
  },
  async ftpCatalog() {
    return mockFtp.map((c) => ({ ...c }));
  },
  async ftpSave(conn) {
    if (!conn.host.trim()) throw "invalid_profile:host";
    if (conn.id) mockFtp = mockFtp.map((c) => (c.id === conn.id ? { ...conn, pinned: c.host === conn.host && c.port === conn.port && c.tls === conn.tls ? conn.pinned : "" } : c));
    else mockFtp.push({ ...conn, id: `ftp-${++nextId}` });
    return this.ftpCatalog();
  },
  async ftpDelete(id) {
    mockFtp = mockFtp.filter((c) => c.id !== id);
    return this.ftpCatalog();
  },
  async ftpConnect(id) {
    const c = mockFtp.find((x) => x.id === id);
    if (!c) throw "catalog_not_found";
    await new Promise((r) => setTimeout(r, 900));
    const scheme = c.tls === "none" ? "ftp" : "ftps";
    const authority = `${scheme}://${c.user ? `${c.user}@` : ""}${c.host}${c.port === (c.tls === "implicit" ? 990 : 21) ? "" : `:${c.port}`}`;
    if (c.tls !== "none" && !c.pinned) {
      const a = await mockAsk({ kind: "tls_cert", host: c.host, port: c.port, fingerprint: "3f9a".repeat(16) });
      if (!a || a.cancel || !a.decision || a.decision === "reject") throw "tls_rejected";
      if (a.decision === "save") c.pinned = "3f9a".repeat(16);
    }
    if (c.user) {
      const a = await mockAsk({ kind: "password", host: c.host, port: c.port, user: c.user });
      if (!a || a.cancel) throw "password_unavailable";
      if (a.secrets?.[0] !== "demo") throw "auth_failed";
    }
    mockRemotes.set(authority, c.name);
    return { authority, label: c.name, home: `${authority}${c.initial_dir || "/"}`, closed: false };
  },
  async sshCancel() {
    for (const r of mockPrompts.values()) r({ cancel: true });
    mockPrompts.clear();
  },
  async promptAnswer(id, answer) {
    const r = mockPrompts.get(id);
    if (!r) throw "prompt_gone";
    mockPrompts.delete(id);
    r(answer);
  },
  async onPrompt(handler) {
    mockPromptHandler = handler;
    return () => { if (mockPromptHandler === handler) mockPromptHandler = null; };
  },
  async remoteList() {
    return [...mockRemotes.entries()].map(([authority, label]) => ({ authority, label, home: `${authority}/`, closed: false }));
  },
  async remoteDisconnect(authority) {
    return mockRemotes.delete(authority);
  },
  async remoteReconnect(authority) {
    const key = /^(sftp|ftps?):\/\/[^/]+/.exec(authority)?.[0] ?? authority;
    mockRemotes.delete(key);
    const ssh = mockSsh.find((c) => (c.port === 22 ? `sftp://${c.user}@${c.host}` : `sftp://${c.user}@${c.host}:${c.port}`) === key);
    if (ssh) return this.sshConnect(ssh.id);
    const ftp = mockFtp.find((c) => `${c.tls === "none" ? "ftp" : "ftps"}://${c.user ? `${c.user}@` : ""}${c.host}${c.port === (c.tls === "implicit" ? 990 : 21) ? "" : `:${c.port}`}` === key);
    if (ftp) return this.ftpConnect(ftp.id);
    throw "catalog_not_found";
  },
  async decor(path, git) {
    const tags: Record<string, number[]> = {};
    for (const [p, ids] of mockTags) {
      const cut = p.lastIndexOf("/");
      if ((p.slice(0, cut) || "/") === path && ids.length) tags[p.slice(cut + 1)] = ids;
    }
    let info = null;
    if (git && path.startsWith("/home/dux/Proyectos")) {
      const entries: Record<string, string> = {};
      const l = [...listings.values()].reverse().find((x) => x.path === path);
      l?.entries.slice(0, 12).forEach((e, i) => {
        const st = ["modified", "untracked", "added", "clean", "ignored", "clean"][i % 6];
        if (st !== "clean") entries[fullName(e)] = st;
      });
      info = { branch: "main", detached: false, dir_state: "clean", entries };
    }
    return { tags, git: info };
  },
  async recentRecord(path) {
    const r = mockRecent.get(path) ?? { visits: 0, last: 0 };
    mockRecent.set(path, { visits: r.visits + 1, last: Math.floor(Date.now() / 1000) });
  },
  async recentDirs(limit) {
    return [...mockRecent.entries()].sort((a, b) => b[1].visits - a[1].visits || b[1].last - a[1].last).slice(0, limit).map(([path, r]) => ({ path, ...r }));
  },
  async shelfList() {
    return [...mockShelf];
  },
  async shelfAdd(id, indices) {
    const l = need(id);
    let added = 0;
    for (const i of indices) {
      const e = l.entries[i];
      if (!e) continue;
      const p = join(l.path, fullName(e));
      if (!mockShelf.includes(p)) { mockShelf.push(p); added++; }
    }
    return added;
  },
  async shelfRemove(paths) {
    const before = mockShelf.length;
    if (!paths.length) mockShelf.length = 0;
    else for (const p of paths) { const i = mockShelf.indexOf(p); if (i >= 0) mockShelf.splice(i, 1); }
    return before - mockShelf.length;
  },
  async tagsDefs() {
    return TAG_DEFS;
  },
  async tagsSet(id, indices, tag, on) {
    const l = need(id);
    let changed = 0;
    for (const i of indices) {
      const e = l.entries[i];
      if (!e) continue;
      const p = join(l.path, fullName(e));
      const ids = mockTags.get(p) ?? [];
      if (on && !ids.includes(tag)) { mockTags.set(p, [...ids, tag]); changed++; }
      if (!on && ids.includes(tag)) { mockTags.set(p, ids.filter((x) => x !== tag)); changed++; }
    }
    return changed;
  },
  async treeChildren(path, showHidden) {
    const base = path === "/" ? "" : path.replace(/\/$/, "");
    if (path === "/") return [{ name: "home", path: "/home", has_children: true, hidden: false, link: false }];
    if (path === "/home") return [{ name: "dux", path: "/home/dux", has_children: true, hidden: false, link: false }];
    return generate(path)
      .filter((e) => e.dir && (showHidden || !e.hidden))
      .map((e) => ({ name: e.name, path: `${base}/${e.name}`, has_children: e.name !== "target", hidden: e.hidden, link: false }));
  },
  async roots() {
    return {
      home: "/home/dux",
      roots: [
        { path: "/", label: "/", kind: "drive" },
        { path: "/media/dux/USB", label: "USB", kind: "removable" },
      ],
    };
  },
  async settingsNotes() {
    return { dropped: [] as string[], fresh: localStorage.getItem("dux.settings") == null };
  },
  async settingsLoad() {
    try {
      const raw = localStorage.getItem("dux.settings");
      if (raw) {
        const saved = JSON.parse(raw) as Partial<Settings>;
        const base = structuredClone(DEFAULT_SETTINGS);
        stored = {
          appearance: { ...base.appearance, ...saved.appearance },
          panels: { ...base.panels, ...saved.panels },
          interface: { ...base.interface, ...saved.interface },
          behavior: { ...base.behavior, ...saved.behavior },
          queue: { ...base.queue, ...saved.queue },
          terminal: { ...base.terminal, ...saved.terminal },
          connections: { ...base.connections, ...saved.connections },
          keys: saved.keys ?? {},
          favorites: saved.favorites ?? [],
          pinned_files: saved.pinned_files ?? [],
          syncs: saved.syncs ?? [],
          column_sets: saved.column_sets ?? [],
          view_modes: saved.view_modes ?? [],
          buttons: saved.buttons ?? [],
          user_menu: saved.user_menu ?? [],
          rename_presets: saved.rename_presets ?? [],
          searches: saved.searches ?? [],
          search: { ...base.search, ...saved.search },
          session: { ...base.session, ...saved.session },
        };
      }
    } catch {
      stored = structuredClone(DEFAULT_SETTINGS);
    }
    return structuredClone(stored);
  },
  async settingsSave(settings) {
    stored = structuredClone(settings);
    localStorage.setItem("dux.settings", JSON.stringify(stored));
    return structuredClone(stored);
  },
};
