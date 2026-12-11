import { invoke } from "@tauri-apps/api/core";

import { isTauri } from "../../ipc";

/** Lo que contiene un respaldo cifrado. */
export interface BackupSummary {
  path: string;
  created: number;
  app_version: string;
  files: string[];
  ssh: number;
  ftp: number;
  favorites: number;
  key: string;
}

interface BackupBackend {
  key(): Promise<string>;
  exportTo(dest: string, overwrite: boolean): Promise<BackupSummary>;
  inspect(path: string, passphrase: string | null): Promise<BackupSummary>;
  restore(path: string, passphrase: string | null): Promise<BackupSummary>;
}

const tauriBackend: BackupBackend = {
  key: () => invoke("dux_backup_key"),
  exportTo: (dest, overwrite) => invoke("dux_backup_export", { dest, overwrite }),
  inspect: (path, passphrase) => invoke("dux_backup_inspect", { path, passphrase }),
  restore: (path, passphrase) => invoke("dux_backup_restore", { path, passphrase }),
};

const MOCK_KEY = "/home/demo/.ssh/id_ed25519";
const mockSaved = new Set<string>();

function mockSummary(path: string): BackupSummary {
  return {
    path, created: Math.floor(Date.now() / 1000), app_version: "0.1.0", key: MOCK_KEY,
    files: ["settings.toml", "ssh-connections.toml", "ftp-connections.toml", "tags.json"], ssh: 3, ftp: 1, favorites: 2,
  };
}

/** Simulación para el navegador: guarda los nombres exportados y finge que la clave lleva frase si la ruta dice «frase». */
const mockBackend: BackupBackend = {
  key: async () => MOCK_KEY,
  exportTo: async (dest, overwrite) => {
    if (mockSaved.has(dest) && !overwrite) throw "backup_exists";
    mockSaved.add(dest);
    return mockSummary(dest);
  },
  inspect: async (path, passphrase) => {
    if (!path.endsWith(".duxbackup")) throw "backup_not_backup";
    if (path.includes("frase") && passphrase !== "demo") throw passphrase ? "backup_bad_passphrase" : "backup_passphrase_required";
    return mockSummary(path);
  },
  restore: async (path, passphrase) => mockBackend.inspect(path, passphrase),
};

export const backupApi: BackupBackend = isTauri ? tauriBackend : mockBackend;
