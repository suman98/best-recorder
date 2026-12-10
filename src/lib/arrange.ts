// Pure drag / resize math for the custom layout arranger (pixels of the preview box).
// Self-contained on purpose: no imports, so it can be checked on its own.

export type Px = { x: number; y: number; w: number; h: number };
/** Edges a handle moves: n, s, e, w or a corner. */
export type Handle = "n" | "s" | "e" | "w" | "nw" | "ne" | "sw" | "se";

export interface DragInput {
  handle: Handle | "move";
  /** The element's rect when the drag started. */
  start: Px;
  /** Pointer travel since the drag started. */
  dx: number;
  dy: number;
  boxW: number;
  boxH: number;
  /** The other element (snap target), if shown. */
  other: Px | null;
  /** Snap distance in pixels (0 = off). */
  snap: number;
  /** Keep the start rect's width / height. */
  keepShape: boolean;
  /** Smallest width and height. */
  minW: number;
  minH: number;
}

export interface DragResult {
  rect: Px;
  /** Lines snapped to, for drawing guides. */
  guidesX: number[];
  guidesY: number[];
}

/** Where a dragged element goes: inside the box, snapped to the box's edges and center and
 *  to the other element. */
export function dragRect(d: DragInput): DragResult {
  const { start: s, dx, dy, boxW, boxH, other } = d;
  const xs = [0, boxW / 2, boxW, ...(other ? [other.x, other.x + other.w / 2, other.x + other.w] : [])];
  const ys = [0, boxH / 2, boxH, ...(other ? [other.y, other.y + other.h / 2, other.y + other.h] : [])];
  // The nearest line to any of `vals`: [offset to apply, the line].
  const nearest = (vals: number[], lines: number[]): [number, number] | null => {
    let best: [number, number] | null = null;
    for (const v of vals) for (const l of lines) if (Math.abs(l - v) <= d.snap && (!best || Math.abs(l - v) < Math.abs(best[0]))) best = [l - v, l];
    return best;
  };
  const guidesX: number[] = [];
  const guidesY: number[] = [];

  if (d.handle === "move") {
    let x = Math.min(Math.max(s.x + dx, 0), boxW - s.w);
    let y = Math.min(Math.max(s.y + dy, 0), boxH - s.h);
    const sx = nearest([x, x + s.w / 2, x + s.w], xs);
    const sy = nearest([y, y + s.h / 2, y + s.h], ys);
    if (sx) (x += sx[0]), guidesX.push(sx[1]);
    if (sy) (y += sy[0]), guidesY.push(sy[1]);
    return { rect: { ...s, x, y }, guidesX, guidesY };
  }

  const h = d.handle;
  const west = h.includes("w");
  const east = h.includes("e");
  const north = h.includes("n");
  const south = h.includes("s");
  const horiz = west || east;
  const vert = north || south;

  if (!d.keepShape) {
    let l = s.x;
    let t = s.y;
    let r = s.x + s.w;
    let b = s.y + s.h;
    if (west) l = Math.min(Math.max(s.x + dx, 0), r - d.minW);
    if (east) r = Math.max(Math.min(r + dx, boxW), l + d.minW);
    if (north) t = Math.min(Math.max(s.y + dy, 0), b - d.minH);
    if (south) b = Math.max(Math.min(b + dy, boxH), t + d.minH);
    const sx = horiz ? nearest([west ? l : r], xs) : null;
    const sy = vert ? nearest([north ? t : b], ys) : null;
    // A snap never pushes an edge out of the box or past the minimum size.
    if (sx) {
      if (west && sx[1] <= r - d.minW) (l = sx[1]), guidesX.push(sx[1]);
      if (east && sx[1] >= l + d.minW) (r = sx[1]), guidesX.push(sx[1]);
    }
    if (sy) {
      if (north && sy[1] <= b - d.minH) (t = sy[1]), guidesY.push(sy[1]);
      if (south && sy[1] >= t + d.minH) (b = sy[1]), guidesY.push(sy[1]);
    }
    return { rect: { x: l, y: t, w: r - l, h: b - t }, guidesX, guidesY };
  }

  // Keep the shape: grow by whichever pointer axis moved further, anchored at the opposite
  // corner (an edge handle grows from the opposite edge's middle).
  const ratio = s.w / s.h;
  const ax = west ? s.x + s.w : east ? s.x : s.x + s.w / 2;
  const ay = north ? s.y + s.h : south ? s.y : s.y + s.h / 2;
  const fromX = horiz ? s.w + (west ? -dx : dx) : 0;
  const fromY = vert ? (s.h + (north ? -dy : dy)) * ratio : 0;
  let w = Math.max(fromX, fromY, d.minW, d.minH * ratio);
  if (horiz) {
    const sx = nearest([west ? ax - w : ax + w], xs);
    if (sx) (w += west ? -sx[0] : sx[0]), guidesX.push(sx[1]);
  }
  // Fit inside the box from the anchor.
  const roomX = west ? ax : east ? boxW - ax : 2 * Math.min(ax, boxW - ax);
  const roomY = north ? ay : south ? boxH - ay : 2 * Math.min(ay, boxH - ay);
  const capped = Math.min(w, roomX, roomY * ratio);
  if (capped < w) guidesX.length = 0;
  w = capped;
  const hh = w / ratio;
  return {
    rect: { x: west ? ax - w : east ? ax : ax - w / 2, y: north ? ay - hh : south ? ay : ay - hh / 2, w, h: hh },
    guidesX,
    guidesY,
  };
}
