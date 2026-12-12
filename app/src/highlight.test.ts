import { describe, expect, it } from "vitest";

import { highlightLine, languageFor, sniffLanguage } from "./highlight";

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

  it("reconoce por el nombre los formatos con vista propia y los ficheros sin extensión", () => {
    expect(languageFor("README.md")).toBe("md");
    expect(languageFor("flujo.mmd")).toBe("mermaid");
    expect(languageFor("ventas.CSV")).toBe("csv");
    expect(languageFor("medidas.tsv")).toBe("tsv");
    expect(languageFor("app.yml")).toBe("yaml");
    expect(languageFor("web.config")).toBe("conf");
    expect(languageFor(".bashrc")).toBe("sh");
    expect(languageFor(".env.local")).toBe("conf");
    expect(languageFor("Dockerfile")).toBe("sh");
    expect(languageFor("eventos.jsonl")).toBe("json");
  });

  it("reconoce por el contenido lo que el nombre no dice", () => {
    expect(sniffLanguage(["#!/usr/bin/env bash", "echo hola"])).toBe("sh");
    expect(sniffLanguage(["#!/usr/bin/python3", "print(1)"])).toBe("py");
    expect(sniffLanguage(["#!/usr/bin/env node"])).toBe("js");
    expect(sniffLanguage(["<?php", "echo 1;"])).toBe("php");
    expect(sniffLanguage(['{"a": 1,', '"b": 2}'])).toBe("json");
    expect(sniffLanguage(["---", "a: 1"])).toBe("yaml");
    expect(sniffLanguage(["nombre: x", "puerto: 1", "tls: true"])).toBe("yaml");
    expect(sniffLanguage(["# Título", "", "texto"])).toBe("md");
    expect(sniffLanguage(["graph TD", "A-->B"])).toBe("mermaid");
    expect(sniffLanguage(["[general]", "clave = valor"])).toBe("conf");
    expect(sniffLanguage(["a,b,c", '1,"x, y",3', "4,5,6"])).toBe("csv");
    expect(sniffLanguage(["a\tb", "1\t2"])).toBe("tsv");
    expect(sniffLanguage(["hola mundo", "otra línea"])).toBeNull();
  });

  it("colorea YAML, Markdown y columnas de CSV", () => {
    expect(kinds("  puerto: 8080 # http", "yaml")).toEqual(["type:puerto", "num:8080", "com:# http"]);
    expect(kinds("## Título", "md")).toEqual(["kw:## Título"]);
    expect(kinds("- usa `cargo` y **ya**", "md")).toEqual(["num:- ", "str:`cargo`", "kw:**ya**"]);
    expect(kinds('1,"a, b",3', "csv")).toEqual(["c0:1", 'c1:"a, b"', "c2:3"]);
    expect(kinds("graph LR %% nota", "mermaid")).toEqual(["kw:graph", "kw:LR", "com:%% nota"]);
  });
});
