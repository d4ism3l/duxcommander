import { useEffect, useState } from "react";
import { Copy, FolderOpen, RefreshCw, RotateCw, SquareTerminal, Unplug, X } from "lucide-react";

import { newTerminal } from "../features/term";
import { restartTerminal, stopReconnect, terminalDir } from "../features/term/sessions";
import { errorText } from "../errors";
import { safeName } from "../format";
import { api } from "../ipc";
import { addTab, refresh, setActiveSide, type Side, type Tab } from "../store/panels";
import { authorityOf, cancelReconnect, disconnectRemote, isDropped, reconnect, useLinks, wasConnected, type LinkState } from "../store/remote";
import { refreshRemoteTabs } from "../store/remoteWatch";
import { setSetting, useSettings, useT } from "../store/settings";
import { toast } from "../store/ui";

/** Estado que se muestra: el de la reconexión si la hay; si no, el que se deduce de la pestaña. */
function stateOf(tab: Tab, link: LinkState | undefined): LinkState {
  if (link === "reconnecting" || link === "failed") return link;
  if (tab.term) return tab.term.state === "reconnecting" ? "reconnecting" : tab.term.state === "closed" ? "lost" : "ok";
  if (tab.error && isDropped(tab.error)) return link === "ok" ? "ok" : "lost";
  return link ?? "ok";
}

/**
 * Barra de la conexión bajo las pestañas, cuando la pestaña activa es remota (carpeta SFTP/FTP o
 * terminal SSH): servidor y estado, reconectar, releer, abrir terminal o ficheros en la misma
 * carpeta, copiar la ruta, reconexión automática y desconectar.
 */
export function RemoteBar({ side, tab }: { side: Side; tab: Tab }) {
  const t = useT();
  const where = tab.term ? (tab.term.cwd ?? tab.path) : tab.path;
  const authority = authorityOf(where);
  const link = useLinks((s) => (authority ? s.by[authority] : undefined));
  const auto = useSettings((s) => s.settings.connections.auto_reconnect);
  const [label, setLabel] = useState<string | null>(null);

  useEffect(() => setLabel(null), [authority]);

  useEffect(() => {
    if (!authority) return;
    let alive = true;
    api.remoteList().then((list) => {
      const found = list.find((r) => r.authority === authority)?.label;
      if (alive && found) setLabel(found);
    }).catch(() => {});
    return () => {
      alive = false;
    };
  }, [authority, link?.state]);

  if (!authority) return null;
  const state = stateOf(tab, link?.state);
  const ssh = authority.startsWith("sftp://");
  const host = authority.replace(/^[a-z]+:\/\//, "");
  const statusText =
    state === "reconnecting"
      ? t(wasConnected(authority) ? "remote.bar.reconnecting" : "remote.bar.connecting", { attempt: link?.attempt ?? 1, max: link?.max ?? 1 })
      : state === "failed"
        ? link?.error && link.error !== "cancelled" ? `${t("remote.bar.failed")} · ${errorText(t, link.error)}` : t("remote.bar.failed")
        : state === "lost"
          ? t("remote.bar.lost")
          : t("remote.bar.ok");

  const doReconnect = () => {
    if (tab.term) {
      restartTerminal(tab.key);
      return;
    }
    void reconnect(authority, true).then((ok) => {
      if (ok) refreshRemoteTabs(authority);
    });
  };
  const doCancel = () => (tab.term ? stopReconnect(tab.key) : cancelReconnect(authority));
  const doCopy = () => {
    const path = tab.term ? (terminalDir(tab.key) ?? where) : where;
    void api.clipboardWrite(path).then(() => toast(t("remote.bar.copied"), "info")).catch(() => toast(t("error.clipboard_failed"), "error"));
  };
  const doOther = () => {
    setActiveSide(side);
    if (tab.term) addTab(side, terminalDir(tab.key) ?? where);
    else newTerminal();
  };
  const doDisconnect = () => {
    void disconnectRemote(authority).then(() => {
      if (!tab.term) void refresh(side);
    });
  };

  return (
    <div className="remote-bar" data-state={state} role="toolbar" aria-label={t("remote.bar.title")}>
      <span className="remote-dot" aria-hidden />
      <span className="remote-who" title={authority}>
        <strong>{safeName(label ?? host)}</strong>
        {label && <span className="muted">{safeName(host)}</span>}
      </span>
      <span className="remote-state" role="status" title={statusText}>{statusText}</span>
      <span className="remote-spacer" />
      {state === "reconnecting" ? (
        <button type="button" className="btn ghost icon" title={t("remote.bar.stop")} aria-label={t("remote.bar.stop")} onClick={doCancel}>
          <X size={14} aria-hidden />
        </button>
      ) : (
        <button type="button" className="btn ghost icon" data-attention={state !== "ok" || undefined} title={t("remote.bar.reconnect")} aria-label={t("remote.bar.reconnect")} onClick={doReconnect}>
          <RotateCw size={14} aria-hidden />
        </button>
      )}
      {!tab.term && (
        <button type="button" className="btn ghost icon" title={t("remote.bar.refresh")} aria-label={t("remote.bar.refresh")} onClick={() => void refresh(side)}>
          <RefreshCw size={14} aria-hidden />
        </button>
      )}
      {(tab.term || ssh) && (
        <button type="button" className="btn ghost icon" title={t(tab.term ? "remote.bar.files" : "remote.bar.terminal")} aria-label={t(tab.term ? "remote.bar.files" : "remote.bar.terminal")} onClick={doOther}>
          {tab.term ? <FolderOpen size={14} aria-hidden /> : <SquareTerminal size={14} aria-hidden />}
        </button>
      )}
      <button type="button" className="btn ghost icon" title={t("remote.bar.copy")} aria-label={t("remote.bar.copy")} onClick={doCopy}>
        <Copy size={14} aria-hidden />
      </button>
      <label className="remote-auto" title={t("set.connections.auto_reconnect")}>
        <input type="checkbox" role="switch" className="switch small" checked={auto} onChange={(e) => setSetting("connections", "auto_reconnect", e.target.checked)} />
        {t("remote.bar.auto")}
      </label>
      <button type="button" className="btn ghost icon" title={t("cmd.dux.remote.disconnect")} aria-label={t("cmd.dux.remote.disconnect")} onClick={doDisconnect}>
        <Unplug size={14} aria-hidden />
      </button>
    </div>
  );
}
