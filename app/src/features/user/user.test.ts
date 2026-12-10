import { describe, expect, it } from "vitest";

import { emptyItem, isSeparator, itemProblems } from "./store";

describe("botones y menú de usuario", () => {
  it("separadores y problemas al guardar", () => {
    const sep = { ...emptyItem(), title: "-" };
    const ok = { ...emptyItem(), title: "Editar", program: "code", args: '"%P%N"' };
    const cmd = { ...emptyItem(), title: "Copiar", command: "dux.ops.copy" };
    expect(isSeparator(sep)).toBe(true);
    expect(isSeparator({ ...sep, program: "x" })).toBe(false);
    expect(itemProblems([sep, ok, cmd])).toEqual([]);
    expect(itemProblems([{ ...ok, title: " " }, { ...emptyItem(), title: "x" }, { ...ok, args: '"%P' }, { ...cmd, command: "rm -rf" }])).toEqual([
      { key: "user.problem.title", n: 1 },
      { key: "user.problem.target", n: 2 },
      { key: "user.problem.quotes", n: 3 },
      { key: "user.problem.command", n: 4 },
    ]);
  });
});
