import { describe, expect, it } from "vitest";

import { filterApps } from "./OpenWith";

describe("filterApps", () => {
  const apps = [
    { name: "Editor de texto", comment: "Editar archivos" },
    { name: "Visor de imágenes", comment: null },
    { name: "Firefox", comment: "Navegar por la web" },
  ];
  it("busca en nombre y descripción sin mayúsculas ni acentos", () => {
    expect(filterApps(apps, "  ").length).toBe(3);
    expect(filterApps(apps, "IMAGENES").map((a) => a.name)).toEqual(["Visor de imágenes"]);
    expect(filterApps(apps, "web").map((a) => a.name)).toEqual(["Firefox"]);
    expect(filterApps(apps, "zzz")).toEqual([]);
  });
});
