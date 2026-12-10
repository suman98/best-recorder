import { useEffect, useRef, useState } from "react";
import { ArrowDownToLine, ArrowUpToLine, Maximize } from "lucide-react";
import { clampRect, customRects, deriveCustom, MIN_SIDE, type Rect } from "../../lib/geometry";
import type { CustomLayout, Layout } from "../../lib/types";
import { cx } from "../../lib/format";
import { dragRect, type Handle, type Px } from "../../lib/arrange";

type Target = "screen" | "camera";

const CORNERS: Handle[] = ["nw", "ne", "sw", "se"];
const EDGES: Handle[] = ["n", "s", "e", "w"];
/** Snap distance in preview pixels. */
const SNAP = 6;

const cursor: Record<Handle, string> = { n: "ns-resize", s: "ns-resize", e: "ew-resize", w: "ew-resize", nw: "nwse-resize", se: "nwse-resize", ne: "nesw-resize", sw: "nesw-resize" };
const label: Record<Target, string> = { screen: "Screen", camera: "Camera" };

/**
 * Free arrangement over the preview: drag the screen and the camera to move them, drag
 * edges or corners to resize. They may overlap; the one in front gets the pointer where
 * they do. Edges snap to the canvas edges and center and to the other element (Alt turns
 * snapping off); corners keep the shape (Shift resizes freely). Arrow keys nudge the
 * selected element.
 */
