// Port of the overlay/split geometry in src-tauri/src/compositor/layout.rs, used to draw
// interactive handles over the preview. The recording itself is rendered in Rust.
import type { CameraStyle, CustomLayout, Layout } from "./types";

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Picture-in-picture camera rect, normalized to the canvas. */
export function pipRect(style: CameraStyle, cw: number, ch: number): Rect {
  const m = Math.min(cw, ch);
  const aspect = style.shape === "circle" ? 1 : clamp(style.aspect, 0.4, 3);
  let w = Math.min(clamp(style.size, 0.05, 1) * m, cw);
  let h = w / aspect;
  if (h > ch) {
    h = ch;
    w = h * aspect;
  }
  const x = clamp(style.x, 0, 1) * (cw - w);
  const y = clamp(style.y, 0, 1) * (ch - h);
  return { x: x / cw, y: y / ch, w: w / cw, h: h / ch };
}

/** Inverse of pipRect: normalized free-space position for a top-left pixel position. */
export function pipPositionFromPx(leftPx: number, topPx: number, wPx: number, hPx: number, cw: number, ch: number) {
  const fx = cw - wPx;
  const fy = ch - hPx;
  return { x: fx > 0 ? clamp(leftPx / fx, 0, 1) : 0, y: fy > 0 ? clamp(topPx / fy, 0, 1) : 0 };
}

/** Rect of the inner (padded) area. */
export function innerRect(layout: Layout, cw: number, ch: number): Rect {
  const m = Math.min(cw, ch);
  const pad = clamp(layout.padding, 0, 0.25) * m;
  return { x: pad / cw, y: pad / ch, w: (cw - 2 * pad) / cw, h: (ch - 2 * pad) / ch };
}

/** Rect of the screen and camera in split layouts (same math as the compositor). */
function splitRects(layout: Layout, cw: number, ch: number): { screen: Rect; camera: Rect } {
  const m = Math.min(cw, ch);
  const pad = clamp(layout.padding, 0, 0.25) * m;
  const gap = clamp(layout.gap, 0, 0.2) * m;
  const [ix, iy, iw, ih] = [pad, pad, Math.max(1, cw - 2 * pad), Math.max(1, ch - 2 * pad)];
  const ratio = clamp(layout.splitRatio, 0.15, 0.85);
  const n = (x: number, y: number, w: number, h: number): Rect => ({ x: x / cw, y: y / ch, w: w / cw, h: h / ch });
  if (layout.splitSide === "left" || layout.splitSide === "right") {
    const camW = Math.max(1, (iw - gap) * ratio);
    const scrW = Math.max(1, iw - gap - camW);
    return layout.splitSide === "left"
      ? { camera: n(ix, iy, camW, ih), screen: n(ix + camW + gap, iy, scrW, ih) }
      : { camera: n(ix + scrW + gap, iy, camW, ih), screen: n(ix, iy, scrW, ih) };
  }
  const camH = Math.max(1, (ih - gap) * ratio);
  const scrH = Math.max(1, ih - gap - camH);
  return layout.splitSide === "top"
    ? { camera: n(ix, iy, iw, camH), screen: n(ix, iy + camH + gap, iw, scrH) }
    : { camera: n(ix, iy + scrH + gap, iw, camH), screen: n(ix, iy, iw, scrH) };
}

/** Smallest element side in a custom layout (normalized), as in the compositor. */
export const MIN_SIDE = 0.03;

export function clampRect(r: Rect): Rect {
  const f = (v: number, d: number) => (Number.isFinite(v) ? v : d);
  const w = clamp(f(r.w, 0.3), MIN_SIDE, 1);
  const h = clamp(f(r.h, 0.3), MIN_SIDE, 1);
  return { x: clamp(f(r.x, 0), 0, 1 - w), y: clamp(f(r.y, 0), 0, 1 - h), w, h };
}

/** The largest square (in pixels) centered in `r`. */
export function squareIn(r: Rect, cw: number, ch: number): Rect {
  const side = Math.min(r.w * cw, r.h * ch);
  const w = side / cw;
  const h = side / ch;
  return { x: r.x + (r.w - w) / 2, y: r.y + (r.h - h) / 2, w, h };
}

/** A custom arrangement that looks like `layout` does now (split stays split, the rest
 *  starts as picture-in-picture). `aspect` is the canvas width / height. */
export function deriveCustom(layout: Layout, aspect: number): CustomLayout {
  const cw = 1000 * Math.max(aspect, 1);
  const ch = cw / aspect;
  if (layout.kind === "split") return { ...splitRects(layout, cw, ch), screenOnTop: false };
  return { screen: innerRect(layout, cw, ch), camera: pipRect(layout.camera, cw, ch), screenOnTop: false };
}

/** Switch to the custom layout: the last custom arrangement, or the current look. */
export function toCustom(layout: Layout, aspect: number): Layout {
  if (layout.kind === "custom" && layout.custom) return layout;
  return { ...layout, kind: "custom", custom: layout.custom ?? deriveCustom(layout, aspect) };
}

/** Where the screen and camera are drawn in a custom layout (a circle camera is the
 *  largest square in its rectangle), normalized. */
export function customRects(layout: Layout, cw: number, ch: number): { screen: Rect; camera: Rect; screenOnTop: boolean } {
  const c = layout.custom ?? deriveCustom(layout, cw / ch);
  const camera = clampRect(c.camera);
  return { screen: clampRect(c.screen), camera: layout.camera.shape === "circle" ? squareIn(camera, cw, ch) : camera, screenOnTop: c.screenOnTop };
}
