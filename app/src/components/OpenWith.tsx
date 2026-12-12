import { AppWindow, Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import { errorText } from "../errors";
import { safeName } from "../format";
import { api, type OpenWithList } from "../ipc";
import { targetsOf } from "../store/ops";
import { usePanels } from "../store/panels";
import { useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

/** Filtra por nombre o descripción sin distinguir mayúsculas ni acentos. */
export function filterApps<T extends { name: string; comment: string | null }>(apps: T[], text: string): T[] {
  const fold = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  const q = fold(text.trim());
  if (!q) return apps;
  return apps.filter((a) => fold(a.name).includes(q) || fold(a.comment ?? "").includes(q));
}

/** «Abrir con…»: elige una de las aplicaciones instaladas para lo marcado o el fichero bajo el cursor. */
export function OpenWithDialog() {
  const t = useT();
  const open = useUi((s) => s.openWith);
  const close = () => useUi.setState({ openWith: false });
  const dialog = useDialog(open, close);
  const [list, setList] = useState<OpenWithList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [active, setActive] = useState(0);
  const [targets, setTargets] = useState<ReturnType<typeof targetsOf>>(null);
  const listRef = useRef<HTMLUListElement>(null);

  useEffect(() => {
    if (!open) return;
    setList(null);
    setError(null);
    setFilter("");
    setActive(0);
    const found = targetsOf(usePanels.getState().activeSide);
    setTargets(found);
    if (!found) {
      setError("props.noTarget");
      return;
    }
    let alive = true;
    api.openWithList(found.listingId, found.indices).then(
      (got) => alive && setList(got),
      (err) => alive && setError(String(err)),
    );
    return () => {
      alive = false;
    };
  }, [open]);

  const shown = useMemo(() => filterApps(list?.apps ?? [], filter), [list, filter]);

  useEffect(() => {
    listRef.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  if (!open) return <dialog {...dialog} className="dialog" />;

  const launch = async (index: number) => {
    const app = shown[index];
    if (!app || !targets) return;
    try {
      await api.openWith(targets.listingId, targets.indices, app.id);
      close();
      toast(t("openWith.opened", { app: app.name }));
    } catch (err) {
      setError(String(err));
    }
  };

  const what = targets ? (targets.single ? `«${safeName(targets.single)}»` : t("ops.items", { count: targets.indices.length })) : "";

  return (
    <dialog {...dialog} className="dialog open-with" aria-labelledby="open-with-title">
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void launch(active);
        }}
      >
        <header className="open-with-head">
          <h2 id="open-with-title">{t("openWith.title")}</h2>
          {list && <p>{t("openWith.for", { what, mime: list.mime })}</p>}
        </header>
        {list && list.apps.length > 0 && (
          <label className="open-with-search">
            <Search size={15} aria-hidden />
            <input
              autoFocus
              value={filter}
              placeholder={t("openWith.filter")}
              aria-label={t("openWith.filter")}
              aria-controls="open-with-list"
              aria-activedescendant={shown.length ? `open-with-${active}` : undefined}
              onChange={(e) => {
                setFilter(e.target.value);
                setActive(0);
              }}
              onKeyDown={(e) => {
                if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
                e.preventDefault();
                if (!shown.length) return;
                setActive((i) => (i + (e.key === "ArrowDown" ? 1 : -1) + shown.length) % shown.length);
              }}
            />
          </label>
        )}
        {error && <p className="field-error open-with-msg" role="alert">{error.startsWith("props.") ? t(error) : errorText(t, error)}</p>}
        {!error && !list && <p className="muted open-with-msg">{t("props.loading")}</p>}
        {list && list.apps.length === 0 && <p className="muted open-with-msg">{t("openWith.none")}</p>}
        {list && list.apps.length > 0 && shown.length === 0 && <p className="muted open-with-msg">{t("openWith.noMatch")}</p>}
        {shown.length > 0 && (
          <ul id="open-with-list" ref={listRef} className="open-with-list" role="listbox" aria-label={t("openWith.title")}>
            {shown.map((app, i) => (
              <li
                key={app.id}
                id={`open-with-${i}`}
                data-index={i}
                role="option"
                aria-selected={i === active}
                onMouseMove={() => setActive(i)}
                onClick={() => void launch(i)}
              >
                <span className="open-with-icon" aria-hidden><AppWindow size={18} strokeWidth={1.6} /></span>
                <span className="open-with-text">
                  <span className="open-with-name">{safeName(app.name)}</span>
                  {app.comment && <span className="open-with-comment">{safeName(app.comment)}</span>}
                </span>
                {app.default && <span className="props-badge">{t("openWith.default")}</span>}
              </li>
            ))}
          </ul>
        )}
        <footer className="dialog-actions props-actions">
          <button type="button" className="btn" onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary" disabled={!shown.length}>{t("openWith.open")}</button>
        </footer>
      </form>
    </dialog>
  );
}
