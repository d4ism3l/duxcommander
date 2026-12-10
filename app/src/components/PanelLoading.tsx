import { useEffect, useState } from "react";

import { useT } from "../store/settings";

/** `true` solo si `on` sigue activo pasado `delay` ms: las cargas rápidas no parpadean. */
export function useDelayed(on: boolean, delay = 200): boolean {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    if (!on) {
      setShown(false);
      return;
    }
    const id = window.setTimeout(() => setShown(true), delay);
    return () => window.clearTimeout(id);
  }, [on, delay]);
  return shown;
}

const WIDTHS = [46, 62, 38, 71, 55, 33, 66, 49, 58, 41, 69, 36, 52, 44];

/**
 * Lo que ve el panel mientras carga una carpeta o conecta con un servidor: barra de progreso
 * indeterminada, filas esqueleto y el texto de lo que pasa. Con `bar` solo se muestra la barra
 * (al releer la misma carpeta, para no tapar la lista).
 */
export function PanelLoading({ text, onCancel, bar }: { text: string; onCancel?: () => void; bar?: boolean }) {
  const t = useT();
  if (bar) return <div className="load-bar" role="progressbar" aria-label={text} />;
  return (
    <div className="panel-loading" role="status" aria-live="polite">
      <div className="load-bar" aria-hidden />
      <div className="skel-rows" aria-hidden>
        {WIDTHS.map((w, i) => (
          <div key={i} className="skel-row" style={{ animationDelay: `${i * 45}ms` }}>
            <span className="skel-icon" />
            <span className="skel-bar" style={{ width: `${w}%` }} />
            <span className="skel-bar skel-meta" />
            <span className="skel-bar skel-meta" />
          </div>
        ))}
      </div>
      <div className="load-label">
        <span className="spinner" aria-hidden />
        <span>{text}</span>
        {onCancel && (
          <button type="button" className="btn" onClick={onCancel}>{t("common.cancel")}</button>
        )}
      </div>
    </div>
  );
}
