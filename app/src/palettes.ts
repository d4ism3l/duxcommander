/**
 * Paletas de color. Cada una define un juego claro y otro oscuro con las mismas claves, que se
 * vuelcan como variables CSS (`--dux-*`). Las claves siguen las del formato `theme.toml` de
 * rustyfiles (MIT); la paleta «dux» parte de sus valores Fluent y «solarized» de su ejemplo.
 */

export interface Tokens {
  bg: string;
  bar: string;
  panel: string;
  card: string;
  border: string;
  divider: string;
  text: string;
  text2: string;
  text3: string;
  accent: string;
  accentText: string;
  hover: string;
  pressed: string;
  selection: string;
  mark: string;
  danger: string;
}

export interface Palette {
  id: string;
  name: string;
  dark: Tokens;
  light: Tokens;
}

const white = (a: number) => `rgba(255,255,255,${a})`;
const black = (a: number) => `rgba(0,0,0,${a})`;

const duxLight: Tokens = {
  bg: "#F3F3F3", bar: "#EDEDED", panel: "#FFFFFF", card: "#F9F9F9",
  border: black(0.12), divider: black(0.07),
  text: black(0.9), text2: black(0.62), text3: black(0.5),
  accent: "#005FB8", accentText: "#FFFFFF",
  hover: black(0.045), pressed: black(0.08), selection: black(0.07),
  mark: "#B3261E", danger: "#C42B1C",
};

const duxDark: Tokens = {
  bg: "#1C1C1C", bar: "#262626", panel: "#171717", card: "#2C2C2C",
  border: white(0.1), divider: white(0.07),
  text: white(0.94), text2: white(0.7), text3: white(0.5),
  accent: "#60CDFF", accentText: black(0.9),
  hover: white(0.06), pressed: white(0.1), selection: white(0.09),
  mark: "#FFB86B", danger: "#FF99A4",
};

