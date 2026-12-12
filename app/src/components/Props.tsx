import { Check, Copy, Files, Loader2 } from "lucide-react";
import { useEffect, useState } from "react";

import { errorText } from "../errors";
import { formatMode, formatSize, safeName } from "../format";
import { api, type EntryDto, type EntryProps, type PropsInfo, type PropsTotals } from "../ipc";
import { targetsOf } from "../store/ops";
import { getEntry, usePanels } from "../store/panels";
import { localeOf, useSettings, useT } from "../store/settings";
import { toast, useUi } from "../store/ui";
import { useDialog } from "./Chrome";
import { FileIcon } from "./FileIcon";

type Count = { totals: PropsTotals | null; done: boolean };

/** Hace falta contar si hay varias entradas o una carpeta (no a través de un enlace). */
export function needsCount(info: PropsInfo): boolean {
  return info.count > 1 || info.single?.kind === "dir";
}

/** Propiedades de lo marcado o de la entrada bajo el cursor (Alt+Enter). */
export function PropsDialog() {
  const t = useT();
  const open = useUi((s) => s.props);
  const locale = localeOf(useSettings((s) => s.settings));
  const close = () => useUi.setState({ props: false });
  const dialog = useDialog(open, close);
  const [info, setInfo] = useState<PropsInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [count, setCount] = useState<Count>({ totals: null, done: false });
  const [targets, setTargets] = useState<ReturnType<typeof targetsOf>>(null);
  const [entry, setEntry] = useState<EntryDto | undefined>(undefined);

  useEffect(() => {
    if (!open) return;
    setInfo(null);
    setError(null);
    setCount({ totals: null, done: false });
    const targets = targetsOf(usePanels.getState().activeSide);
    setTargets(targets);
    setEntry(targets?.indices.length === 1 ? getEntry(targets.listingId, targets.indices[0]) : undefined);
    if (!targets) {
      setError("props.noTarget");
      return;
    }
    let alive = true;
    let job: number | null = null;
    api.propsGet(targets.listingId, targets.indices).then(
      (got) => {
        if (!alive) return;
        setInfo(got);
        if (!needsCount(got)) return;
        api
          .propsCount(targets.listingId, targets.indices, (m) => {
            if (!alive || m.kind === "cancelled") return;
            setCount({ totals: m.totals, done: m.kind === "done" });
          })
          .then((id) => {
            if (alive) job = id;
            else void api.propsCancel(id);
          })
          .catch(() => undefined);
      },
      (err) => alive && setError(String(err)),
    );
    return () => {
      alive = false;
      if (job != null) void api.propsCancel(job);
    };
  }, [open]);

  if (!open) return <dialog {...dialog} className="dialog" />;

  const short = (n: number) => formatSize(n, "short", locale);
  const exact = (n: number) => `${formatSize(n, "bytes", locale)} B`;
  const when = (ms: number | null) =>
    ms == null ? null : new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "medium" }).format(new Date(ms));
  const single = info?.single ?? null;
  const counting = info != null && needsCount(info);
  const c = count.totals;
  const totalBytes = counting ? c?.bytes ?? null : single?.size ?? null;
  const allocated = counting ? c?.allocated ?? null : single?.allocated ?? null;
  const subtitle = info && (single ? kindText(t, single) : t("ops.items", { count: info.count }));

  return (
    <dialog {...dialog} className="dialog props-dialog" aria-labelledby="props-title">
      <form method="dialog" onSubmit={(e) => { e.preventDefault(); close(); }}>
        <header className="props-head">
          <span className="props-icon" aria-hidden>
            {entry ? <FileIcon entry={entry} size={36} /> : <Files size={36} strokeWidth={1.5} />}
          </span>
          <div className="props-heading">
            <h2 id="props-title">{single ? safeName(single.name) : t("props.title")}</h2>
            <p>
              {subtitle ?? t("props.loading")}
              {totalBytes != null && <> · {short(totalBytes)}</>}
            </p>
          </div>
        </header>

        {error && <p className="field-error props-error" role="alert">{error.startsWith("props.") ? t(error) : errorText(t, error)}</p>}

        {info && (
          <div className="props-body">
            <div className="props-col">
              <Section title={t("props.section.general")}>
                <Row label={t("props.location")}>
                  <span className="props-path">{safeName(info.dir)}</span>
                  {targets && (
                    <button type="button" className="props-copy" title={t("props.copyPath")} aria-label={t("props.copyPath")}
                      onClick={() => void api.clipboardCopy(targets.listingId, targets.indices, true).then(() => toast(t("props.copied")))}>
                      <Copy size={14} aria-hidden />
                    </button>
                  )}
                </Row>
                {single?.link_target != null && (
                  <Row label={t("props.target")}><span className="props-path" data-broken={single.link_broken || undefined}>{safeName(single.link_target)}</span></Row>
                )}
                {counting && (
                  <Row label={t("props.contentsLabel")}>
                    {c ? t("props.contents", { files: c.files, dirs: c.dirs }) : null}
                    {!count.done && <span className="props-busy"><Loader2 size={13} aria-hidden />{t("props.counting")}</span>}
                  </Row>
                )}
                {c?.errors ? <Row label={t("props.errors")}><span className="props-warn">{c.errors}</span></Row> : null}
              </Section>

              <Section title={t("props.section.size")}>
                <Row label={t("props.size")}>{totalBytes != null ? <Size short={short(totalBytes)} exact={exact(totalBytes)} /> : "…"}</Row>
                {allocated != null && <Row label={t("props.allocated")}><Size short={short(allocated)} exact={exact(allocated)} /></Row>}
              </Section>

              {info.volume_total != null && info.volume_available != null && info.volume_total > 0 && (
                <Section title={t("props.volume")}>
                  <div className="props-volume">
                    <div className="props-meter" role="meter" aria-valuemin={0} aria-valuemax={info.volume_total}
                      aria-valuenow={info.volume_total - info.volume_available} aria-label={t("props.volume")}>
                      <span style={{ width: `${Math.min(100, ((info.volume_total - info.volume_available) / info.volume_total) * 100)}%` }} />
                    </div>
                    <span>{t("props.volumeValue", { free: short(info.volume_available), total: short(info.volume_total) })}</span>
                  </div>
                </Section>
              )}
            </div>

            {single && (
              <div className="props-col">
                <Section title={t("props.section.dates")}>
                  <Row label={t("props.modified")}>{when(single.modified_ms)}</Row>
                  <Row label={t("props.accessed")}>{when(single.accessed_ms)}</Row>
                  {single.created_ms != null && <Row label={t("props.created")}>{when(single.created_ms)}</Row>}
                  {single.changed_ms != null && <Row label={t("props.changed")}>{when(single.changed_ms)}</Row>}
                </Section>

                <Section title={t("props.section.access")}>
                  {single.mode != null && <div className="props-row-wide"><Perms mode={single.mode} t={t} /></div>}
                  {single.uid != null && <Row label={t("props.owner")}>{safeName(single.owner ?? "?")} <span className="props-dim">({single.uid})</span></Row>}
                  {single.gid != null && <Row label={t("props.group")}>{safeName(single.group ?? "?")} <span className="props-dim">({single.gid})</span></Row>}
                  {single.inode != null && <Row label={t("props.inode")}>{t("props.inodeValue", { inode: single.inode, links: single.links ?? 1 })}</Row>}
                  <Row label={t("props.flags")}>
                    {single.readonly || single.hidden ? (
                      <span className="props-badges">
                        {single.readonly && <span className="props-badge">{t("attrs.readonly")}</span>}
                        {single.hidden && <span className="props-badge">{t("props.hidden")}</span>}
                      </span>
                    ) : <span className="props-dim">{t("props.none")}</span>}
                  </Row>
                </Section>
              </div>
            )}
          </div>
        )}

        <footer className="dialog-actions props-actions">
          {info && (
            <button type="button" className="btn" onClick={() => useUi.setState({ props: false, attrs: true })}>
              {t("props.changeAttrs")}
            </button>
          )}
          <button type="submit" className="btn primary">{t("common.close")}</button>
        </footer>
      </form>
    </dialog>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="props-section">
      <h3>{title}</h3>
      <dl>{children}</dl>
    </section>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="props-row">
      <dt>{label}</dt>
      <dd>{children ?? "…"}</dd>
    </div>
  );
}

