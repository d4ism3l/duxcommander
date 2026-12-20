import { describe, expect, it } from "vitest";
import { CATALOGS } from "./i18n";
import { systemLanguage } from "./store/settings";

const SAME_IN_ALL = ["size.dir", "size.link", "opt.iso", "search.name.hint"];

describe("idiomas", () => {
  it("el inglés tiene todos los textos del español salvo los que no cambian con el idioma", () => {
    const missing = Object.keys(CATALOGS.es).filter((k) => !(k in CATALOGS.en) && !SAME_IN_ALL.includes(k));
    expect(missing).toEqual([]);
  });

  it("el inglés no tiene textos que no existan en español", () => {
    expect(Object.keys(CATALOGS.en).filter((k) => !(k in CATALOGS.es))).toEqual([]);
  });

  it("los dos idiomas usan las mismas variables en cada texto", () => {
    const vars = (text: string) => [...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();
    const differ = Object.keys(CATALOGS.en).filter((k) => JSON.stringify(vars(CATALOGS.es[k] ?? "")) !== JSON.stringify(vars(CATALOGS.en[k] ?? "")));
    expect(differ).toEqual([]);
  });

  it("el idioma del sistema elige español o inglés", () => {
    expect(systemLanguage(["es-ES", "en"])).toBe("es");
    expect(systemLanguage(["es-419"])).toBe("es");
    expect(systemLanguage(["de-DE", "es"])).toBe("en");
    expect(systemLanguage([])).toBe("es");
  });
});
