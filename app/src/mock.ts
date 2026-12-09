import { DEFAULT_SETTINGS } from "./defaults";
import type { Backend, Category, EntryDto, ListOptions, ListingInfo, OpProgress, Settings } from "./ipc";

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
const mockJobs = new Map<number, { paused: boolean; cancelled: boolean }>();
let nextId = 0;
let stored: Settings = structuredClone(DEFAULT_SETTINGS);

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
    if (/secreto[^/]*\.zip/.test(path) && target.password !== "1234") throw target.password ? "bad_password" : "need_password";
    path = path.replace(/\/+$/, "") || "/";
    let entries = generate(path);
    if (!options.show_hidden) entries = entries.filter((e) => !e.hidden);
    entries = sortEntries(entries, options);
    const id = ++nextId;
    listings.set(id, { path, entries });
    if (target.replace != null) listings.delete(target.replace);
    const dirs = entries.filter((e) => e.dir).length;
    const info: ListingInfo = {
      id, path,
      parent: path === "/" ? null : path.slice(0, path.lastIndexOf("/")) || "/",
      total: entries.length, dirs, files: entries.length - dirs,
      bytes: entries.reduce((s, e) => s + e.size, 0),
      selected: target.carry?.selected ?? [],
      cursor: target.carry?.cursor ?? null,
      archive: /\.(zip|7z|rar|tar|gz)(\/|$)/i.test(path),
      rejected: 0,
    };
    return info;
  },
  async listPage(id, offset, limit) {
    return need(id).entries.slice(offset, offset + Math.min(limit, 2000));
  },
  async listClose(id) {
    listings.delete(id);
  },
  async listFind(id, prefix, start) {
    const { entries } = need(id);
    const p = prefix.toLowerCase();
    for (let i = 0; i < entries.length; i++) {
      const j = (start + i) % entries.length;
      if (fullName(entries[j]).toLowerCase().startsWith(p)) return j;
    }
    return null;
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
    const hits = all.filter((e) => fullName(e).toLowerCase().includes(needle));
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
        errors: 0, done, cancelled: state.cancelled, truncated: false,
      });
      if (done) {
        clearInterval(timer);
        mockJobs.delete(id);
      }
    }, 120);
    return id;
  },
  async searchCancel(id) {
    const job = mockJobs.get(id);
    if (job) job.cancelled = true;
  },
  async viewOpen(id, index) {
    const e = need(id).entries[index];
    if (!e || e.dir) throw "is_a_directory";
    const kind = e.cat === "image" ? "image" : ["archive", "executable", "video", "audio", "other"].includes(e.cat) ? "binary" : "text";
    return { id: ++nextId, name: fullName(e), path: `/home/dux/${fullName(e)}`, size: 250_000 * 24, kind, mime: "text/plain", encoding: "UTF-8" };
  },
  async viewLines(_id, first, count) {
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
  async viewImage() {
    return "data:image/svg+xml;utf8," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200"><rect width="320" height="200" fill="#6a8"/><circle cx="160" cy="100" r="60" fill="#fc5"/></svg>');
  },
  async viewClose() {},
  async watchSet() {},
  async clipboardCopy(_id, indices) {
    return indices.length;
  },
  onChanged() {},
  async entryOpen() {},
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
    const state = { paused: false, cancelled: false };
    mockJobs.set(id, state);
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
      p.bytes_done = Math.min(total, p.bytes_done + step);
      const ratio = total ? p.bytes_done / total : (p.files_done + 1) / items.length;
      p.files_done = Math.min(items.length, Math.floor(ratio * items.length));
      p.current = fullName(items[Math.min(items.length - 1, p.files_done)]);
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
  async archiveCreate(r, onProgress) {
    return mockBackend.opsStart({ kind: "copy", id: r.id, indices: r.indices, conflict: "skip", toTrash: false }, onProgress);
  },
  async archiveExtractAll(r, onProgress) {
    return mockBackend.opsStart({ kind: "copy", id: r.id, indices: [r.index], conflict: r.conflict, toTrash: false }, onProgress);
  },
  async opsControl(id, action) {
    const job = mockJobs.get(id);
    if (!job) throw "job_gone";
    if (action === "cancel") job.cancelled = true;
    else job.paused = action === "pause";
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
          keys: saved.keys ?? {},
          favorites: saved.favorites ?? [],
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
