import { forwardRef, useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { Pause, Play, SkipBack, SkipForward } from "lucide-react";
import { sessionFileUrl } from "../../lib/api";
import type { SessionManifest } from "../../lib/types";
import { formatClock, cx } from "../../lib/format";
import { IconButton } from "../ui";
import { useStudio } from "../../store/studio";

interface Clip {
  id: string;
  number: number;
  file: string;
  start: number;
  end: number;
  offset: number;
}

export interface PlayerHandle {
  seekToSegment: (segmentId: string, local?: number) => void;
  /** Current position inside the clip being shown: [segmentId, seconds in source file]. */
  position: () => [string, number] | null;
}

/** Previews the final edit: retained checkpoints in order, honoring trims. */
export const SequencePlayer = forwardRef<PlayerHandle, { session: SessionManifest; dataDir: string; onClipChange?: (id: string) => void }>(function SequencePlayer(
  { session, dataDir, onClipChange },
  ref,
) {
  const clips = useMemo<Clip[]>(() => {
    let off = 0;
    return session.segments
      .filter((s) => s.status === "ready" && s.trimEnd - s.trimStart > 0.05)
      .map((s) => {
        const c = { id: s.id, number: s.number, file: s.file, start: s.trimStart, end: s.trimEnd, offset: off };
        off += s.trimEnd - s.trimStart;
        return c;
      });
  }, [session]);
  const total = clips.reduce((a, c) => a + (c.end - c.start), 0);
  const video = useRef<HTMLVideoElement>(null);
  const [idx, setIdx] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const pendingSeek = useRef<number | null>(null);
  const clip = clips[Math.min(idx, clips.length - 1)];

  const load = useCallback(
    (i: number, local: number, play: boolean) => {
      const c = clips[i];
      if (!c) return;
      pendingSeek.current = c.start + local;
      setIdx(i);
      setTime(c.offset + local);
      onClipChange?.(c.id);
      const v = video.current;
      if (v && i === idx) {
        v.currentTime = c.start + local;
        pendingSeek.current = null;
        if (play) v.play().catch(() => {});
      }
      setPlaying(play);
    },
    [clips, idx, onClipChange],
  );

  useImperativeHandle(
    ref,
    () => ({
      seekToSegment: (id, local = 0) => {
        const i = clips.findIndex((c) => c.id === id);
        if (i >= 0) load(i, Math.max(0, Math.min(local, clips[i].end - clips[i].start - 0.01)), false);
      },
      position: () => (clip && video.current ? [clip.id, video.current.currentTime] : null),
    }),
    [clips, clip, load],
  );

  // Keep index valid when the edit changes.
  useEffect(() => {
    if (idx >= clips.length) setIdx(Math.max(0, clips.length - 1));
  }, [clips.length, idx]);

  // Frame-accurate out-point handling while playing.
  useEffect(() => {
    if (!playing) return;
    let raf = 0;
    const tick = () => {
      const v = video.current;
      const c = clips[idx];
      if (v && c) {
        if (v.currentTime >= c.end - 0.02) {
          if (idx + 1 < clips.length) {
            load(idx + 1, 0, true);
            return;
          }
          v.pause();
          setPlaying(false);
          setTime(total);
          return;
        }
        setTime(c.offset + Math.max(0, v.currentTime - c.start));
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing, idx, clips, load, total]);

  // Closing the window pauses playback.
  const appHidden = useStudio((s) => s.appHidden);
  useEffect(() => {
    if (!appHidden) return;
    video.current?.pause();
    setPlaying(false);
  }, [appHidden]);

  const toggle = () => {
    const v = video.current;
    if (!v || !clip) return;
    if (playing) {
      v.pause();
      setPlaying(false);
    } else {
      if (time >= total - 0.05) {
        load(0, 0, true);
        return;
      }
      v.play().catch(() => {});
      setPlaying(true);
    }
  };

  const seekGlobal = (t: number) => {
    const i = clips.findIndex((c) => t < c.offset + (c.end - c.start));
    const ci = i < 0 ? clips.length - 1 : i;
    if (ci < 0) return;
    load(ci, t - clips[ci].offset, playing);
  };

  if (!clips.length) {
    return <div className="flex flex-1 items-center justify-center text-[12px] text-faint">No checkpoints left in this recording.</div>;
  }

  const aspect = session.canvas.width / session.canvas.height;
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 items-center justify-center bg-bg p-6">
        <video
          ref={video}
          key={clip?.file}
          src={clip ? sessionFileUrl(dataDir, session.id, clip.file, session.updatedAt) : undefined}
          className="max-h-full max-w-full rounded-[3px] bg-black shadow-[0_0_0_1px_rgba(255,255,255,0.06),0_20px_60px_rgba(0,0,0,0.5)]"
          style={{ aspectRatio: aspect }}
          onLoadedMetadata={(e) => {
            const v = e.currentTarget;
            v.currentTime = pendingSeek.current ?? clip.start;
            pendingSeek.current = null;
            if (playing) v.play().catch(() => {});
          }}
          onClick={toggle}
          playsInline
        />
      </div>
      <div className="flex h-12 items-center gap-3 border-t border-line bg-panel px-4">
        <IconButton title="Previous checkpoint" onClick={() => load(Math.max(0, idx - 1), 0, playing)}>
          <SkipBack size={14} />
        </IconButton>
        <button onClick={toggle} className="flex h-8 w-8 items-center justify-center rounded-full bg-fg text-bg hover:bg-fg/85" aria-label={playing ? "Pause" : "Play"}>
          {playing ? <Pause size={14} fill="currentColor" /> : <Play size={14} fill="currentColor" className="ml-0.5" />}
        </button>
        <IconButton title="Next checkpoint" onClick={() => load(Math.min(clips.length - 1, idx + 1), 0, playing)}>
          <SkipForward size={14} />
        </IconButton>
        <span className="tnum w-[92px] font-mono text-[12px] text-dim">
          {formatClock(time, true)}
          <span className="text-faint"> / {formatClock(total)}</span>
        </span>
        <div className="relative flex-1">
          <input
            type="range"
            className="w-full"
            min={0}
            max={total}
            step={0.01}
            value={Math.min(time, total)}
            style={{ ["--fill" as string]: `${(time / total) * 100}%` }}
            onChange={(e) => seekGlobal(Number(e.target.value))}
          />
          <div className="pointer-events-none absolute inset-x-0 top-1/2 h-0">
            {clips.slice(1).map((c) => (
              <span key={c.id} className="absolute h-2.5 w-px -translate-y-1/2 bg-fg/50" style={{ left: `${(c.offset / total) * 100}%` }} />
            ))}
          </div>
        </div>
        <span className={cx("text-[11px] text-faint")}>
          #{clip?.number} · {idx + 1}/{clips.length}
        </span>
      </div>
    </div>
  );
});
