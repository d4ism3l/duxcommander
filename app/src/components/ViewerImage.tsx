import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Maximize, RotateCcw, RotateCw, ZoomIn, ZoomOut } from "lucide-react";

import { errorText } from "../errors";
import { api, type Picture } from "../ipc";
import { useT } from "../store/settings";

/** Lado máximo de la copia que el backend acepta para el visor (`Limits::max_view_px`). */
const MAX_COPY = 4096;
const MIN_ZOOM = 0.02;
const MAX_ZOOM = 32;
const STEP = 1.25;

export type Zoom = "fit" | number;

/** Escala que hace caber una imagen de `w`×`h` en `cw`×`ch` sin ampliarla. */
export function fitScale(w: number, h: number, cw: number, ch: number): number {
  if (w <= 0 || h <= 0 || cw <= 0 || ch <= 0) return 1;
  return Math.min(1, cw / w, ch / h);
}

/** Siguiente escala al acercar (`dir` 1) o alejar (`dir` -1), por pasos de 1,25 que pasan por el 100 %. */
export function stepZoom(scale: number, dir: 1 | -1): number {
  const k = Math.round(Math.log(scale) / Math.log(STEP)) + dir;
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.pow(STEP, k)));
}

/** Lado de la copia necesario para mostrar `side` píxeles del original a escala `scale`, sin pasar del original ni del tope. */
export function copySide(side: number, scale: number, dpr: number): number {
  return Math.max(1, Math.min(MAX_COPY, side, Math.ceil(side * scale * dpr)));
}

