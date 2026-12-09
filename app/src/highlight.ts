/** Resaltado de sintaxis ligero, línea a línea, para el visor. No ejecuta ni interpreta nada:
 * solo parte el texto en trozos con una clase. Los comentarios de bloque que cruzan líneas se
 * resaltan solo en la línea donde empiezan, a cambio de no tener estado entre líneas. */

export type TokenKind = "kw" | "str" | "num" | "com" | "type" | "plain";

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
};

const BY_EXT: Record<string, string> = {
  rs: "rust", js: "js", mjs: "js", cjs: "js", jsx: "js", ts: "js", tsx: "js", mts: "js",
  py: "py", pyw: "py", sh: "sh", bash: "sh", zsh: "sh", fish: "sh",
  c: "c", h: "c", cc: "c", cpp: "c", cxx: "c", hpp: "c", cs: "java", java: "java", kt: "java", scala: "java", swift: "java",
  go: "go", php: "php", sql: "sql", toml: "conf", ini: "conf", cfg: "conf", conf: "conf", yaml: "conf", yml: "conf", env: "conf",
  json: "json", jsonc: "js", css: "css", scss: "css", less: "css",
};

export function languageFor(fileName: string): string | null {
  const dot = fileName.lastIndexOf(".");
  const ext = dot > 0 ? fileName.slice(dot + 1).toLowerCase() : fileName.toLowerCase();
  if (fileName === "Dockerfile" || fileName === "Makefile") return "sh";
  return BY_EXT[ext] ?? null;
}

const IDENT_START = /[A-Za-z_$]/;
const IDENT = /[A-Za-z0-9_$]/;
const DIGIT = /[0-9]/;

/** Trozos de una línea. Las líneas muy largas no se resaltan, para no penalizar el desplazamiento. */
export function highlightLine(line: string, language: string): Token[] {
  const lang = LANGS[language];
  if (!lang || line.length > 4000) return [{ kind: "plain", text: line }];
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
