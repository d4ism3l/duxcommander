import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, Download, Folder, FolderOpen, Globe, KeyRound, Pencil, PlugZap, Plus, Server, Settings2, SquareTerminal, Trash2, Unplug } from "lucide-react";

import { errorText } from "../errors";
import { safeName } from "../format";
import { api, type FtpConn, type RemoteInfo, type SshConn } from "../ipc";
import { addTerminalTab, goTo, setActiveSide, setBusy, usePanels, type Side } from "../store/panels";
import { disconnectRemote, markConnected } from "../store/remote";
import type { Translate } from "../i18n";
import { useSettings, useT } from "../store/settings";
import { runCommand, shownKey } from "../commands";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

type Kind = "ssh" | "ftp";
type Conn = SshConn | FtpConn;

const EMPTY_SSH: SshConn = { id: "", name: "", host: "", port: 22, user: "", auth: "agent", key_path: "", initial_dir: "", group: "", forward_agent: null };
const EMPTY_FTP: FtpConn = { id: "", name: "", host: "", port: 21, user: "", tls: "explicit", passive: true, initial_dir: "", pinned: "", group: "" };
const FTP_PORT = { explicit: 21, implicit: 990, none: 21 } as const;

/**
 * Conecta y abre la carpeta inicial en el panel `side`. Mientras tanto la pestaña muestra
 * «Conectando a…» con su esqueleto y un botón para cancelar; los errores salen como aviso.
 */
export async function connectInPanel(side: Side, kind: Kind, conn: { id: string; name: string }, t: Translate): Promise<void> {
  let cancelled = false;
  setBusy(side, {
    text: t("remote.connecting", { name: safeName(conn.name) }),
    cancel: () => {
      cancelled = true;
      setBusy(side, null);
      void api.sshCancel(conn.id);
    },
  });
  try {
    const info = kind === "ssh" ? await api.sshConnect(conn.id) : await api.ftpConnect(conn.id);
    if (cancelled) return;
    markConnected(info.authority, info);
    setBusy(side, null);
    await goTo(side, info.home);
  } catch (e) {
    if (cancelled) return;
    setBusy(side, null);
    toast(errorText(t, e), "error");
  }
}

/** Conecta por SSH y abre una pestaña de consola en la carpeta inicial, sin cambiar los ficheros del panel. */
export async function connectConsole(side: Side, conn: { id: string; name: string }, t: Translate): Promise<void> {
  toast(t("remote.connecting", { name: safeName(conn.name) }), "info");
  try {
    const info = await api.sshConnect(conn.id);
    markConnected(info.authority, info);
    setActiveSide(side);
    addTerminalTab(side, info.home, { title: conn.name, remote: true, state: "starting", cwd: null });
  } catch (e) {
    toast(errorText(t, e), "error");
  }
}

/** Grupo de una conexión; vacío si no tiene. */
const groupOf = (c: Conn) => c.group ?? "";

