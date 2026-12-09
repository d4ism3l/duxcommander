import { useEffect, useState } from "react";
import { Download, Pencil, Plug, PlugZap, Plus, Server, Trash2, Unplug } from "lucide-react";

import { errorText } from "../errors";
import { safeName } from "../format";
import { api, type RemoteInfo, type SshConn } from "../ipc";
import { goTo, usePanels } from "../store/panels";
import { useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

const EMPTY: SshConn = { id: "", name: "", host: "", port: 22, user: "", auth: "agent", key_path: "", initial_dir: "", group: "" };

/** Catálogo de conexiones SSH: elegir, crear, editar, importar y conectar en el panel activo. */
export function RemoteDialog() {
  const t = useT();
  const open = useUi((s) => s.remoteOpen);
  const close = () => useUi.setState({ remoteOpen: false });
  const dialog = useDialog(open, close);
  const side = usePanels((s) => s.activeSide);
  const [list, setList] = useState<SshConn[]>([]);
  const [active, setActive] = useState<RemoteInfo[]>([]);
  const [edit, setEdit] = useState<SshConn | null>(null);
  const [connecting, setConnecting] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const reload = () => {
    api.sshCatalog().then(setList).catch((e) => setError(errorText(t, e)));
    api.remoteList().then(setActive).catch(() => undefined);
  };

  useEffect(() => {
    if (!open) return;
    setEdit(null);
    setError(null);
    reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const connect = async (c: SshConn) => {
    setConnecting(c.id);
    setError(null);
    try {
      const info = await api.sshConnect(c.id);
      close();
      await goTo(side, info.home);
    } catch (e) {
      setError(errorText(t, e));
    } finally {
      setConnecting(null);
    }
  };

  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!edit) return;
    try {
      setList(await api.sshSave({ ...edit, port: Number(edit.port) || 22 }));
      setEdit(null);
      setError(null);
    } catch (err) {
      setError(errorText(t, err));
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

  const groups = [...new Set(list.map((c) => c.group))].sort((a, b) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
  const field = (key: keyof SshConn, label: string, extra: React.InputHTMLAttributes<HTMLInputElement> = {}) =>
    edit && (
      <label className="field">
        <span>{label}</span>
        <input value={String(edit[key])} onChange={(e) => setEdit({ ...edit, [key]: e.target.value })} {...extra} />
      </label>
    );

  return (
    <dialog {...dialog} className="dialog remote-dialog" aria-label={t("ssh.title")}>
      {open && (
        <div className="remote">
          <header className="settings-head">
            <h3>{t("ssh.title")}</h3>
            <span style={{ flex: 1 }} />
            <button type="button" className="btn" onClick={() => void importConfig()} title={t("ssh.import.hint")}>
              <Download size={14} aria-hidden /> {t("ssh.import")}
            </button>
            <button type="button" className="btn" onClick={() => setEdit({ ...EMPTY })} autoFocus>
              <Plus size={14} aria-hidden /> {t("ssh.new")}
            </button>
          </header>
          {error && <p className="field-error" role="alert">{error}</p>}
          {edit ? (
            <form className="remote-form" onSubmit={save}>
              {field("name", t("ssh.f.name"), { required: true, maxLength: 200, autoFocus: true })}
              {field("host", t("ssh.f.host"), { required: true, maxLength: 253, spellCheck: false })}
              {field("port", t("ssh.f.port"), { type: "number", min: 1, max: 65535 })}
              {field("user", t("ssh.f.user"), { required: true, maxLength: 128, spellCheck: false })}
              <label className="field">
                <span>{t("ssh.f.auth")}</span>
                <select value={edit.auth} onChange={(e) => setEdit({ ...edit, auth: e.target.value as SshConn["auth"] })}>
                  {(["agent", "key_file", "password", "keyboard_interactive"] as const).map((a) => (
                    <option key={a} value={a}>{t(`ssh.auth.${a}`)}</option>
                  ))}
                </select>
              </label>
              {edit.auth === "key_file" && field("key_path", t("ssh.f.key"), { required: true, maxLength: 4096, placeholder: "~/.ssh/id_ed25519", spellCheck: false })}
              {field("initial_dir", t("ssh.f.dir"), { maxLength: 4096, placeholder: t("ssh.f.dir.hint"), spellCheck: false })}
              {field("group", t("ssh.f.group"), { maxLength: 64 })}
              <p className="muted remote-note">{t("ssh.noSecrets")}</p>
              <footer className="dialog-actions">
                <button type="button" className="btn" onClick={() => setEdit(null)}>{t("common.cancel")}</button>
                <button type="submit" className="btn primary">{t("common.ok")}</button>
              </footer>
            </form>
          ) : (
            <div className="remote-list">
              {active.length > 0 && (
                <section>
                  <h4>{t("ssh.active")}</h4>
                  {active.map((r) => (
                    <div key={r.authority} className="fav-row">
                      <button type="button" className="fav-go" onClick={() => { close(); void goTo(side, r.home); }}>
                        <PlugZap size={16} aria-hidden />
                        <span>{safeName(r.label)}</span>
                        <span className="palette-id">{safeName(r.authority)}</span>
                      </button>
                      <button type="button" className="btn ghost" title={t("cmd.dux.remote.disconnect")} aria-label={t("cmd.dux.remote.disconnect")} onClick={() => api.remoteDisconnect(r.authority).then(reload)}>
                        <Unplug size={14} aria-hidden />
                      </button>
                    </div>
                  ))}
                </section>
              )}
              {list.length === 0 && <p className="muted fav-empty">{t("ssh.empty")}</p>}
              {groups.map((g) => (
                <section key={g || "_"}>
                  {groups.length > 1 && <h4>{g ? safeName(g) : t("ssh.noGroup")}</h4>}
                  {list.filter((c) => c.group === g).map((c) => (
                    <div key={c.id} className="fav-row">
                      <button type="button" className="fav-go" disabled={connecting != null} onClick={() => void connect(c)}>
                        {connecting === c.id ? <Plug size={16} aria-hidden className="pulse" /> : <Server size={16} aria-hidden />}
                        <span>{safeName(c.name)}</span>
                        <span className="palette-id">{safeName(`${c.user}@${c.host}${c.port === 22 ? "" : `:${c.port}`}`)} · {t(`ssh.auth.${c.auth}`)}</span>
                      </button>
                      {connecting === c.id ? (
                        <button type="button" className="btn" onClick={() => api.sshCancel(c.id)}>{t("common.cancel")}</button>
                      ) : (
                        <>
                          <button type="button" className="btn ghost" title={t("ssh.edit")} aria-label={t("ssh.edit")} onClick={() => setEdit({ ...c })}>
                            <Pencil size={14} aria-hidden />
                          </button>
                          <button type="button" className="btn ghost" title={t("ssh.delete")} aria-label={t("ssh.delete")} onClick={() => api.sshDelete(c.id).then(setList).catch((e) => setError(errorText(t, e)))}>
                            <Trash2 size={14} aria-hidden />
                          </button>
                        </>
                      )}
                    </div>
                  ))}
                </section>
              ))}
            </div>
          )}
        </div>
      )}
    </dialog>
  );
}
