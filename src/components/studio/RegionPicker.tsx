import { useCallback, useEffect, useRef, useState } from "react";
import { Loader2, X } from "lucide-react";
import { api, errorText } from "../../lib/api";
import type { CaptureTarget, DisplayInfo } from "../../lib/types";
import { Button, Select } from "../ui";
import { cx } from "../../lib/format";

type Region = Extract<CaptureTarget, { kind: "region" }>;
/** Normalised (0..1) rectangle on the display. */
type Rect = { x: number; y: number; w: number; h: number };
type Handle = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";
type Drag = { kind: "new" | "move" | Handle; p0: { x: number; y: number }; r0: Rect; prev: Rect | null };

const MIN = 0.03;
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

const aspects: { id: string; label: string; ratio: number | null }[] = [
  { id: "free", label: "Free", ratio: null },
  { id: "16:9", label: "16:9", ratio: 16 / 9 },
  { id: "9:16", label: "9:16", ratio: 9 / 16 },
  { id: "1:1", label: "1:1", ratio: 1 },
];

const handles: { id: Handle; cls: string; cursor: string }[] = [
  { id: "nw", cls: "left-0 top-0", cursor: "cursor-nwse-resize" },
  { id: "n", cls: "left-1/2 top-0", cursor: "cursor-ns-resize" },
  { id: "ne", cls: "left-full top-0", cursor: "cursor-nesw-resize" },
  { id: "e", cls: "left-full top-1/2", cursor: "cursor-ew-resize" },
  { id: "se", cls: "left-full top-full", cursor: "cursor-nwse-resize" },
  { id: "s", cls: "left-1/2 top-full", cursor: "cursor-ns-resize" },
  { id: "sw", cls: "left-0 top-full", cursor: "cursor-nesw-resize" },
  { id: "w", cls: "left-0 top-1/2", cursor: "cursor-ew-resize" },
];

