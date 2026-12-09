import { describe, expect, it } from "vitest";

import { highlightLine, languageFor } from "./highlight";

const kinds = (line: string, lang: string) => highlightLine(line, lang).filter((t) => t.kind !== "plain").map((t) => `${t.kind}:${t.text}`);

describe("resaltado", () => {
  it("elige el lenguaje por la extensión", () => {
    expect(languageFor("main.rs")).toBe("rust");
    expect(languageFor("App.TSX")).toBe("js");
    expect(languageFor("Cargo.toml")).toBe("conf");
    expect(languageFor("foto.png")).toBeNull();
  });

  it("separa palabras clave, cadenas, números y comentarios", () => {
    expect(kinds('let x = "hola // no" + 42; // fin', "rust")).toEqual(["kw:let", 'str:"hola // no"', "num:42", "com:// fin"]);
    expect(kinds("def f(): return None  # nada", "py")).toEqual(["kw:def", "kw:return", "kw:None", "com:# nada"]);
    expect(kinds("SELECT id FROM t -- x", "sql")).toEqual(["kw:SELECT", "kw:FROM", "com:-- x"]);
  });

  it("no rompe con cadenas sin cerrar, escapes ni comentarios de bloque", () => {
    expect(kinds('s = "a\\"b', "js")).toEqual(['str:"a\\"b']);
    expect(kinds("a /* b */ c", "c")).toEqual(["com:/* b */"]);
    expect(highlightLine("x1 = 2", "js").map((t) => t.text).join("")).toBe("x1 = 2");
  });

  it("conserva el texto exacto y no toca lenguajes desconocidos", () => {
    const line = "<script>alert(1)</script> 'x'";
    expect(highlightLine(line, "js").map((t) => t.text).join("")).toBe(line);
    expect(highlightLine(line, "nada")).toEqual([{ kind: "plain", text: line }]);
  });
});
