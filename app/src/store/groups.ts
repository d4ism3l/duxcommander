import { newTerminal } from "../features/term/store";
import {
  activateTab, activeTab, addTab, GROUP_MAX, newGroupId, patchTabs, saveSession, setActiveSide, usePanels,
  type GroupSplit, type Side,
} from "./panels";
import { currentT } from "./settings";
import { toast } from "./ui";

/** Índices de las vistas del grupo de la pestaña activa (o solo la activa si no está en un grupo). */
export function groupMembers(side: Side): number[] {
  const panel = usePanels.getState().panels[side];
  const group = panel.tabs[panel.active].group;
  if (group == null) return [panel.active];
  return panel.tabs.flatMap((t, i) => (t.group === group ? [i] : []));
}

/**
 * Divide la pestaña activa: abre a su lado otra vista con la misma carpeta (o una terminal en ella) y las
 * agrupa. Si la pestaña ya está en un grupo, la vista nueva se suma al grupo con su orientación.
 */
export function splitTab(side: Side, split: GroupSplit, kind: "files" | "term"): void {
  const anchor = activeTab(side);
  if (groupMembers(side).length >= GROUP_MAX) {
    toast(currentT()("group.full", { max: GROUP_MAX }), "error");
    return;
  }
  setActiveSide(side);
  if (kind === "term") newTerminal();
  else addTab(side, anchor.term ? (anchor.term.cwd ?? anchor.path) : anchor.path);
  const added = activeTab(side);
  if (added.key === anchor.key) return;
  const group = anchor.group ?? newGroupId();
  const dir = anchor.group != null ? anchor.split : split;
  patchTabs(side, (t) => {
    if (t.key === anchor.key || t.key === added.key) return { ...t, group, split: dir, weight: 1 };
    return t.group === group ? { ...t, weight: 1 } : t;
  });
  saveSession();
}

/** Enfoca la vista siguiente (`1`) o anterior (`-1`) del grupo. */
export function focusMember(side: Side, delta: number): void {
  const members = groupMembers(side);
  if (members.length < 2) return;
  const at = members.indexOf(usePanels.getState().panels[side].active);
  activateTab(side, members[(at + delta + members.length) % members.length]);
}

/** Deshace el grupo de la pestaña activa: sus vistas quedan como pestañas sueltas, en el mismo orden. */
export function unsplit(side: Side): void {
  const group = activeTab(side).group;
  if (group == null) return;
  patchTabs(side, (t) => (t.group === group ? { ...t, group: null, weight: 1 } : t));
  saveSession();
}

/** Cambia la orientación del grupo: lado a lado o una encima de otra. */
export function rotateGroup(side: Side): void {
  const { group, split } = activeTab(side);
  if (group == null) return;
  const next: GroupSplit = split === "row" ? "column" : "row";
  patchTabs(side, (t) => (t.group === group ? { ...t, split: next } : t));
  saveSession();
}
