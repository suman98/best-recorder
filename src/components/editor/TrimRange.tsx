import { useRef } from "react";

/** Two-handle range over [0, duration]. Calls onChange while dragging, onCommit on release. */
export function TrimRange({
  duration,
  start,
  end,
  onChange,
  onCommit,
}: {
  duration: number;
  start: number;
  end: number;
  onChange: (start: number, end: number) => void;
  onCommit: (start: number, end: number) => void;
}) {
  const track = useRef<HTMLDivElement>(null);
  const active = useRef<"start" | "end" | null>(null);
  const latest = useRef({ start, end });
  latest.current = { start, end };
  const min = 0.1;

  const valueAt = (clientX: number) => {
    const r = track.current!.getBoundingClientRect();
    return Math.min(1, Math.max(0, (clientX - r.left) / r.width)) * duration;
  };

  const down = (which: "start" | "end") => (e: React.PointerEvent) => {
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    active.current = which;
  };
  const move = (e: React.PointerEvent) => {
    if (!active.current) return;
    const v = valueAt(e.clientX);
    const { start: s, end: en } = latest.current;
    if (active.current === "start") onChange(Math.min(v, en - min), en);
    else onChange(s, Math.max(v, s + min));
  };
  const up = () => {
    if (!active.current) return;
    active.current = null;
    onCommit(latest.current.start, latest.current.end);
  };

  const l = (start / duration) * 100;
  const r = (end / duration) * 100;
  return (
    <div ref={track} className="relative h-9 select-none" onPointerMove={move} onPointerUp={up}>
      <div className="absolute inset-x-0 top-1/2 h-7 -translate-y-1/2 rounded bg-raised" />
      <div className="absolute top-1/2 h-7 -translate-y-1/2 rounded border-y-2 border-pause bg-pause/10" style={{ left: `${l}%`, width: `${r - l}%` }} />
      {(["start", "end"] as const).map((w) => (
        <div
          key={w}
          onPointerDown={down(w)}
          onPointerMove={move}
          onPointerUp={up}
          role="slider"
          aria-label={w === "start" ? "Trim start" : "Trim end"}
          aria-valuenow={w === "start" ? start : end}
          className="absolute top-1/2 flex h-9 w-3 -translate-x-1/2 -translate-y-1/2 cursor-ew-resize items-center justify-center rounded-sm bg-pause"
          style={{ left: `${w === "start" ? l : r}%` }}
        >
          <span className="h-3.5 w-px bg-black/50" />
        </div>
      ))}
    </div>
  );
}
