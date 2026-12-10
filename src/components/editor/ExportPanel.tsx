import { useEffect, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { openPath, revealItemInDir } from "@tauri-apps/plugin-opener";
import { CheckCircle2, FolderOpen, Loader2, Play } from "lucide-react";
import { api, errorText, events } from "../../lib/api";
import { exportPresets } from "../../lib/presets";
import { useStudio } from "../../store/studio";
import type { EncoderChoice, ExportProgress, FitMode, Quality, SessionManifest } from "../../lib/types";
import { Banner, Button, Field, NumberInput, Section, Segmented, Select } from "../ui";
import { cx, formatShort } from "../../lib/format";
import { segmentAspect } from "../../lib/session";

export function ExportPanel({ session }: { session: SessionManifest }) {
  const env = useStudio((s) => s.env);
  const toast = useStudio((s) => s.toast);
  const defaultPreset = session.mode === "social" ? "source" : session.canvas.width === 1920 && session.canvas.height === 1080 ? "landscape" : "source";
  const [preset, setPreset] = useState(defaultPreset);
  const [custom, setCustom] = useState({ width: session.canvas.width, height: session.canvas.height });
  const [fps, setFps] = useState(session.fps);
  const [quality, setQuality] = useState<Quality>("high");
  const [encoder, setEncoder] = useState<EncoderChoice>("auto");
  const [fit, setFit] = useState<FitMode>("blur");
  const [output, setOutput] = useState<string | null>(null);
  const [job, setJob] = useState<ExportProgress | null>(null);

  useEffect(() => {
    const un = events.exportProgress((p) => {
      if (p.sessionId !== session.id) return;
      setJob(p);
      if (p.state === "completed") toast("success", "Export finished.");
      if (p.state === "error" && p.error) toast("error", p.error);
    });
    return () => {
      un.then((f) => f());
    };
  }, [session.id, toast]);

  const p = exportPresets.find((x) => x.id === preset)!;
  const size = preset === "source" ? session.canvas : preset === "custom" ? custom : { width: p.width, height: p.height };
  // Checkpoints may differ in aspect (mode switched while paused): each is fitted into `size`.
  const aspectDiffers = session.segments
    .filter((s) => s.status === "ready")
    .some((s) => Math.abs(size.width / size.height - segmentAspect(session, s)) > 0.01);
  const running = job?.state === "exporting";
  const retained = session.segments.filter((s) => s.status === "ready");
  const total = retained.reduce((a, s) => a + (s.trimEnd - s.trimStart), 0);

  const start = async () => {
    try {
      const jobId = await api.startExport(session.id, { width: size.width, height: size.height, fps, quality, encoder, fit, outputPath: output });
      setJob({ jobId, sessionId: session.id, progress: 0, speed: null, etaSecs: null, state: "exporting", outputPath: output ?? "", error: null });
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  return (
    <>
      <Section title="Export">
        <Field label="Format">
          <Select value={preset} onChange={setPreset} options={exportPresets.map((x) => ({ value: x.id, label: x.id === "source" ? `${x.label} (${session.canvas.width}×${session.canvas.height})` : x.width ? `${x.label} · ${x.width}×${x.height}` : x.label }))} />
        </Field>
        {preset === "custom" && (
          <div className="flex items-center gap-2">
            <NumberInput value={custom.width} min={320} max={3840} onChange={(width) => setCustom({ ...custom, width })} suffix="w" />
            <span className="text-faint">×</span>
            <NumberInput value={custom.height} min={320} max={3840} onChange={(height) => setCustom({ ...custom, height })} suffix="h" />
          </div>
        )}
        {aspectDiffers && (
          <Field label="Fit">
            <Segmented
              size="sm"
              value={fit}
              onChange={setFit}
              options={[
                { value: "blur", label: "Blur fill", title: "Letterbox over a blurred copy" },
                { value: "fit", label: "Bars", title: "Letterbox with black bars" },
                { value: "fill", label: "Crop", title: "Fill the frame and crop overflow" },
              ]}
            />
          </Field>
        )}
        <Field label="Frame rate">
          <Segmented
            size="sm"
            value={String(fps)}
            onChange={(v) => setFps(Number(v))}
            options={[
              { value: "24", label: "24" },
              { value: "30", label: "30" },
              { value: "60", label: "60 fps" },
            ]}
          />
        </Field>
        <Field label="Quality">
          <Segmented
            size="sm"
            value={quality}
            onChange={setQuality}
            options={[
              { value: "standard", label: "Standard" },
              { value: "high", label: "High" },
              { value: "max", label: "Maximum" },
            ]}
          />
        </Field>
        <Field label="Encoder (H.264)">
          <Segmented
            size="sm"
            value={encoder}
            onChange={setEncoder}
            options={[
              { value: "auto", label: "Auto" },
              { value: "hardware", label: "Hardware", title: env?.ffmpeg?.hardware ?? "Not available" },
              { value: "software", label: "x264" },
            ]}
          />
        </Field>
        <Field label="Save to">
          <div className="flex gap-1.5">
            <div className="flex h-9 min-w-0 flex-1 items-center truncate rounded-lg border border-line bg-raised px-3 text-[12.5px] text-dim" title={output ?? env?.exportsDir}>
              {output ? output.split(/[\\/]/).pop() : "Exports folder"}
            </div>
            <Button
              className="h-9"
              onClick={async () => {
                const p = await save({ defaultPath: `${session.title}.mp4`, filters: [{ name: "MP4 video", extensions: ["mp4"] }] });
                if (p) setOutput(p.endsWith(".mp4") ? p : `${p}.mp4`);
              }}
            >
              Choose…
            </Button>
          </div>
        </Field>
        <div className="tnum flex justify-between text-[11.5px] text-faint">
          <span>
            {size.width}×{size.height} · {fps} fps · MP4
          </span>
          <span>
            {retained.length} checkpoint{retained.length === 1 ? "" : "s"} · {formatShort(total)}
          </span>
        </div>

        {running ? (
          <div className="space-y-2">
            <div className="h-1.5 overflow-hidden rounded-full bg-line">
              <div className="h-full rounded-full bg-accent transition-[width] duration-200" style={{ width: `${Math.round((job?.progress ?? 0) * 100)}%` }} />
            </div>
            <div className="tnum flex items-center justify-between text-[12px] text-dim">
              <span className="flex items-center gap-1.5">
                <Loader2 size={13} className="animate-spin" /> {Math.round((job?.progress ?? 0) * 100)}%
                {job?.speed ? <span className="text-faint">· {job.speed.toFixed(1)}×</span> : null}
                {job?.etaSecs ? <span className="text-faint">· {formatShort(job.etaSecs)} left</span> : null}
              </span>
              <Button variant="danger" onClick={() => job && api.cancelExport(job.jobId).catch((e) => toast("error", errorText(e)))}>
                Cancel
              </Button>
            </div>
          </div>
        ) : (
          <Button variant="primary" className="h-10 w-full text-[13.5px]" disabled={!retained.length || !env?.ffmpeg} onClick={start}>
            Export MP4
          </Button>
        )}

        {job?.state === "completed" && (
          <div className="flex items-center justify-between rounded-lg border border-ok/30 bg-ok/10 px-3 py-2 text-[12.5px]">
            <span className="flex min-w-0 items-center gap-1.5 text-ok">
              <CheckCircle2 size={14} />
              <span className="truncate" title={job.outputPath}>
                {job.outputPath.split(/[\\/]/).pop()}
              </span>
            </span>
            <div className="flex shrink-0 gap-1">
              <button className="rounded-md p-1.5 text-dim hover:bg-hover hover:text-fg" title="Play" aria-label="Play export" onClick={() => openPath(job.outputPath).catch(() => {})}>
                <Play size={13} />
              </button>
              <button className="rounded-md p-1.5 text-dim hover:bg-hover hover:text-fg" title="Show in folder" aria-label="Show export in folder" onClick={() => revealItemInDir(job.outputPath).catch(() => {})}>
                <FolderOpen size={13} />
              </button>
            </div>
          </div>
        )}
        {job?.state === "cancelled" && <p className="text-[12px] text-faint">Export cancelled.</p>}
        {job?.state === "error" && <Banner kind="error">{job.error}</Banner>}
      </Section>
      <Section title="Notes">
        <ul className={cx("list-disc space-y-1.5 pl-4 text-[11.5px] leading-snug text-faint")}>
          <li>Only saved checkpoints are exported, in the order shown, with their trims.</li>
          <li>Layout changes and the smart-follow viewport are part of the recorded checkpoints.</li>
          <li>Hardware encoding is fastest; x264 gives the best quality per megabyte.</li>
        </ul>
      </Section>
    </>
  );
}
