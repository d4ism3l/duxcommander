import { useEffect, useState } from "react";
import { AlertTriangle, Plus, RotateCcw, Trash2, Undo2, Wand2 } from "lucide-react";

import { errorText } from "../errors";
import { formatSize, safeName } from "../format";
import { api, type OrgArgs, type OrgCondition, type OrgPlan, type OrgRule } from "../ipc";
import { refresh, usePanels } from "../store/panels";
import type { Translate } from "../i18n";
import { localeOf, useSettings, useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";

const CATEGORIES = ["image", "video", "audio", "document", "archive", "installer", "code", "other"];

/** Nombres con que vienen las reglas de fábrica; se muestran traducidos. */
const FACTORY_NAMES: Record<string, string> = {
  Images: "image", Documents: "document", Videos: "video", Audio: "audio", Archives: "archive", Installers: "installer",
};

const shownName = (name: string, t: Translate) => (FACTORY_NAMES[name] ? t(`org.cat.${FACTORY_NAMES[name]}`) : name);

function args(path: string, t: Translate): OrgArgs {
  return {
    path,
    utc_offset_secs: -new Date().getTimezoneOffset() * 60,
    labels: Object.fromEntries(CATEGORIES.map((c) => [c, t(`org.cat.${c}`)])),
    no_ext_label: t("org.noExt"),
  };
}

function describe(c: OrgCondition, t: Translate, locale: string): string {
  switch (c.type) {
    case "name_mask": return t("org.c.mask", { v: c.mask });
    case "name_contains": return t("org.c.contains", { v: c.text });
    case "extension": return t("org.c.ext", { v: c.list.join(", ") });
    case "category": return c.categories.map((k) => t(`org.cat.${k}`)).join(", ");
    case "size": return t(c.cmp === "greater" ? "org.c.bigger" : "org.c.smaller", { v: formatSize(c.bytes, "short", locale) });
    case "age": return t(c.cmp === "greater" ? "org.c.older" : "org.c.newer", { v: c.days });
  }
}

/** Organizador por reglas: las reglas a la izquierda, la vista previa del plan a la derecha. */
export function OrganizeDialog() {
  const t = useT();
  const root = useUi((s) => s.organizeRoot);
  const close = () => useUi.setState({ organizeRoot: null });
  const dialog = useDialog(root != null, close);
  const locale = useSettings((s) => localeOf(s.settings));
  const side = usePanels((s) => s.activeSide);
  const [rules, setRules] = useState<OrgRule[]>([]);
  const [plan, setPlan] = useState<OrgPlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [canUndo, setCanUndo] = useState(false);
  const [newExt, setNewExt] = useState("");
  const [newDest, setNewDest] = useState("");

  const preview = (path = root) => {
    if (!path) return;
    setError(null);
    api.organizePreview(args(path, t)).then(setPlan).catch((e) => { setPlan(null); setError(errorText(t, e)); });
  };

  useEffect(() => {
    if (!root) return;
    setPlan(null);
    api.organizeRules().then(setRules).catch((e) => setError(errorText(t, e)));
    api.organizeCanUndo().then(setCanUndo).catch(() => undefined);
    preview(root);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [root]);

  const save = async (next: OrgRule[]) => {
    setRules(next);
    try {
      setRules(await api.organizeSetRules(next));
      preview();
    } catch (e) {
      toast(errorText(t, e), "error");
    }
  };

  const apply = async () => {
    if (!plan || !root) return;
    setBusy(true);
    try {
      const r = await api.organizeApply(plan.id, args(root, t));
      toast(t("org.done", { moved: r.moved, tagged: r.tagged, left: r.left }), r.errors.length ? "error" : undefined);
      for (const e of r.errors.slice(0, 3)) toast(`${safeName(e.name)}: ${errorText(t, e.reason)}`, "error");
      setCanUndo(r.moved > 0);
      void refresh(side);
      preview();
    } catch (e) {
      toast(errorText(t, e), "error");
    } finally {
      setBusy(false);
    }
  };

  const undo = async () => {
    setBusy(true);
    try {
      const r = await api.organizeUndo();
      toast(t("org.undone", { moved: r.moved, left: r.left }));
      setCanUndo(false);
      void refresh(side);
      preview();
    } finally {
      setBusy(false);
    }
  };

  const addRule = () => {
    const list = newExt.split(/[,;\s]+/).map((x) => x.replace(/^\*?\./, "").trim()).filter(Boolean);
    if (!list.length || !newDest.trim()) return;
    const id = Math.max(0, ...rules.map((r) => r.id)) + 1;
    void save([{ id, name: newDest.trim(), enabled: true, join: "all", conditions: [{ type: "extension", list }], action: { type: "move_to", template: newDest.trim() } }, ...rules]);
    setNewExt("");
    setNewDest("");
  };

  const ruleName = (id: number) => { const r = rules.find((x) => x.id === id); return r ? shownName(r.name, t) : `#${id}`; };
  const moves = plan?.steps.filter((s) => !s.conflict).length ?? 0;
  const conflicts = plan?.steps.filter((s) => s.conflict).length ?? 0;

  return (
    <dialog {...dialog} className="dialog organize-dialog" aria-label={t("org.title")}>
      {root && (
        <div className="organize">
          <header className="settings-head">
            <h3>{t("org.title")}</h3>
            <span className="usage-path"><bdi dir="ltr">{safeName(root)}</bdi></span>
          </header>
          <div className="organize-body">
            <section className="organize-rules" aria-label={t("org.rules")}>
              <div className="organize-sub">
                <strong>{t("org.rules")}</strong>
                <button type="button" className="btn ghost" title={t("org.reset")} aria-label={t("org.reset")} onClick={() => api.organizeReset().then((r) => { setRules(r); preview(); })}>
                  <RotateCcw size={14} aria-hidden />
                </button>
              </div>
              <form className="organize-new" onSubmit={(e) => { e.preventDefault(); addRule(); }}>
                <input value={newExt} onChange={(e) => setNewExt(e.target.value)} placeholder={t("org.new.ext")} aria-label={t("org.new.ext")} maxLength={500} />
                <input value={newDest} onChange={(e) => setNewDest(e.target.value)} placeholder={t("org.new.dest")} aria-label={t("org.new.dest")} maxLength={200} />
                <button type="submit" className="btn" disabled={!newExt.trim() || !newDest.trim()} title={t("org.new.add")} aria-label={t("org.new.add")}>
                  <Plus size={14} aria-hidden />
                </button>
              </form>
              <ol className="organize-list">
                {rules.map((r, i) => (
                  <li key={r.id} data-off={!r.enabled || undefined}>
                    <label className="field-check">
                      <input type="checkbox" checked={r.enabled} onChange={() => void save(rules.map((x, j) => (j === i ? { ...x, enabled: !x.enabled } : x)))} />
                      <span className="organize-name">{safeName(shownName(r.name, t))}</span>
                    </label>
                    <span className="muted organize-cond">
                      {r.conditions.map((c) => describe(c, t, locale)).join(r.join === "all" ? " · " : ` ${t("org.or")} `)}
                    </span>
                    {r.action.type === "move_to" ? (
                      <input
                        className="organize-tpl"
                        defaultValue={r.action.template}
                        aria-label={t("org.template")}
                        title={t("org.template.hint")}
                        maxLength={200}
                        onBlur={(e) => {
                          const v = e.target.value.trim();
                          if (r.action.type === "move_to" && v && v !== r.action.template) void save(rules.map((x, j) => (j === i ? { ...x, action: { type: "move_to", template: v } } : x)));
                        }}
                      />
                    ) : (
                      <span className="muted">{t("org.tag", { v: r.action.tag })}</span>
                    )}
                    {r.problem && <span className="organize-problem" title={errorText(t, `rule_${r.problem}`)}><AlertTriangle size={14} aria-hidden /></span>}
                    <button type="button" className="btn ghost" aria-label={t("org.delete")} title={t("org.delete")} onClick={() => void save(rules.filter((_, j) => j !== i))}>
                      <Trash2 size={14} aria-hidden />
                    </button>
                  </li>
                ))}
              </ol>
            </section>
            <section className="organize-preview" aria-label={t("org.preview")}>
              <div className="organize-sub">
                <strong>{t("org.preview")}</strong>
                {plan && <span className="muted">{t("org.summary", { moves, conflicts, skipped: plan.skipped.length })}</span>}
              </div>
              {error && <p className="organize-error">{error}</p>}
              {plan && plan.steps.length === 0 && !error && <p className="muted">{t("org.nothing")}</p>}
              {plan && plan.steps.length > 0 && (
                <div className="organize-table" role="table">
                  {plan.steps.slice(0, 2000).map((s, i) => (
                    <div role="row" key={i} className="organize-row" data-conflict={s.conflict ?? undefined}>
                      <span role="cell">{safeName(s.name)}</span>
                      <span role="cell" className="muted">→</span>
                      <span role="cell">{s.dest != null ? safeName(s.dest) : t("org.tag", { v: s.tag ?? 0 })}</span>
                      <span role="cell" className="muted organize-rule">{s.conflict ? errorText(t, `org_${s.conflict}`) : safeName(ruleName(s.rule_id))}</span>
                    </div>
                  ))}
                </div>
              )}
              {plan?.truncated && <p className="muted">{t("org.truncated")}</p>}
            </section>
          </div>
          <footer className="dialog-actions">
            <button type="button" className="btn" disabled={!canUndo || busy} onClick={() => void undo()}>
              <Undo2 size={14} aria-hidden /> {t("org.undo")}
            </button>
            <span style={{ flex: 1 }} />
            <button type="button" className="btn" onClick={close}>{t("common.close")}</button>
            <button type="button" className="btn primary" disabled={!moves || busy} onClick={() => void apply()}>
              <Wand2 size={14} aria-hidden /> {t("org.apply", { count: moves })}
            </button>
          </footer>
        </div>
      )}
    </dialog>
  );
}
