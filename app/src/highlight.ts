/** Resaltado de sintaxis ligero, línea a línea, para el visor. No ejecuta ni interpreta nada:
 * solo parte el texto en trozos con una clase. Los comentarios de bloque que cruzan líneas se
 * resaltan solo en la línea donde empiezan, a cambio de no tener estado entre líneas. */

export type TokenKind = "kw" | "str" | "num" | "com" | "type" | "plain" | "c0" | "c1" | "c2" | "c3" | "c4" | "c5";

export interface Token {
  kind: TokenKind;
  text: string;
}

interface Lang {
  keywords: Set<string>;
  line: string[];
  block?: [string, string];
  quotes: string;
  types?: boolean;
}

const words = (s: string) => new Set(s.split(/\s+/).filter(Boolean));

const C_LIKE = "if else for while do switch case break continue return default goto sizeof struct union enum typedef static const volatile extern inline void";
const LANGS: Record<string, Lang> = {
  rust: {
    keywords: words("as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while"),
    line: ["//"], block: ["/*", "*/"], quotes: "\"", types: true,
  },
  js: {
    keywords: words("async await break case catch class const continue debugger default delete do else export extends false finally for from function if import in instanceof interface let new null of return static super switch this throw true try type typeof undefined var void while yield enum implements readonly as"),
    line: ["//"], block: ["/*", "*/"], quotes: "\"'`", types: true,
  },
  py: {
    keywords: words("and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield self"),
    line: ["#"], quotes: "\"'", types: true,
  },
  sh: { keywords: words("if then else elif fi for while do done case esac in function return local export readonly set unset echo exit"), line: ["#"], quotes: "\"'" },
  c: { keywords: words(`${C_LIKE} int char long short float double signed unsigned bool true false class public private protected virtual template typename namespace using new delete this nullptr include define`), line: ["//"], block: ["/*", "*/"], quotes: "\"'", types: true },
  java: { keywords: words("abstract boolean break byte case catch char class const continue default do double else enum extends final finally float for if implements import instanceof int interface long native new null package private protected public return short static super switch synchronized this throw throws transient true false try void volatile while var record"), line: ["//"], block: ["/*", "*/"], quotes: "\"'", types: true },
  go: { keywords: words("break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var true false nil"), line: ["//"], block: ["/*", "*/"], quotes: "\"'`", types: true },
  php: { keywords: words("abstract and array as break case catch class clone const continue declare default do echo else elseif empty extends final finally fn for foreach function global if implements include instanceof interface isset list match namespace new null or print private protected public readonly require return static switch throw trait true false try use var while yield"), line: ["//", "#"], block: ["/*", "*/"], quotes: "\"'", types: true },
  sql: { keywords: words("select from where insert into values update set delete create table alter drop index join left right inner outer on group by order having limit offset and or not null as distinct union all primary key foreign references default view"), line: ["--"], block: ["/*", "*/"], quotes: "'\"" },
  conf: { keywords: words("true false null yes no on off"), line: ["#", ";"], quotes: "\"'" },
  json: { keywords: words("true false null"), line: [], quotes: "\"" },
  css: { keywords: words("important media import from to"), line: [], block: ["/*", "*/"], quotes: "\"'" },
  mermaid: {
    keywords: words(
      "graph flowchart sequenceDiagram classDiagram stateDiagram stateDiagram-v2 erDiagram gantt pie journey gitGraph mindmap timeline quadrantChart requirementDiagram C4Context sankey-beta xychart-beta block-beta " +
        "subgraph end direction TD TB BT LR RL participant actor note over left right of loop alt else opt par and critical break rect activate deactivate autonumber " +
        "class classDef style linkStyle click state title section dateFormat axisFormat excludes todayMarker commit branch checkout merge",
    ),
    line: ["%%"], quotes: "\"",
  },
};

const BY_EXT: Record<string, string> = {
  rust: "rust", python: "py", javascript: "js", typescript: "js", shell: "sh", console: "sh", golang: "go", kotlin: "java", csharp: "java", postgresql: "sql", mysql: "sql",
  md: "md", markdown: "md", mdx: "md", mkd: "md", mmd: "mermaid", mermaid: "mermaid", csv: "csv", tsv: "tsv", tab: "tsv",
  config: "conf", properties: "conf", cnf: "conf", service: "conf", desktop: "conf", editorconfig: "conf", gitignore: "conf", gitattributes: "conf", dockerignore: "conf", npmrc: "conf",
  jsonl: "json", ndjson: "json", geojson: "json", json5: "js", webmanifest: "json", bashrc: "sh", zshrc: "sh", profile: "sh", bash_profile: "sh", ps1: "sh",
  rs: "rust", js: "js", mjs: "js", cjs: "js", jsx: "js", ts: "js", tsx: "js", mts: "js",
  py: "py", pyw: "py", sh: "sh", bash: "sh", zsh: "sh", fish: "sh",
  c: "c", h: "c", cc: "c", cpp: "c", cxx: "c", hpp: "c", cs: "java", java: "java", kt: "java", scala: "java", swift: "java",
  go: "go", php: "php", sql: "sql", toml: "conf", ini: "conf", cfg: "conf", conf: "conf", yaml: "yaml", yml: "yaml", env: "conf",
  json: "json", jsonc: "js", css: "css", scss: "css", less: "css",
};

