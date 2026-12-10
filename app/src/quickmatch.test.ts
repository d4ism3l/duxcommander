import { describe, expect, it } from "vitest";

import { matchRange } from "./components/QuickMatch";

describe("matchRange", () => {
  it("sitúa el texto según el modo, sin distinguir mayúsculas", () => {
    expect(matchRange("Informe.PDF", "inf", "start")).toEqual([0, 3]);
    expect(matchRange("Informe.PDF", "form", "start")).toBeNull();
    expect(matchRange("Informe.PDF", "FORM", "contains")).toEqual([2, 6]);
    expect(matchRange("Informe.PDF", ".pdf", "end")).toEqual([7, 11]);
    expect(matchRange("Informe.PDF", "inf", "end")).toBeNull();
  });

  it("no distingue acentos y resalta los caracteres originales", () => {
    expect(matchRange("Música", "mu", "start")).toEqual([0, 2]);
    expect(matchRange("cancion.mp3", "CIÓN", "contains")).toEqual([3, 7]);
    expect(matchRange("Árbol", "arb", "start")).toEqual([0, 3]);
    expect(matchRange("Ñandú.txt", "du.txt", "end")).toEqual([3, 9]);
    expect(matchRange("Me\u0301xico", "mex", "start")).toEqual([0, 4]);
    expect(matchRange("İstanbul", "stan", "contains")).toEqual([1, 5]);
  });

  it("sin texto no resalta", () => {
    expect(matchRange("a.txt", "", "contains")).toBeNull();
  });
});
