import { describe, expect, it } from "vitest";

import { flattenGroups, wastedBytes } from "./Search";

describe("duplicados en la búsqueda", () => {
  const groups = [
    { size: 100, files: ["/a/x", "/b/x", "/c/x"] },
    { size: 10, files: ["/a/y", "/b/y"] },
  ];

  it("cada grupo es una cabecera seguida de sus ficheros", () => {
    const rows = flattenGroups(groups);
    expect(rows.map((r) => (r.kind === "group" ? `#${r.count}` : r.path))).toEqual(["#3", "/a/x", "/b/x", "/c/x", "#2", "/a/y", "/b/y"]);
    expect(rows[5]).toEqual({ kind: "file", group: 1, size: 10, path: "/a/y" });
  });

  it("lo recuperable deja una copia de cada grupo", () => {
    expect(wastedBytes(groups)).toBe(210);
    expect(wastedBytes([])).toBe(0);
  });
});
