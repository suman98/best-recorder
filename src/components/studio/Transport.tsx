import { Camera, CameraOff, Loader2, Mic, MicOff, Monitor, MonitorOff, Pause, Play, Square } from "lucide-react";
import { useRef } from "react";
import { useStudio } from "../../store/studio";
import { formatClock, cx } from "../../lib/format";
import { IconButton } from "../ui";
import { useRecordingClock, useSegmentClock } from "./useRecordingClock";

const transitional = new Set(["preparing", "pausing", "resuming", "stopping", "processing"]);

export function Transport() {
  const state = useStudio((s) => s.recorder.state);
  const busy = useStudio((s) => s.busy);
  const record = useStudio((s) => s.record);
  const pause = useStudio((s) => s.pause);
  const resume = useStudio((s) => s.resume);
  const stop = useStudio((s) => s.stop);
  const session = useStudio((s) => s.session);
  const meters = useStudio((s) => s.meters);
  const mode = useStudio((s) => s.config.mode);
  const layout = useStudio((s) => s.layouts[s.config.mode]);
  const setLayout = useStudio((s) => s.setLayout);
  const gain = useStudio((s) => s.config.micGain);
  const micEnabled = useStudio((s) => s.config.micEnabled);
  const updateConfig = useStudio((s) => s.updateConfig);
  const savedGain = useRef(1);
  const total = useRecordingClock();
  const segment = useSegmentClock();

  const isTransitional = transitional.has(state);
  const checkpoints = session?.segments.length ?? 0;

  const label: Record<string, string> = {
    idle: "Ready",
    preparing: "Preparing…",
    recording: "Recording",
    pausing: "Saving checkpoint…",
    paused: "Paused",
    resuming: "Resuming…",
    stopping: "Stopping…",
    processing: "Finishing checkpoints…",
    completed: "Saved",
    error: "Error",
    exporting: "Exporting",
  };

  return (
    <div className="flex h-[76px] shrink-0 items-center border-t border-line bg-panel px-5">
      {/* status */}
      <div className="flex w-[240px] items-center gap-3">
        <div className="flex flex-col">
          <div className="flex items-center gap-1.5 text-[12px] font-medium text-dim">
            <span
              className={cx(
                "h-1.5 w-1.5 rounded-full",
                state === "recording" ? "rec-pulse bg-rec" : state === "paused" ? "bg-pause" : state === "error" ? "bg-rec" : "bg-faint",
              )}
            />
            {label[state] ?? state}
            {checkpoints > 0 && <span className="font-normal text-faint">· {checkpoints} checkpoint{checkpoints === 1 ? "" : "s"}</span>}
          </div>
          <div className="tnum font-mono text-[22px] font-medium leading-tight tracking-tight">{formatClock(total, true)}</div>
        </div>
        {state === "recording" && <div className="tnum mt-4 font-mono text-[12px] text-rec" title="Length of the current checkpoint">+{formatClock(segment)}</div>}
      </div>

      {/* controls */}
      <div className="flex flex-1 items-center justify-center gap-3">
        {isTransitional || busy ? (
          <div className="flex h-11 items-center gap-2 rounded-full border border-line bg-raised px-5 text-dim">
            <Loader2 size={15} className="animate-spin" />
            {label[state] ?? "Working…"}
          </div>
        ) : state === "recording" ? (
          <>
            <button
              onClick={pause}
              title="Pause — saves a checkpoint (⌘⇧P)"
              className="flex h-11 items-center gap-2 rounded-full border border-line-strong bg-raised pl-4 pr-5 font-semibold transition-colors hover:bg-hover"
            >
              <Pause size={16} fill="currentColor" />
              Pause
            </button>
            <button onClick={stop} title="Finish and open the editor (⌘⇧R)" className="flex h-11 items-center gap-2 rounded-full bg-fg px-5 font-semibold text-bg transition-colors hover:bg-fg/85">
              <Square size={12} fill="currentColor" />
              Finish
            </button>
          </>
        ) : state === "paused" ? (
          <>
            <button
              onClick={resume}
              title="Resume — starts a new checkpoint (⌘⇧P)"
              className="flex h-11 items-center gap-2 rounded-full bg-rec pl-4 pr-5 font-semibold text-white shadow-[0_0_0_4px_rgba(240,69,58,0.18)] transition-transform hover:scale-[1.02]"
            >
              <Play size={15} fill="currentColor" />
              Resume
            </button>
            <button onClick={stop} title="Finish and open the editor (⌘⇧R)" className="flex h-11 items-center gap-2 rounded-full bg-fg px-5 font-semibold text-bg transition-colors hover:bg-fg/85">
              <Square size={12} fill="currentColor" />
              Finish
            </button>
          </>
        ) : (
          <button
            onClick={record}
            title="Start recording after a 3-second countdown (⌘⇧R)"
            className="group flex h-11 items-center gap-2.5 rounded-full bg-rec pl-3 pr-5 font-semibold text-white shadow-[0_0_0_4px_rgba(240,69,58,0.18)] transition-transform hover:scale-[1.02] active:scale-[0.98]"
          >
            <span className="flex h-6 w-6 items-center justify-center rounded-full border-2 border-white/90">
              <span className="h-2.5 w-2.5 rounded-full bg-white" />
            </span>
            Record
          </button>
        )}
      </div>

      {/* live toggles + meters */}
      <div className="flex w-[240px] items-center justify-end gap-1">
        {mode !== "camera" && (
          <IconButton title={layout.screenVisible ? "Hide screen" : "Show screen"} active={!layout.screenVisible} onClick={() => setLayout({ screenVisible: !layout.screenVisible })}>
            {layout.screenVisible ? <Monitor size={16} /> : <MonitorOff size={16} className="text-pause" />}
          </IconButton>
        )}
        <IconButton title={layout.cameraVisible ? "Hide camera" : "Show camera"} active={!layout.cameraVisible} onClick={() => setLayout({ cameraVisible: !layout.cameraVisible })}>
          {layout.cameraVisible ? <Camera size={16} /> : <CameraOff size={16} className="text-pause" />}
        </IconButton>
        <IconButton
          title={gain === 0 ? "Unmute microphone" : "Mute microphone"}
          disabled={!micEnabled}
          active={gain === 0}
          onClick={() => {
            if (gain === 0) updateConfig({ micGain: savedGain.current || 1 });
            else {
              savedGain.current = gain;
              updateConfig({ micGain: 0 });
            }
          }}
        >
          {gain === 0 ? <MicOff size={16} className="text-pause" /> : <Mic size={16} />}
        </IconButton>
        <div className="ml-2 flex flex-col items-end text-[11px] leading-tight text-faint">
          <span className="tnum">{meters.renderFps ? `${meters.renderFps.toFixed(0)} fps` : "—"}</span>
          {meters.droppedFrames > 0 && <span className="tnum text-pause" title="Frames repeated because the source was late">{meters.droppedFrames} late</span>}
        </div>
      </div>
    </div>
  );
}