/** Grupos de una lista: con nombre por orden alfabético y «sin grupo» al final. */
function groupsOf(list: Conn[]): string[] {
  return [...new Set(list.map(groupOf))].sort((a, b) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
}

/** Si la conexión casa con lo buscado: nombre, servidor, usuario o grupo. */
function matches(c: Conn, query: string): boolean {
  const q = query.trim().toLowerCase();
  return !q || [c.name, c.host, c.user, groupOf(c)].some((v) => v.toLowerCase().includes(q));
}

/** `usuario@servidor:puerto` sin el puerto por defecto. */
function addressOf(c: Conn): string {
  const port = "auth" in c ? (c.port === 22 ? "" : `:${c.port}`) : c.port === FTP_PORT[c.tls] ? "" : `:${c.port}`;
  return `${c.user ? `${c.user}@` : ""}${c.host}${port}`;
}

/** Conexiones SSH/SFTP y FTP/FTPS: elegir, crear, editar y conectar en el panel activo. */
export function RemoteDialog() {
  const t = useT();
  const open = useUi((s) => s.remoteOpen);
  const close = () => useUi.setState({ remoteOpen: false });
  const dialog = useDialog(open !== false, close);
  const side = usePanels((s) => s.activeSide);
  const [kind, setKind] = useState<Kind>("ssh");
  const [ssh, setSsh] = useState<SshConn[]>([]);
  const [ftp, setFtp] = useState<FtpConn[]>([]);
  const [active, setActive] = useState<RemoteInfo[]>([]);
  const [edit, setEdit] = useState<Conn | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [folded, setFolded] = useState<Set<string>>(new Set());

  const reload = () => {
    api.sshCatalog().then(setSsh).catch((e) => setError(errorText(t, e)));
    api.ftpCatalog().then(setFtp).catch((e) => setError(errorText(t, e)));
    api.remoteList().then(setActive).catch(() => undefined);
  };

  useEffect(() => {
    if (open === false) return;
    setKind(open);
    setEdit(null);
    setError(null);
    reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const switchKind = (k: Kind) => {
    setKind(k);
    setEdit(null);
    setError(null);
  };

  const connect = (c: Conn) => {
    close();
    void connectInPanel(side, kind, c, t);
  };

  const console_ = (c: Conn) => {
    close();
    void connectConsole(side, c, t);
  };

  const fold = (g: string) =>
    setFolded((cur) => {
      const next = new Set(cur);
      if (next.has(g)) next.delete(g);
      else next.add(g);
      return next;
    });

  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!edit) return;
    try {
      if (kind === "ssh") setSsh(await api.sshSave({ ...(edit as SshConn), port: Number(edit.port) || 22 }));
      else {
        const f = edit as FtpConn;
        setFtp(await api.ftpSave({ ...f, port: Number(f.port) || FTP_PORT[f.tls] }));
      }
      setEdit(null);
      setError(null);
    } catch (err) {
      setError(errorText(t, err));
    }
  };

  const remove = async (c: Conn) => {
    try {
      if (kind === "ssh") setSsh(await api.sshDelete(c.id));
      else setFtp(await api.ftpDelete(c.id));
    } catch (e) {
      setError(errorText(t, e));
    }
  };

  const importConfig = async () => {
    try {
      const n = await api.sshImport();
      toast(t("ssh.imported", { count: n }));
      reload();
    } catch (e) {
      setError(errorText(t, e));
    }
  };

  const field = (key: string, label: string, extra: React.InputHTMLAttributes<HTMLInputElement> = {}) =>
    edit && (
      <label className="field">
        <span>{label}</span>
        <input value={String((edit as unknown as Record<string, unknown>)[key] ?? "")} onChange={(e) => setEdit({ ...edit, [key]: e.target.value } as Conn)} {...extra} />
      </label>
    );

  const sshForm = (c: SshConn) => (
    <>
      {field("name", t("ssh.f.name"), { required: true, maxLength: 200, autoFocus: true })}
      {field("host", t("ssh.f.host"), { required: true, maxLength: 253, spellCheck: false })}
      {field("port", t("ssh.f.port"), { type: "number", min: 1, max: 65535 })}
      {field("user", t("ssh.f.user"), { required: true, maxLength: 128, spellCheck: false })}
      <label className="field">
        <span>{t("ssh.f.auth")}</span>
        <select value={c.auth} onChange={(e) => setEdit({ ...c, auth: e.target.value as SshConn["auth"] })}>
          {(["agent", "key_file", "password", "keyboard_interactive"] as const).map((a) => (
            <option key={a} value={a}>{t(`ssh.auth.${a}`)}</option>
          ))}
        </select>
      </label>
      {c.auth === "key_file" && field("key_path", t("ssh.f.key"), { required: true, maxLength: 4096, placeholder: "~/.ssh/id_ed25519", spellCheck: false })}
      {field("initial_dir", t("ssh.f.dir"), { maxLength: 4096, placeholder: t("ssh.f.dir.hint"), spellCheck: false })}
      {field("group", t("ssh.f.group"), { maxLength: 64, list: "remote-groups", placeholder: t("remote.group.placeholder") })}
      <label className="remote-check remote-wide" title={t("ssh.f.forwardAgent.hint")}>
        <input type="checkbox" checked={c.forward_agent === true} onChange={(e) => setEdit({ ...c, forward_agent: e.target.checked })} />
        <span>{t("ssh.f.forwardAgent")}</span>
      </label>
      <p className="remote-wide muted remote-hint">
        {t("ssh.f.forwardAgent.hint")} {c.forward_agent === null && t("ssh.f.forwardAgent.auto")}
      </p>
    </>
  );

  const ftpForm = (c: FtpConn) => (
    <>
      {field("name", t("ssh.f.name"), { required: true, maxLength: 128, autoFocus: true })}
      {field("host", t("ssh.f.host"), { required: true, maxLength: 253, spellCheck: false })}
      <label className="field">
        <span>{t("ftp.f.tls")}</span>
        <select
          value={c.tls}
          onChange={(e) => {
            const tls = e.target.value as FtpConn["tls"];
            setEdit({ ...c, tls, port: Number(c.port) === FTP_PORT[c.tls] ? FTP_PORT[tls] : c.port });
          }}
        >
          {(["explicit", "implicit", "none"] as const).map((m) => (
            <option key={m} value={m}>{t(`ftp.tls.${m}`)}</option>
          ))}
        </select>
      </label>
      {field("port", t("ssh.f.port"), { type: "number", min: 1, max: 65535 })}
      {field("user", t("ssh.f.user"), { maxLength: 255, spellCheck: false, placeholder: t("ftp.f.anonymous") })}
      {field("initial_dir", t("ssh.f.dir"), { maxLength: 4096, placeholder: t("ftp.f.dir.hint"), spellCheck: false, pattern: "/.*" })}
      {field("group", t("ssh.f.group"), { maxLength: 64, list: "remote-groups", placeholder: t("remote.group.placeholder") })}
      <label className="remote-check">
        <input type="checkbox" checked={c.passive} onChange={(e) => setEdit({ ...c, passive: e.target.checked })} />
        <span>{t("ftp.f.passive")}</span>
      </label>
      {c.pinned && (
        <div className="field remote-pin">
          <span>{t("ftp.f.pinned")}</span>
          <code>{safeName(c.pinned)}</code>
          <button type="button" className="btn ghost" onClick={() => setEdit({ ...c, pinned: "" })}>{t("ftp.f.unpin")}</button>
        </div>
      )}
      {c.tls === "none" && <p className="field-error remote-note" role="alert">{t("ftp.plainWarning")}</p>}
    </>
  );

  const list: Conn[] = kind === "ssh" ? ssh : ftp;
  const shown = list.filter((c) => matches(c, query));
  const groups = groupsOf(shown);
  const scheme = kind === "ssh" ? "sftp://" : "ftp";
  const isLive = (c: Conn) => active.some((r) => r.label === c.name && r.authority.startsWith(scheme));
  const access = (c: Conn) => ("auth" in c ? t(`ssh.auth.${c.auth}`) : t(`ftp.tls.${c.tls}`));

  return (
    <dialog {...dialog} className="dialog remote-dialog" aria-label={t("remote.title")}>
      {open !== false && (
        <div className="remote">
          <header className="settings-head remote-head">
            <h3>{t("remote.title")}</h3>
            <span style={{ flex: 1 }} />
            {kind === "ssh" && (
              <button type="button" className="btn" onClick={() => { close(); runCommand("dux.ssh.keys"); }}>
                <KeyRound size={14} aria-hidden /> {t("ssh.keys.title")}
              </button>
            )}
            {kind === "ssh" && (
              <button type="button" className="btn" onClick={() => void importConfig()} title={t("ssh.import.hint")}>
                <Download size={14} aria-hidden /> {t("ssh.import")}
              </button>
            )}
            <button type="button" className="btn" onClick={() => setEdit(kind === "ssh" ? { ...EMPTY_SSH } : { ...EMPTY_FTP })} autoFocus>
              <Plus size={14} aria-hidden /> {t("ssh.new")}
            </button>
          </header>
          <div className="seg remote-tabs" role="tablist">
            {(["ssh", "ftp"] as const).map((k) => (
              <button key={k} type="button" role="tab" aria-selected={kind === k} data-on={kind === k || undefined} onClick={() => switchKind(k)}>
                {t(`remote.tab.${k}`)}
              </button>
            ))}
          </div>
          {error && <p className="field-error" role="alert">{error}</p>}
          <datalist id="remote-groups">
            {groupsOf(list).filter(Boolean).map((g) => <option key={g} value={g} />)}
          </datalist>
          {edit ? (
            <form className="remote-form" onSubmit={save}>
              {"auth" in edit ? sshForm(edit) : ftpForm(edit)}
              <p className="muted remote-note">{t("ssh.noSecrets")}</p>
              <footer className="dialog-actions">
                <button type="button" className="btn" onClick={() => setEdit(null)}>{t("common.cancel")}</button>
                <button type="submit" className="btn primary">{t("common.ok")}</button>
              </footer>
            </form>
          ) : (
            <div className="remote-list">
              {active.some((r) => r.authority.startsWith(scheme)) && (
                <section>
                  <h4>{t("ssh.active")}</h4>
                  {active.filter((r) => r.authority.startsWith(scheme)).map((r) => (
                    <div key={r.authority} className="remote-row" data-live>
                      <button type="button" className="remote-go" onClick={() => { close(); void goTo(side, r.home); }}>
                        <PlugZap size={18} aria-hidden />
                        <span className="remote-text">
                          <span className="remote-name">{safeName(r.label)}</span>
                          <span className="remote-sub">{safeName(r.authority)}</span>
                        </span>
                      </button>
                      <span className="remote-actions">
                        <button type="button" className="btn ghost icon" title={t("cmd.dux.remote.disconnect")} aria-label={t("cmd.dux.remote.disconnect")} onClick={() => disconnectRemote(r.authority).then(reload)}>
                          <Unplug size={15} aria-hidden />
                        </button>
                      </span>
                    </div>
                  ))}
                </section>
              )}
              {list.length === 0 ? (
                <div className="remote-empty">
                  <p className="muted">{t(kind === "ssh" ? "remote.empty.ssh" : "remote.empty.ftp")}</p>
                  <div className="row-actions">
                    <button type="button" className="btn primary" onClick={() => setEdit(kind === "ssh" ? { ...EMPTY_SSH } : { ...EMPTY_FTP })}>
                      <Plus size={14} aria-hidden /> {t("ssh.new")}
                    </button>
                    {kind === "ssh" && (
                      <button type="button" className="btn" onClick={() => void importConfig()} title={t("ssh.import.hint")}>
                        <Download size={14} aria-hidden /> {t("ssh.import")}
                      </button>
                    )}
                  </div>
                </div>
              ) : (
                <input
                  type="search"
                  className="remote-search"
                  placeholder={t("remote.search")}
                  aria-label={t("remote.search")}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              )}
              {list.length > 0 && shown.length === 0 && <p className="muted fav-empty">{t("remote.noMatch")}</p>}
              {groups.map((g) => {
                const rows = shown.filter((c) => groupOf(c) === g);
                const isFolded = folded.has(g) && !query;
                return (
                  <section key={g || "_"} className="remote-group">
                    <button type="button" className="remote-group-head" aria-expanded={!isFolded} onClick={() => fold(g)}>
                      {isFolded ? <ChevronRight size={14} aria-hidden /> : <ChevronDown size={14} aria-hidden />}
                      {g ? <Folder size={14} aria-hidden /> : null}
                      <span>{g ? safeName(g) : t("ssh.noGroup")}</span>
                      <span className="remote-count">{rows.length}</span>
                    </button>
                    {!isFolded &&
                      rows.map((c) => (
                        <div key={c.id} className="remote-row" data-live={isLive(c) || undefined}>
                          <button type="button" className="remote-go" title={t("remote.openFiles")} onClick={() => connect(c)} onDoubleClick={() => connect(c)}>
                            {kind === "ssh" ? <Server size={18} aria-hidden /> : <Globe size={18} aria-hidden />}
                            <span className="remote-text">
                              <span className="remote-name">
                                {safeName(c.name)}
                                {isLive(c) && <span className="remote-live">{t("remote.live")}</span>}
                              </span>
                              <span className="remote-sub">{safeName(addressOf(c))} · {access(c)}</span>
                            </span>
                          </button>
                          <span className="remote-actions">
                            <button type="button" className="btn ghost icon" title={t("remote.openFiles")} aria-label={`${t("remote.openFiles")} ${safeName(c.name)}`} onClick={() => connect(c)}>
                              <FolderOpen size={15} aria-hidden />
                            </button>
                            {kind === "ssh" && (
                              <button type="button" className="btn ghost icon" title={t("remote.openConsole")} aria-label={`${t("remote.openConsole")} ${safeName(c.name)}`} onClick={() => console_(c)}>
                                <SquareTerminal size={15} aria-hidden />
                              </button>
                            )}
                            <button type="button" className="btn ghost icon" title={t("ssh.edit")} aria-label={`${t("ssh.edit")} ${safeName(c.name)}`} onClick={() => setEdit({ ...c })}>
                              <Pencil size={15} aria-hidden />
                            </button>
                            <button type="button" className="btn ghost icon danger" title={t("ssh.delete")} aria-label={`${t("ssh.delete")} ${safeName(c.name)}`} onClick={() => void remove(c)}>
                              <Trash2 size={15} aria-hidden />
                            </button>
                          </span>
                        </div>
                      ))}
                  </section>
                );
              })}
            </div>
          )}
        </div>
      )}
    </dialog>
  );
}

/**
 * Botón de la barra de herramientas: conectar con un servidor guardado, ir a uno conectado o
 * desconectarlo, y abrir el catálogo de SSH o de FTP.
 */
export function RemoteMenu() {
  const t = useT();
  const open = useUi((s) => s.openMenu === "remote");
  const side = usePanels((s) => s.activeSide);
  const ref = useRef<HTMLDivElement>(null);
  const [ssh, setSsh] = useState<SshConn[]>([]);
  const [ftp, setFtp] = useState<FtpConn[]>([]);
  const [active, setActive] = useState<RemoteInfo[]>([]);
  const close = () => useUi.setState({ openMenu: null });

  useEffect(() => {
    if (!open) return;
    api.sshCatalog().then(setSsh).catch(() => setSsh([]));
    api.ftpCatalog().then(setFtp).catch(() => setFtp([]));
    api.remoteList().then(setActive).catch(() => setActive([]));
    const outside = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) close();
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    window.addEventListener("mousedown", outside);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("mousedown", outside);
      window.removeEventListener("keydown", esc);
    };
  }, [open]);

  const connect = (kind: Kind, conn: Conn) => {
    close();
    void connectInPanel(side, kind, conn, t);
  };

  const console_ = (conn: Conn) => {
    close();
    void connectConsole(side, conn, t);
  };

  const item = (key: string, label: React.ReactNode, sub: string, onClick: () => void, extra?: React.ReactNode) => (
    <div key={key} className="remote-menu-row">
      <button type="button" role="menuitem" className="menu-item" onClick={onClick}>
        <span className="remote-text">
          <span className="remote-name">{label}</span>
          {sub && <span className="remote-sub">{sub}</span>}
        </span>
      </button>
      {extra}
    </div>
  );

  const key = shownKey("dux.remote.menu", useSettings.getState().settings.keys);
  const title = `${t("cmd.dux.remote.menu")}${key ? ` (${key})` : ""}`;
  return (
    <div className="menu remote-menu" ref={ref}>
      <button
        type="button"
        className="tool tool-wide"
        title={title}
        aria-label={title}
        aria-haspopup="menu"
        aria-expanded={open}
        data-on={open || undefined}
        onClick={() => useUi.setState({ openMenu: open ? null : "remote" })}
      >
        <Globe size={17} strokeWidth={1.75} aria-hidden />
        <ChevronDown size={12} aria-hidden />
      </button>
      {open && (
        <div className="menu-popup remote-popup" role="menu" aria-label={title}>
          {active.length > 0 && (
            <>
              <div className="menu-group">{t("ssh.active")}</div>
              {active.map((r) =>
                item(
                  r.authority,
                  <><PlugZap size={14} aria-hidden /> {safeName(r.label)}</>,
                  safeName(r.authority),
                  () => {
                    close();
                    void goTo(side, r.home);
                  },
                  <button
                    type="button"
                    className="btn ghost icon"
                    title={t("cmd.dux.remote.disconnect")}
                    aria-label={`${t("cmd.dux.remote.disconnect")} ${safeName(r.label)}`}
                    onClick={() => disconnectRemote(r.authority).then(() => api.remoteList().then(setActive))}
                  >
                    <Unplug size={14} aria-hidden />
                  </button>,
                ),
              )}
              <div className="menu-sep" role="separator" />
            </>
          )}
          {(["ssh", "ftp"] as const).map((k) => {
            const list: Conn[] = k === "ssh" ? ssh : ftp;
            return (
              <div key={k}>
                <div className="menu-group">{t(`remote.tab.${k}`)}</div>
                {list.length === 0 && <div className="menu-empty">{t("ssh.empty")}</div>}
                {groupsOf(list).map((g) => (
                  <div key={g || "_"}>
                    {(g || groupsOf(list).length > 1) && <div className="menu-subgroup">{g ? safeName(g) : t("ssh.noGroup")}</div>}
                    {list.filter((c) => groupOf(c) === g).map((c) =>
                      item(
                        `${k}-${c.id}`,
                        safeName(c.name),
                        safeName(addressOf(c)),
                        () => connect(k, c),
                        <span className="remote-menu-actions">
                          <button type="button" className="btn ghost icon" title={t("remote.openFiles")} aria-label={`${t("remote.openFiles")} ${safeName(c.name)}`} onClick={() => connect(k, c)}>
                            <FolderOpen size={14} aria-hidden />
                          </button>
                          {k === "ssh" && (
                            <button type="button" className="btn ghost icon" title={t("remote.openConsole")} aria-label={`${t("remote.openConsole")} ${safeName(c.name)}`} onClick={() => console_(c)}>
                              <SquareTerminal size={14} aria-hidden />
                            </button>
                          )}
                        </span>,
                      ),
                    )}
                  </div>
                ))}
              </div>
            );
          })}
          <div className="menu-sep" role="separator" />
          <button type="button" role="menuitem" className="menu-item" onClick={() => useUi.setState({ openMenu: null, remoteOpen: "ssh" })}>
            <span><Settings2 size={14} aria-hidden /> {t("remote.manage.ssh")}</span>
          </button>
          <button type="button" role="menuitem" className="menu-item" onClick={() => useUi.setState({ openMenu: null, remoteOpen: "ftp" })}>
            <span><Settings2 size={14} aria-hidden /> {t("remote.manage.ftp")}</span>
            <span className="menu-key">Ctrl+F</span>
          </button>
        </div>
      )}
    </div>
  );
}