/** Visor de imágenes: ajustar a la ventana, tamaño real, zoom con rueda y teclado, giro y arrastre. */
export function ImageView({ viewId, name }: { viewId: number; name: string }) {
  const t = useT();
  const [pic, setPic] = useState<Picture | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [zoom, setZoom] = useState<Zoom>("fit");
  const [turn, setTurn] = useState(0);
  const [box, setBox] = useState({ w: 0, h: 0 });
  const body = useRef<HTMLDivElement>(null);
  const loading = useRef(0);
  const anchor = useRef<{ x: number; y: number; fx: number; fy: number } | null>(null);
  const drag = useRef<{ x: number; y: number; left: number; top: number } | null>(null);

  useLayoutEffect(() => {
    const el = body.current;
    if (!el) return;
    const measure = () => setBox({ w: el.clientWidth, h: el.clientHeight });
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const sideways = turn % 180 !== 0;
  const ow = pic ? (sideways ? pic.height : pic.width) : 0;
  const oh = pic ? (sideways ? pic.width : pic.height) : 0;
  const fit = fitScale(ow, oh, box.w - 16, box.h - 16);
  const scale = zoom === "fit" ? fit : zoom;
  const dpr = window.devicePixelRatio || 1;

  useEffect(() => {
    if (box.w === 0) return;
    const original = pic ? Math.max(pic.width, pic.height) : MAX_COPY;
    const want = pic ? copySide(original, scale, dpr) : Math.min(MAX_COPY, Math.ceil(Math.max(box.w, box.h) * dpr));
    const have = pic ? Math.max(pic.shown_width, pic.shown_height) : 0;
    if (pic && (have >= want || have >= original)) return;
    if (loading.current >= want) return;
    loading.current = want;
    api
      .viewImage(viewId, want)
      .then((p) => setPic(p))
      .catch((e) => setError(String(e)))
      .finally(() => {
        if (loading.current === want) loading.current = 0;
      });
  }, [viewId, pic, scale, dpr, box.w, box.h]);

  useLayoutEffect(() => {
    const el = body.current;
    const a = anchor.current;
    if (!el || !a) return;
    anchor.current = null;
    el.scrollLeft = a.fx * el.scrollWidth - a.x;
    el.scrollTop = a.fy * el.scrollHeight - a.y;
  }, [scale]);

  const zoomTo = useCallback(
    (next: Zoom, at?: { x: number; y: number }) => {
      const el = body.current;
      if (el && el.scrollWidth > 0) {
        const p = at ?? { x: el.clientWidth / 2, y: el.clientHeight / 2 };
        anchor.current = { x: p.x, y: p.y, fx: (el.scrollLeft + p.x) / el.scrollWidth, fy: (el.scrollTop + p.y) / el.scrollHeight };
      }
      setZoom(next);
    },
    [],
  );

  const onKeyDown = (e: React.KeyboardEvent) => {
    if ((e.target as HTMLElement).tagName === "INPUT" || e.ctrlKey || e.altKey || e.metaKey) return;
    const k = e.key;
    if (k === "+" || k === "=") zoomTo(stepZoom(scale, 1));
    else if (k === "-") zoomTo(stepZoom(scale, -1));
    else if (k === "0" || k === "*") zoomTo("fit");
    else if (k === "1") zoomTo(1);
    else if (k === "r" || k === "R") setTurn((v) => (v + (e.shiftKey ? 270 : 90)) % 360);
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  const scaleRef = useRef(scale);
  scaleRef.current = scale;
  useEffect(() => {
    const el = body.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      zoomTo(stepZoom(scaleRef.current, e.deltaY < 0 ? 1 : -1), { x: e.clientX - r.left, y: e.clientY - r.top });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [zoomTo]);

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    const el = body.current;
    if (!el || e.button !== 0 || (el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight)) return;
    drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop };
    el.setPointerCapture(e.pointerId);
  };
  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const el = body.current;
    const d = drag.current;
    if (!el || !d) return;
    el.scrollLeft = d.left - (e.clientX - d.x);
    el.scrollTop = d.top - (e.clientY - d.y);
  };
  const endDrag = () => {
    drag.current = null;
  };

  const w = pic ? pic.width * scale : 0;
  const h = pic ? pic.height * scale : 0;
  const boxW = sideways ? h : w;
  const boxH = sideways ? w : h;
  const pixelated = pic != null && (w / pic.shown_width) * dpr >= 2;
  const percent = `${Math.round(scale * 100)} %`;
  const format = pic?.format.replace(/^image\/(x-)?/, "").toUpperCase();

  return (
    <>
      <div className="viewer-tools" role="toolbar" aria-label={t("view.mode.image")}>
        <button type="button" className="btn ghost" title={`${t("view.zoomOut")} (−)`} aria-label={t("view.zoomOut")} onClick={() => zoomTo(stepZoom(scale, -1))}><ZoomOut size={16} aria-hidden /></button>
        <span className="viewer-zoom" aria-live="polite">{percent}</span>
        <button type="button" className="btn ghost" title={`${t("view.zoomIn")} (+)`} aria-label={t("view.zoomIn")} onClick={() => zoomTo(stepZoom(scale, 1))}><ZoomIn size={16} aria-hidden /></button>
        <button type="button" className="btn ghost wide" aria-pressed={zoom === "fit"} title={`${t("view.fit")} (0)`} onClick={() => zoomTo("fit")}><Maximize size={16} aria-hidden /> {t("view.fit")}</button>
        <button type="button" className="btn ghost wide" aria-pressed={zoom === 1} title={`${t("view.actual")} (1)`} onClick={() => zoomTo(1)}>1:1</button>
        <button type="button" className="btn ghost" title={`${t("view.rotateLeft")} (Shift+R)`} aria-label={t("view.rotateLeft")} onClick={() => setTurn((v) => (v + 270) % 360)}><RotateCcw size={16} aria-hidden /></button>
        <button type="button" className="btn ghost" title={`${t("view.rotateRight")} (R)`} aria-label={t("view.rotateRight")} onClick={() => setTurn((v) => (v + 90) % 360)}><RotateCw size={16} aria-hidden /></button>
        <span className="tool-spacer" />
        {pic && <span className="muted">{pic.width} × {pic.height} · {format}</span>}
      </div>
      <div
        ref={body}
        className="viewer-body"
        data-mode="image"
        data-pan={boxW > box.w || boxH > box.h || undefined}
        tabIndex={0}
        onKeyDown={onKeyDown}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
        onDoubleClick={() => zoomTo(zoom === "fit" ? 1 : "fit")}
      >
        {error && <p className="field-error viewer-msg" role="alert">{errorText(t, error)}</p>}
        {pic && (
          <div className="viewer-image-box" style={{ width: boxW, height: boxH }}>
            <img
              className="viewer-image"
              src={pic.url}
              alt={name}
              draggable={false}
              data-pixelated={pixelated || undefined}
              style={{ width: w, height: h, transform: `translate(-50%, -50%) rotate(${turn}deg)` }}
            />
          </div>
        )}
      </div>
    </>
  );
}
