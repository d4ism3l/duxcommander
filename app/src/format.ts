const UNITS = ["B", "kB", "MB", "GB", "TB", "PB"];

export function formatSize(bytes: number, format: "short" | "bytes", locale: string): string {
  if (format === "bytes") return new Intl.NumberFormat(locale).format(bytes);
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  const digits = unit === 0 || value >= 100 ? 0 : 1;
  return `${new Intl.NumberFormat(locale, { maximumFractionDigits: digits, minimumFractionDigits: digits }).format(value)} ${UNITS[unit]}`;
}

const pad = (n: number) => String(n).padStart(2, "0");

export function formatDate(
  ms: number | null,
  format: "iso" | "locale" | "relative",
  locale: string,
  now: number = Date.now(),
): string {
  if (ms == null) return "";
  const d = new Date(ms);
  if (format === "iso") {
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }
  if (format === "locale") {
    return new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "short" }).format(d);
  }
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: "auto", style: "short" });
  const diff = (ms - now) / 1000;
  const steps: [number, Intl.RelativeTimeFormatUnit][] = [
    [60, "second"], [3600, "minute"], [86400, "hour"], [2592000, "day"], [31536000, "month"],
  ];
  let prev = 1;
  for (const [limit, unit] of steps) {
    if (Math.abs(diff) < limit) return rtf.format(Math.round(diff / prev), unit);
    prev = limit;
  }
  return rtf.format(Math.round(diff / 31536000), "year");
}

/** Duración breve: `45 s`, `3:07`, `1:02:09`. */
export function formatDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "";
  const s = Math.round(seconds);
  if (s < 60) return `${s} s`;
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h > 0 ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

export function baseName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const i = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return i < 0 ? trimmed : trimmed.slice(i + 1);
}

/** `true` si la ruta es de un servidor conectado (`sftp://`, `ftp://` o `ftps://`). */
export function isRemotePath(path: string): boolean {
  return /^(?:sftp|ftps?):\/\//.test(path);
}

/** La ruta tal como se copia: en un servidor, la ruta dentro de él; en local, la misma. */
export function copyablePath(path: string): string {
  const m = /^(?:sftp|ftps?):\/\/[^/]+/.exec(path);
  return m ? path.slice(m[0].length) || "/" : path;
}

/** Trozos de una ruta para las migas: cada uno con su etiqueta y la ruta acumulada. */
export function pathCrumbs(path: string): { label: string; path: string }[] {
  const remote = /^((?:sftp|ftps?):\/\/[^/]+)(\/.*)?$/.exec(path);
  if (remote) {
    const base = remote[1];
    const crumbs = [{ label: base.replace(/^[a-z]+:\/\//, ""), path: `${base}/` }];
    let acc = base;
    for (const part of (remote[2] ?? "").split("/").filter(Boolean)) {
      acc = `${acc}/${part}`;
      crumbs.push({ label: part, path: acc });
    }
    return crumbs;
  }
  const win = /^[A-Za-z]:[\\/]/.test(path);
  const sep = win ? "\\" : "/";
  const parts = path.split(/[\\/]+/).filter(Boolean);
  const crumbs: { label: string; path: string }[] = [];
  if (!win) crumbs.push({ label: "/", path: "/" });
  let acc = win ? "" : "";
  parts.forEach((part, i) => {
    if (win) acc = i === 0 ? `${part}\\` : `${acc}${acc.endsWith("\\") ? "" : sep}${part}`;
    else acc = `${acc}/${part}`;
    crumbs.push({ label: part, path: acc });
  });
  return crumbs;
}

/** Normaliza un evento de teclado a una combinación como `Ctrl+Shift+T` o `F7`. */
export function comboFromEvent(e: { key: string; code?: string; ctrlKey: boolean; altKey: boolean; shiftKey: boolean; metaKey: boolean }): string | null {
  const key = e.key;
  if (["Control", "Shift", "Alt", "Meta", "AltGraph", "Dead", "Unidentified"].includes(key)) return null;
  let name = key;
  const numpad = e.code?.startsWith("Numpad") && "+-*/".includes(key);
  if (numpad) name = `Num${key}`;
  else if (key === " ") name = "Space";
  else if (key.length === 1) name = key.toUpperCase();
  else if (key === "ArrowUp") name = "Up";
  else if (key === "ArrowDown") name = "Down";
  else if (key === "ArrowLeft") name = "Left";
  else if (key === "ArrowRight") name = "Right";
  const withShift = e.shiftKey && (key.length !== 1 || e.ctrlKey || e.altKey || e.metaKey);
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", withShift && "Shift", e.metaKey && "Meta"].filter(Boolean);
  return [...mods, name].join("+");
}

const UNSAFE_CHARS = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g;

/**
 * Nombre apto para mostrar (SEC-14): los caracteres de control, invisibles y de dirección bidi se
 * sustituyen por su código visible (`⟨U+202E⟩`), para que un nombre no pueda disfrazar su
 * extensión ni romper la fila. Solo afecta a lo que se ve; las operaciones usan el nombre real.
 */
export function safeName(name: string): string {
  return name.replace(UNSAFE_CHARS, (c) => `⟨U+${c.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0")}⟩`);
}

export function isSuspiciousName(name: string): boolean {
  UNSAFE_CHARS.lastIndex = 0;
  const found = UNSAFE_CHARS.test(name);
  UNSAFE_CHARS.lastIndex = 0;
  return found;
}

/** Permisos Unix como `ls -l` (`rwxr-sr-t`) y en octal (`2755`). */
export function formatMode(mode: number): { text: string; octal: string } {
  const bit = (mask: number, ch: string) => (mode & mask ? ch : "-");
  const special = (exec: number, flag: number, on: string) => {
    if (!(mode & flag)) return bit(exec, "x");
    return mode & exec ? on : on.toUpperCase();
  };
  const text =
    bit(0o400, "r") + bit(0o200, "w") + special(0o100, 0o4000, "s") +
    bit(0o040, "r") + bit(0o020, "w") + special(0o010, 0o2000, "s") +
    bit(0o004, "r") + bit(0o002, "w") + special(0o001, 0o1000, "t");
  const octal = (mode & 0o7777).toString(8).padStart(mode & 0o7000 ? 4 : 3, "0");
  return { text, octal };
}
