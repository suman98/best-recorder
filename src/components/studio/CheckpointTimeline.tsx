import { useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { GripVertical, Loader2, Play, Trash2, TriangleAlert } from "lucide-react";
import { api, errorText, sessionFileUrl } from "../../lib/api";
import { useStudio } from "../../store/studio";
import { formatShort, cx } from "../../lib/format";
import type { Segment, SessionManifest } from "../../lib/types";
import { useSegmentClock } from "./useRecordingClock";
import { VideoModal } from "../VideoModal";
import { segmentAspect } from "../../lib/session";

/** TikTok-style checkpoint strip for the session being recorded. */
export function CheckpointTimeline() {
  const session = useStudio((s) => s.session);
  const state = useStudio((s) => s.recorder.state);
  const env = useStudio((s) => s.env);
  const toast = useStudio((s) => s.toast);
  const [playing, setPlaying] = useState<Segment | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const [overId, setOverId] = useState<string | null>(null);
  const editable = state === "paused";

  if (!session) {
    return (
      <div className="flex h-[112px] shrink-0 flex-col items-center justify-center gap-1 border-t border-line bg-bg text-center">
        <span className="text-[12.5px] font-medium text-dim">No checkpoints yet</span>
        <span className="text-[12px] text-faint">Each pause saves a checkpoint here. You can replay, reorder or delete them before you finish.</span>
      </div>
    );
  }

  const total = session.segments.filter((s) => s.status === "ready").reduce((a, s) => a + (s.trimEnd - s.trimStart), 0);

  const remove = async (seg: Segment) => {
    const ok = await ask(`Delete checkpoint #${seg.number}? This removes its video file.`, { title: "Delete checkpoint", kind: "warning" });
    if (!ok) return;
    try {
      useStudio.setState({ session: await api.deleteSegment(session.id, seg.id) });
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  const drop = async (targetId: string) => {
    if (!dragId || dragId === targetId) return;
    const ids = session.segments.map((s) => s.id);
    const from = ids.indexOf(dragId);
    const to = ids.indexOf(targetId);
    ids.splice(to, 0, ids.splice(from, 1)[0]);
    try {
      useStudio.setState({ session: await api.reorderSegments(session.id, ids) });
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  return (
    <div className="h-[112px] shrink-0 border-t border-line bg-bg">
      <div className="flex h-7 items-center justify-between px-4 text-[11.5px] text-faint">
        <span className="font-semibold text-fg">Checkpoints</span>
        <span className="tnum">
          {session.segments.length} · {formatShort(total)} kept {editable ? "· drag to reorder" : ""}
        </span>
      </div>
      <div className="flex h-[84px] items-start gap-2 overflow-x-auto px-4 pb-2">
        {session.segments.map((seg) => (
          <CheckpointCard
            key={seg.id}
            seg={seg}
            session={session}
            dataDir={env?.dataDir ?? ""}
            editable={editable && seg.status !== "recording" && seg.status !== "processing"}
            dragging={dragId === seg.id}
            over={overId === seg.id && dragId !== seg.id}
            onPlay={() => setPlaying(seg)}
            onDelete={() => remove(seg)}
            onDragStart={() => setDragId(seg.id)}
            onDragEnd={() => {
              setDragId(null);
              setOverId(null);
            }}
            onDragOver={() => setOverId(seg.id)}
            onDrop={() => drop(seg.id)}
          />
        ))}
      </div>
      {playing && env && (
        <VideoModal
          title={`Checkpoint #${playing.number}`}
          src={sessionFileUrl(env.dataDir, session.id, playing.file, session.updatedAt)}
          start={playing.trimStart}
          end={playing.trimEnd}
          onClose={() => setPlaying(null)}
        />
      )}
    </div>
  );
}

function CheckpointCard(props: {
  seg: Segment;
  session: SessionManifest;
  dataDir: string;
  editable: boolean;
  dragging: boolean;
  over: boolean;
  onPlay: () => void;
  onDelete: () => void;
  onDragStart: () => void;
  onDragEnd: () => void;
  onDragOver: () => void;
  onDrop: () => void;
}) {
  const { seg, session } = props;
  const live = useSegmentClock();
  const active = seg.status === "recording";
  const aspect = segmentAspect(session, seg);
  const thumbH = 56;
  const thumbW = Math.round(Math.min(140, Math.max(32, thumbH * aspect)));
  const dur = active ? live : seg.trimEnd - seg.trimStart || seg.duration;

  return (
    <div
      draggable={props.editable}
      onDragStart={(e) => {
        e.dataTransfer.effectAllowed = "move";
        props.onDragStart();
      }}
      onDragEnd={props.onDragEnd}
      onDragOver={(e) => {
        if (!props.editable) return;
        e.preventDefault();
        props.onDragOver();
      }}
      onDrop={(e) => {
        e.preventDefault();
        props.onDrop();
      }}
      className={cx(
        "group relative flex shrink-0 items-center gap-2 rounded-lg border bg-panel p-1.5 pr-2 transition-colors",
        active ? "border-rec/70" : props.over ? "border-accent" : "border-line hover:border-line-strong",
        props.dragging && "opacity-40",
      )}
    >
      {props.editable && <GripVertical size={12} className="-mr-1 shrink-0 cursor-grab text-faint" />}
      <div className="relative shrink-0 overflow-hidden rounded bg-black" style={{ width: thumbW, height: thumbH }}>
        {seg.thumbnail && !active ? (
          <img src={sessionFileUrl(props.dataDir, session.id, seg.thumbnail, session.updatedAt)} className="h-full w-full object-cover" draggable={false} />
        ) : (
          <div className="flex h-full w-full items-center justify-center">
            {active ? <span className="rec-pulse h-2 w-2 rounded-full bg-rec" /> : seg.status === "processing" ? <Loader2 size={14} className="animate-spin text-faint" /> : null}
          </div>
        )}
        {seg.status === "ready" && (
          <button
            onClick={props.onPlay}
            className="absolute inset-0 flex items-center justify-center bg-black/40 opacity-0 transition-opacity group-hover:opacity-100 focus-visible:opacity-100"
            title="Play checkpoint"
            aria-label={`Play checkpoint ${seg.number}`}
          >
            <Play size={16} fill="white" className="text-white" />
          </button>
        )}
      </div>
      <div className="flex w-[64px] flex-col gap-0.5">
        <span className="text-[12px] font-semibold">#{seg.number}</span>
        <span className="tnum font-mono text-[11px] text-dim">{formatShort(dur)}</span>
        <span
          className={cx(
            "text-[11px] font-medium",
            active ? "text-rec" : seg.status === "ready" ? "text-ok" : seg.status === "failed" ? "text-rec" : "text-pause",
          )}
          title={seg.error ?? undefined}
        >
          {active ? "Recording" : seg.status === "ready" ? "Saved" : seg.status === "failed" ? (
            <span className="inline-flex items-center gap-1">
              <TriangleAlert size={10} /> Failed
            </span>
          ) : (
            "Saving…"
          )}
        </span>
      </div>
      {props.editable && (
        <button onClick={props.onDelete} title="Delete checkpoint" aria-label={`Delete checkpoint ${seg.number}`} className="absolute right-1 top-1 rounded p-1 text-faint opacity-0 transition-opacity hover:bg-hover hover:text-rec focus-visible:opacity-100 group-hover:opacity-100">
          <Trash2 size={13} />
        </button>
      )}
    </div>
  );
}
