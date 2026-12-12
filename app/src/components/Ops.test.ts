import { describe, expect, it } from "vitest";

import { arrowTarget } from "./Ops";

describe("arrowTarget", () => {
  it("mueve el foco a izquierda y derecha dando la vuelta", () => {
    expect(arrowTarget(2, 1, "ArrowLeft")).toBe(0);
    expect(arrowTarget(2, 0, "ArrowLeft")).toBe(1);
    expect(arrowTarget(2, 1, "ArrowRight")).toBe(0);
    expect(arrowTarget(3, -1, "ArrowRight")).toBe(1);
    expect(arrowTarget(2, 0, "ArrowUp")).toBeNull();
    expect(arrowTarget(0, 0, "ArrowLeft")).toBeNull();
  });
});