/** Draw a capture region on a still of the chosen display, then move or resize it. */
export function RegionPicker({ displays, initial, onPick, onCancel }: { displays: DisplayInfo[]; initial: Region | null; onPick: (t: Region) => void; onCancel: () => void }) {
  const [displayId, setDisplayId] = useState<number>(initial?.displayId ?? displays[0]?.id ?? 0);
  const [img, setImg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [rect, setRect] = useState<Rect | null>(initial ? { x: initial.x, y: initial.y, w: initial.width, h: initial.height } : null);
  const [aspect, setAspect] = useState("free");
  const area = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const display = displays.find((d) => d.id === displayId);
  const dAspect = display ? display.width / display.height : 16 / 9;
  const ratio = aspects.find((a) => a.id === aspect)?.ratio ?? null;
  /** Normalised height for a normalised width at the locked pixel aspect. */
  const hFor = useCallback((w: number) => (ratio ? (w * dAspect) / ratio : 0), [ratio, dAspect]);
  const valid = !!rect && rect.w >= MIN && rect.h >= MIN;

  useEffect(() => {
    setImg(null);
    setError(null);
    api
      .screenSnapshot(displayId)
      .then(setImg)
      .catch((e) => setError(errorText(e)));
  }, [displayId]);

  const pos = (e: React.PointerEvent) => {
    const r = area.current!.getBoundingClientRect();
    return { x: clamp((e.clientX - r.left) / r.width, 0, 1), y: clamp((e.clientY - r.top) / r.height, 0, 1) };
  };

  /** Rectangle anchored at (ax, ay) growing toward p, keeping the locked aspect and staying on screen. */
  const locked = useCallback(
    (ax: number, ay: number, p: { x: number; y: number }, sx: number, sy: number): Rect => {
      const r = ratio!;
      let w = Math.max(Math.abs(p.x - ax), (Math.abs(p.y - ay) * r) / dAspect);
      const maxW = sx > 0 ? 1 - ax : ax;
      const maxH = sy > 0 ? 1 - ay : ay;
      w = Math.min(w, maxW, (maxH * r) / dAspect);
      const h = hFor(w);
      return { x: sx > 0 ? ax : ax - w, y: sy > 0 ? ay : ay - h, w, h };
    },
    [ratio, dAspect, hFor],
  );

  const onDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    area.current!.setPointerCapture(e.pointerId);
    const p = pos(e);
    const handle = (e.target as HTMLElement).dataset.handle as Handle | undefined;
    const inside = rect && valid && p.x >= rect.x && p.x <= rect.x + rect.w && p.y >= rect.y && p.y <= rect.y + rect.h;
    if (handle && rect) drag.current = { kind: handle, p0: p, r0: rect, prev: rect };
    else if (inside && rect) drag.current = { kind: "move", p0: p, r0: rect, prev: rect };
    else {
      drag.current = { kind: "new", p0: p, r0: { ...p, w: 0, h: 0 }, prev: rect && valid ? rect : null };
      setRect({ ...p, w: 0, h: 0 });
    }
  };

  const onMove = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const p = pos(e);
    const { r0, p0 } = d;
    if (d.kind === "new") {
      if (ratio) setRect(locked(p0.x, p0.y, p, p.x >= p0.x ? 1 : -1, p.y >= p0.y ? 1 : -1));
      else setRect({ x: Math.min(p0.x, p.x), y: Math.min(p0.y, p.y), w: Math.abs(p.x - p0.x), h: Math.abs(p.y - p0.y) });
      return;
    }
    if (d.kind === "move") {
      setRect({ ...r0, x: clamp(r0.x + p.x - p0.x, 0, 1 - r0.w), y: clamp(r0.y + p.y - p0.y, 0, 1 - r0.h) });
      return;
    }
    const k = d.kind;
    if (ratio) {
      // Corner handles keep the aspect, anchored at the opposite corner.
      const sx = k.includes("e") ? 1 : -1;
      const sy = k.includes("s") ? 1 : -1;
      setRect(locked(sx > 0 ? r0.x : r0.x + r0.w, sy > 0 ? r0.y : r0.y + r0.h, p, sx, sy));
      return;
    }
    let l = r0.x;
    let t = r0.y;
    let r = r0.x + r0.w;
    let b = r0.y + r0.h;
    if (k.includes("w")) l = Math.min(p.x, r - MIN);
    if (k.includes("e")) r = Math.max(p.x, l + MIN);
    if (k.includes("n")) t = Math.min(p.y, b - MIN);
    if (k.includes("s")) b = Math.max(p.y, t + MIN);
    setRect({ x: l, y: t, w: r - l, h: b - t });
  };

  const onUp = () => {
    // A click (or a box too small to use) keeps the previous selection instead of clearing it.
    const prev = drag.current?.prev ?? null;
    drag.current = null;
    setRect((r) => (r && (r.w < MIN || r.h < MIN) ? prev : r));
  };

  const applyAspect = (id: string) => {
    setAspect(id);
    const r = aspects.find((a) => a.id === id)?.ratio;
    if (!r) return;
    // Fit the new aspect around the current selection's centre (or the screen centre).
    const cx0 = rect && valid ? rect.x + rect.w / 2 : 0.5;
    const cy0 = rect && valid ? rect.y + rect.h / 2 : 0.5;
    let w = rect && valid ? rect.w : 0.6;
    let h = (w * dAspect) / r;
    if (h > 0.9) {
      h = 0.9;
      w = (h * r) / dAspect;
    }
    if (w > 1) {
      w = 1;
      h = (w * dAspect) / r;
    }
    setRect({ x: clamp(cx0 - w / 2, 0, 1 - w), y: clamp(cy0 - h / 2, 0, 1 - h), w, h });
  };

  const commit = useCallback(() => {
    if (rect && rect.w >= MIN && rect.h >= MIN) onPick({ kind: "region", displayId, x: rect.x, y: rect.y, width: rect.w, height: rect.h });
  }, [rect, displayId, onPick]);

  // Keyboard: arrows move, Option/Alt+arrows resize, Shift for bigger steps, Enter to use, Esc to cancel.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.target instanceof HTMLSelectElement) return;
      if (e.key === "Escape") return onCancel();
      if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement)) return commit();
      const dir = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
      if (!dir || !rect || !display) return;
      e.preventDefault();
      const step = e.shiftKey ? 10 : 1;
      const sx = (dir[0] * step) / display.width;
      const sy = (dir[1] * step) / display.height;
      setRect((r) => {
        if (!r) return r;
        if (!e.altKey) return { ...r, x: clamp(r.x + sx, 0, 1 - r.w), y: clamp(r.y + sy, 0, 1 - r.h) };
        if (ratio) {
          const w = clamp(r.w + (sx || (sy * ratio) / dAspect), MIN, Math.min(1 - r.x, ((1 - r.y) * ratio) / dAspect));
          return { ...r, w, h: hFor(w) };
        }
        return { ...r, w: clamp(r.w + sx, MIN, 1 - r.x), h: clamp(r.h + sy, MIN, 1 - r.y) };
      });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [rect, display, ratio, dAspect, hFor, commit, onCancel]);

  const px = rect && valid && display ? `${Math.round(rect.w * display.width)} × ${Math.round(rect.h * display.height)} px` : "Drag on the screen to select an area";

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/70 p-8 backdrop-blur-sm">
      <div role="dialog" aria-label="Select a region" className="flex max-h-full w-[min(1100px,100%)] flex-col overflow-hidden rounded-xl border border-line-strong bg-panel shadow-2xl">
        <div className="flex h-14 items-center gap-3 border-b border-line px-4">
          <span className="text-[14px] font-semibold">Select a region</span>
          <div className="w-[260px]">
            <Select value={String(displayId)} onChange={(v) => setDisplayId(Number(v))} options={displays.map((d) => ({ value: String(d.id), label: d.name }))} />
          </div>
          <div role="group" aria-label="Aspect ratio" className="flex rounded-lg border border-line bg-bg p-[3px]">
            {aspects.map((a) => (
              <button
                key={a.id}
                type="button"
                aria-pressed={aspect === a.id}
                onClick={() => applyAspect(a.id)}
                className={cx(
                  "h-7 rounded-md px-3 text-[12px] font-medium transition-colors",
                  aspect === a.id ? "bg-line-strong text-fg shadow-[0_1px_2px_rgb(0_0_0/0.35)]" : "text-dim hover:bg-raised hover:text-fg",
                )}
              >
                {a.label}
              </button>
            ))}
          </div>
          <div className="flex-1" />
          <button onClick={onCancel} className="rounded-lg p-1.5 text-faint hover:bg-hover hover:text-fg" aria-label="Close">
            <X size={16} />
          </button>
        </div>
        <div className="flex min-h-[300px] items-center justify-center bg-bg p-6">
          {error ? (
            <p className="max-w-md text-center text-[12.5px] text-pause">{error}</p>
          ) : !img ? (
            <Loader2 className="animate-spin text-faint" />
          ) : (
            <div ref={area} className="relative cursor-crosshair touch-none select-none" onPointerDown={onDown} onPointerMove={onMove} onPointerUp={onUp} onPointerCancel={onUp}>
              <img src={img} className="block max-h-[65vh] max-w-full" draggable={false} />
              {rect && rect.w > 0 && (
                // Dimming is clipped to the screenshot so it doesn't shade the dialog around it.
                <div className="pointer-events-none absolute inset-0 overflow-hidden">
                  <div
                    className="absolute shadow-[0_0_0_9999px_rgba(0,0,0,0.55)]"
                    style={{ left: `${rect.x * 100}%`, top: `${rect.y * 100}%`, width: `${rect.w * 100}%`, height: `${rect.h * 100}%` }}
                  />
                </div>
              )}
              {rect && rect.w > 0 && (
                <div
                  className={cx("absolute border-2 border-accent", valid && "cursor-move")}
                  style={{ left: `${rect.x * 100}%`, top: `${rect.y * 100}%`, width: `${rect.w * 100}%`, height: `${rect.h * 100}%` }}
                >
                  {valid &&
                    handles
                      .filter((h) => !ratio || h.id.length === 2)
                      .map((h) => (
                        <span
                          key={h.id}
                          data-handle={h.id}
                          aria-hidden
                          className={cx("absolute flex h-5 w-5 -translate-x-1/2 -translate-y-1/2 items-center justify-center", h.cls, h.cursor)}
                        >
                          <span className="pointer-events-none h-2.5 w-2.5 rounded-[2px] border-[1.5px] border-accent bg-white shadow" />
                        </span>
                      ))}
                </div>
              )}
            </div>
          )}
        </div>
        <div className="flex h-14 items-center justify-between gap-4 border-t border-line px-4">
          <div className="min-w-0">
            <div className="tnum text-[12.5px] font-medium text-fg">{px}</div>
            {valid && <div className="truncate text-[11.5px] text-faint">Drag the box to move it, or a handle to resize. Arrow keys nudge; hold ⌥ to resize, ⇧ for bigger steps.</div>}
          </div>
          <div className="flex shrink-0 gap-2">
            <Button variant="ghost" onClick={onCancel}>
              Cancel
            </Button>
            <Button variant="primary" disabled={!valid} onClick={commit}>
              Use region
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
