import { describe, expect, it } from "vitest";

import { copySide, fitScale, stepZoom } from "./ViewerImage";

describe("visor de imágenes", () => {
  it("ajustar reduce lo grande y no amplía lo pequeño", () => {
    expect(fitScale(4000, 2000, 1000, 1000)).toBe(0.25);
    expect(fitScale(1000, 4000, 1000, 1000)).toBe(0.25);
    expect(fitScale(100, 50, 1000, 1000)).toBe(1);
    expect(fitScale(0, 50, 1000, 1000)).toBe(1);
  });

  it("el zoom avanza por pasos que pasan por el 100 % y respeta los topes", () => {
    expect(stepZoom(1, 1)).toBeCloseTo(1.25);
    expect(stepZoom(1.25, -1)).toBeCloseTo(1);
    expect(stepZoom(0.3, 1)).toBeCloseTo(Math.pow(1.25, -4));
    expect(stepZoom(32, 1)).toBe(32);
    expect(stepZoom(0.02, -1)).toBe(0.02);
  });

  it("la copia pedida no pasa del original ni del tope del backend", () => {
    expect(copySide(8000, 0.1, 1)).toBe(800);
    expect(copySide(8000, 0.1, 2)).toBe(1600);
    expect(copySide(8000, 1, 1)).toBe(4096);
    expect(copySide(300, 4, 2)).toBe(300);
  });
});
