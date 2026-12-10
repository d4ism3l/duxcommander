import type { Command } from "../../commands";
import { errorText } from "../../errors";
import { activeTab } from "../../store/panels";
import { currentT } from "../../store/settings";
import { toast } from "../../store/ui";
import { toolsApi } from "./api";
import { setSelected } from "../../store/panels";
import { localPanels, openDiff, openTool } from "./store";

/** Marca en cada panel lo que solo está en ese lado o es más nuevo, como Total Commander. */
export async function compareDirs(): Promise<void> {
  const t = currentT();
  const [left, right] = [activeTab("left").listing, activeTab("right").listing];
  if (!left || !right || !localPanels(["left", "right"], true)) return;
  try {
    const marks = await toolsApi.comparePanels(left.id, right.id);
    if (activeTab("left").listing?.id !== left.id || activeTab("right").listing?.id !== right.id) return;
    setSelected("left", marks.left);
    setSelected("right", marks.right);
    const same = marks.left.length === 0 && marks.right.length === 0;
    toast(same ? t("tools.compare.same") : t("tools.compare.done", { left: marks.left.length, right: marks.right.length, equal: marks.equal }));
  } catch (e) {
    toast(errorText(t, e), "error");
  }
}

/** Comandos de la función «tools». Se añaden al registro general y a la paleta. */
export const commands: Command[] = [
  { id: "dux.tools.multiRename", keys: ["Ctrl+M"], run: () => void openTool("rename") },
  { id: "dux.tools.compareDirs", keys: ["Shift+F2"], run: compareDirs },
  { id: "dux.tools.syncDirs", run: () => void openTool("sync") },
  { id: "dux.tools.checksumCreate", run: () => void openTool("checksumCreate") },
  { id: "dux.tools.checksumVerify", run: () => void openTool("checksumVerify") },
  { id: "dux.tools.split", run: () => void openTool("split") },
  { id: "dux.tools.join", run: () => void openTool("join") },
  { id: "dux.tools.encode", run: () => void openTool("encode") },
  { id: "dux.tools.decode", run: () => void openTool("decode") },
  { id: "dux.tools.diff", run: () => void openDiff() },
];
