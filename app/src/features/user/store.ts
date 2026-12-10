import { create } from "zustand";
import {
  AppWindow, Archive, Bookmark, Code, File, Folder, GitBranch, Globe, Image, Music, Package, Pencil, Play, Star, Terminal, Wrench, Zap,
  type LucideIcon,
} from "lucide-react";

import { runCommand } from "../../commands";
import { errorText } from "../../errors";
import { api, type UserItem } from "../../ipc";
import { safeName } from "../../format";
import { activeTab, entryIndexOfRow, other, usePanels } from "../../store/panels";
import { currentT, flushSettings, useSettings } from "../../store/settings";
import { toast, useUi } from "../../store/ui";

export type UserList = "buttons" | "menu";

export const USER_ICONS: Record<string, LucideIcon> = {
  terminal: Terminal, code: Code, pencil: Pencil, globe: Globe, folder: Folder, file: File, play: Play, zap: Zap,
  star: Star, wrench: Wrench, archive: Archive, image: Image, music: Music, package: Package, "git-branch": GitBranch,
  bookmark: Bookmark, app: AppWindow,
};

export const useUserUi = create<{ editing: UserList | null }>(() => ({ editing: null }));

export function openUserEditor(list: UserList): void {
  useUi.setState({ openMenu: null });
  useUserUi.setState({ editing: list });
}

export function isSeparator(item: UserItem): boolean {
  return item.title === "-" && !item.command && !item.program;
}

export function emptyItem(): UserItem {
  return { title: "", command: "", program: "", args: "", dir: "", icon: "" };
}

/** Problemas que impiden guardar la lista; claves de traducción con el número de elemento. */
export function itemProblems(items: UserItem[]): { key: string; n: number }[] {
  const out: { key: string; n: number }[] = [];
  items.forEach((i, n) => {
    if (isSeparator(i)) return;
    if (!i.title.trim()) out.push({ key: "user.problem.title", n: n + 1 });
    if (!i.command && !i.program.trim()) out.push({ key: "user.problem.target", n: n + 1 });
    if (i.command && !/^dux\.[A-Za-z0-9._]+$/.test(i.command)) out.push({ key: "user.problem.command", n: n + 1 });
    if (!i.command && ((i.args.match(/"/g)?.length ?? 0) % 2 === 1)) out.push({ key: "user.problem.quotes", n: n + 1 });
  });
  return out;
}

/** SEC-92: cada programa con sus parámetros se muestra y se confirma la primera vez en la sesión. */
const confirmed = new Set<string>();

async function launch(list: UserList, index: number, item: UserItem): Promise<string | null> {
  const side = usePanels.getState().activeSide;
  const tab = activeTab(side);
  const target = activeTab(other(side));
  const cursorIndex = entryIndexOfRow(tab, tab.cursor);
  const cursor = tab.listing && cursorIndex >= 0 && cursorIndex < tab.listing.total ? cursorIndex : null;
  const selected = [...tab.selected].sort((a, b) => a - b);
  try {
    await api.userRun({
      list, index, program: item.program, args: item.args,
      source: tab.listing?.id ?? null,
      target: target.listing?.id ?? null,
      cursor,
      indices: selected.length ? selected : cursor != null ? [cursor] : [],
    });
    return null;
  } catch (e) {
    return String(e);
  }
}

/** Ejecuta un botón o una entrada del menú de usuario. */
export async function runUserItem(list: UserList, index: number): Promise<void> {
  const settings = useSettings.getState().settings;
  const item = (list === "buttons" ? settings.buttons : settings.user_menu)[index];
  if (!item || isSeparator(item)) return;
  if (item.command) {
    runCommand(item.command);
    return;
  }
  await flushSettings();
  const key = `${item.program}\u0000${item.args}`;
  const t = currentT();
  if (confirmed.has(key)) {
    const error = await launch(list, index, item);
    if (error) toast(errorText(t, error), "error");
    return;
  }
  useUi.setState({
    prompt: {
      title: t("user.confirm.title", { title: safeName(item.title) }),
      label: t("user.confirm.label"),
      initial: safeName(item.args ? `${item.program} ${item.args}` : item.program),
      readOnly: true,
      submit: async () => {
        confirmed.add(key);
        return launch(list, index, item);
      },
    },
  });
}
