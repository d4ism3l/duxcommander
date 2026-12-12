import { describe, expect, it } from "vitest";

import { baseName, comboFromEvent, formatDate, formatMode, formatSize, isSuspiciousName, pathCrumbs, safeName } from "./format";
import { PALETTES, contrast, resolveTokens } from "./palettes";

const ev = (key: string, mods: Partial<{ ctrlKey: boolean; altKey: boolean; shiftKey: boolean; metaKey: boolean }> = {}) => ({
  key, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods,
});

describe("comboFromEvent", () => {
  it("nombra teclas y modificadores en un orden fijo", () => {
    expect(comboFromEvent(ev("t", { ctrlKey: true }))).toBe("Ctrl+T");
    expect(comboFromEvent(ev("P", { ctrlKey: true, shiftKey: true }))).toBe("Ctrl+Shift+P");
    expect(comboFromEvent(ev("Tab", { ctrlKey: true, shiftKey: true }))).toBe("Ctrl+Shift+Tab");
    expect(comboFromEvent(ev("ArrowLeft", { altKey: true }))).toBe("Alt+Left");
    expect(comboFromEvent(ev(" "))).toBe("Space");
    expect(comboFromEvent(ev("F7"))).toBe("F7");
  });

  it("una mayúscula tecleada sin otros modificadores no lleva Shift y un modificador solo no es combinación", () => {
    expect(comboFromEvent(ev("A", { shiftKey: true }))).toBe("A");
    expect(comboFromEvent(ev("Control", { ctrlKey: true }))).toBeNull();
  });
});

describe("rutas", () => {
  it("trocea rutas de Unix y de Windows", () => {
    expect(pathCrumbs("/home/ana/docs")).toEqual([
      { label: "/", path: "/" },
      { label: "home", path: "/home" },
      { label: "ana", path: "/home/ana" },
      { label: "docs", path: "/home/ana/docs" },
    ]);
    expect(pathCrumbs("/")).toEqual([{ label: "/", path: "/" }]);
    expect(pathCrumbs("C:\\Users\\ana")).toEqual([
      { label: "C:", path: "C:\\" },
      { label: "Users", path: "C:\\Users" },
      { label: "ana", path: "C:\\Users\\ana" },
    ]);
  });

  it("trocea rutas de un servidor sin perder el esquema", () => {
    expect(pathCrumbs("sftp://ana@srv:2222/home/ana")).toEqual([
      { label: "ana@srv:2222", path: "sftp://ana@srv:2222/" },
      { label: "home", path: "sftp://ana@srv:2222/home" },
      { label: "ana", path: "sftp://ana@srv:2222/home/ana" },
    ]);
    expect(pathCrumbs("sftp://srv/")).toEqual([{ label: "srv", path: "sftp://srv/" }]);
  });

  it("baseName ignora el separador final", () => {
    expect(baseName("/home/ana/")).toBe("ana");
    expect(baseName("C:\\Users\\ana")).toBe("ana");
    expect(baseName("/")).toBe("");
  });
});

describe("formatos", () => {
  it("tamaño abreviado y en bytes", () => {
    expect(formatSize(0, "short", "es-ES")).toBe("0 B");
    expect(formatSize(1536, "short", "es-ES")).toBe("1,5 kB");
    expect(formatSize(250 * 1024 * 1024, "short", "es-ES")).toBe("250 MB");
    expect(formatSize(1234567, "bytes", "es-ES")).toBe("1.234.567");
  });

  it("fecha ISO local y fecha ausente", () => {
    expect(formatDate(new Date(2026, 11, 9, 14, 5).getTime(), "iso", "es-ES")).toBe("2026-12-09 14:05");
    expect(formatDate(null, "iso", "es-ES")).toBe("");
  });
});

describe("paletas", () => {
  const HEX = /^#[0-9a-f]{6}$/i;

  it("el texto principal y el secundario cumplen AA (4,5:1) sobre el panel en cada paleta y modo", () => {
    for (const p of PALETTES) {
      for (const mode of ["dark", "light"] as const) {
        const k = p[mode];
        if (!HEX.test(k.panel)) continue;
        for (const [name, color] of [["text", k.text], ["text2", k.text2]] as const) {
          if (!HEX.test(color)) continue;
          expect(contrast(color, k.panel), `${p.id}/${mode}/${name}`).toBeGreaterThanOrEqual(4.5);
        }
      }
    }
  });

  it("el texto sobre el acento cumple AA en cada paleta y modo", () => {
    for (const p of PALETTES) {
      for (const mode of ["dark", "light"] as const) {
        const k = p[mode];
        if (!HEX.test(k.accent) || !HEX.test(k.accentText)) continue;
        expect(contrast(k.accent, k.accentText), `${p.id}/${mode}`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("un acento del usuario recibe texto legible y uno inválido se ignora", () => {
    expect(resolveTokens("dux", true, "#FFEE00").accentText).toBe("#000000");
    expect(resolveTokens("dux", true, "#10206A").accentText).toBe("#FFFFFF");
    expect(resolveTokens("nord", true, "rojo").accent).toBe("#88C0D0");
  });
});

describe("nombres seguros", () => {
  it("muestra los controles de dirección y de línea como códigos visibles", () => {
    expect(safeName("factura\u202Efdp.exe")).toBe("factura⟨U+202E⟩fdp.exe");
    expect(safeName("a\nb\u0007")).toBe("a⟨U+000A⟩b⟨U+0007⟩");
    expect(safeName("doc\u200B.txt")).toBe("doc⟨U+200B⟩.txt");
  });

  it("deja intactos los nombres normales, acentos y emojis incluidos", () => {
    expect(safeName("Música 🎵 <b>x</b>.mp3")).toBe("Música 🎵 <b>x</b>.mp3");
    expect(isSuspiciousName("Música.mp3")).toBe(false);
    expect(isSuspiciousName("x\u202Ey")).toBe(true);
    expect(isSuspiciousName("x\u202Ey")).toBe(true);
  });
});

describe("formatMode", () => {
  it("escribe los permisos como ls y en octal", () => {
    expect(formatMode(0o755)).toEqual({ text: "rwxr-xr-x", octal: "755" });
    expect(formatMode(0o640)).toEqual({ text: "rw-r-----", octal: "640" });
    expect(formatMode(0o4755)).toEqual({ text: "rwsr-xr-x", octal: "4755" });
    expect(formatMode(0o2640)).toEqual({ text: "rw-r-S---", octal: "2640" });
    expect(formatMode(0o1777)).toEqual({ text: "rwxrwxrwt", octal: "1777" });
  });
});
