import { errorText } from "../../errors";
import { selectionFileDir, usePanels } from "../../store/panels";
import { currentT } from "../../store/settings";
import { toast, useUi } from "../../store/ui";
import { queueApi } from "./api";
import { importQueue, useQueue } from "./store";

function inDir(dir: string, name: string): string {
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return dir.endsWith(sep) ? dir + name : `${dir}${sep}${name}`;
}

const startDir = () => selectionFileDir(usePanels.getState().activeSide);

/** Guarda lo pendiente de un trabajo (o de toda la cola) en un `.duxqueue`; Aceptar otra vez reemplaza. */
export function promptExport(job: number | null): void {
  const t = currentT();
  if (!useQueue.getState().jobs.some((j) => (job == null || j.id === job) && (j.state === "queued" || j.state === "running"))) {
    toast(errorText(t, "nothing_to_export"), "error");
    return;
  }
  let confirmed: string | null = null;
  useUi.setState({
    prompt: {
      title: t(job == null ? "cmd.dux.queue.export" : "queue.export"),
      label: t("queue.prompt.export"),
      initial: inDir(startDir(), t("queue.defaultFile")),
      submit: async (value) => {
        const path = value.trim();
        try {
          const count = await queueApi.exportTo(job, path, confirmed === path);
          toast(t("queue.toast.exported", { count }));
          return null;
        } catch (e) {
          if (String(e) === "selfile_exists") confirmed = path;
          return String(e);
        }
      },
    },
  });
}

/** Lee un `.duxqueue` y abre la revisión antes de añadirlo. */
export function promptImport(): void {
  const t = currentT();
  useUi.setState({
    prompt: {
      title: t("cmd.dux.queue.import"),
      label: t("queue.prompt.import"),
      initial: inDir(startDir(), t("queue.defaultFile")),
      submit: (value) => importQueue(value.trim()),
    },
  });
}
