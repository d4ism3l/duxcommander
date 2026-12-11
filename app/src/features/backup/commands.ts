import { activeTab, entryIndexOfRow, getEntry, refreshAll, usePanels, type Side } from "../../store/panels";
import { api } from "../../ipc";
import type { Command } from "../../commands";
import { errorText } from "../../errors";
import { currentT, flushSettings, localeOf, useSettings } from "../../store/settings";
import { toast, useUi, type PromptRequest } from "../../store/ui";
import { backupApi, type BackupSummary } from "./api";

const EXT = "duxbackup";

function side(): Side {
  return usePanels.getState().activeSide;
}

/** Carpeta local del panel activo, o la carpeta personal si el panel no es local. */
function localDir(s: Side): string {
  const listing = activeTab(s).listing;
  return listing && !listing.archive && !listing.remote ? listing.path : usePanels.getState().roots?.home ?? "";
}

function inDir(dir: string, name: string): string {
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return dir.endsWith(sep) ? dir + name : `${dir}${sep}${name}`;
}

function today(): string {
  const d = new Date();
  const two = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}

/** Abre otro diálogo cuando el actual ya se ha cerrado. */
function nextPrompt(prompt: PromptRequest): void {
  setTimeout(() => useUi.setState({ prompt }), 0);
}

function counts(s: BackupSummary): string {
  return currentT()("backup.counts", { ssh: s.ssh, ftp: s.ftp, favorites: s.favorites, files: s.files.length });
}

function describe(s: BackupSummary): string {
  const t = currentT();
  const date = new Date(s.created * 1000).toLocaleString(localeOf(useSettings.getState().settings));
  return [
    t("backup.summary.created", { date, version: s.app_version }),
    counts(s),
    t("backup.summary.files", { files: s.files.join(", ") }),
    t("backup.summary.key", { key: s.key }),
    "",
    t("backup.summary.warning"),
  ].join("\n");
}

/** Exportar toda la configuración y las conexiones a un fichero cifrado con la clave SSH del usuario. */
async function promptExport(): Promise<void> {
  const t = currentT();
  useUi.setState({ openMenu: null });
  await flushSettings();
  let key: string;
  try {
    key = await backupApi.key();
  } catch (e) {
    toast(errorText(t, e), "error");
    return;
  }
  let confirmed: string | null = null;
  useUi.setState({
    prompt: {
      title: t("cmd.dux.backup.export"),
      label: t("backup.export.label", { key: `${key}.pub` }),
      initial: inDir(localDir(side()), `duxcommander-${today()}.${EXT}`),
      submit: async (value) => {
        const path = value.trim();
        try {
          await flushSettings();
          const done = await backupApi.exportTo(path, confirmed === path);
          toast(t("backup.exported", { counts: counts(done) }));
          refreshAll();
          return null;
        } catch (e) {
          if (String(e) === "backup_exists") confirmed = path;
          return String(e);
        }
      },
    },
  });
}

/** Restaurar: pide el fichero, la frase de la clave si hace falta, enseña lo que contiene y pide confirmar. */
function promptRestore(): void {
  const t = currentT();
  useUi.setState({ openMenu: null });
  const s = side();
  const tab = activeTab(s);
  const index = entryIndexOfRow(tab, tab.cursor);
  const entry = index >= 0 && tab.listing ? getEntry(tab.listing.id, index) : undefined;
  const local = tab.listing && !tab.listing.archive && !tab.listing.remote;
  const underCursor = local && entry && !entry.dir && entry.ext.toLowerCase() === EXT ? `${entry.name}.${entry.ext}` : "";
  useUi.setState({
    prompt: {
      title: t("cmd.dux.backup.restore"),
      label: t("backup.restore.label"),
      initial: inDir(localDir(s), underCursor),
      submit: (value) => check(value.trim(), null),
    },
  });
}

async function check(path: string, passphrase: string | null): Promise<string | null> {
  const t = currentT();
  try {
    const summary = await backupApi.inspect(path, passphrase);
    nextPrompt(confirmRestore(path, passphrase, summary));
    return null;
  } catch (e) {
    const code = String(e);
    if (code !== "backup_passphrase_required" && !(code === "backup_bad_passphrase" && passphrase !== null)) return code;
    nextPrompt({
      title: t("cmd.dux.backup.restore"),
      label: code === "backup_bad_passphrase" ? t("error.backup_bad_passphrase") : t("backup.passphrase.label"),
      initial: "",
      secret: true,
      submit: (value) => check(path, value),
    });
    return null;
  }
}

function confirmRestore(path: string, passphrase: string | null, summary: BackupSummary): PromptRequest {
  const t = currentT();
  return {
    title: t("backup.confirm.title"),
    label: t("backup.confirm.label"),
    initial: describe(summary),
    multiline: true,
    readOnly: true,
    submit: async () => {
      try {
        await flushSettings();
        const done = await backupApi.restore(path, passphrase);
        const settings = await api.settingsLoad();
        useSettings.setState({ settings });
        refreshAll();
        toast(t("backup.restored", { counts: counts(done) }));
        return null;
      } catch (e) {
        return String(e);
      }
    },
  };
}

/** Comandos del respaldo cifrado. */
export const commands: Command[] = [
  { id: "dux.backup.export", run: () => void promptExport() },
  { id: "dux.backup.restore", run: promptRestore },
];