function Size({ short, exact }: { short: string; exact: string }) {
  return <>{short} <span className="props-dim">{exact}</span></>;
}

/** Permisos como tabla quién × qué, con el octal y la forma de `ls`. */
function Perms({ mode, t }: { mode: number; t: ReturnType<typeof useT> }) {
  const m = formatMode(mode);
  const who = [t("props.who.owner"), t("props.who.group"), t("props.who.others")];
  const what = [t("props.can.read"), t("props.can.write"), t("props.can.exec")];
  return (
    <div className="props-perms">
      <table>
        <thead>
          <tr><th />{what.map((w) => <th key={w} scope="col">{w}</th>)}</tr>
        </thead>
        <tbody>
          {who.map((w, i) => (
            <tr key={w}>
              <th scope="row">{w}</th>
              {[0, 1, 2].map((j) => {
                const ch = m.text[i * 3 + j];
                const on = ch !== "-";
                return (
                  <td key={j} data-on={on || undefined} aria-label={on ? t("attrs.on") : t("attrs.off")}>
                    {on ? (ch === "r" || ch === "w" || ch === "x" ? <Check size={13} aria-hidden /> : ch) : "–"}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      <code>{m.text} · {m.octal}</code>
    </div>
  );
}

function kindText(t: ReturnType<typeof useT>, p: EntryProps): string {
  if (p.kind !== "link") return t(`props.kind.${p.kind}`);
  if (p.link_broken) return t("props.kind.brokenLink");
  return t("props.kind.linkTo", { kind: t(`props.kind.${p.target_kind ?? "other"}`) });
}
