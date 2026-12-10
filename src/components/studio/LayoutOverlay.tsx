import { useRef, useState } from "react";
import { useStudio } from "../../store/studio";
import { innerRect, pipPositionFromPx, pipRect } from "../../lib/geometry";
import type { Layout } from "../../lib/types";
import { cx } from "../../lib/format";
import { CustomArranger } from "./CustomArranger";

type Corner = "nw" | "ne" | "sw" | "se";

const SNAP = 0.035;
const snap = (v: number) => {
  for (const t of [0, 0.5, 1]) if (Math.abs(v - t) < SNAP) return t;
  return v;
};

/**
 * Direct manipulation over the live preview: drag/resize the camera bubble in PiP layouts,
 * drag the divider in split layouts, and arrange both freely in custom layouts. Changes stream to the compositor immediately, so
 * they are baked into the recording at the moment they happen.
 */
export function LayoutOverlay({ boxW, boxH }: { boxW: number; boxH: number }) {
  const mode = useStudio((s) => s.config.mode);
  const layout = useStudio((s) => s.layouts[s.config.mode]);
  const cameraActive = useStudio((s) => !!s.status?.camera.active);
  const screenActive = useStudio((s) => !!s.status?.screen.active) && mode !== "camera";
  const setLayout = useStudio((s) => s.setLayout);
  const [hover, setHover] = useState(false);
  const drag = useRef<null | { kind: "move" | Corner | "split"; sx: number; sy: number; start: Layout; left: number; top: number; w: number; h: number }>(null);
  const [dragging, setDragging] = useState(false);

  if (layout.kind === "custom") {
    const showCamera = layout.cameraVisible && cameraActive;
    const showScreen = layout.screenVisible && screenActive;
    if (!showCamera && !showScreen) return null;
    return <CustomArranger layout={layout} setLayout={setLayout} boxW={boxW} boxH={boxH} showScreen={showScreen} showCamera={showCamera} />;
  }

  const showPip = layout.kind === "pip" && layout.cameraVisible && cameraActive && (screenActive || mode === "social");
  const showSplit = layout.kind === "split" && layout.cameraVisible && layout.screenVisible && cameraActive && screenActive;
  if (!showPip && !showSplit) return null;

  const r = pipRect(layout.camera, boxW, boxH);
  const px = { left: r.x * boxW, top: r.y * boxH, w: r.w * boxW, h: r.h * boxH };

  const begin = (kind: "move" | Corner | "split") => (e: React.PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag.current = { kind, sx: e.clientX, sy: e.clientY, start: layout, ...px };
    setDragging(true);
  };

  const move = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.sx;
    const dy = e.clientY - d.sy;
    if (d.kind === "move") {
      const p = pipPositionFromPx(d.left + dx, d.top + dy, d.w, d.h, boxW, boxH);
      setLayout((l) => ({ ...l, camera: { ...l.camera, x: snap(p.x), y: snap(p.y) } }), false);
    } else if (d.kind === "split") {
      const host = (e.currentTarget as HTMLElement).parentElement!.getBoundingClientRect();
      const inner = innerRect(d.start, boxW, boxH);
      const x = (e.clientX - host.left) / boxW;
      const y = (e.clientY - host.top) / boxH;
      let share = 0.34;
      switch (d.start.splitSide) {
        case "left":
          share = (x - inner.x) / inner.w;
          break;
        case "right":
          share = (inner.x + inner.w - x) / inner.w;
          break;
        case "top":
          share = (y - inner.y) / inner.h;
          break;
        case "bottom":
          share = (inner.y + inner.h - y) / inner.h;
          break;
      }
      setLayout((l) => ({ ...l, splitRatio: Math.min(0.85, Math.max(0.15, share)) }), false);
    } else {
      const aspect = d.start.camera.shape === "circle" ? 1 : d.start.camera.aspect;
      const west = d.kind === "nw" || d.kind === "sw";
      const north = d.kind === "nw" || d.kind === "ne";
      const anchorX = west ? d.left + d.w : d.left;
      const anchorY = north ? d.top + d.h : d.top;
      const grow = Math.max(west ? -dx : dx, (north ? -dy : dy) * aspect);
      const m = Math.min(boxW, boxH);
      const w = Math.min(Math.max(d.w + grow, m * 0.08), Math.min(boxW, boxH * aspect));
      const h = w / aspect;
      const left = west ? anchorX - w : anchorX;
      const top = north ? anchorY - h : anchorY;
      const p = pipPositionFromPx(left, top, w, h, boxW, boxH);
      setLayout((l) => ({ ...l, camera: { ...l.camera, size: w / m, x: p.x, y: p.y } }), false);
    }
  };

  const end = () => {
    drag.current = null;
    setDragging(false);
  };

  if (showSplit) {
    const inner = innerRect(layout, boxW, boxH);
    const vertical = layout.splitSide === "left" || layout.splitSide === "right";
    const share = layout.splitRatio;
    let pos: React.CSSProperties;
    if (vertical) {
      const x = layout.splitSide === "left" ? inner.x + inner.w * share : inner.x + inner.w * (1 - share);
      pos = { left: x * boxW - 6, top: inner.y * boxH, width: 12, height: inner.h * boxH, cursor: "col-resize" };
    } else {
      const y = layout.splitSide === "top" ? inner.y + inner.h * share : inner.y + inner.h * (1 - share);
      pos = { top: y * boxH - 6, left: inner.x * boxW, height: 12, width: inner.w * boxW, cursor: "row-resize" };
    }
    return (
      <div className="group absolute flex items-center justify-center" style={pos} onPointerDown={begin("split")} onPointerMove={move} onPointerUp={end} title="Drag to resize">
        <div className={cx("rounded-full bg-white/80 shadow transition-opacity", vertical ? "h-10 w-1" : "h-1 w-10", dragging ? "opacity-100" : "opacity-0 group-hover:opacity-100")} />
      </div>
    );
  }

  const round = layout.camera.shape === "circle";
  return (
    <div
      className="absolute"
      style={{ left: px.left, top: px.top, width: px.w, height: px.h, cursor: dragging ? "grabbing" : "grab" }}
      onPointerEnter={() => setHover(true)}
      onPointerLeave={() => setHover(false)}
      onPointerDown={begin("move")}
      onPointerMove={move}
      onPointerUp={end}
      title="Drag to move · drag corners to resize"
    >
      <div
        className={cx("absolute inset-0 border-[1.5px] border-white/80 transition-opacity", hover || dragging ? "opacity-100" : "opacity-0")}
        style={{ borderRadius: round ? "50%" : Math.min(px.w, px.h) * layout.camera.cornerRadius }}
      />
      {(hover || dragging) &&
        (["nw", "ne", "sw", "se"] as Corner[]).map((c) => (
          <div
            key={c}
            onPointerDown={begin(c)}
            onPointerMove={move}
            onPointerUp={end}
            className="absolute h-3 w-3 rounded-full border border-black/40 bg-white shadow"
            style={{
              left: c.includes("w") ? -6 : undefined,
              right: c.includes("e") ? -6 : undefined,
              top: c.includes("n") ? -6 : undefined,
              bottom: c.includes("s") ? -6 : undefined,
              cursor: c === "nw" || c === "se" ? "nwse-resize" : "nesw-resize",
            }}
          />
        ))}
    </div>
  );
}
