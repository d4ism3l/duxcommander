import type { ColumnField, Settings } from "./ipc";

/** Qué juego de columnas usa una pestaña: `null` según la ruta (modos de vista), `""` el
 *  predeterminado o el nombre de un juego. */
export type ColumnChoice = string | null;

export interface ResolvedColumns {
  /** Nombre del juego aplicado, o `null` si es el predeterminado. */
  set: string | null;
  /** El juego sale de un modo de vista que casa con la ruta. */
  auto: boolean;
  columns: ColumnField[];
}

const cache = new Map<string, RegExp>();

/** Máscara de ruta a expresión regular: `**` cualquier cosa, `*` y `?` sin cruzar `/`; sin distinguir
 *  mayúsculas y con `\` tratado como `/`. Una máscara que acaba en `/**` casa también con la carpeta. */
export function pathMask(mask: string): RegExp {
  const hit = cache.get(mask);
  if (hit) return hit;
  let m = mask.trim().replace(/\\/g, "/");
  const withSelf = m.endsWith("/**");
  if (withSelf) m = m.slice(0, -3);
  let re = "";
  for (let i = 0; i < m.length; i++) {
    const c = m[i];
    if (c === "*" && m[i + 1] === "*") {
      re += ".*";
      i++;
    } else if (c === "*") re += "[^/]*";
    else if (c === "?") re += "[^/]";
    else re += c.replace(/[.+^${}()|[\]\\]/g, "\\$&");
  }
  const out = new RegExp(`^${re}${withSelf ? "(/.*)?" : ""}/?$`, "i");
  if (cache.size > 500) cache.clear();
  cache.set(mask, out);
  return out;
}

export function pathMatches(mask: string, path: string): boolean {
  return pathMask(mask).test(path.replace(/\\/g, "/"));
}

/** Columnas del juego predeterminado, sacadas de los ajustes de paneles. */
export function defaultColumns(panels: Settings["panels"]): ColumnField[] {
  const out: ColumnField[] = [];
  if (panels.show_ext) out.push("ext");
  if (panels.show_size) out.push("size");
  if (panels.show_date) out.push("date");
  if (panels.show_attr) out.push("attr");
  if (panels.show_comment) out.push("comment");
  return out;
}

export function resolveColumns(settings: Settings, path: string, choice: ColumnChoice): ResolvedColumns {
  const byName = (name: string) => settings.column_sets.find((c) => c.name === name);
  if (choice) {
    const set = byName(choice);
    if (set) return { set: set.name, auto: false, columns: set.columns };
  }
  if (choice == null) {
    const rule = settings.view_modes.find((v) => pathMatches(v.mask, path));
    const set = rule && byName(rule.set);
    if (set) return { set: set.name, auto: true, columns: set.columns };
  }
  return { set: null, auto: false, columns: defaultColumns(settings.panels) };
}

/** `grid-template-columns` para el nombre y las columnas dadas: el nombre y el comentario reparten el ancho libre. */
export function gridTemplate(columns: ColumnField[]): string {
  return ["minmax(0, 1fr)", ...columns.map((c) => (c === "comment" ? "minmax(0, 0.8fr)" : "max-content"))].join(" ");
}

/** Primera línea de un comentario para la columna; el resto se ve en la descripción emergente. */
export function commentLine(comment: string | undefined): string {
  if (!comment) return "";
  const nl = comment.indexOf("\n");
  return nl < 0 ? comment : `${comment.slice(0, nl)} …`;
}
