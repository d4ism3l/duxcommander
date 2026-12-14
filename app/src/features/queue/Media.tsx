import { useEffect, useState } from "react";
import { Cpu, Gauge, HardDrive, MemoryStick, Server, Usb, Zap, type LucideIcon } from "lucide-react";

import { errorText } from "../../errors";
import { formatSize } from "../../format";
import { activeTab, usePanels, type Side } from "../../store/panels";
import { localeOf, updateSettings, useSettings, useT } from "../../store/settings";
import { queueApi, type MediaKind, type MediaMeasure, type MediaReport } from "./api";

const ICONS: Record<MediaKind, LucideIcon> = { nvme: Zap, ssd: HardDrive, hdd: HardDrive, usb: Usb, network: Server, memory: MemoryStick, unknown: HardDrive };

export function MediaIcon({ kind, size = 13 }: { kind: MediaKind; size?: number }) {
  const Icon = ICONS[kind];
  return <Icon size={size} aria-hidden className="q-media-icon" data-kind={kind} />;
}

function localPath(side: Side): string | null {
  const tab = activeTab(side);
  if (!tab?.path || tab.listing?.remote || tab.listing?.archive || /^[a-z][a-z0-9+.-]*:\/\//i.test(tab.path)) return null;
  return tab.path;
}

/** Medio de los paneles, lo que se aplicaría al copiar de uno a otro y lo recomendado por tipo de medio en este equipo. */
export function QueueMediaView() {
  const t = useT();
  const queue = useSettings((s) => s.settings.queue);
  const locale = useSettings((s) => localeOf(s.settings));
  const leftKey = usePanels((s) => activeTab("left", s)?.path);
  const rightKey = usePanels((s) => activeTab("right", s)?.path);
  const [report, setReport] = useState<MediaReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [measuring, setMeasuring] = useState<Side | null>(null);
  const [measured, setMeasured] = useState<{ side: Side; path: string; result: MediaMeasure } | { side: Side; path: string; error: string } | null>(null);
  const sides = (["left", "right"] as Side[]).map((side) => ({ side, path: localPath(side) })).filter((p): p is { side: Side; path: string } => !!p.path);

  useEffect(() => {
    let alive = true;
    queueApi.mediaReport(sides.map((s) => s.path)).then(
      (r) => alive && (setReport(r), setError(null)),
      (e) => alive && setError(errorText(t, e)),
    );
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [leftKey, rightKey, queue]);

  const measure = (side: Side, path: string) => {
    setMeasuring(side);
    setMeasured(null);
    queueApi.measure(path).then(
      (result) => setMeasured({ side, path, result }),
      (e) => setMeasured({ side, path, error: errorText(t, e) }),
    ).finally(() => setMeasuring(null));
  };
  const applyMeasured = (m: MediaMeasure) =>
    updateSettings((d) => {
      d.queue.mode = "manual";
      d.queue.parallel_devices = report?.machine.parallel_devices ?? d.queue.parallel_devices;
      d.queue.small_workers = m.small_workers;
      d.queue.same_device = m.same_device;
    });

  if (error) return <p className="field-error" role="alert">{error}</p>;
  if (!report) return <p className="muted">{t("status.loading")}</p>;
  const { machine, table, limits } = report;
  const target = report.paths.length >= 2 ? report.paths[1] : null;
  const targetRow = target ? table.find((r) => r.kind === target.kind) : null;
  const fill = () =>
    updateSettings((d) => {
      d.queue.mode = "manual";
      d.queue.parallel_devices = machine.parallel_devices;
      if (targetRow) {
        d.queue.same_device = targetRow.recommended.same_device;
        d.queue.small_workers = targetRow.recommended.small_workers;
      }
    });

  return (
    <div className="q-media">
      <p className="q-media-machine">
        <Cpu size={14} aria-hidden />
        {t("queue.media.machine", {
          cpus: machine.cpus,
          memory: machine.memory ? formatSize(machine.memory, "short", locale) : "—",
          devices: machine.parallel_devices,
        })}
      </p>
      {sides.length > 0 && (
        <ul className="q-media-paths">
          {sides.map(({ side, path }, i) => {
            const info = report.paths[i];
            if (!info) return null;
            return (
              <li key={side}>
                <span className="q-media-side">{t(`queue.media.${side}`)}</span>
                <span className="q-media-kind"><MediaIcon kind={info.kind} /> {t(`queue.media.kind.${info.kind}`)}</span>
                <span className="muted mono">{[info.disk, info.fs, info.mount].filter(Boolean).join(" · ")}</span>
                <button type="button" className="btn q-media-measure" disabled={measuring !== null} title={t("queue.media.measureHint", { path })} onClick={() => measure(side, path)}>
                  <Gauge size={13} aria-hidden /> {measuring === side ? t("queue.media.measuring") : t("queue.media.measure")}
                </button>
              </li>
            );
          })}
        </ul>
      )}
      {measured && "error" in measured && <p className="field-error" role="alert">{measured.error}</p>}
      {measured && "result" in measured && (
        <div className="q-media-result" role="status">
          <p>
            {t("queue.media.measured", {
              side: t(`queue.media.${measured.side}`),
              files: Math.round(Math.max(...measured.result.small.map((r) => r.files_per_s))),
              big: Math.round(measured.result.big_mb_s),
              parallel: Math.round(measured.result.parallel_mb_s),
              seconds: measured.result.seconds.toFixed(1),
            })}
          </p>
          <p className="muted mono">{measured.result.small.map((r) => `${r.threads}: ${Math.round(r.files_per_s)}/s`).join(" · ")}</p>
          <p>
            {t("queue.media.measuredRec", { workers: measured.result.small_workers, same: measured.result.same_device })}{" "}
            <button type="button" className="btn" onClick={() => applyMeasured(measured.result)}>{t("queue.media.useMeasured")}</button>
          </p>
        </div>
      )}
      {limits && (
        <p className="q-media-now">
          {t("queue.media.now", { devices: limits.parallel_devices, same: limits.same_device, workers: limits.small_workers })}
        </p>
      )}
      <table className="q-media-table">
        <thead>
          <tr>
            <th scope="col">{t("queue.media.col.kind")}</th>
            <th scope="col">{t("queue.media.col.same")}</th>
            <th scope="col">{t("queue.media.col.workers")}</th>
          </tr>
        </thead>
        <tbody>
          {table.map((row) => (
            <tr key={row.kind} data-on={row.kind === target?.kind || undefined}>
              <td><span className="q-media-kind"><MediaIcon kind={row.kind} /> {t(`queue.media.kind.${row.kind}`)}</span></td>
              <td>{row.recommended.same_device}</td>
              <td>{row.recommended.small_workers}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="q-media-actions">
        <button type="button" className="btn" onClick={fill}>
          {targetRow && target ? t("queue.media.fill", { kind: t(`queue.media.kind.${target.kind}`) }) : t("queue.media.fillMachine")}
        </button>
        {queue.mode === "manual" && (
          <button type="button" className="btn" onClick={() => updateSettings((d) => { d.queue.mode = "auto"; })}>{t("queue.media.backToAuto")}</button>
        )}
      </div>
    </div>
  );
}
