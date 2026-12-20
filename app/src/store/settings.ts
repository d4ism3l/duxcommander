import { useMemo } from "react";
import { create } from "zustand";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { DEFAULT_SETTINGS } from "../defaults";
import { api, isTauri, type Settings } from "../ipc";
import { makeT, type Translate } from "../i18n";
import { toast } from "./ui";
import { KIND_COLORS, resolveTokens, tokensToCssVars } from "../palettes";

type Section = "appearance" | "panels" | "interface" | "behavior" | "queue" | "search" | "terminal" | "connections";

interface SettingsState {
  settings: Settings;
  loaded: boolean;
  systemDark: boolean;
}

export const useSettings = create<SettingsState>(() => ({
  settings: structuredClone(DEFAULT_SETTINGS),
  loaded: false,
  systemDark: typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: dark)").matches,
}));

export function isDark(s: SettingsState): boolean {
  return s.settings.appearance.mode === "dark" || (s.settings.appearance.mode === "system" && s.systemDark);
}

export function useT(): Translate {
  const language = useSettings((s) => s.settings.interface.language);
  return useMemo(() => makeT(language), [language]);
}

export function currentT(): Translate {
  return makeT(useSettings.getState().settings.interface.language);
}

export function localeOf(settings: Settings): string {
  return settings.interface.language === "en" ? "en-GB" : "es-ES";
}

/** El alto de fila nunca queda por debajo de lo que necesitan el icono y el texto. */
export function effectiveRowHeight(a: Settings["appearance"]): number {
  return Math.max(a.row_height, a.icon_size + 6, Math.round(a.font_size * 1.5));
}

let saveTimer: ReturnType<typeof setTimeout> | undefined;

function scheduleSave(): void {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    api.settingsSave(useSettings.getState().settings).catch(() => undefined);
  }, 400);
}

/** Guarda ya, sin esperar al temporizador: para cuando el backend va a leer el fichero enseguida. */
export async function flushSettings(): Promise<void> {
  clearTimeout(saveTimer);
  await api.settingsSave(useSettings.getState().settings).catch(() => undefined);
}

export function updateSettings(mutate: (draft: Settings) => void): void {
  const draft = structuredClone(useSettings.getState().settings);
  mutate(draft);
  useSettings.setState({ settings: draft });
  scheduleSave();
}

export function setSetting<S extends Section, K extends keyof Settings[S]>(section: S, key: K, value: Settings[S][K]): void {
  updateSettings((d) => {
    d[section][key] = value;
  });
}

export function resetSection(section: Section): void {
  updateSettings((d) => {
    (d[section] as Settings[Section]) = structuredClone(DEFAULT_SETTINGS[section]);
  });
}

/** Vuelca el tema y las medidas a variables CSS de `<html>`. Usa CSSOM, compatible con una CSP sin `unsafe-inline`. */
export function applyAppearance(state: SettingsState): void {
  const root = document.documentElement;
  const a = state.settings.appearance;
  const dark = isDark(state);
  const vars = tokensToCssVars(resolveTokens(a.palette, dark, a.accent));
  for (const [name, value] of Object.entries(vars)) root.style.setProperty(name, value);
  for (const [kind, color] of Object.entries(KIND_COLORS)) root.style.setProperty(`--dux-kind-${kind}`, color);
  root.style.setProperty("--dux-font-size", `${a.font_size}px`);
  root.style.setProperty("--dux-row-h", `${effectiveRowHeight(a)}px`);
  root.style.setProperty("--dux-icon", `${a.icon_size}px`);
  root.style.setProperty("--dux-radius", `${a.radius}px`);
  if (a.font_family) root.style.setProperty("--dux-font", `"${a.font_family.replaceAll('"', "")}", system-ui, sans-serif`);
  else root.style.removeProperty("--dux-font");
  root.dataset.theme = dark ? "dark" : "light";
  root.dataset.palette = a.palette;
  root.dataset.coloredIcons = String(a.colored_icons);
  root.dataset.striped = String(a.striped_rows);
  root.dataset.grid = String(a.grid_lines);
  root.dataset.boldDirs = String(a.bold_dirs);
  root.dataset.animations = String(a.animations);
  root.lang = state.settings.interface.language;
  root.style.colorScheme = dark ? "dark" : "light";
}

let nativeMode: string | undefined;

function syncNativeTheme(mode: Settings["appearance"]["mode"]): void {
  if (!isTauri || nativeMode === mode) return;
  nativeMode = mode;
  getCurrentWindow().setTheme(mode === "system" ? null : mode).catch(() => undefined);
}

/** Idioma del sistema entre los que tiene la aplicación: español si el sistema está en español, si no inglés. */
export function systemLanguage(languages: readonly string[] = typeof navigator === "undefined" ? [] : navigator.languages ?? [navigator.language]): "es" | "en" {
  const first = languages.find(Boolean)?.toLowerCase() ?? "es";
  return first.startsWith("es") ? "es" : "en";
}

export async function initSettings(): Promise<void> {
  let settings = structuredClone(DEFAULT_SETTINGS);
  try {
    settings = await api.settingsLoad();
  } catch {
    settings = structuredClone(DEFAULT_SETTINGS);
  }
  useSettings.setState({ settings, loaded: true });
  applyAppearance(useSettings.getState());
  const notes = await api.settingsNotes().catch(() => ({ dropped: [] as string[], fresh: false }));
  if (notes.fresh) {
    const language = systemLanguage();
    if (language !== settings.interface.language) setSetting("interface", "language", language);
  }
  if (notes.dropped.length > 0) {
    const t = makeT(useSettings.getState().settings.interface.language);
    const keys = notes.dropped.includes("*") ? t("set.load.unreadable") : notes.dropped.slice(0, 5).join(", ") + (notes.dropped.length > 5 ? " …" : "");
    toast(t("set.load.dropped", { keys }), "error");
  }
  syncNativeTheme(settings.appearance.mode);

  useSettings.subscribe((state) => {
    applyAppearance(state);
    syncNativeTheme(state.settings.appearance.mode);
  });
  if (typeof matchMedia === "function") {
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", (e) => {
      useSettings.setState({ systemDark: e.matches });
    });
  }
}
