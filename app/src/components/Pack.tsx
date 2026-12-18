import { useEffect, useState } from "react";

import { errorText } from "../errors";
import type { ConflictPolicy, PackFormat } from "../ipc";
import { startPack, startUnpack, targetsOf } from "../store/ops";
import { activeTab, other, setPasswordPrompt, usePanels } from "../store/panels";
import { useSettings, useT } from "../store/settings";
import { useUi } from "../store/ui";
import { useDialog } from "./Chrome";

const FORMATS: PackFormat[] = ["zip", "7z", "tar.gz", "tar.xz", "tar.zst", "tar.bz2", "tar"];

/** Pide la contraseña de un comprimido con el diálogo genérico y devuelve `null` si se cancela. */
function askPassword(retry: boolean): Promise<string | null> {
  return new Promise((resolve) => {
    let answered = false;
    useUi.setState({
      prompt: {
        title: retry ? "password.retry" : "password.title",
        label: "password.label",
        initial: "",
        secret: true,
        translate: true,
        submit: async (value) => {
          answered = true;
          resolve(value || null);
          return null;
        },
      },
    });
    const stop = useUi.subscribe((s) => {
      if (s.prompt == null) {
        stop();
        if (!answered) resolve(null);
      }
    });
  });
}

setPasswordPrompt(askPassword);

export function PackDialog() {
  const t = useT();
  const mode = useUi((s) => s.pack);
  const behavior = useSettings((s) => s.settings.behavior);
  const [name, setName] = useState("");
  const [format, setFormat] = useState<PackFormat>("zip");
  const [password, setPassword] = useState("");
  const [level, setLevel] = useState(6);
  const [volumes, setVolumes] = useState("");
  const [conflict, setConflict] = useState<ConflictPolicy>("skip");
  const [error, setError] = useState<string | null>(null);
  const close = () => useUi.setState({ pack: null });
  const dialog = useDialog(mode != null, close);

  const side = usePanels.getState().activeSide;
  const targets = mode ? targetsOf(side) : null;
  const source = activeTab(side);
  const dest = activeTab(other(side));
  const base = targets?.single ? targets.single.replace(/\.[^.]+$/, "") || targets.single : (source.path.split(/[\\/]/).filter(Boolean).pop() ?? "archivo");

  useEffect(() => {
    if (!mode) return;
    setName(base);
    setPassword("");
    setVolumes("");
    setError(null);
    setConflict(behavior.default_conflict);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode]);

  if (!mode || !targets || !dest.listing) return <dialog {...dialog} className="dialog" />;
  const destId = dest.listing.id;
  const isTar = format.startsWith("tar");
  const what = targets.single ? `«${targets.single}»` : t("ops.items", { count: targets.indices.length });

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (source.listing?.archive || dest.listing?.archive) {
      setError("archive_local_only");
      return;
    }
    if (source.listing?.remote || dest.listing?.remote) {
      setError("remote_unsupported");
      return;
    }
    if (mode === "pack") {
      const file = `${name.trim()}.${format}`;
      if (!name.trim()) return;
      const volumeMib = volumes.trim() ? Math.floor(Number(volumes)) : undefined;
      if (volumeMib !== undefined && !(volumeMib > 0)) {
        setError("invalid_number");
        return;
      }
      startPack({ id: targets.listingId, indices: targets.indices, destId, name: file, format, password: isTar ? undefined : password || undefined, level, volumeMib }, targets.indices.length, dest.path);
    } else {
      startUnpack({ id: targets.listingId, index: targets.indices[0], destId, subfolder: name.trim() || undefined, conflict, password: password || undefined }, targets.single, dest.path);
    }
    close();
  };

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="pack-title">
      <form onSubmit={submit}>
        <h2 id="pack-title">{mode === "pack" ? t("pack.title", { what }) : t("unpack.title", { what: targets.single })}</h2>
        <label className="field">
          <span>{mode === "pack" ? t("pack.name") : t("unpack.subfolder")}</span>
          <input autoFocus value={name} spellCheck={false} autoComplete="off" onChange={(e) => setName(e.target.value)} onFocus={(e) => e.currentTarget.select()} />
        </label>
        {mode === "pack" ? (
          <>
            <label className="field">
              <span>{t("pack.format")}</span>
              <select value={format} onChange={(e) => setFormat(e.target.value as PackFormat)}>
                {FORMATS.map((f) => <option key={f} value={f}>.{f}</option>)}
              </select>
            </label>
            <label className="field">
              <span>{t("pack.level")}: {level}</span>
              <input type="range" min={0} max={9} value={level} onChange={(e) => setLevel(Number(e.target.value))} />
            </label>
            <label className="field">
              <span>{t("pack.volumes")}</span>
              <input type="number" min={1} step={1} inputMode="numeric" value={volumes} placeholder="700" onChange={(e) => setVolumes(e.target.value)} />
            </label>
          </>
        ) : (
          <label className="field">
            <span>{t("ops.ifExists")}</span>
            <select value={conflict} onChange={(e) => setConflict(e.target.value as ConflictPolicy)}>
              {(["skip", "overwrite", "keep_both"] as const).map((p) => <option key={p} value={p}>{t(`opt.${p}`)}</option>)}
            </select>
          </label>
        )}
        <label className="field">
          <span>{mode === "pack" && isTar ? t("pack.password.tar") : mode === "pack" ? t("pack.password") : t("password.label")}</span>
          <input type="password" value={password} disabled={mode === "pack" && isTar} autoComplete="new-password" onChange={(e) => setPassword(e.target.value)} />
        </label>
        <p className="muted">{t(mode === "pack" ? "pack.into" : "unpack.into", { dest: dest.path })}</p>
        {error && <p className="field-error" role="alert">{errorText(t, error)}</p>}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary">{t(mode === "pack" ? "pack.start" : "unpack.start")}</button>
        </div>
      </form>
    </dialog>
  );
}
