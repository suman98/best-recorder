import { useEffect, useRef, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { ArrowLeft, GripVertical, LayoutTemplate, RotateCcw, Scissors, Trash2, TriangleAlert, Undo2 } from "lucide-react";
import { api, errorText, events, sessionFileUrl } from "../../lib/api";
import { useStudio } from "../../store/studio";
import type { RelayoutProgress, SessionManifest, Segment } from "../../lib/types";
import { formatDate, formatShort, cx } from "../../lib/format";
import { Button } from "../ui";
import { SequencePlayer, type PlayerHandle } from "./SequencePlayer";
import { TrimRange } from "./TrimRange";
import { ExportPanel } from "./ExportPanel";
import { RelayoutDialog } from "./RelayoutDialog";
import { segmentAspect } from "../../lib/session";

export function EditorView() {
  const sessionId = useStudio((s) => s.editorSessionId);
  const env = useStudio((s) => s.env);
  const setView = useStudio((s) => s.setView);
  const toast = useStudio((s) => s.toast);
  const [session, setSession] = useState<SessionManifest | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [draftTrim, setDraftTrim] = useState<{ id: string; start: number; end: number } | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const [title, setTitle] = useState("");
  const [relayoutId, setRelayoutId] = useState<string | null>(null);
  const [rendering, setRendering] = useState<Record<string, number>>({});
  const player = useRef<PlayerHandle>(null);

  useEffect(() => {
    if (!sessionId) return;
    const un = events.relayoutProgress((p: RelayoutProgress) => {
      if (p.sessionId !== sessionId) return;
      setRendering((r) => {
        const next = { ...r };
        if (p.state === "running") next[p.segmentId] = p.progress;
        else delete next[p.segmentId];
        return next;
      });
      if (p.state === "completed") toast("success", "Layout applied to the checkpoint.");
      if (p.state === "error") toast("error", `Re-render failed: ${p.error ?? "unknown error"}`);
    });
    return () => {
      un.then((f) => f());
    };
  }, [sessionId, toast]);

  useEffect(() => {
    if (!sessionId) return;
    api
      .getSession(sessionId)
      .then((m) => {
        setSession(m);
        setTitle(m.title);
        setSelected(m.segments.find((s) => s.status === "ready")?.id ?? null);
      })
      .catch((e) => toast("error", errorText(e)));
    const un = events.sessionUpdated((m) => m.id === sessionId && setSession(m));
    return () => {
      un.then((f) => f());
    };
  }, [sessionId, toast]);

  if (!sessionId) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 text-dim">
        No recording open.
        <Button onClick={() => setView("library")}>Open library</Button>
      </div>
    );
  }
  if (!session || !env) return <div className="flex h-full items-center justify-center text-faint">Loading…</div>;

  const seg = session.segments.find((s) => s.id === selected) ?? null;
  const retained = session.segments.filter((s) => s.status === "ready");
  const total = retained.reduce((a, s) => a + (s.trimEnd - s.trimStart), 0);

  const apply = async (p: Promise<SessionManifest>) => {
    try {
      setSession(await p);
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  const remove = async (s: Segment) => {
    if (!(await ask(`Delete checkpoint #${s.number}? Its video file is removed permanently.`, { title: "Delete checkpoint", kind: "warning" }))) return;
    await apply(api.deleteSegment(session.id, s.id));
    if (selected === s.id) setSelected(null);
  };

  const move = async (targetId: string) => {
    if (!dragId || dragId === targetId) return;
    const ids = session.segments.map((s) => s.id);
    const from = ids.indexOf(dragId);
    ids.splice(ids.indexOf(targetId), 0, ids.splice(from, 1)[0]);
    await apply(api.reorderSegments(session.id, ids));
  };

  const commitTrim = async (id: string, start: number, end: number) => {
    await apply(api.trimSegment(session.id, id, start, end));
    setDraftTrim(null);
    player.current?.seekToSegment(id, 0);
  };

  const trim = seg && draftTrim?.id === seg.id ? draftTrim : seg ? { id: seg.id, start: seg.trimStart, end: seg.trimEnd } : null;

  return (
    <div className="flex h-full">
      <div className="flex min-w-0 flex-1 flex-col">
        {/* header */}
        <div className="flex h-14 shrink-0 items-center gap-3 border-b border-line px-3">
          <Button variant="ghost" onClick={() => setView("library")}>
            <ArrowLeft size={14} /> Library
          </Button>
          <input
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            onBlur={() => title.trim() && title !== session.title && apply(api.renameSession(session.id, title))}
            onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            aria-label="Recording title"
            title="Click to rename"
            className="min-w-0 flex-1 rounded-lg border border-transparent bg-transparent px-2 py-1.5 text-[15px] font-semibold hover:border-line focus-visible:border-accent focus-visible:outline-none"
          />
          <span className="tnum shrink-0 text-[12px] text-faint">
            {formatDate(session.createdAt)} · {session.canvas.width}×{session.canvas.height} · {session.fps} fps · {formatShort(total)}
          </span>
        </div>

        <SequencePlayer ref={player} session={session} dataDir={env.dataDir} onClipChange={(id) => setSelected(id)} />

        {/* checkpoint strip */}
        <div className="shrink-0 border-t border-line bg-panel">
          <div className="flex h-9 items-center justify-between px-4 text-[11.5px] text-faint">
            <span className="text-[12.5px] font-semibold text-fg">Checkpoints</span>
            <span>Click one to trim it · drag to reorder</span>
          </div>
          <div className="flex gap-2 overflow-x-auto px-4 pb-3">
            {session.segments.map((s) => (
              <SegmentCard
                key={s.id}
                s={s}
                session={session}
                dataDir={env.dataDir}
                selected={s.id === selected}
                dragging={dragId === s.id}
                rendering={rendering[s.id]}
                onSelect={() => {
                  setSelected(s.id);
                  if (s.status === "ready") player.current?.seekToSegment(s.id, 0);
                }}
                onDelete={() => remove(s)}
                onDragStart={() => setDragId(s.id)}
                onDragEnd={() => setDragId(null)}
                onDrop={() => move(s.id)}
              />
            ))}
          </div>
          {seg && seg.status === "ready" && trim && (
            <div className="border-t border-line px-4 py-3">
              <div className="mb-2 flex items-center justify-between text-[12px]">
                <span className="flex items-center gap-1.5 font-semibold">
                  <Scissors size={14} className="text-pause" /> Trim checkpoint #{seg.number}
                </span>
                <span className="tnum font-mono text-dim">
                  {formatShort(trim.start)} → {formatShort(trim.end)} <span className="text-faint">({formatShort(trim.end - trim.start)} of {formatShort(seg.duration)})</span>
                </span>
              </div>
              <TrimRange
                duration={seg.duration}
                start={trim.start}
                end={trim.end}
                onChange={(start, end) => setDraftTrim({ id: seg.id, start, end })}
                onCommit={(start, end) => commitTrim(seg.id, start, end)}
              />
              <div className="mt-2 flex gap-1.5">
                <Button
                  variant="ghost"
                  onClick={() => {
                    const p = player.current?.position();
                    if (p && p[0] === seg.id && p[1] < seg.trimEnd - 0.1) commitTrim(seg.id, p[1], seg.trimEnd);
                  }}
                >
                  Set start at playhead
                </Button>
                <Button
                  variant="ghost"
                  onClick={() => {
                    const p = player.current?.position();
                    if (p && p[0] === seg.id && p[1] > seg.trimStart + 0.1) commitTrim(seg.id, seg.trimStart, p[1]);
                  }}
                >
                  Set end at playhead
                </Button>
                <Button variant="ghost" onClick={() => commitTrim(seg.id, 0, seg.duration)} disabled={seg.trimStart === 0 && seg.trimEnd === seg.duration}>
                  <Undo2 size={13} /> Reset
                </Button>
                <div className="flex-1" />
                {seg.originalFile && (
                  <Button
                    variant="ghost"
                    disabled={rendering[seg.id] !== undefined}
                    onClick={() => apply(api.revertSegmentLayout(session.id, seg.id))}
                    title="Restore the layout as it was recorded"
                  >
                    <RotateCcw size={13} /> Restore recorded layout
                  </Button>
                )}
                <Button
                  disabled={!seg.tracks || rendering[seg.id] !== undefined}
                  title={seg.tracks ? "Re-render this checkpoint with a different layout" : "Recorded without source tracks (enable “Editable layout after recording”)"}
                  onClick={() => setRelayoutId(seg.id)}
                >
                  <LayoutTemplate size={13} /> {rendering[seg.id] !== undefined ? `Rendering ${Math.round(rendering[seg.id] * 100)}%` : "Change layout"}
                </Button>
              </div>
            </div>
          )}
        </div>
      </div>
      <aside className="w-[324px] shrink-0 overflow-y-auto border-l border-line bg-panel">
        <ExportPanel session={session} />
      </aside>
      {relayoutId && session.segments.some((s) => s.id === relayoutId) && (
        <RelayoutDialog
          session={session}
          segment={session.segments.find((s) => s.id === relayoutId)!}
          effectsSupported={env.cameraEffectsSupported}
          onClose={() => setRelayoutId(null)}
          onError={(m) => toast("error", m)}
        />
      )}
    </div>
  );
}

function SegmentCard(props: {
  s: Segment;
  session: SessionManifest;
  dataDir: string;
  selected: boolean;
  dragging: boolean;
  rendering?: number;
  onSelect: () => void;
  onDelete: () => void;
  onDragStart: () => void;
  onDragEnd: () => void;
  onDrop: () => void;
}) {
  const { s, session } = props;
  const aspect = segmentAspect(session, s);
  const h = 54;
  const w = Math.round(Math.min(120, Math.max(32, h * aspect)));
  const trimmed = s.trimStart > 0.001 || s.trimEnd < s.duration - 0.001;
  return (
    <div
      draggable
      onDragStart={(e) => {
        e.dataTransfer.effectAllowed = "move";
        props.onDragStart();
      }}
      onDragEnd={props.onDragEnd}
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        props.onDrop();
      }}
      onClick={props.onSelect}
      className={cx(
        "group relative flex shrink-0 cursor-pointer items-center gap-2 rounded-lg border bg-raised p-1.5 pr-3 transition-colors",
        props.selected ? "border-accent bg-accent/10" : "border-line hover:border-line-strong",
        props.dragging && "opacity-40",
        s.status === "failed" && "border-rec/40",
      )}
    >
      <GripVertical size={12} className="shrink-0 cursor-grab text-faint" />
      <div className="shrink-0 overflow-hidden rounded bg-black" style={{ width: w, height: h }}>
        {s.thumbnail && <img src={sessionFileUrl(props.dataDir, session.id, s.thumbnail, session.updatedAt)} className="h-full w-full object-cover" draggable={false} />}
      </div>
      <div className="flex flex-col gap-0.5">
        <span className="text-[12px] font-semibold">#{s.number}</span>
        <span className="tnum font-mono text-[11px] text-dim">{formatShort(s.trimEnd - s.trimStart || s.duration)}</span>
        {trimmed && <span className="text-[11px] text-pause">Trimmed</span>}
        {s.status === "failed" && (
          <span className="flex items-center gap-1 text-[11px] text-rec" title={s.error ?? undefined}>
            <TriangleAlert size={10} /> Failed
          </span>
        )}
        {s.status === "processing" && <span className="text-[11px] text-pause">Saving…</span>}
        {props.rendering !== undefined && <span className="tnum text-[11px] text-accent">Re-rendering {Math.round(props.rendering * 100)}%</span>}
        {s.originalFile && props.rendering === undefined && <span className="text-[11px] text-faint">Layout edited</span>}
        {s.error && s.status === "ready" && <span className="text-[11px] text-faint" title={s.error}>Recovered</span>}
      </div>
      <button
        onClick={(e) => {
          e.stopPropagation();
          props.onDelete();
        }}
        title="Delete checkpoint"
        aria-label={`Delete checkpoint ${s.number}`}
        className="absolute right-1 top-1 rounded p-1 text-faint opacity-0 transition-opacity hover:bg-hover hover:text-rec focus-visible:opacity-100 group-hover:opacity-100"
      >
        <Trash2 size={13} />
      </button>
    </div>
  );
}
