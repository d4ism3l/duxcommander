import { useEffect, useMemo, useState } from "react";
import { Copy, KeyRound, Loader2, Lock, Plus, Search, ServerCog, ShieldAlert, ShieldCheck, Trash2, Upload } from "lucide-react";

import { useDialog } from "../../components/Chrome";
import { errorText } from "../../errors";
import { safeName } from "../../format";
import { api, type RemoteInfo } from "../../ipc";
import { useT } from "../../store/settings";
import { toast } from "../../store/ui";
import { tail } from "./mask";
import { KEY_SIZES, keysApi, type AuthorizedKey, type KeyAlgorithm, type KeyList, type KnownList } from "./api";
import { useSshKeys, type KeysTab } from "./store";

const TABS: KeysTab[] = ["keys", "known", "authorized"];
const ALGORITHMS: KeyAlgorithm[] = ["ed25519", "ecdsa", "rsa"];

/** Nombre de fichero habitual para un algoritmo, sin pisar uno que ya exista. */
function defaultName(algorithm: KeyAlgorithm, taken: string[]): string {
  const base = `id_${algorithm}`;
  if (!taken.includes(base)) return base;
  let n = 2;
  while (taken.includes(`${base}_${n}`)) n++;
  return `${base}_${n}`;
}

function emptyForm(name: string) {
  return { name, comment: "", pass: "", pass2: "", algorithm: "ed25519" as KeyAlgorithm, bits: KEY_SIZES.ed25519[0] };
}

async function copy(text: string, done: string, failed: string): Promise<void> {
  try {
    await api.clipboardWrite(text);
    toast(done);
  } catch {
    toast(failed, "error");
  }
}

