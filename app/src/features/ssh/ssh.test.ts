import { describe, expect, it } from "vitest";

import { tail } from "./mask";

describe("tail", () => {
  it("deja ver solo el final de una huella con su prefijo", () => {
    expect(tail("SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU")).toBe("SHA256:…r4UvCOqU");
  });
  it("recorta una clave en base64 sin prefijo", () => {
    expect(tail("AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbie")).toBe("…BdwLWbie");
  });
  it("no toca lo que ya es corto", () => {
    expect(tail("SHA256:abc")).toBe("SHA256:abc");
    expect(tail("")).toBe("");
  });
});