const BY_NAME: Record<string, string> = {
  dockerfile: "sh", containerfile: "sh", makefile: "sh", gnumakefile: "sh", jenkinsfile: "java", vagrantfile: "py", ".env": "conf", "readme": "md", "changelog": "md",
};

/** Lenguaje de un fichero por su nombre: la extensión, o el nombre entero si no la tiene
 * (`.bashrc`, `Dockerfile`, `.env.local`). */
export function languageFor(fileName: string): string | null {
  const name = fileName.toLowerCase();
  if (BY_NAME[name]) return BY_NAME[name];
  if (name.startsWith(".env.") || name.startsWith("dockerfile.")) return name.startsWith(".env") ? "conf" : "sh";
  const dot = name.lastIndexOf(".");
  const ext = dot >= 0 ? name.slice(dot + 1) : name;
  return BY_EXT[ext] ?? null;
}

const MERMAID_START = /^(graph|flowchart|sequenceDiagram|classDiagram|stateDiagram(-v2)?|erDiagram|gantt|pie|journey|gitGraph|mindmap|timeline|quadrantChart|requirementDiagram|C4Context|sankey-beta|xychart-beta|block-beta)\b/;

/** Lenguaje por el contenido, para ficheros cuyo nombre no lo dice: la línea `#!`, `<?php`, el
 * aspecto de JSON, YAML, Markdown, Mermaid, INI o una tabla separada por comas o tabuladores. */