export const PALETTES: Palette[] = [
  { id: "dux", name: "Dux", dark: duxDark, light: duxLight },
  {
    id: "nord", name: "Nord",
    dark: {
      bg: "#272C36", bar: "#3B4252", panel: "#2E3440", card: "#3B4252",
      border: "rgba(216,222,233,0.14)", divider: "rgba(216,222,233,0.08)",
      text: "#ECEFF4", text2: "#D8DEE9", text3: "#9AA5BB",
      accent: "#88C0D0", accentText: "#2E3440",
      hover: "rgba(216,222,233,0.07)", pressed: "rgba(216,222,233,0.12)", selection: "rgba(136,192,208,0.16)",
      mark: "#EBCB8B", danger: "#D08770",
    },
    light: {
      bg: "#E5E9F0", bar: "#D8DEE9", panel: "#F8F9FB", card: "#ECEFF4",
      border: "rgba(46,52,64,0.16)", divider: "rgba(46,52,64,0.09)",
      text: "#2E3440", text2: "#434C5E", text3: "#5F6B85",
      accent: "#4C6F9C", accentText: "#FFFFFF",
      hover: "rgba(46,52,64,0.06)", pressed: "rgba(46,52,64,0.1)", selection: "rgba(94,129,172,0.16)",
      mark: "#A3540F", danger: "#A5424C",
    },
  },
  {
    id: "catppuccin", name: "Catppuccin",
    dark: {
      bg: "#181825", bar: "#1E1E2E", panel: "#11111B", card: "#313244",
      border: "rgba(205,214,244,0.12)", divider: "rgba(205,214,244,0.07)",
      text: "#CDD6F4", text2: "#A6ADC8", text3: "#8589A3",
      accent: "#CBA6F7", accentText: "#11111B",
      hover: "rgba(205,214,244,0.06)", pressed: "rgba(205,214,244,0.1)", selection: "rgba(203,166,247,0.16)",
      mark: "#FAB387", danger: "#F38BA8",
    },
    light: {
      bg: "#E6E9EF", bar: "#DCE0E8", panel: "#EFF1F5", card: "#E6E9EF",
      border: "rgba(76,79,105,0.18)", divider: "rgba(76,79,105,0.1)",
      text: "#4C4F69", text2: "#5C5F77", text3: "#6C6F85",
      accent: "#8839EF", accentText: "#FFFFFF",
      hover: "rgba(76,79,105,0.07)", pressed: "rgba(76,79,105,0.12)", selection: "rgba(136,57,239,0.13)",
      mark: "#C2410C", danger: "#D20F39",
    },
  },
  {
    id: "tokyo", name: "Tokyo Night",
    dark: {
      bg: "#16161E", bar: "#1F2335", panel: "#1A1B26", card: "#292E42",
      border: "rgba(192,202,245,0.12)", divider: "rgba(192,202,245,0.07)",
      text: "#C0CAF5", text2: "#A9B1D6", text3: "#7982A9",
      accent: "#7AA2F7", accentText: "#16161E",
      hover: "rgba(192,202,245,0.06)", pressed: "rgba(192,202,245,0.1)", selection: "rgba(122,162,247,0.18)",
      mark: "#FF9E64", danger: "#F7768E",
    },
    light: {
      bg: "#D5D6DB", bar: "#CBCCD1", panel: "#E9E9ED", card: "#DFE0E5",
      border: "rgba(52,59,88,0.2)", divider: "rgba(52,59,88,0.1)",
      text: "#343B58", text2: "#4C505E", text3: "#5F6377",
      accent: "#2959AA", accentText: "#FFFFFF",
      hover: "rgba(52,59,88,0.07)", pressed: "rgba(52,59,88,0.12)", selection: "rgba(41,89,170,0.14)",
      mark: "#965027", danger: "#8C4351",
    },
  },
  {
    id: "gruvbox", name: "Gruvbox",
    dark: {
      bg: "#1D2021", bar: "#32302F", panel: "#282828", card: "#3C3836",
      border: "rgba(235,219,178,0.14)", divider: "rgba(235,219,178,0.08)",
      text: "#EBDBB2", text2: "#D5C4A1", text3: "#A89984",
      accent: "#FABD2F", accentText: "#1D2021",
      hover: "rgba(235,219,178,0.06)", pressed: "rgba(235,219,178,0.1)", selection: "rgba(250,189,47,0.15)",
      mark: "#FE8019", danger: "#FB4934",
    },
    light: {
      bg: "#F2E5BC", bar: "#EBDBB2", panel: "#FBF1C7", card: "#F2E5BC",
      border: "rgba(60,56,54,0.2)", divider: "rgba(60,56,54,0.1)",
      text: "#3C3836", text2: "#504945", text3: "#6B5F55",
      accent: "#076678", accentText: "#FBF1C7",
      hover: "rgba(60,56,54,0.07)", pressed: "rgba(60,56,54,0.12)", selection: "rgba(7,102,120,0.14)",
      mark: "#AF3A03", danger: "#9D0006",
    },
  },
  {
    id: "rosepine", name: "Rosé Pine",
    dark: {
      bg: "#191724", bar: "#26233A", panel: "#1F1D2E", card: "#26233A",
      border: "rgba(224,222,244,0.12)", divider: "rgba(224,222,244,0.07)",
      text: "#E0DEF4", text2: "#B9B5D3", text3: "#908CAA",
      accent: "#C4A7E7", accentText: "#191724",
      hover: "rgba(224,222,244,0.06)", pressed: "rgba(224,222,244,0.1)", selection: "rgba(196,167,231,0.16)",
      mark: "#F6C177", danger: "#EB6F92",
    },
    light: {
      bg: "#F2E9E1", bar: "#EDE3DA", panel: "#FAF4ED", card: "#FFFAF3",
      border: "rgba(87,82,121,0.18)", divider: "rgba(87,82,121,0.1)",
      text: "#575279", text2: "#635E85", text3: "#797593",
      accent: "#7A5FA0", accentText: "#FFFFFF",
      hover: "rgba(87,82,121,0.07)", pressed: "rgba(87,82,121,0.12)", selection: "rgba(144,122,169,0.16)",
      mark: "#A8640B", danger: "#B4637A",
    },
  },
  {
    id: "solarized", name: "Solarized",
    dark: {
      bg: "#073642", bar: "#0A4050", panel: "#002B36", card: "#073642",
      border: "rgba(147,161,161,0.25)", divider: "rgba(147,161,161,0.14)",
      text: "#A9B7B7", text2: "#93A1A1", text3: "#7C8F92",
      accent: "#3A9BE0", accentText: "#002B36",
      hover: "rgba(147,161,161,0.09)", pressed: "rgba(147,161,161,0.16)", selection: "rgba(38,139,210,0.22)",
      mark: "#CB8B16", danger: "#E5534F",
    },
    light: {
      bg: "#EEE8D5", bar: "#E6DFCB", panel: "#FDF6E3", card: "#EEE8D5",
      border: "rgba(88,110,117,0.3)", divider: "rgba(88,110,117,0.16)",
      text: "#44585F", text2: "#586E75", text3: "#657B83",
      accent: "#1F6FA8", accentText: "#FDF6E3",
      hover: "rgba(88,110,117,0.09)", pressed: "rgba(88,110,117,0.16)", selection: "rgba(38,139,210,0.18)",
      mark: "#A8520F", danger: "#C22A27",
    },
  },
  {
    id: "oled", name: "OLED",
    dark: {
      ...duxDark,
      bg: "#000000", bar: "#0B0B0B", panel: "#000000", card: "#121212",
      border: white(0.16), divider: white(0.11), text: "#FFFFFF", text2: white(0.74), text3: white(0.54),
      hover: white(0.08), pressed: white(0.13), selection: white(0.12),
    },
    light: duxLight,
  },
];

