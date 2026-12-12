import { describe, expect, it } from "vitest";

import { parseTable, prettyJson } from "./ViewerRich";

describe("vista con formato", () => {
  it("parte un CSV con comillas, comillas dobladas y saltos de línea dentro de un campo", () => {
    expect(parseTable('a,b\r\n1,"x, ""y"""\n2,"línea\nnueva"\n', ",")).toEqual([["a", "b"], ["1", 'x, "y"'], ["2", "línea\nnueva"]]);
    expect(parseTable("a\tb\n1\t2", "\t")).toEqual([["a", "b"], ["1", "2"]]);
  });

  it("indenta JSON y también un JSON por línea", () => {
    expect(prettyJson('{"a":[1,2]}')).toBe('{\n  "a": [\n    1,\n    2\n  ]\n}');
    expect(prettyJson('{"a":1}\n{"b":2}\n')).toBe('{\n  "a": 1\n}\n{\n  "b": 2\n}');
    expect(() => prettyJson("{roto")).toThrow(SyntaxError);
  });
});
