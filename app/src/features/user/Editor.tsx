import { useEffect, useMemo, useState } from "react";
import { ArrowDown, ArrowUp, Minus, Plus, SquareMousePointer, Trash2, X } from "lucide-react";

import { COMMANDS } from "../../commands";
import { commandIcon } from "../../commandIcons";
import { useDialog } from "../../components/Chrome";
import { safeName } from "../../format";
import type { UserItem } from "../../ipc";
import { updateSettings, useSettings, useT } from "../../store/settings";
import { USER_ICONS, emptyItem, isSeparator, itemProblems, useUserUi, type UserList } from "./store";

const MARKERS = ["%P", "%T", "%N", "%O", "%E", "%S", "%%"] as const;

/** Editor de los botones de usuario y del menú de usuario (las dos listas en el mismo diálogo). */
export function UserItemsDialog() {
  const t = useT();
  const editing = useUserUi((s) => s.editing);
  const settings = useSettings((s) => s.settings);
  const [list, setList] = useState<UserList>("buttons");
  const [lists, setLists] = useState<Record<UserList, UserItem[]>>({ buttons: [], menu: [] });
  const [current, setCurrent] = useState(0);
  const close = () => useUserUi.setState({ editing: null });
  const dialog = useDialog(editing != null, close);

  useEffect(() => {
    if (!editing) return;
    setLists({ buttons: structuredClone(settings.buttons), menu: structuredClone(settings.user_menu) });
    setList(editing);
    setCurrent(0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editing]);

  const commands = useMemo(
    () => COMMANDS.filter((c) => !c.internal && c.run).map((c) => ({ id: c.id, title: t(`cmd.${c.id}`) })).sort((a, b) => a.title.localeCompare(b.title)),
    [t],
  );

  if (!editing) return <dialog {...dialog} className="dialog" />;
  const items = lists[list];
  const item = items[current];
  const problems = [...itemProblems(lists.buttons).map((p) => ({ ...p, list: "buttons" })), ...itemProblems(lists.menu).map((p) => ({ ...p, list: "menu" }))];

  const setItems = (next: UserItem[]) => setLists({ ...lists, [list]: next });
  const patch = (p: Partial<UserItem>) => item && setItems(items.map((x, i) => (i === current ? { ...x, ...p } : x)));
  const insert = (x: UserItem) => {
    const at = items.length ? current + 1 : 0;
    setItems([...items.slice(0, at), x, ...items.slice(at)]);
    setCurrent(at);
  };
  const remove = () => {
    if (!item) return;
    setItems(items.filter((_, i) => i !== current));
    setCurrent(Math.max(0, Math.min(current, items.length - 2)));
  };
  const move = (delta: number) => {
    const j = current + delta;
    if (!item || j < 0 || j >= items.length) return;
    const next = [...items];
    [next[current], next[j]] = [next[j], next[current]];
    setItems(next);
    setCurrent(j);
  };
  const setKind = (kind: "command" | "program") =>
    patch(kind === "command" ? { command: commands[0]?.id ?? "dux.app.palette", program: "", args: "", dir: "" } : { command: "" });
  const addMarker = (m: string) => item && patch({ args: /^$|[\s=:/\\("]$/.test(item.args) ? `${item.args}${m}` : `${item.args} ${m}` });
  const save = (e: React.FormEvent) => {
    e.preventDefault();
    if (problems.length) return;
    const clean = (x: UserItem): UserItem => ({ ...x, title: x.title.trim(), program: x.program.trim(), args: x.args.trim(), dir: x.dir.trim() });
    updateSettings((d) => {
      d.buttons = lists.buttons.map(clean);
      d.user_menu = lists.menu.map(clean);
    });
    close();
  };

  const iconOf = (x: UserItem) => USER_ICONS[x.icon] ?? (x.command ? commandIcon(x.command) : undefined);
  const detail = (x: UserItem) => (x.command ? t(`cmd.${x.command}`) : x.program ? safeName(x.args ? `${x.program} ${x.args}` : x.program) : t("user.empty"));
  const sep = item ? isSeparator(item) : false;
  const kind = item?.command ? "command" : "program";
  const PreviewIcon = item ? iconOf(item) : undefined;

  return (
    <dialog {...dialog} className="dialog user-dialog" aria-labelledby="user-title">
      <form onSubmit={save}>
        <header className="user-head">
          <div>
            <h2 id="user-title">{t("user.title")}</h2>
            <p className="muted">{t("user.subtitle")}</p>
          </div>
          <button type="button" className="btn ghost" aria-label={t("common.close")} onClick={close}><X size={16} aria-hidden /></button>
        </header>
        <div className="user-tabs" role="tablist">
          {(["buttons", "menu"] as UserList[]).map((l) => (
            <button key={l} type="button" role="tab" aria-selected={l === list} data-on={l === list || undefined} onClick={() => { setList(l); setCurrent(0); }}>
              {t(`user.list.${l}`)}
              <span className="user-count">{lists[l].filter((x) => !isSeparator(x)).length}</span>
            </button>
          ))}
        </div>
        <div className="user-body">
          <aside className="user-side">
            <div className="user-actions">
              <button type="button" className="btn primary" onClick={() => insert({ ...emptyItem(), title: t("user.newTitle") })}><Plus size={14} aria-hidden />{t("user.add")}</button>
              <span className="user-actions-gap" />
              <button type="button" className="btn ghost icon" aria-label={t("user.addSeparator")} title={t("user.addSeparator")} onClick={() => insert({ ...emptyItem(), title: "-" })}><Minus size={15} aria-hidden /></button>
              <button type="button" className="btn ghost icon" disabled={!item || current === 0} aria-label={t("cols.up")} title={t("cols.up")} onClick={() => move(-1)}><ArrowUp size={15} aria-hidden /></button>
              <button type="button" className="btn ghost icon" disabled={!item || current === items.length - 1} aria-label={t("cols.down")} title={t("cols.down")} onClick={() => move(1)}><ArrowDown size={15} aria-hidden /></button>
              <button type="button" className="btn ghost icon danger" disabled={!item} aria-label={t("cols.remove")} title={t("cols.remove")} onClick={remove}><Trash2 size={15} aria-hidden /></button>
            </div>
            <div className="user-list" role="listbox" aria-label={t(`user.list.${list}`)}>
              {items.length === 0 && (
                <div className="user-empty">
                  <SquareMousePointer size={28} aria-hidden />
                  <p>{t("user.none")}</p>
                </div>
              )}
              {items.map((x, i) => {
                const Icon = iconOf(x);
                return (
                  <button key={i} type="button" role="option" aria-selected={i === current} className="user-row" data-on={i === current || undefined} data-sep={isSeparator(x) || undefined} onClick={() => setCurrent(i)}>
                    {isSeparator(x) ? (
                      <span className="user-row-sep">{t("user.separator")}</span>
                    ) : (
                      <>
                        <span className="user-row-icon">{Icon ? <Icon size={16} aria-hidden /> : <b>{safeName(x.title).slice(0, 2)}</b>}</span>
                        <span className="user-row-text">
                          <span className="user-row-title">{safeName(x.title) || "—"}</span>
                          <span className="user-row-detail">{detail(x)}</span>
                        </span>
                      </>
                    )}
                  </button>
                );
              })}
            </div>
          </aside>

          <section className="user-form">
            {!item ? (
              <p className="muted user-placeholder">{t("user.pick")}</p>
            ) : sep ? (
              <p className="muted user-placeholder">{t("user.isSeparator")}</p>
            ) : (
              <>
                <div className="user-preview" aria-hidden>
                  <span className="user-preview-label">{t("user.preview")}</span>
                  <span className="user-preview-btn">{PreviewIcon ? <PreviewIcon size={18} strokeWidth={1.75} /> : <b>{safeName(item.title).slice(0, 2)}</b>}</span>
                  <span className="user-preview-title">{safeName(item.title) || "—"}</span>
                </div>

                <label className="field">
                  <span>{t("user.field.title")}</span>
                  <input value={item.title} maxLength={120} onChange={(e) => patch({ title: e.target.value })} />
                </label>

                <div className="field">
                  <span>{t("user.field.kind")}</span>
                  <div className="user-kind" role="radiogroup" aria-label={t("user.field.kind")}>
                    {(["command", "program"] as const).map((k) => (
                      <button key={k} type="button" role="radio" aria-checked={k === kind} data-on={k === kind || undefined} onClick={() => k !== kind && setKind(k)}>
                        <b>{t(`user.kind.${k}`)}</b>
                        <span>{t(`user.kind.${k}.hint`)}</span>
                      </button>
                    ))}
                  </div>
                </div>

                {kind === "command" ? (
                  <label className="field">
                    <span>{t("user.field.command")}</span>
                    <select value={item.command} onChange={(e) => patch({ command: e.target.value })}>
                      {!commands.some((c) => c.id === item.command) && <option value={item.command}>{item.command}</option>}
                      {commands.map((c) => <option key={c.id} value={c.id}>{c.title}</option>)}
                    </select>
                  </label>
                ) : (
                  <>
                    <label className="field">
                      <span>{t("user.field.program")}</span>
                      <input className="mono" value={item.program} spellCheck={false} maxLength={4096} aria-describedby="user-program-hint" onChange={(e) => patch({ program: e.target.value })} placeholder="/usr/bin/code" />
                    </label>
                    <small id="user-program-hint" className="muted user-hint">{t("user.field.program.hint")}</small>
                    <label className="field">
                      <span>{t("user.field.args")}</span>
                      <input className="mono" value={item.args} spellCheck={false} maxLength={4096} onChange={(e) => patch({ args: e.target.value })} placeholder={'"%P%N"'} />
                    </label>
                    <div className="user-markers">
                      {MARKERS.map((m) => (
                        <button key={m} type="button" className="user-marker" title={t(`user.marker.${m}`)} onClick={() => addMarker(m)}>
                          <code>{m}</code>
                          <span>{t(`user.marker.${m}`)}</span>
                        </button>
                      ))}
                    </div>
                    <label className="field">
                      <span>{t("user.field.dir")}</span>
                      <input className="mono" value={item.dir} spellCheck={false} maxLength={4096} onChange={(e) => patch({ dir: e.target.value })} placeholder="%P" />
                    </label>
                  </>
                )}

                <div className="field">
                  <span>{t("user.field.icon")}</span>
                  <div className="user-icons" role="radiogroup" aria-label={t("user.field.icon")}>
                    <button type="button" role="radio" aria-checked={!item.icon} data-on={!item.icon || undefined} title={t("user.icon.none")} onClick={() => patch({ icon: "" })}>
                      <b>Aa</b>
                    </button>
                    {Object.entries(USER_ICONS).map(([k, Icon]) => (
                      <button key={k} type="button" role="radio" aria-checked={item.icon === k} data-on={item.icon === k || undefined} title={k} aria-label={k} onClick={() => patch({ icon: k })}>
                        <Icon size={16} aria-hidden />
                      </button>
                    ))}
                  </div>
                </div>
              </>
            )}
          </section>
        </div>
        {problems.length > 0 && (
          <ul className="user-problems" role="alert">
            {problems.map((p, i) => <li key={i}>{t(`user.list.${p.list}`)} · {t(p.key, { n: p.n })}</li>)}
          </ul>
        )}
        <footer className="dialog-actions">
          <button type="button" className="btn" onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="btn primary" disabled={problems.length > 0}>{t("cols.save")}</button>
        </footer>
      </form>
    </dialog>
  );
}