/** Claves propias, servidores conocidos y claves autorizadas en un servidor SFTP conectado. */
export function KeysDialog() {
  const t = useT();
  const open = useSshKeys((s) => s.open);
  const initialAuthority = useSshKeys((s) => s.authority);
  const close = () => useSshKeys.setState({ open: false });
  const dialog = useDialog(open !== false, close);
  const [tab, setTab] = useState<KeysTab>("keys");
  const [keys, setKeys] = useState<KeyList | null>(null);
  const [known, setKnown] = useState<KnownList | null>(null);
  const [servers, setServers] = useState<RemoteInfo[]>([]);
  const [authority, setAuthority] = useState("");
  const [authorized, setAuthorized] = useState<AuthorizedKey[] | null>(null);
  const [filter, setFilter] = useState("");
  const [confirm, setConfirm] = useState<string | null>(null);
  const [generating, setGenerating] = useState(false);
  const [form, setForm] = useState(emptyForm(""));
  const [sendKey, setSendKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const fail = (e: unknown) => setError(errorText(t, e));

  const loadKeys = () => keysApi.keys().then((k) => {
    setKeys(k);
    setSendKey((cur) => (k.keys.some((x) => x.public_line === cur) ? cur : (k.keys[0]?.public_line ?? "")));
  }).catch(fail);

  const loadAuthorized = (a: string) => {
    setAuthorized(null);
    if (!a) return;
    keysApi.authorized(a).then(setAuthorized).catch(fail);
  };

  useEffect(() => {
    if (open === false) return;
    setTab(open);
    setError(null);
    setConfirm(null);
    setFilter("");
    setGenerating(false);
    void loadKeys();
    keysApi.known().then(setKnown).catch(fail);
    api.remoteList().then((list) => {
      const sftp = list.filter((r) => r.authority.startsWith("sftp://"));
      setServers(sftp);
      const chosen = sftp.some((r) => r.authority === initialAuthority) ? initialAuthority : (sftp[0]?.authority ?? "");
      setAuthority(chosen);
      loadAuthorized(chosen);
    }).catch(() => setServers([]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const shownKnown = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const list = known?.entries ?? [];
    return q ? list.filter((e) => e.hosts.some((h) => h.toLowerCase().includes(q)) || tail(e.fingerprint).toLowerCase().includes(q) || e.key_type.includes(q)) : list;
  }, [known, filter]);

  if (open === false) return <dialog {...dialog} className="dialog" />;

  const switchTab = (next: KeysTab) => {
    setTab(next);
    setError(null);
    setConfirm(null);
  };

  const generate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    if (form.pass !== form.pass2) {
      setError(t("ssh.keys.passMismatch"));
      return;
    }
    setBusy(true);
    try {
      const key = await keysApi.generate(form.name, form.comment, form.pass, form.algorithm, form.bits);
      toast(t("ssh.keys.generated", { name: safeName(key.name) }));
      setGenerating(false);
      setError(null);
      await loadKeys();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  };

  const taken = (keys?.keys ?? []).map((k) => k.name);

  const startGenerate = () => {
    setForm(emptyForm(defaultName("ed25519", taken)));
    setGenerating(true);
    setError(null);
  };

  const setAlgorithm = (algorithm: KeyAlgorithm) => {
    const auto = form.name === "" || form.name === defaultName(form.algorithm, taken);
    setForm({ ...form, algorithm, bits: KEY_SIZES[algorithm][0], name: auto ? defaultName(algorithm, taken) : form.name });
  };

  const removeKnown = async (line: number, fingerprint: string) => {
    const id = `k${line}:${fingerprint}`;
    if (confirm !== id) {
      setConfirm(id);
      return;
    }
    setConfirm(null);
    try {
      setKnown(await keysApi.knownRemove(line, fingerprint));
      setError(null);
    } catch (e) {
      fail(e);
      keysApi.known().then(setKnown).catch(() => undefined);
    }
  };

  const authorize = async (publicLine: string, target = authority) => {
    if (!target || !publicLine || busy) return;
    setBusy(true);
    try {
      const added = await keysApi.authorize(target, publicLine);
      toast(t(added ? "ssh.auth.added" : "ssh.auth.present"));
      setError(null);
      if (target === authority) loadAuthorized(target);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const unauthorize = async (k: AuthorizedKey) => {
    const id = `a${k.key_type}:${k.key_base64}`;
    if (confirm !== id) {
      setConfirm(id);
      return;
    }
    setConfirm(null);
    setBusy(true);
    try {
      setAuthorized(await keysApi.unauthorize(authority, k.key_type, k.key_base64));
      setError(null);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const mine = new Set((keys?.keys ?? []).map((k) => k.public_line.split(/\s+/).slice(0, 2).join(" ")));
  const serverName = (a: string) => servers.find((r) => r.authority === a)?.label ?? a;

  const keysTab = (
    <>
      {generating ? (
        <form className="remote-form sshk-gen" onSubmit={generate}>
          <label className="field">
            <span>{t("ssh.keys.algorithm")}</span>
            <select autoFocus value={form.algorithm} onChange={(e) => setAlgorithm(e.target.value as KeyAlgorithm)}>
              {ALGORITHMS.map((a) => <option key={a} value={a}>{t(`ssh.keys.alg.${a}`)}</option>)}
            </select>
          </label>
          <label className="field">
            <span>{t("ssh.keys.bits")}</span>
            <select value={form.bits} disabled={KEY_SIZES[form.algorithm].length < 2} onChange={(e) => setForm({ ...form, bits: Number(e.target.value) })}>
              {KEY_SIZES[form.algorithm].map((b, i) => <option key={b} value={b}>{t(i === 0 && KEY_SIZES[form.algorithm].length > 1 ? "ssh.keys.bitsRecommended" : "ssh.keys.bitsN", { bits: b })}</option>)}
            </select>
          </label>
          <label className="field">
            <span>{t("ssh.keys.name")}</span>
            <input required maxLength={128} spellCheck={false} placeholder={`id_${form.algorithm}`} value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} />
          </label>
          <label className="field">
            <span>{t("ssh.keys.comment")}</span>
            <input maxLength={256} spellCheck={false} placeholder={t("ssh.keys.commentHint")} value={form.comment} onChange={(e) => setForm({ ...form, comment: e.target.value })} />
          </label>
          <label className="field">
            <span>{t("ssh.keys.pass")}</span>
            <input type="password" autoComplete="new-password" value={form.pass} onChange={(e) => setForm({ ...form, pass: e.target.value })} />
          </label>
          <label className="field">
            <span>{t("ssh.keys.pass2")}</span>
            <input type="password" autoComplete="new-password" value={form.pass2} onChange={(e) => setForm({ ...form, pass2: e.target.value })} aria-invalid={form.pass !== form.pass2} />
          </label>
          <p className="muted remote-note">
            {t(`ssh.keys.about.${form.algorithm}`)} {t(form.pass ? "ssh.keys.encrypted" : "ssh.keys.plainWarning")}
          </p>
          <footer className="dialog-actions">
            <button type="button" className="btn" disabled={busy} onClick={() => setGenerating(false)}>{t("common.cancel")}</button>
            <button type="submit" className="btn primary" disabled={busy}>
              {busy ? <Loader2 size={14} className="sshk-spin" aria-hidden /> : <KeyRound size={14} aria-hidden />}
              {t(busy ? "ssh.keys.generating" : "ssh.keys.generate")}
            </button>
          </footer>
        </form>
      ) : (
        <div className="remote-list">
          {keys && <p className="muted sshk-path">{safeName(keys.dir)}</p>}
          {keys?.keys.length === 0 && <p className="muted fav-empty">{t("ssh.keys.empty")}</p>}
          {keys?.keys.map((k) => (
            <div key={k.public_path} className="remote-row">
              <div className="remote-go sshk-item">
                {k.encrypted ? <Lock size={18} aria-label={t("ssh.keys.locked")} /> : <KeyRound size={18} aria-hidden />}
                <span className="remote-text">
                  <span className="remote-name">{safeName(k.name)} <span className="sshk-badge">{k.algorithm}</span>{!k.has_private && <span className="sshk-badge">{t("ssh.keys.publicOnly")}</span>}</span>
                  <span className="remote-sub sshk-fp">{tail(k.fingerprint)}{k.comment ? ` · ${safeName(k.comment)}` : ""}</span>
                </span>
              </div>
              <span className="remote-actions">
                <button type="button" className="btn ghost icon" title={t("ssh.keys.copy")} aria-label={`${t("ssh.keys.copy")} ${safeName(k.name)}`} onClick={() => void copy(k.public_line, t("ssh.keys.copied"), t("error.clipboard_failed"))}>
                  <Copy size={15} aria-hidden />
                </button>
                {authority && (
                  <button type="button" className="btn ghost icon" disabled={busy} title={t("ssh.keys.send", { server: safeName(serverName(authority)) })} aria-label={t("ssh.keys.send", { server: safeName(serverName(authority)) })} onClick={() => void authorize(k.public_line)}>
                    <Upload size={15} aria-hidden />
                  </button>
                )}
              </span>
            </div>
          ))}
        </div>
      )}
    </>
  );

  const knownTab = (
    <>
      <label className="sshk-filter">
        <Search size={14} aria-hidden />
        <input type="search" value={filter} placeholder={t("ssh.known.filter")} aria-label={t("ssh.known.filter")} spellCheck={false} onChange={(e) => setFilter(e.target.value)} />
      </label>
      <div className="remote-list">
        {known && <p className="muted sshk-path">{safeName(known.path)}{known.warnings > 0 ? ` · ${t("ssh.known.warnings", { count: known.warnings })}` : ""}</p>}
        {known && shownKnown.length === 0 && <p className="muted fav-empty">{t(known.entries.length ? "ssh.known.noMatch" : "ssh.known.empty")}</p>}
        {shownKnown.map((e) => {
          const id = `k${e.line}:${e.fingerprint}`;
          return (
            <div key={id} className="remote-row" data-marker={e.marker || undefined}>
              <div className="remote-go sshk-item">
                {e.marker === "revoked" ? <ShieldAlert size={18} aria-hidden /> : <ShieldCheck size={18} aria-hidden />}
                <span className="remote-text">
                  <span className="remote-name">
                    {e.hashed ? <em>{t("ssh.known.hashed")}</em> : safeName(e.hosts.join(", "))}{" "}
                    <span className="sshk-badge">{e.key_type}</span>
                    {e.marker && <span className="sshk-badge" data-warn>{t(`ssh.known.${e.marker}`)}</span>}
                  </span>
                  <span className="remote-sub sshk-fp">{tail(e.fingerprint)} · {t("ssh.known.line", { line: e.line })}</span>
                </span>
              </div>
              <span className="remote-actions">
                <button type="button" className="btn ghost icon" title={t("ssh.known.copyFp")} aria-label={t("ssh.known.copyFp")} onClick={() => void copy(e.fingerprint, t("ssh.known.fpCopied"), t("error.clipboard_failed"))}>
                  <Copy size={15} aria-hidden />
                </button>
                <button type="button" className={`btn ghost danger${confirm === id ? " sshk-confirm" : " icon"}`} title={t("ssh.known.remove")} aria-label={t("ssh.known.remove")} onClick={() => void removeKnown(e.line, e.fingerprint)} onBlur={() => setConfirm((c) => (c === id ? null : c))}>
                  <Trash2 size={15} aria-hidden />{confirm === id && <span>{t("ssh.confirm")}</span>}
                </button>
              </span>
            </div>
          );
        })}
      </div>
    </>
  );

  const authorizedTab = servers.length === 0 ? (
    <p className="muted fav-empty sshk-none"><ServerCog size={18} aria-hidden /> {t("ssh.auth.noServer")}</p>
  ) : (
    <>
      <div className="sshk-bar">
        <label className="field">
          <span>{t("ssh.auth.server")}</span>
          <select value={authority} onChange={(e) => { setAuthority(e.target.value); setConfirm(null); loadAuthorized(e.target.value); }}>
            {servers.map((r) => <option key={r.authority} value={r.authority}>{safeName(r.label)} · {safeName(r.authority)}</option>)}
          </select>
        </label>
        {(keys?.keys.length ?? 0) > 0 && (
          <label className="field">
            <span>{t("ssh.auth.add")}</span>
            <span className="sshk-add">
              <select value={sendKey} onChange={(e) => setSendKey(e.target.value)}>
                {keys?.keys.map((k) => <option key={k.public_path} value={k.public_line}>{safeName(k.name)}</option>)}
              </select>
              <button type="button" className="btn" disabled={busy || !sendKey} onClick={() => void authorize(sendKey)}>
                <Plus size={14} aria-hidden /> {t("ssh.auth.addBtn")}
              </button>
            </span>
          </label>
        )}
      </div>
      <p className="muted remote-note">{t("ssh.auth.note")}</p>
      <div className="remote-list">
        {authorized == null && <p className="muted fav-empty">{t("ssh.auth.loading")}</p>}
        {authorized?.length === 0 && <p className="muted fav-empty">{t("ssh.auth.empty")}</p>}
        {authorized?.map((k) => {
          const id = `a${k.key_type}:${k.key_base64}`;
          const own = mine.has(`${k.key_type} ${k.key_base64}`);
          return (
            <div key={id} className="remote-row">
              <div className="remote-go sshk-item">
                <KeyRound size={18} aria-hidden />
                <span className="remote-text">
                  <span className="remote-name">
                    {k.comment ? safeName(k.comment) : <em>{t("ssh.auth.noComment")}</em>}{" "}
                    <span className="sshk-badge">{k.key_type}</span>
                    {own && <span className="sshk-badge" data-own>{t("ssh.auth.mine")}</span>}
                  </span>
                  <span className="remote-sub sshk-fp">{k.fingerprint ? tail(k.fingerprint) : t("ssh.auth.unknownType")}{k.options ? ` · ${safeName(k.options)}` : ""}</span>
                </span>
              </div>
              <span className="remote-actions">
                <button type="button" className="btn ghost icon" title={t("ssh.keys.copy")} aria-label={t("ssh.keys.copy")} onClick={() => void copy([k.key_type, k.key_base64, k.comment].filter(Boolean).join(" "), t("ssh.keys.copied"), t("error.clipboard_failed"))}>
                  <Copy size={15} aria-hidden />
                </button>
                <button type="button" className={`btn ghost danger${confirm === id ? " sshk-confirm" : " icon"}`} disabled={busy} title={t("ssh.auth.remove")} aria-label={t("ssh.auth.remove")} onClick={() => void unauthorize(k)} onBlur={() => setConfirm((c) => (c === id ? null : c))}>
                  <Trash2 size={15} aria-hidden />{confirm === id && <span>{t(own ? "ssh.auth.confirmOwn" : "ssh.confirm")}</span>}
                </button>
              </span>
            </div>
          );
        })}
      </div>
    </>
  );

  return (
    <dialog {...dialog} className="dialog remote-dialog sshk-dialog" aria-label={t("ssh.keys.title")}>
      <div className="remote">
        <header className="settings-head remote-head">
          <h3>{t("ssh.keys.title")}</h3>
          <span style={{ flex: 1 }} />
          {tab === "keys" && !generating && (
            <button type="button" className="btn" onClick={startGenerate}>
              <Plus size={14} aria-hidden /> {t("ssh.keys.new")}
            </button>
          )}
        </header>
        <div className="seg remote-tabs" role="tablist">
          {TABS.map((k) => (
            <button key={k} type="button" role="tab" aria-selected={tab === k} data-on={tab === k || undefined} onClick={() => switchTab(k)}>
              {t(`ssh.tab.${k}`)}
            </button>
          ))}
        </div>
        {error && <p className="field-error" role="alert">{error}</p>}
        {tab === "keys" ? keysTab : tab === "known" ? knownTab : authorizedTab}
      </div>
    </dialog>
  );
}
