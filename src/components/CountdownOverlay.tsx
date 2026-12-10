import { useStudio } from "../store/studio";

/** Ring that drains once per second around the number being counted down. */
export function CountdownRing({ n, size, stroke, className }: { n: number; size: number; stroke: number; className?: string }) {
  const r = (size - stroke) / 2;
  const len = 2 * Math.PI * r;
  return (
    <span className={`relative inline-flex shrink-0 items-center justify-center ${className ?? ""}`} style={{ width: size, height: size }}>
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} className="absolute inset-0 -rotate-90" aria-hidden>
        <circle cx={size / 2} cy={size / 2} r={r} fill="none" stroke="currentColor" strokeOpacity={0.16} strokeWidth={stroke} />
        <circle
          key={n}
          className="countdown-ring"
          cx={size / 2}
          cy={size / 2}
          r={r}
          fill="none"
          stroke="var(--color-rec)"
          strokeWidth={stroke}
          strokeLinecap="round"
          strokeDasharray={len}
          style={{ "--ring-len": `${len}px` } as React.CSSProperties}
        />
      </svg>
      <span key={n} className="countdown-pop tnum relative font-semibold leading-none tracking-tight" style={{ fontSize: size * 0.46 }}>
        {n}
      </span>
    </span>
  );
}

/** Full-window "3, 2, 1" shown before a recording starts. The preview stays visible underneath. */
export function CountdownOverlay() {
  const n = useStudio((s) => s.countdown);
  const cancel = useStudio((s) => s.cancelCountdown);
  if (n === null) return null;

  return (
    <div role="dialog" aria-modal="true" aria-label="Recording countdown" className="countdown-in fixed inset-0 z-40 flex items-center justify-center bg-bg/55">
      <div className="flex flex-col items-center gap-6 rounded-[28px] border border-line-strong bg-panel/85 px-14 pb-7 pt-8 shadow-[0_24px_80px_rgb(0_0_0/0.55)] backdrop-blur-md">
        <div className="flex items-center gap-2 text-[12.5px] font-medium text-dim">
          <span className="rec-pulse h-2 w-2 rounded-full bg-rec" />
          Recording starts in
        </div>
        <CountdownRing n={n} size={168} stroke={5} className="text-fg" />
        <span className="sr-only" aria-live="assertive">
          {n}
        </span>
        <button
          autoFocus
          onClick={cancel}
          className="flex h-9 items-center gap-2 rounded-full border border-line-strong bg-raised pl-4 pr-2 text-[12.5px] font-semibold transition-colors hover:bg-hover"
        >
          Cancel
          <kbd className="rounded-md border border-line-strong bg-bg px-1.5 py-0.5 font-sans text-[11px] font-medium text-faint">Esc</kbd>
        </button>
      </div>
    </div>
  );
}
