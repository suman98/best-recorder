import { useEffect, useRef, useState } from "react";
import {
  Camera,
  CameraOff,
  EyeOff,
  GalleryHorizontalEnd,
  GripVertical,
  LayoutTemplate,
  Loader2,
  Maximize2,
  Mic,
  MicOff,
  MonitorPlay,
  Pause,
  Play,
  Smartphone,
  Square,
  Trash2,
  TriangleAlert,
  Video,
} from "lucide-react";
import { isLive, useStudio } from "../store/studio";
import { api, errorText, sessionFileUrl } from "../lib/api";
import type { Layout, RecordingMode, Segment, SessionManifest } from "../lib/types";
import { applySocialPlacement, screenPresets, socialPlacementOf, type SocialPlacement } from "../lib/presets";
import { LayoutGlyph } from "./studio/panels/LayoutPanel";
import { formatClock, formatShort, cx } from "../lib/format";
import { useRecordingClock, useSegmentClock } from "./studio/useRecordingClock";
import { CountdownRing } from "./CountdownOverlay";

const transitional = new Set([
  "preparing",
  "pausing",
  "resuming",
  "stopping",
  "processing",
]);

/** Floating control bar shown while the window is in mini mode. Drag anywhere that isn't a button. */
export function MiniBar() {
  const state = useStudio((s) => s.recorder.state);
  const busy = useStudio((s) => s.busy);
  const record = useStudio((s) => s.record);
  const countdown = useStudio((s) => s.countdown);
  const cancelCountdown = useStudio((s) => s.cancelCountdown);
  const pause = useStudio((s) => s.pause);
  const resume = useStudio((s) => s.resume);
  const stop = useStudio((s) => s.stop);
  const setMini = useStudio((s) => s.setMini);
  const hideSelf = useStudio((s) => s.config.hideSelf);
  const platform = useStudio((s) => s.env?.platform);
  const micEnabled = useStudio((s) => s.config.micEnabled);
  const gain = useStudio((s) => s.config.micGain);
  const updateConfig = useStudio((s) => s.updateConfig);
  const cameraVisible = useStudio(
    (s) => s.layouts[s.config.mode].cameraVisible,
  );
  const hasCamera = useStudio((s) => !!s.config.cameraId);
  const setLayout = useStudio((s) => s.setLayout);
  const checkpoints = useStudio((s) => s.session?.segments.length ?? 0);
  const expanded = useStudio((s) => s.miniExpanded);
  const setExpanded = useStudio((s) => s.setMiniExpanded);
  const panelAbove = useStudio((s) => s.miniPanelAbove);
  const tab = useStudio((s) => s.miniTab);
  // The two panel buttons share one drop-down: switch tabs, or close when the tab is showing.
  const togglePanel = (t: "checkpoints" | "layout") => {
    if (expanded && tab === t) return setExpanded(false);
    useStudio.setState({ miniTab: t });
    if (!expanded) setExpanded(true);
  };
  const checkpointsOpen = expanded && tab === "checkpoints";
  const layoutOpen = expanded && tab === "layout";
  const savedGain = useRef(1);
  const clock = useRecordingClock();

  const working = busy || transitional.has(state);
  const excluded = hideSelf && platform !== "linux";
  const btn =
    "flex h-9 items-center justify-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-40";
  const icon =
    "flex h-8 w-8 items-center justify-center rounded-lg text-dim transition-colors hover:bg-hover hover:text-fg disabled:cursor-not-allowed disabled:opacity-35";

  return (
    <div
      className={cx(
        "flex h-full overflow-hidden border border-line-strong bg-panel",
        panelAbove ? "flex-col-reverse" : "flex-col",
      )}
    >
      <div
        data-tauri-drag-region
        className="flex h-[58px] shrink-0 items-center gap-2 pl-1.5 pr-2"
      >
        <GripVertical
          size={14}
          className="pointer-events-none shrink-0 text-faint"
        />

        {/* status + clock */}
        <div
          data-tauri-drag-region
          className="flex w-[104px] shrink-0 items-center gap-2"
        >
          <span
            className={cx(
              "pointer-events-none h-2.5 w-2.5 shrink-0 rounded-full",
              state === "recording"
                ? "rec-pulse bg-rec"
                : state === "paused"
                  ? "bg-pause"
                  : "bg-faint",
            )}
          />
          <div
            data-tauri-drag-region
            className="pointer-events-none flex flex-col leading-tight"
          >
            <span className="tnum font-mono text-[15px] font-medium">
              {formatClock(clock)}
            </span>
            <span className="flex items-center gap-1 text-[10.5px] text-faint">
              {state === "recording"
                ? "Recording"
                : state === "paused"
                  ? "Paused"
                  : working
                    ? "Working…"
                    : countdown !== null
                      ? "Starting…"
                      : "Ready"}
              <span
                className={cx(
                  "pointer-events-auto",
                  excluded ? "text-faint" : "text-pause",
                )}
                title={
                  excluded
                    ? "This bar is hidden from the recording"
                    : "This bar will appear in the recording. Turn on “Hide this app in the video” before recording."
                }
                aria-label={
                  excluded
                    ? "Hidden from the recording"
                    : "Visible in the recording"
                }
              >
                {excluded ? <EyeOff size={10} /> : <TriangleAlert size={10} />}
              </span>
            </span>
          </div>
        </div>

        {/* main controls */}
        <div className="flex flex-1 items-center justify-center gap-1.5">
          {working ? (
            <span className="flex h-9 items-center gap-2 px-3 text-[12px] text-dim">
              <Loader2 size={14} className="animate-spin" /> Saving…
            </span>
          ) : state === "recording" ? (
            <>
              <button
                onClick={pause}
                title="Pause and save a checkpoint (⌘⇧P)"
                className={cx(
                  btn,
                  "gap-1.5 border border-line-strong bg-raised px-3.5 text-[12.5px] font-semibold hover:bg-hover",
                )}
              >
                <Pause size={13} fill="currentColor" /> Pause
              </button>
              <button
                onClick={stop}
                title="Finish and open the editor (⌘⇧R)"
                className={cx(btn, "w-9 bg-fg text-bg hover:bg-fg/85")}
                aria-label="Finish"
              >
                <Square size={12} fill="currentColor" />
              </button>
            </>
          ) : state === "paused" ? (
            <>
              <button
                onClick={resume}
                title="Resume a new checkpoint (⌘⇧P)"
                className={cx(
                  btn,
                  "gap-1.5 bg-rec px-3.5 text-[12.5px] font-semibold text-white hover:bg-rec-hover",
                )}
              >
                <Play size={13} fill="currentColor" /> Resume
              </button>
              <button
                onClick={stop}
                title="Finish and open the editor (⌘⇧R)"
                className={cx(btn, "w-9 bg-fg text-bg hover:bg-fg/85")}
                aria-label="Finish"
              >
                <Square size={12} fill="currentColor" />
              </button>
            </>
          ) : countdown !== null ? (
            <button
              onClick={cancelCountdown}
              title="Cancel the countdown (Esc)"
              aria-label={`Recording starts in ${countdown}. Cancel`}
              className={cx(
                btn,
                "gap-2 border border-rec/45 bg-rec/10 pl-1 pr-4 text-[12.5px] font-semibold hover:bg-rec/20",
              )}
            >
              <CountdownRing n={countdown} size={28} stroke={2.5} className="text-fg" />
              Cancel
            </button>
          ) : (
            <button
              onClick={record}
              disabled={isLive(state)}
              title="Start recording after a 3-second countdown (⌘⇧R)"
              className={cx(
                btn,
                "gap-2 bg-rec pl-2 pr-4 text-[12.5px] font-semibold text-white hover:bg-rec-hover",
              )}
            >
              <span className="flex h-5 w-5 items-center justify-center rounded-full border-2 border-white/90">
                <span className="h-2 w-2 rounded-full bg-white" />
              </span>
              Record
            </button>
          )}
        </div>

        {/* quick toggles */}
        <div className="flex shrink-0 items-center">
          <button
            className={cx(icon, layoutOpen && "bg-hover text-fg")}
            onClick={() => togglePanel("layout")}
            aria-expanded={layoutOpen}
            title={layoutOpen ? "Hide layout" : "Layout and mode"}
            aria-label={layoutOpen ? "Hide layout" : "Layout and mode"}
          >
            <LayoutTemplate size={15} />
          </button>
          <button
            className={cx(icon, "relative", checkpointsOpen && "bg-hover text-fg")}
            onClick={() => togglePanel("checkpoints")}
            aria-expanded={checkpointsOpen}
            title={checkpointsOpen ? "Hide checkpoints" : "Show checkpoints"}
            aria-label={`${checkpointsOpen ? "Hide" : "Show"} checkpoints (${checkpoints})`}
          >
            <GalleryHorizontalEnd size={15} />
            {checkpoints > 0 && (
              <span className="tnum absolute -right-0.5 -top-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[9.5px] font-bold text-on-accent">
                {checkpoints}
              </span>
            )}
          </button>
          {hasCamera ? (
            <button
              className={icon}
              disabled={!hasCamera}
              title={cameraVisible ? "Hide camera" : "Show camera"}
              aria-label={cameraVisible ? "Hide camera" : "Show camera"}
              onClick={() => setLayout({ cameraVisible: !cameraVisible })}
            >
              {cameraVisible ? (
                <Camera size={15} />
              ) : (
                <CameraOff size={15} className="text-pause" />
              )}
            </button>
          ) : null}
          <button
            className={icon}
            disabled={!micEnabled}
            title={gain === 0 ? "Unmute microphone" : "Mute microphone"}
            aria-label={gain === 0 ? "Unmute microphone" : "Mute microphone"}
            onClick={() => {
              if (gain === 0) updateConfig({ micGain: savedGain.current || 1 });
              else {
                savedGain.current = gain;
                updateConfig({ micGain: 0 });
              }
            }}
          >
            {gain === 0 || !micEnabled ? (
              <MicOff size={15} className={cx(micEnabled && "text-pause")} />
            ) : (
              <Mic size={15} />
            )}
          </button>
          <div className="mx-1 h-6 w-px bg-line-strong" />
          <button
            className={icon}
            onClick={() => setMini(false)}
            title="Back to the full studio (⌘⇧M)"
            aria-label="Open full studio"
          >
            <Maximize2 size={15} />
          </button>
        </div>
      </div>
      {expanded && (tab === "layout" ? <MiniLayoutPanel above={panelAbove} /> : <CheckpointPanel above={panelAbove} />)}
    </div>
  );
}

