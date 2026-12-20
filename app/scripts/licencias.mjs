// Genera la lista de bibliotecas de terceros que van dentro de la aplicación: las crates de Rust
// que enlaza `duxcommander` (sin las de desarrollo ni las de compilación) y los paquetes npm de
// producción. Escribe `src/third-party.json` (para «Acerca de») y
// `src-tauri/THIRD-PARTY-LICENSES.txt` (textos completos, se instala con la aplicación).
// Uso: `pnpm licenses` desde `app/`.
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const app = join(dirname(fileURLToPath(import.meta.url)), "..");
const root = join(app, "..");
const LICENSE_FILE = /^(licen[cs]e|copying|notice|unlicense)([-._].*)?$/i;
const APACHE = /Apache License\s+Version 2\.0, January 2004/;
const APACHE_REF = "Apache License 2.0: texto completo al principio de este fichero.";
let apacheText = "";

function texts(dir) {
  let names = [];
  try {
    names = readdirSync(dir).filter((n) => LICENSE_FILE.test(n)).sort();
  } catch {
    return [];
  }
  return names.map((n) => readFileSync(join(dir, n), "utf8").replace(/\r\n/g, "\n").trim());
}

/** Con «MIT OR Apache-2.0» basta el texto MIT; el de Apache 2.0, igual en todas, va una sola vez arriba. */
function trim(license, found) {
  const others = found.filter((t) => !APACHE.test(t.slice(0, 600)));
  if (/\bMIT\b/.test(license ?? "") && /\bOR\b/.test(license ?? "") && others.length > 0) return others;
  return found.map((t) => {
    if (!APACHE.test(t.slice(0, 600))) return t;
    if (!apacheText) apacheText = t;
    return APACHE_REF;
  });
}

function guess(license, found) {
  if (license && license !== "Unknown") return license;
  const head = found.join("\n").slice(0, 200);
  if (/MIT License/i.test(head)) return "MIT";
  if (/ISC License/i.test(head)) return "ISC";
  return "Unknown";
}

function rust() {
  const meta = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--locked"], { cwd: root, maxBuffer: 1 << 28 }).toString());
  const byId = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const start = meta.packages.find((p) => p.name === "duxcommander" && p.source == null);
  const seen = new Set([start.id]);
  const todo = [start.id];
  while (todo.length) {
    const node = nodes.get(todo.pop());
    for (const dep of node?.deps ?? []) {
      if (!dep.dep_kinds.some((k) => k.kind == null) || seen.has(dep.pkg)) continue;
      seen.add(dep.pkg);
      todo.push(dep.pkg);
    }
  }
  return [...seen]
    .map((id) => byId.get(id))
    .filter((p) => p.source != null)
    .map((p) => {
      const found = trim(p.license, texts(dirname(p.manifest_path)));
      return { kind: "rust", name: p.name, version: p.version, license: guess(p.license ?? (p.license_file ? "ver fichero" : null), found), url: p.repository ?? "", texts: found };
    });
}

function npm() {
  const list = JSON.parse(execFileSync("pnpm", ["licenses", "list", "--prod", "--json"], { cwd: app, maxBuffer: 1 << 28 }).toString());
  return Object.values(list).flatMap((entries) =>
    entries.flatMap((e) =>
      e.versions.map((version, i) => {
        const found = trim(e.license, texts(e.paths[i] ?? e.paths[0]));
        return { kind: "npm", name: e.name, version, license: guess(e.license, found), url: e.homepage ?? "", texts: found };
      }),
    ),
  );
}

const all = [...rust(), ...npm()].sort((a, b) => a.kind.localeCompare(b.kind) || a.name.localeCompare(b.name) || a.version.localeCompare(b.version, undefined, { numeric: true }));

writeFileSync(join(app, "src/third-party.json"), JSON.stringify(all.map(({ kind, name, version, license, url }) => ({ kind, name, version, license, url })), null, 0) + "\n");

const groups = new Map();
for (const p of all) {
  const key = p.texts.join("\n\n---\n\n") || `(${p.license}; el paquete no trae el texto de la licencia)`;
  if (!groups.has(key)) groups.set(key, []);
  groups.get(key).push(`${p.name} ${p.version} (${p.kind}, ${p.license})`);
}
const out = ["Bibliotecas de terceros incluidas en DuxCommander y sus licencias.", "Generado con app/scripts/licencias.mjs; ver también NOTICE.", ""];
if (apacheText) out.push("=".repeat(78), "Apache License 2.0 (texto común)", "-".repeat(78), apacheText, "");
for (const [text, used] of groups) {
  out.push("=".repeat(78), used.join("\n"), "-".repeat(78), text, "");
}
writeFileSync(join(app, "src-tauri/THIRD-PARTY-LICENSES.txt"), out.join("\n"));
console.log(`${all.length} bibliotecas (${all.filter((p) => p.kind === "rust").length} Rust, ${all.filter((p) => p.kind === "npm").length} npm), ${groups.size} textos distintos; sin licencia conocida: ${all.filter((p) => p.license === "Unknown").map((p) => p.name).join(", ") || "ninguna"}`);
