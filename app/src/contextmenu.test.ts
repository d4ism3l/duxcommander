import { describe, expect, it } from "vitest";

import { COMMANDS, contextMenuFor, registerCommands, type ContextItem, type ContextTarget } from "./commands";
import { FEATURE_COMMANDS } from "./features/commands-all";

registerCommands(FEATURE_COMMANDS);

const base: ContextTarget = { entry: true, dir: false, archive: false, inArchive: false, remote: false };
const ids = (items: ContextItem[]) => items.flatMap((i) => (i == null ? [] : typeof i === "string" ? [i] : i.items));
const subs = (items: ContextItem[]) => items.flatMap((i) => (i != null && typeof i !== "string" ? [i.sub] : []));

describe("menú contextual de ficheros", () => {
  it("todos sus comandos existen", () => {
    const known = new Set(COMMANDS.map((c) => c.id));
    expect(ids(contextMenuFor(base)).filter((id) => !known.has(id))).toEqual([]);
  });

  it("sobre un fichero local: comprimir, herramientas, enlaces y etiquetas en submenús; sin descomprimir si no es comprimido", () => {
    const menu = contextMenuFor(base);
    expect(subs(menu)).toEqual(["ctx.archive", "ctx.tools", "ctx.links", "ctx.tags"]);
    expect(ids(menu)).toContain("dux.archive.pack");
    expect(ids(menu)).not.toContain("dux.archive.unpack");
    expect(ids(contextMenuFor({ ...base, archive: true }))).toContain("dux.archive.unpack");
  });

  it("sobre una carpeta no salen ver, editar ni dividir", () => {
    const menu = ids(contextMenuFor({ ...base, dir: true }));
    for (const id of ["dux.entry.view", "dux.entry.edit", "dux.tools.split"]) expect(menu).not.toContain(id);
    expect(menu).toContain("dux.archive.pack");
  });

  it("dentro de un comprimido solo lo que no escribe; en remoto nada de enlaces ni etiquetas", () => {
    const inside = ids(contextMenuFor({ ...base, inArchive: true }));
    for (const id of ["dux.ops.delete", "dux.clip.paste", "dux.ops.mkdir", "dux.tag.1"]) expect(inside).not.toContain(id);
    expect(inside).toContain("dux.ops.copy");
    const remote = contextMenuFor({ ...base, remote: true });
    expect(subs(remote)).not.toContain("ctx.links");
    expect(subs(remote)).not.toContain("ctx.tags");
  });

  it("en un comprimido editable se puede borrar, renombrar, mover, pegar y crear carpetas, pero no etiquetar ni comprimir", () => {
    const inside = ids(contextMenuFor({ ...base, inArchive: true, archiveWritable: true }));
    for (const id of ["dux.ops.delete", "dux.ops.rename", "dux.ops.move", "dux.clip.paste", "dux.ops.mkdir"]) expect(inside).toContain(id);
    for (const id of ["dux.tag.1", "dux.archive.pack", "dux.ops.attrs", "dux.ops.symlink"]) expect(inside).not.toContain(id);
  });

  it("comprobar sale sobre un comprimido, también si está dentro de otro; descomprimir solo en el disco", () => {
    expect(ids(contextMenuFor(base))).not.toContain("dux.archive.test");
    expect(ids(contextMenuFor({ ...base, archive: true }))).toContain("dux.archive.test");
    const nested = ids(contextMenuFor({ ...base, archive: true, inArchive: true }));
    expect(nested).toContain("dux.archive.test");
    expect(nested).not.toContain("dux.archive.unpack");
  });

  it("sin elemento bajo el cursor: pegar, carpeta nueva y refrescar, sin separadores al principio, al final ni repetidos", () => {
    const menu = contextMenuFor({ ...base, entry: false });
    expect(ids(menu)).toEqual(expect.arrayContaining(["dux.clip.paste", "dux.ops.mkdir", "dux.view.refresh"]));
    expect(ids(menu)).not.toContain("dux.ops.copy");
    expect(menu[0]).not.toBeNull();
    expect(menu[menu.length - 1]).not.toBeNull();
    expect(menu.some((m, i) => m == null && menu[i + 1] == null)).toBe(false);
  });
});