const modeOptions: { value: RecordingMode; label: string; icon: typeof Video }[] = [
  { value: "screen", label: "Screen", icon: MonitorPlay },
  { value: "camera", label: "Camera", icon: Video },
  { value: "social", label: "Mobile", icon: Smartphone },
];

const socialOptions: { value: SocialPlacement; label: string }[] = [
  { value: "top", label: "Camera top" },
  { value: "bottom", label: "Camera bottom" },
  { value: "floating", label: "Floating" },
  { value: "custom", label: "Custom" },
  { value: "none", label: "Screen only" },
];

/** Recording mode (switchable between checkpoints) and live layout presets. */
function MiniLayoutPanel({ above }: { above: boolean }) {
  const state = useStudio((s) => s.recorder.state);
  const mode = useStudio((s) => s.config.mode);
  const hasScreen = useStudio((s) => !!s.config.screen);
  const hasCamera = useStudio((s) => !!s.config.cameraId);
  const setMode = useStudio((s) => s.setMode);
  const layout = useStudio((s) => s.layouts[s.config.mode]);
  const aspect = useStudio((s) => s.config.width / Math.max(1, s.config.height));
  const setLayout = useStudio((s) => s.setLayout);
  const modeLocked = isLive(state) && state !== "paused";

  const presets: { id: string; label: string; layout: Layout; active: boolean; apply: () => void }[] =
    mode === "screen"
      ? screenPresets.map((p) => {
          const l = p.apply(layout, aspect);
          const active =
            l.kind === layout.kind &&
            (l.kind !== "pip" || l.camera.shape === layout.camera.shape) &&
            (l.kind !== "split" || l.splitSide === layout.splitSide);
          return { id: p.id, label: p.label, layout: l, active, apply: () => setLayout((cur) => p.apply(cur, aspect), true) };
        })
      : mode === "social"
        ? socialOptions.map((o) => ({
            id: o.value,
            label: o.label,
            layout: applySocialPlacement(layout, o.value, aspect),
            active: socialPlacementOf(layout) === o.value,
            apply: () => setLayout((l) => applySocialPlacement(l, o.value, aspect), true),
          }))
        : [];

  return (
    <div
      className={cx(
        "flex min-h-0 flex-1 flex-col gap-2 border-line bg-bg px-3 pb-2.5",
        above ? "border-b" : "border-t",
      )}
    >
      <div className="flex h-8 shrink-0 items-center justify-between gap-3 text-[11.5px]">
        <span className="font-semibold text-fg">Mode &amp; layout</span>
        <span className="truncate text-faint">
          {modeLocked
            ? "Pause to switch mode"
            : state === "paused"
              ? "Next checkpoint uses this mode"
              : "Layouts switch live while recording"}
        </span>
      </div>
      <div
        role="group"
        aria-label="Recording mode"
        className="grid shrink-0 grid-cols-3 gap-[3px] rounded-lg border border-line bg-panel p-[3px]"
      >
        {modeOptions.map((m) => {
          const missing = m.value === "camera" ? !hasCamera : !hasScreen;
          return (
            <button
              key={m.value}
              aria-pressed={mode === m.value}
              disabled={modeLocked || missing}
              title={
                modeLocked
                  ? "Pause the recording to switch modes"
                  : missing
                    ? m.value === "camera"
                      ? "Select a camera in the full studio first"
                      : "Select a screen in the full studio first"
                    : undefined
              }
              onClick={() => setMode(m.value)}
              className={cx(
                "flex h-7 items-center justify-center gap-1.5 rounded-md text-[12px] font-medium transition-colors disabled:cursor-not-allowed",
                mode === m.value
                  ? "bg-line-strong text-fg shadow-[0_1px_2px_rgb(0_0_0/0.35)]"
                  : "text-dim enabled:hover:bg-raised enabled:hover:text-fg disabled:opacity-45",
              )}
            >
              <m.icon size={13} />
              {m.label}
            </button>
          );
        })}
      </div>
      {presets.length > 0 ? (
        <div role="group" aria-label="Layout" className="flex min-h-0 flex-1 gap-1.5">
          {presets.map((p) => (
            <button
              key={p.id}
              aria-pressed={p.active}
              onClick={p.apply}
              title={p.label}
              className={cx(
                "flex min-w-0 flex-1 flex-col items-center justify-center gap-1 rounded-lg border px-0.5 text-[10.5px] leading-none transition-colors",
                p.active
                  ? "border-accent bg-accent/10 font-medium text-fg"
                  : "border-line bg-panel text-dim hover:border-line-strong hover:text-fg",
              )}
            >
              {mode === "social" ? <LayoutGlyph layout={p.layout} w={20} h={34} /> : <LayoutGlyph layout={p.layout} w={46} h={27} />}
              <span className="max-w-full truncate">{p.label}</span>
            </button>
          ))}
        </div>
      ) : (
        <p className="flex flex-1 items-center justify-center text-[11.5px] text-faint">
          The camera fills the frame in Camera mode.
        </p>
      )}
    </div>
  );
}

