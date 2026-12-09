import { useEffect, useState } from "react";

import { errorText } from "../errors";
import { api, type AttrChange } from "../ipc";
import { targetsOf } from "../store/ops";
import { activeTab, getEntry, refresh, usePanels } from "../store/panels";
import { useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

type Tri = "keep" | "on" | "off";

const IS_WINDOWS = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);

function toLocalInput(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

const triValue = (v: Tri): boolean | null => (v === "keep" ? null : v === "on");

/** Cambiar atributos y fecha de modificación de lo marcado (o del fichero bajo el cursor). */
export function AttrsDialog() {
  const t = useT();
  const open = useUi((s) => s.attrs);
  const close = () => useUi.setState({ attrs: false });
  const dialog = useDialog(open, close);
  const [readonly, setReadonly] = useState<Tri>("keep");
  const [executable, setExecutable] = useState<Tri>("keep");
  const [changeDate, setChangeDate] = useState(false);
  const [date, setDate] = useState("");
  const [error, setError] = useState<string | null>(null);

  const side = usePanels.getState().activeSide;
  const targets = open ? targetsOf(side) : null;

  useEffect(() => {
    if (!open) return;
    setReadonly("keep");
    setExecutable("keep");
    setChangeDate(false);
    setError(null);
    const tab = activeTab(side);
    const first = targets && tab.listing ? getEntry(tab.listing.id, targets.indices[0]) : undefined;
    setDate(toLocalInput(first?.mtime ?? Date.now()));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open || !targets) return <dialog {...dialog} className="dialog" />;
  const what = targets.single ? `«${targets.single}»` : t("ops.items", { count: targets.indices.length });

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const change: AttrChange = {
      readonly: triValue(readonly),
      executable: IS_WINDOWS ? null : triValue(executable),
      modified_ms: changeDate && date ? new Date(date).getTime() : null,
    };
    if (change.readonly == null && change.executable == null && change.modified_ms == null) {
      close();
      return;
    }
    if (change.modified_ms != null && Number.isNaN(change.modified_ms)) {
      setError("invalid_date");
      return;
    }
    try {
      const errors = await api.attrsSet(targets.listingId, targets.indices, change);
      close();
      void refresh(side);
      if (errors.length) toast(t("attrs.failed", { count: errors.length, first: errorText(t, errors[0].code) }), "error");
      else toast(t("attrs.done"));
    } catch (err) {
      setError(String(err));
    }
  };

  const tri = (label: string, value: Tri, set: (v: Tri) => void) => (
    <label className="field">
      <span>{label}</span>
      <select value={value} onChange={(e) => set(e.target.value as Tri)}>
        <option value="keep">{t("attrs.keep")}</option>
        <option value="on">{t("attrs.on")}</option>
        <option value="off">{t("attrs.off")}</option>
      </select>
    </label>
  );

  return (
    <dialog {...dialog} className="dialog prompt" aria-labelledby="attrs-title">
      <form onSubmit={submit}>
        <h2 id="attrs-title">{t("attrs.title", { what })}</h2>
        {tri(t("attrs.readonly"), readonly, setReadonly)}
        {!IS_WINDOWS && tri(t("attrs.executable"), executable, setExecutable)}
        <label className="field-check">
          <input type="checkbox" checked={changeDate} onChange={(e) => setChangeDate(e.target.checked)} />
          <span>{t("attrs.changeDate")}</span>
        </label>
        <label className="field">
          <span>{t("attrs.date")}</span>
          <input type="datetime-local" step={1} value={date} disabled={!changeDate} onChange={(e) => setDate(e.target.value)} />
        </label>
        {error && <p className="field-error" role="alert">{errorText(t, error)}</p>}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary">{t("attrs.apply")}</button>
        </div>
      </form>
    </dialog>
  );
}