export function sniffLanguage(lines: string[]): string | null {
  const head = lines.slice(0, 40);
  const first = head.find((l) => l.trim() !== "")?.trim() ?? "";
  if (first.startsWith("#!")) {
    if (/\b(ba|z|k|da|fi)?sh\b/.test(first)) return "sh";
    if (/python/.test(first)) return "py";
    if (/\b(node|deno|bun)\b/.test(first)) return "js";
    if (/\bphp\b/.test(first)) return "php";
    if (/\b(perl|ruby)\b/.test(first)) return "py";
    return "sh";
  }
  if (first.startsWith("<?php")) return "php";
  if (MERMAID_START.test(first)) return "mermaid";
  if (/^[[{]/.test(first) && /^[[{]\s*("|\{|\[|\]|\}|[-0-9]|true|false|null|$)/.test(first)) return "json";
  if (first === "---" || head.filter((l) => /^[A-Za-z_][\w.-]*:(\s|$)/.test(l)).length >= 3) return "yaml";
  if (/^#{1,6}\s/.test(first) || head.some((l) => /^```/.test(l)) || head.filter((l) => /^(\s*[-*+]\s|#{1,6}\s|>\s)/.test(l)).length >= 3) return "md";
  if (/^\[[^\]]+\]$/.test(first) && head.some((l) => /^\s*[\w.-]+\s*[=:]/.test(l))) return "conf";
  const rows = head.filter((l) => l.trim() !== "").slice(0, 10);
  if (rows.length >= 2) {
    for (const [sep, lang] of [["\t", "tsv"], [",", "csv"], [";", "csv"]] as const) {
      const counts = rows.map((l) => splitFields(l, sep).length);
      if (counts[0] >= 2 && counts.every((c) => c === counts[0])) return lang;
    }
  }
  return null;
}

/** Separador de una línea CSV: el que más campos da entre coma y punto y coma. */
export function csvSeparator(line: string): string {
  return splitFields(line, ";").length > splitFields(line, ",").length ? ";" : ",";
}

/** Campos de una línea separada por `sep`, respetando comillas dobles (sin quitarlas). */
export function splitFields(line: string, sep: string): string[] {
  const out: string[] = [];
  let field = "";
  let quoted = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (c === '"') quoted = !quoted;
    if (c === sep && !quoted) {
      out.push(field);
      field = "";
    } else field += c;
  }
  out.push(field);
  return out;
}

function fieldTokens(line: string, sep: string): Token[] {
  const out: Token[] = [];
  splitFields(line, sep).forEach((f, i) => {
    if (i > 0) out.push({ kind: "plain", text: sep });
    if (f) out.push({ kind: `c${i % 6}` as TokenKind, text: f });
  });
  return out;
}

function yamlTokens(line: string): Token[] {
  if (/^\s*#/.test(line)) return [{ kind: "com", text: line }];
  if (/^(---|\.\.\.)\s*$/.test(line)) return [{ kind: "kw", text: line }];
  const m = /^(\s*(?:-\s+)*)([^\s#"'][^:#]*?|"[^"]*"|'[^']*')(:)(?=\s|$)/.exec(line);
  if (!m) return highlightLine(line, "conf");
  const rest = line.slice(m[0].length);
  const out: Token[] = [];
  if (m[1]) out.push({ kind: "plain", text: m[1] });
  out.push({ kind: "type", text: m[2] }, { kind: "plain", text: m[3] });
  return out.concat(highlightLine(rest, "conf"));
}

const MD_INLINE = /(`[^`]+`)|(\*\*[^*]+\*\*|__[^_]+__)|(\*[^*\s][^*]*\*|_[^_\s][^_]*_)|(!?\[[^\]]*\]\([^)]*\))/g;

function markdownTokens(line: string): Token[] {
  if (/^\s*#{1,6}\s/.test(line) || /^\s*(=+|-{3,}|\*{3,})\s*$/.test(line)) return [{ kind: "kw", text: line }];
  if (/^\s*(```|~~~)/.test(line)) return [{ kind: "str", text: line }];
  if (/^\s*>/.test(line)) return [{ kind: "com", text: line }];
  const out: Token[] = [];
  let rest = line;
  const marker = /^(\s*(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?)/.exec(rest);
  if (marker) {
    out.push({ kind: "num", text: marker[1] });
    rest = rest.slice(marker[1].length);
  }
  let last = 0;
  for (const m of rest.matchAll(MD_INLINE)) {
    const at = m.index ?? 0;
    if (at > last) out.push({ kind: "plain", text: rest.slice(last, at) });
    out.push({ kind: m[1] ? "str" : m[4] ? "type" : "kw", text: m[0] });
    last = at + m[0].length;
  }
  if (last < rest.length) out.push({ kind: "plain", text: rest.slice(last) });
  return out;
}

const IDENT_START = /[A-Za-z_$]/;
const IDENT = /[A-Za-z0-9_$]/;
const DIGIT = /[0-9]/;

/** Trozos de una línea. Las líneas muy largas no se resaltan, para no penalizar el desplazamiento. */
export function highlightLine(line: string, language: string): Token[] {
  if (line.length > 4000) return [{ kind: "plain", text: line }];
  if (language === "yaml") return yamlTokens(line);
  if (language === "md") return markdownTokens(line);
  if (language === "csv") return fieldTokens(line, csvSeparator(line));
  if (language === "tsv") return fieldTokens(line, "\t");
  const lang = LANGS[language];
  if (!lang) return [{ kind: "plain", text: line }];
  const out: Token[] = [];
  let plain = "";
  const flush = () => {
    if (plain) out.push({ kind: "plain", text: plain });
    plain = "";
  };
  const push = (kind: TokenKind, text: string) => {
    flush();
    out.push({ kind, text });
  };
  let i = 0;
  while (i < line.length) {
    const c = line[i];
    const lineComment = lang.line.find((m) => line.startsWith(m, i));
    if (lineComment && !(lineComment === "#" && language === "php" && line[i + 1] === "[")) {
      push("com", line.slice(i));
      break;
    }
    if (lang.block && line.startsWith(lang.block[0], i)) {
      const end = line.indexOf(lang.block[1], i + lang.block[0].length);
      const stop = end < 0 ? line.length : end + lang.block[1].length;
      push("com", line.slice(i, stop));
      i = stop;
      continue;
    }
    if (lang.quotes.includes(c)) {
      let j = i + 1;
      while (j < line.length && line[j] !== c) j += line[j] === "\\" ? 2 : 1;
      const stop = Math.min(line.length, j + 1);
      push("str", line.slice(i, stop));
      i = stop;
      continue;
    }
    if (DIGIT.test(c) && !IDENT.test(line[i - 1] ?? " ")) {
      let j = i + 1;
      while (j < line.length && /[0-9A-Fa-fxXoObB_.]/.test(line[j])) j++;
      push("num", line.slice(i, j));
      i = j;
      continue;
    }
    if (IDENT_START.test(c)) {
      let j = i + 1;
      while (j < line.length && IDENT.test(line[j])) j++;
      const word = line.slice(i, j);
      const key = language === "sql" ? word.toLowerCase() : word;
      if (lang.keywords.has(key)) push("kw", word);
      else if (lang.types && /^[A-Z][a-z0-9]/.test(word)) push("type", word);
      else plain += word;
      i = j;
      continue;
    }
    plain += c;
    i++;
  }
  flush();
  return out;
}
