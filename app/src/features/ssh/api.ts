import { invoke } from "@tauri-apps/api/core";

import { isTauri } from "../../ipc";

export interface SshKey {
  name: string;
  algorithm: string;
  comment: string;
  fingerprint: string;
  public_line: string;
  public_path: string;
  has_private: boolean;
  encrypted: boolean | null;
}

export type KeyAlgorithm = "ed25519" | "ecdsa" | "rsa";

/** Tamaños que se ofrecen por algoritmo; el primero es el recomendado. */
export const KEY_SIZES: Record<KeyAlgorithm, number[]> = { ed25519: [256], ecdsa: [256, 384, 521], rsa: [3072, 4096, 2048] };

const KEY_TYPE: Record<KeyAlgorithm, (bits: number) => string> = {
  ed25519: () => "ssh-ed25519",
  ecdsa: (bits) => `ecdsa-sha2-nistp${bits}`,
  rsa: () => "ssh-rsa",
};

export interface KeyList {
  dir: string;
  keys: SshKey[];
}

export interface KnownEntry {
  line: number;
  hosts: string[];
  hashed: boolean;
  marker: "" | "revoked" | "cert-authority";
  key_type: string;
  fingerprint: string;
}

export interface KnownList {
  path: string;
  entries: KnownEntry[];
  warnings: number;
}

export interface AuthorizedKey {
  key_type: string;
  key_base64: string;
  comment: string;
  options: string;
  fingerprint: string;
}

interface KeysBackend {
  keys(): Promise<KeyList>;
  generate(name: string, comment: string, passphrase: string, algorithm: KeyAlgorithm, bits: number): Promise<SshKey>;
  known(): Promise<KnownList>;
  knownRemove(line: number, fingerprint: string): Promise<KnownList>;
  authorized(authority: string): Promise<AuthorizedKey[]>;
  authorize(authority: string, publicLine: string): Promise<boolean>;
  unauthorize(authority: string, keyType: string, keyBase64: string): Promise<AuthorizedKey[]>;
}

const tauriBackend: KeysBackend = {
  keys: () => invoke("dux_keys_list"),
  generate: (name, comment, passphrase, algorithm, bits) => invoke("dux_keys_generate", { name, comment, passphrase, algorithm, bits }),
  known: () => invoke("dux_known_list"),
  knownRemove: (line, fingerprint) => invoke("dux_known_remove", { line, fingerprint }),
  authorized: (authority) => invoke("dux_authorized_list", { authority }),
  authorize: (authority, publicLine) => invoke("dux_authorized_add", { authority, publicLine }),
  unauthorize: (authority, keyType, keyBase64) => invoke("dux_authorized_remove", { authority, keyType, keyBase64 }),
};

const MOCK_BLOB = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

function mockKey(name: string, comment: string, encrypted: boolean, n: number, algorithm = "ssh-ed25519"): SshKey {
  const blob = `${MOCK_BLOB.slice(0, -4)}${String(n).padStart(4, "A")}`;
  return {
    name, algorithm, comment, encrypted, has_private: true,
    fingerprint: `SHA256:demo${n}Qx3pF0vY7kV2r9mN1aL6sT8wE4uI5oP3hJ2gK`,
    public_line: `${algorithm} ${blob}${comment ? ` ${comment}` : ""}`,
    public_path: `/home/dux/.ssh/${name}.pub`,
  };
}

const mockKeys: SshKey[] = [mockKey("id_ed25519", "dux@portatil", false, 1), mockKey("trabajo", "dux@empresa", true, 2)];
let mockKnown: KnownEntry[] = [
  { line: 1, hosts: ["github.com"], hashed: false, marker: "", key_type: "ssh-ed25519", fingerprint: "SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU" },
  { line: 2, hosts: ["[demo.lan]:2222", "192.168.1.20"], hashed: false, marker: "", key_type: "ecdsa-sha2-nistp256", fingerprint: "SHA256:p2QAMXNIC1TJYWeIOttrVc98/R1BUFWu3/LiyKgUfQM" },
  { line: 3, hosts: [], hashed: true, marker: "", key_type: "ssh-ed25519", fingerprint: "SHA256:7nEo0nh0mJpQqbq6x3YkqVm3xq0tCq6PZ7f9JQGQkXo" },
  { line: 4, hosts: ["*.viejo.lan"], hashed: false, marker: "revoked", key_type: "ssh-rsa", fingerprint: "SHA256:Bj2K0kGm1c9a6Q1r8VYyq0bW5c2tZgk2X7vYk8Xc4ZI" },
];
const mockAuthorized = new Map<string, AuthorizedKey[]>();

function split(line: string): [string, string, string] {
  const [type = "", blob = "", ...rest] = line.trim().split(/\s+/);
  return [type, blob, rest.join(" ")];
}

const mockBackend: KeysBackend = {
  async keys() {
    return { dir: "/home/dux/.ssh", keys: [...mockKeys].sort((a, b) => a.name.localeCompare(b.name)) };
  },
  async generate(name, comment, passphrase, algorithm, bits) {
    if (!KEY_SIZES[algorithm]?.includes(bits)) throw "key_invalid_size";
    const clean = name.trim();
    if (!clean || /[/\\]/.test(clean) || clean.startsWith(".") || clean.startsWith("-") || clean.endsWith(".pub")) throw "key_invalid_name";
    if (mockKeys.some((k) => k.name === clean)) throw "key_exists";
    if (algorithm === "rsa") await new Promise((r) => setTimeout(r, 600));
    const key = mockKey(clean, comment.trim(), passphrase !== "", mockKeys.length + 1, KEY_TYPE[algorithm](bits));
    mockKeys.push(key);
    return key;
  },
  async known() {
    return { path: "/home/dux/.ssh/known_hosts", entries: mockKnown, warnings: 1 };
  },
  async knownRemove(line, fingerprint) {
    if (!mockKnown.some((e) => e.line === line && e.fingerprint === fingerprint)) throw "known_hosts_changed";
    mockKnown = mockKnown.filter((e) => e.line !== line).map((e) => (e.line > line ? { ...e, line: e.line - 1 } : e));
    return this.known();
  },
  async authorized(authority) {
    if (!authority.startsWith("sftp://")) throw "authorized_keys_sftp_only";
    if (!mockAuthorized.has(authority)) {
      mockAuthorized.set(authority, [{ key_type: "ssh-rsa", key_base64: "AAAAB3NzaC1yc2EAAAADAQABAAABAQDdemo", comment: "copia@antigua", options: 'from="10.0.0.0/8"', fingerprint: "SHA256:Zx1demoAntiguaClaveRsaQ0tCq6PZ7f9JQGQkXo" }]);
    }
    return mockAuthorized.get(authority) ?? [];
  },
  async authorize(authority, publicLine) {
    const list = await this.authorized(authority);
    const [key_type, key_base64, comment] = split(publicLine);
    if (list.some((k) => k.key_type === key_type && k.key_base64 === key_base64)) return false;
    const fingerprint = mockKeys.find((k) => k.public_line === publicLine.trim())?.fingerprint ?? "";
    mockAuthorized.set(authority, [...list, { key_type, key_base64, comment, options: "", fingerprint }]);
    return true;
  },
  async unauthorize(authority, keyType, keyBase64) {
    const list = (await this.authorized(authority)).filter((k) => !(k.key_type === keyType && k.key_base64 === keyBase64));
    mockAuthorized.set(authority, list);
    return list;
  },
};

/** Claves SSH, servidores conocidos y claves autorizadas; simulado fuera de Tauri. */
export const keysApi: KeysBackend = isTauri ? tauriBackend : mockBackend;
