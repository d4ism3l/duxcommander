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

  it("sin texto o si el nombre cambia de longitud al pasar a minúsculas no resalta", () => {
    expect(matchRange("a.txt", "", "contains")).toBeNull();
    expect(matchRange("İstanbul", "stan", "contains")).toBeNull();
  });
});
