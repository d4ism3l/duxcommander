import type { ITheme } from "@xterm/xterm";

import type { TerminalSettings, TermTheme } from "../../ipc";

type Palette = Required<Pick<ITheme, "background" | "foreground" | "cursor" | "selectionBackground">> & ITheme;

const ANSI_LIGHT: ITheme = {
  black: "#1e1e1e", red: "#c42b1c", green: "#107c10", yellow: "#8a6d00", blue: "#005fb8", magenta: "#8a3ffc", cyan: "#00788a", white: "#6e6e6e",
  brightBlack: "#5a5a5a", brightRed: "#e0362c", brightGreen: "#0e9a0e", brightYellow: "#a58300", brightBlue: "#2b7bd6", brightMagenta: "#a05cff", brightCyan: "#0096ad", brightWhite: "#8a8a8a",
};

const ANSI_DARK: ITheme = {
  black: "#2c2c2c", red: "#ff7b72", green: "#7ee787", yellow: "#e3b341", blue: "#60cdff", magenta: "#d2a8ff", cyan: "#76e3ea", white: "#d0d0d0",
  brightBlack: "#7a7a7a", brightRed: "#ffa198", brightGreen: "#aff5b4", brightYellow: "#f8e3a1", brightBlue: "#a5d6ff", brightMagenta: "#e2c5ff", brightCyan: "#b3f0ff", brightWhite: "#ffffff",
};

const SOLARIZED_ANSI: ITheme = {
  black: "#073642", red: "#dc322f", green: "#859900", yellow: "#b58900", blue: "#268bd2", magenta: "#d33682", cyan: "#2aa198", white: "#eee8d5",
  brightBlack: "#586e75", brightRed: "#cb4b16", brightGreen: "#93a1a1", brightYellow: "#657b83", brightBlue: "#839496", brightMagenta: "#6c71c4", brightCyan: "#93a1a1", brightWhite: "#fdf6e3",
};

/** Esquemas fijos; `app` se calcula a partir del tema de la aplicación. */
const FIXED: Record<Exclude<TermTheme, "app">, Palette> = {
  dark: { ...ANSI_DARK, background: "#1c1c1c", foreground: "#e6e6e6", cursor: "#60cdff", selectionBackground: "rgba(96, 205, 255, 0.3)" },
  light: { ...ANSI_LIGHT, background: "#fbfbfb", foreground: "#1b1b1b", cursor: "#005fb8", selectionBackground: "rgba(0, 95, 184, 0.22)" },
  solarized_dark: { ...SOLARIZED_ANSI, background: "#002b36", foreground: "#93a1a1", cursor: "#93a1a1", selectionBackground: "rgba(147, 161, 161, 0.25)" },
  solarized_light: { ...SOLARIZED_ANSI, background: "#fdf6e3", foreground: "#586e75", cursor: "#586e75", selectionBackground: "rgba(88, 110, 117, 0.2)" },
  nord: {
    black: "#3b4252", red: "#bf616a", green: "#a3be8c", yellow: "#ebcb8b", blue: "#81a1c1", magenta: "#b48ead", cyan: "#88c0d0", white: "#e5e9f0",
    brightBlack: "#4c566a", brightRed: "#bf616a", brightGreen: "#a3be8c", brightYellow: "#ebcb8b", brightBlue: "#81a1c1", brightMagenta: "#b48ead", brightCyan: "#8fbcbb", brightWhite: "#eceff4",
    background: "#2e3440", foreground: "#d8dee9", cursor: "#d8dee9", selectionBackground: "rgba(136, 192, 208, 0.25)",
  },
  gruvbox: {
    black: "#282828", red: "#cc241d", green: "#98971a", yellow: "#d79921", blue: "#458588", magenta: "#b16286", cyan: "#689d6a", white: "#a89984",
    brightBlack: "#928374", brightRed: "#fb4934", brightGreen: "#b8bb26", brightYellow: "#fabd2f", brightBlue: "#83a598", brightMagenta: "#d3869b", brightCyan: "#8ec07c", brightWhite: "#ebdbb2",
    background: "#282828", foreground: "#ebdbb2", cursor: "#ebdbb2", selectionBackground: "rgba(235, 219, 178, 0.2)",
  },
  one_dark: {
    black: "#282c34", red: "#e06c75", green: "#98c379", yellow: "#e5c07b", blue: "#61afef", magenta: "#c678dd", cyan: "#56b6c2", white: "#abb2bf",
    brightBlack: "#5c6370", brightRed: "#e06c75", brightGreen: "#98c379", brightYellow: "#e5c07b", brightBlue: "#61afef", brightMagenta: "#c678dd", brightCyan: "#56b6c2", brightWhite: "#ffffff",
    background: "#282c34", foreground: "#abb2bf", cursor: "#528bff", selectionBackground: "rgba(97, 175, 239, 0.25)",
  },
  high_contrast: {
    black: "#000000", red: "#ff5555", green: "#55ff55", yellow: "#ffff55", blue: "#5c9dff", magenta: "#ff55ff", cyan: "#55ffff", white: "#e0e0e0",
    brightBlack: "#808080", brightRed: "#ff8080", brightGreen: "#80ff80", brightYellow: "#ffff80", brightBlue: "#8fbaff", brightMagenta: "#ff80ff", brightCyan: "#80ffff", brightWhite: "#ffffff",
    background: "#000000", foreground: "#ffffff", cursor: "#ffff00", selectionBackground: "rgba(255, 255, 255, 0.35)",
  },
};

export const TERM_THEMES: TermTheme[] = ["app", "dark", "light", "solarized_dark", "solarized_light", "nord", "gruvbox", "one_dark", "high_contrast"];

function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

/** Colores de la terminal para el esquema elegido; `app` toma fondo, texto y acento del tema activo. */
export function termTheme(id: TermTheme): Palette {
  if (id !== "app") return FIXED[id];
  const dark = document.documentElement.dataset.theme === "dark";
  return {
    ...(dark ? ANSI_DARK : ANSI_LIGHT),
    background: cssVar("--dux-panel") || (dark ? "#1c1c1c" : "#ffffff"),
    foreground: cssVar("--dux-text") || (dark ? "#e6e6e6" : "#1b1b1b"),
    cursor: cssVar("--dux-accent") || "#60cdff",
    cursorAccent: cssVar("--dux-panel"),
    selectionBackground: dark ? "rgba(96, 205, 255, 0.3)" : "rgba(0, 95, 184, 0.22)",
  };
}

/** Fuente efectiva: la elegida, con la monoespaciada de la aplicación como respaldo. */
export function termFont(s: TerminalSettings): string {
  const base = cssVar("--dux-mono") || "monospace";
  return s.font_family.trim() ? `"${s.font_family.trim().replace(/"/g, "")}", ${base}` : base;
}