export const KIND_COLORS: Record<string, string> = {
  folder: "#F2B33D",
  image: "#AF52DE",
  video: "#FF375F",
  audio: "#FF9F0A",
  archive: "#A2845E",
  code: "#30B0C7",
  document: "#0A84FF",
  spreadsheet: "#30D158",
  pdf: "#FF453A",
  executable: "#8E8E93",
  text: "#8E8E93",
  other: "#8E8E93",
};

export const ACCENTS = ["#005FB8", "#60CDFF", "#7AA2F7", "#CBA6F7", "#30D158", "#FABD2F", "#FF9F0A", "#FF453A", "#EB6F92", "#88C0D0"];

export function paletteById(id: string): Palette {
  return PALETTES.find((p) => p.id === id) ?? PALETTES[0];
}

const HEX = /^#[0-9a-fA-F]{6}$/;

/** Luminancia relativa (WCAG 2) de un color `#RRGGBB`. */
export function luminance(hex: string): number {
  const n = parseInt(hex.slice(1), 16);
  const ch = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch((n >> 16) & 255) + 0.7152 * ch((n >> 8) & 255) + 0.0722 * ch(n & 255);
}

export function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** Tokens efectivos: los de la paleta y, si el usuario eligió un acento, ese con texto legible encima. */
export function resolveTokens(paletteId: string, dark: boolean, accent: string): Tokens {
  const base = paletteById(paletteId)[dark ? "dark" : "light"];
  if (!HEX.test(accent)) return base;
  return { ...base, accent, accentText: luminance(accent) > 0.4 ? "#000000" : "#FFFFFF" };
}

export function tokensToCssVars(t: Tokens): Record<string, string> {
  return {
    "--dux-bg": t.bg,
    "--dux-bar": t.bar,
    "--dux-panel": t.panel,
    "--dux-card": t.card,
    "--dux-border": t.border,
    "--dux-divider": t.divider,
    "--dux-text": t.text,
    "--dux-text2": t.text2,
    "--dux-text3": t.text3,
    "--dux-accent": t.accent,
    "--dux-accent-text": t.accentText,
    "--dux-hover": t.hover,
    "--dux-pressed": t.pressed,
    "--dux-selection": t.selection,
    "--dux-mark": t.mark,
    "--dux-danger": t.danger,
  };
}