/** Checkpoints of the session being recorded, with delete while paused. */
function CheckpointPanel({ above }: { above: boolean }) {
  const session = useStudio((s) => s.session);
  const state = useStudio((s) => s.recorder.state);
  const dataDir = useStudio((s) => s.env?.dataDir ?? "");
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const strip = useRef<HTMLDivElement>(null);
  const segments = session?.segments ?? [];
  const editable = state === "paused";
  const kept = segments
    .filter((s) => s.status === "ready")
    .reduce((a, s) => a + (s.trimEnd - s.trimStart), 0);

  // Keep the newest checkpoint in view.
  useEffect(() => {
    strip.current?.scrollTo({
      left: strip.current.scrollWidth,
      behavior: "smooth",
    });
  }, [segments.length]);
  useEffect(() => {
    if (!editable) setConfirmId(null);
  }, [editable]);

  const remove = async (seg: Segment) => {
    if (!session) return;
    setDeleting(seg.id);
    setError(null);
    try {
      useStudio.setState({
        session: await api.deleteSegment(session.id, seg.id),
      });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setDeleting(null);
      setConfirmId(null);
    }
  };

  return (
    <div
      className={cx(
        "flex min-h-0 flex-1 flex-col border-line bg-bg",
        above ? "border-b" : "border-t",
      )}
    >
      <div className="flex h-8 shrink-0 items-center justify-between px-3 text-[11.5px]">
        <span className="font-semibold text-fg">
          Checkpoints
          {segments.length > 0 && (
            <span className="tnum ml-1.5 font-normal text-faint">
              {segments.length} · {formatShort(kept)} kept
            </span>
          )}
        </span>
        <span
          className={cx(
            "truncate pl-2",
            error ? "text-rec-fg" : "text-faint",
          )}
          title={error ?? undefined}
        >
          {error
            ? "Couldn't delete"
            : segments.length === 0
              ? ""
              : editable
                ? "Hover a checkpoint to delete it"
                : state === "recording"
                  ? "Pause to delete"
                  : ""}
        </span>
      </div>
      {segments.length === 0 ? (
        <div className="flex flex-1 items-center justify-center px-6 pb-3 text-center text-[12px] leading-snug text-faint">
          {session
            ? "Your first checkpoint is being recorded."
            : "Each pause saves a checkpoint. They show up here while you record."}
        </div>
      ) : (
        <div
          ref={strip}
          className="flex flex-1 items-start gap-2 overflow-x-auto px-3 pb-2.5 pt-0.5"
        >
          {segments.map((seg) => (
            <MiniCheckpoint
              key={seg.id}
              seg={seg}
              session={session!}
              dataDir={dataDir}
              editable={
                editable &&
                seg.status !== "recording" &&
                seg.status !== "processing"
              }
              confirming={confirmId === seg.id}
              deleting={deleting === seg.id}
              onAsk={() => setConfirmId(seg.id)}
              onCancel={() => setConfirmId(null)}
              onDelete={() => remove(seg)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function MiniCheckpoint(props: {
  seg: Segment;
  session: SessionManifest;
  dataDir: string;
  editable: boolean;
  confirming: boolean;
  deleting: boolean;
  onAsk: () => void;
  onCancel: () => void;
  onDelete: () => void;
}) {
  const { seg, session } = props;
  const live = useSegmentClock();
  const active = seg.status === "recording";
  const dur = active ? live : seg.trimEnd - seg.trimStart || seg.duration;
  const thumb =
    seg.thumbnail && !active
      ? sessionFileUrl(
          props.dataDir,
          session.id,
          seg.thumbnail,
          session.updatedAt,
        )
      : null;

  return (
    <div
      className={cx(
        "group relative w-[124px] shrink-0 overflow-hidden rounded-lg border bg-panel",
        active
          ? "border-rec/70"
          : props.confirming
            ? "border-rec/60"
            : "border-line",
      )}
    >
      <div className="relative h-[66px] bg-black">
        {thumb ? (
          <img
            src={thumb}
            className="h-full w-full object-contain"
            draggable={false}
            alt=""
          />
        ) : (
          <div className="flex h-full items-center justify-center">
            {active ? (
              <span className="rec-pulse h-2.5 w-2.5 rounded-full bg-rec" />
            ) : seg.status === "processing" ? (
              <Loader2 size={15} className="animate-spin text-faint" />
            ) : null}
          </div>
        )}
        {props.editable && !props.confirming && (
          <button
            onClick={props.onAsk}
            title={`Delete checkpoint #${seg.number}`}
            aria-label={`Delete checkpoint ${seg.number}`}
            className="absolute right-1 top-1 flex h-6 w-6 items-center justify-center rounded-md bg-black/70 text-white/80 opacity-0 transition-opacity hover:bg-rec hover:text-white focus-visible:opacity-100 group-hover:opacity-100"
          >
            <Trash2 size={12} />
          </button>
        )}
        {props.confirming && (
          <div
            role="alertdialog"
            aria-label={`Delete checkpoint ${seg.number}?`}
            className="absolute inset-0 flex flex-col items-center justify-center gap-1.5 bg-black/85 px-2"
          >
            <span className="text-[11px] font-semibold text-white">
              Delete #{seg.number}?
            </span>
            <div className="flex gap-1">
              <button
                autoFocus
                onClick={props.onDelete}
                disabled={props.deleting}
                className="flex h-6 items-center gap-1 rounded-md bg-rec px-2 text-[11px] font-semibold text-white hover:bg-rec-hover disabled:opacity-60"
              >
                {props.deleting ? (
                  <Loader2 size={11} className="animate-spin" />
                ) : null}
                Delete
              </button>
              <button
                onClick={props.onCancel}
                disabled={props.deleting}
                className="h-6 rounded-md bg-white/15 px-2 text-[11px] font-medium text-white hover:bg-white/25"
              >
                Keep
              </button>
            </div>
          </div>
        )}
      </div>
      <div className="flex items-center justify-between px-2 py-1 text-[11px]">
        <span className="font-semibold">#{seg.number}</span>
        <span
          className={cx(
            "tnum font-mono",
            active
              ? "text-rec"
              : seg.status === "failed"
                ? "text-rec-fg"
                : seg.status === "processing"
                  ? "text-pause"
                  : "text-dim",
          )}
          title={seg.error ?? undefined}
        >
          {active
            ? formatShort(dur)
            : seg.status === "failed"
              ? "Failed"
              : seg.status === "processing"
                ? "Saving…"
                : formatShort(dur)}
        </span>
      </div>
    </div>
  );
}
