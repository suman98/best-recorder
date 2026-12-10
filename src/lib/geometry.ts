// Port of the overlay/split geometry in src-tauri/src/compositor/layout.rs, used to draw
// interactive handles over the preview. The recording itself is rendered in Rust.
import type { CameraStyle, Layout } from "./types";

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