export function CustomArranger({
  layout,
  setLayout,
  boxW,
  boxH,
  showScreen,
  showCamera,
}: {
  layout: Layout;
  setLayout: (fn: (l: Layout) => Layout, animate?: boolean) => void;
  boxW: number;
  boxH: number;
  showScreen: boolean;
  showCamera: boolean;
}) {
  const [selected, setSelected] = useState<Target | null>(null);
  const [hover, setHover] = useState<Target | null>(null);
  const [guides, setGuides] = useState<{ x: number[]; y: number[] }>({ x: [], y: [] });
  const drag = useRef<null | { target: Target; handle: Handle | "move"; sx: number; sy: number; start: Px; other: Px | null }>(null);
  const [dragging, setDragging] = useState(false);
  const aspect = boxW / boxH;

  const rects = customRects(layout, boxW, boxH);
  const toPx = (r: Rect): Px => ({ x: r.x * boxW, y: r.y * boxH, w: r.w * boxW, h: r.h * boxH });
  const px: Record<Target, Px> = { screen: toPx(rects.screen), camera: toPx(rects.camera) };
  const circle = layout.camera.shape === "circle";
  const visible: Record<Target, boolean> = { screen: showScreen, camera: showCamera };
  const order: Target[] = rects.screenOnTop ? ["camera", "screen"] : ["screen", "camera"];
  const front = order[1];

  const write = (target: Target, r: Px | null, patch: Partial<CustomLayout> = {}, animate = false) =>
    setLayout((l) => {
      const cur = l.custom ?? deriveCustom(l, aspect);
      const next = r ? { ...cur, [target]: clampRect({ x: r.x / boxW, y: r.y / boxH, w: r.w / boxW, h: r.h / boxH }) } : cur;
      return { ...l, kind: "custom", custom: { ...next, ...patch } };
    }, animate);

  // Arrow keys nudge the selection; Escape lets go of it.
  useEffect(() => {
    if (!selected) return;
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName))) return;
      if (e.key === "Escape") return setSelected(null);
      const step = (e.shiftKey ? 0.02 : 0.004) * Math.min(boxW, boxH);
      const d = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] }[e.key];
      if (!d) return;
      e.preventDefault();
      const r = px[selected];
      write(selected, { ...r, x: r.x + d[0], y: r.y + d[1] });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const begin = (target: Target, handle: Handle | "move") => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    const otherT: Target = target === "screen" ? "camera" : "screen";
    drag.current = { target, handle, sx: e.clientX, sy: e.clientY, start: px[target], other: visible[otherT] ? px[otherT] : null };
    setSelected(target);
    setDragging(true);
  };

  const move = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const corner = d.handle.length === 2 && d.handle !== "move";
    const { rect, guidesX, guidesY } = dragRect({
      handle: d.handle,
      start: d.start,
      dx: e.clientX - d.sx,
      dy: e.clientY - d.sy,
      boxW,
      boxH,
      other: d.other,
      snap: e.altKey ? 0 : SNAP,
      keepShape: (d.target === "camera" && circle) || (corner && !e.shiftKey),
      minW: MIN_SIDE * boxW,
      minH: MIN_SIDE * boxH,
    });
    setGuides({ x: guidesX, y: guidesY });
    write(d.target, rect);
  };

  const end = () => {
    drag.current = null;
    setDragging(false);
    setGuides({ x: [], y: [] });
  };

  const handles = (target: Target) => (target === "camera" && circle ? CORNERS : [...CORNERS, ...EDGES]);

  return (
    <div className="absolute inset-0" onPointerDown={() => setSelected(null)}>
      {order
        .filter((t) => visible[t])
        .map((t) => {
          const r = px[t];
          const active = selected === t || hover === t || (dragging && drag.current?.target === t);
          const round = t === "camera" && circle;
          const radius = round ? "50%" : t === "camera" && layout.camera.shape === "rect" ? Math.min(r.w, r.h) * layout.camera.cornerRadius : layout.screenRadius * Math.min(boxW, boxH);
          return (
            <div
              key={t}
              className="absolute"
              style={{ left: r.x, top: r.y, width: r.w, height: r.h, cursor: dragging ? "grabbing" : "grab" }}
              onPointerEnter={() => setHover(t)}
              onPointerLeave={() => setHover((h) => (h === t ? null : h))}
              onPointerDown={begin(t, "move")}
              onPointerMove={move}
              onPointerUp={end}
              onPointerCancel={end}
              title={`${label[t]}: drag to move`}
            >
              <div
                className={cx("pointer-events-none absolute inset-0 transition-opacity", selected === t ? "border-2 border-accent" : "border-[1.5px] border-white/80", active ? "opacity-100" : "opacity-0")}
                style={{ borderRadius: radius }}
              />
              {selected === t && (
                <div
                  className="absolute left-1/2 flex -translate-x-1/2 items-center gap-0.5 whitespace-nowrap rounded-md border border-line-strong bg-panel/95 p-0.5 text-[11px] shadow-lg"
                  style={r.y > 34 ? { bottom: "100%", marginBottom: 6 } : { top: "100%", marginTop: 6 }}
                  onPointerDown={(e) => e.stopPropagation()}
                >
                  <span className="px-1.5 font-medium text-fg">{label[t]}</span>
                  <ToolButton
                    title={front === t ? "Send behind the other" : "Bring in front of the other"}
                    onClick={() => write(t, null, { screenOnTop: front === t ? t !== "screen" : t === "screen" })}
                  >
                    {front === t ? <ArrowDownToLine size={12} /> : <ArrowUpToLine size={12} />}
                  </ToolButton>
                  <ToolButton title="Fill the canvas" onClick={() => write(t, { x: 0, y: 0, w: boxW, h: boxH }, {}, true)}>
                    <Maximize size={12} />
                  </ToolButton>
                </div>
              )}
              {active &&
                handles(t).map((h) => (
                  <div
                    key={h}
                    onPointerDown={begin(t, h)}
                    onPointerMove={move}
                    onPointerUp={end}
                    onPointerCancel={end}
                    className={cx("absolute border border-black/40 bg-white shadow", h.length === 2 ? "h-3 w-3 rounded-full" : h === "n" || h === "s" ? "h-2 w-5 rounded-full" : "h-5 w-2 rounded-full")}
                    style={{
                      cursor: cursor[h],
                      ...(h.includes("w") ? { left: -6 } : h.includes("e") ? { right: -6 } : { left: "50%", marginLeft: -10 }),
                      ...(h.includes("n") ? { top: h.length === 2 ? -6 : -4 } : h.includes("s") ? { bottom: h.length === 2 ? -6 : -4 } : { top: "50%", marginTop: -10 }),
                    }}
                  />
                ))}
            </div>
          );
        })}
      {guides.x.map((x) => (
        <div key={`x${x}`} className="pointer-events-none absolute inset-y-0 w-px bg-accent" style={{ left: x }} />
      ))}
      {guides.y.map((y) => (
        <div key={`y${y}`} className="pointer-events-none absolute inset-x-0 h-px bg-accent" style={{ top: y }} />
      ))}
    </div>
  );
}

function ToolButton({ title, onClick, children }: { title: string; onClick: () => void; children: React.ReactNode }) {
  return (
    <button type="button" title={title} aria-label={title} onClick={onClick} className="rounded p-1 text-dim hover:bg-hover hover:text-fg">
      {children}
    </button>
  );
}
