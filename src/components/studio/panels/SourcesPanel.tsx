import { useState } from "react";
import { AudioLines, Crop, Mic, MousePointer2, MousePointerClick, EyeOff, RefreshCw, Wind } from "lucide-react";
import { isLive, useStudio } from "../../../store/studio";
import { Field, IconButton, LevelMeter, Section, Segmented, Select, Slider, Switch } from "../../ui";
import { RegionPicker } from "../RegionPicker";
import type { CaptureTarget } from "../../../lib/types";
import { cx } from "../../../lib/format";

export function SourcesPanel() {
  const sources = useStudio((s) => s.sources);
  const loading = useStudio((s) => s.loadingSources);
  const refresh = useStudio((s) => s.refreshSources);
  const config = useStudio((s) => s.config);
  const status = useStudio((s) => s.status);
  const meters = useStudio((s) => s.meters);
  const env = useStudio((s) => s.env);
  const update = useStudio((s) => s.updateConfig);
  const live = isLive(useStudio((s) => s.recorder.state));
  const [picker, setPicker] = useState(false);

  const target = config.screen;
  const kind = target?.kind ?? "display";
  const displays = sources?.displays ?? [];
  const windows = sources?.windows ?? [];
  const firstDisplay = displays[0]?.id;

  const setKind = (k: CaptureTarget["kind"]) => {
    if (k === "display") update({ screen: firstDisplay !== undefined ? { kind: "display", displayId: target && "displayId" in target ? target.displayId : firstDisplay } : null });
    if (k === "window") update({ screen: windows[0] ? { kind: "window", windowId: windows[0].id } : null });
    if (k === "region") setPicker(true);
  };

  const refreshButton = (
    <IconButton title="Refresh devices and windows" onClick={refresh} disabled={loading}>
      <RefreshCw size={14} className={cx(loading && "animate-spin")} />
    </IconButton>
  );
  const screenMode = config.mode !== "camera";

  return (
    <>
      {screenMode && (
        <Section title={config.mode === "social" ? "Screen to follow" : "Screen"} action={refreshButton}>
          <Segmented
            size="sm"
            value={kind}
            disabled={live}
            onChange={setKind}
            options={[
              { value: "display", label: "Display" },
              { value: "window", label: "Window" },
              { value: "region", label: "Region" },
            ]}
          />
          {kind === "display" && (
            <Select
              value={target?.kind === "display" ? String(target.displayId) : ""}
              disabled={live}
              placeholder={displays.length ? undefined : "No displays available"}
              onChange={(v) => update({ screen: { kind: "display", displayId: Number(v) } })}
              options={displays.map((d) => ({ value: String(d.id), label: d.name }))}
            />
          )}
          {kind === "window" && (
            <Select
              value={target?.kind === "window" ? String(target.windowId) : ""}
              disabled={live}
              placeholder={windows.length ? "Choose a window" : "No windows available"}
              onChange={(v) => update({ screen: { kind: "window", windowId: Number(v) } })}
              options={windows.map((w) => ({ value: String(w.id), label: `${w.appName}${w.title ? ` — ${w.title}` : ""}` }))}
            />
          )}
          {kind === "window" && env && !env.windowsCaptureSupported && (
            <p className="text-[11.5px] leading-snug text-pause">Window capture isn't available in this desktop session (Wayland). Use Display or Region.</p>
          )}
          {kind === "region" && target?.kind === "region" && (
            <div className="flex items-center justify-between rounded-lg border border-line bg-raised px-3 py-2 text-[12px]">
              <span className="tnum text-dim">
                {Math.round(target.width * 100)}% × {Math.round(target.height * 100)}% of display
              </span>
              <button className="flex items-center gap-1 rounded font-medium text-accent hover:underline disabled:opacity-40" disabled={live} onClick={() => setPicker(true)}>
                <Crop size={12} /> Change
              </button>
            </div>
          )}
          {live && <p className="text-[11.5px] leading-snug text-faint">Stop recording to change what's captured.</p>}
        </Section>
      )}

      <Section
        title="Camera"
        action={
          <div className="flex items-center gap-1">
            {status?.camera.status && config.cameraId && <CamStatus s={status.camera.status} />}
            {!screenMode && refreshButton}
          </div>
        }
      >
        <div className="flex gap-1.5">
          <div className="min-w-0 flex-1">
            <Select
              value={config.cameraId ?? ""}
              placeholder="No camera"
              onChange={(v) => update({ cameraId: v || null })}
              options={(sources?.cameras ?? []).map((c) => ({ value: c.id, label: c.name }))}
            />
          </div>
          <div className="w-[92px] shrink-0">
            <Select
              value={String(config.cameraResolution)}
              disabled={!config.cameraId}
              onChange={(v) => update({ cameraResolution: Number(v) })}
              options={[
                { value: "720", label: "720p" },
                { value: "1080", label: "1080p" },
              ]}
            />
          </div>
        </div>
        {config.cameraId && status?.camera.error && <p className="text-[11.5px] leading-snug text-pause">{status.camera.error}</p>}
        {!config.cameraId && <p className="text-[11.5px] leading-snug text-faint">Pick a camera to add yourself to the video and to use avatars and face effects.</p>}
      </Section>

      <Section title="Audio">
        <div className="space-y-2">
          <Switch
            icon={<Mic size={14} />}
            label="Microphone"
            checked={config.micEnabled}
            disabled={live}
            disabledReason="Can't change while recording. Use the mute button below the preview."
            onChange={(v) => update({ micEnabled: v })}
          />
          {config.micEnabled && (
            <div className="space-y-2.5 border-l-2 border-line pb-1 pl-3">
              <Select
                value={config.micId ?? ""}
                disabled={live}
                placeholder="System default"
                onChange={(v) => update({ micId: v || null })}
                options={(sources?.microphones ?? []).map((m) => ({ value: m.id, label: m.name + (m.isDefault ? " (default)" : "") }))}
              />
              <Field label="Volume" hint={config.micGain === 0 ? "Muted" : `${Math.round(config.micGain * 100)}%`}>
                <Slider value={config.micGain} min={0} max={2} step={0.05} onChange={(v) => update({ micGain: v })} />
              </Field>
              <Switch
                icon={<Wind size={14} />}
                label="Noise suppression"
                description="Removes fans, hum and other steady background noise. Your voice stays."
                checked={config.noiseSuppression}
                onChange={(v) => update({ noiseSuppression: v })}
              />
              <div className="flex items-center gap-2.5">
                <span className="w-12 shrink-0 text-[11.5px] text-faint">Level</span>
                <LevelMeter level={meters.microphone} active={!!status?.microphone.active} />
              </div>
              {status?.microphone.error && <p className="text-[11.5px] leading-snug text-pause">{status.microphone.error}</p>}
            </div>
          )}
        </div>

        <div className="space-y-2">
          <Switch
            icon={<AudioLines size={14} />}
            label="System audio"
            description={env && !env.systemAudioSupported ? "Not available on this platform." : "Sound playing on your computer, like videos and app alerts."}
            checked={config.systemAudio}
            disabled={live || !env?.systemAudioSupported}
            disabledReason={env && !env.systemAudioSupported ? "Not available on this platform." : "Can't change while recording."}
            onChange={(v) => update({ systemAudio: v })}
          />
          {config.systemAudio && (
            <div className="flex items-center gap-2.5 border-l-2 border-line pb-1 pl-3">
              <span className="w-12 shrink-0 text-[11.5px] text-faint">Level</span>
              <LevelMeter level={meters.systemAudio} active={!!status?.systemAudio.active} />
            </div>
          )}
          {status?.systemAudio.error && config.systemAudio && <p className="text-[11.5px] leading-snug text-pause">{status.systemAudio.error}</p>}
        </div>

        {config.cameraId && (config.micEnabled || config.systemAudio) && (
          <div className="border-t border-line pt-3">
            <Field
              label="Lip sync"
              hint={<span className="tnum">{config.audioDelayMs === 0 ? "In sync" : `Audio ${config.audioDelayMs > 0 ? "+" : ""}${config.audioDelayMs} ms`}</span>}
            >
              <Slider value={config.audioDelayMs} min={-300} max={300} step={10} onChange={(v) => update({ audioDelayMs: Math.round(v) })} />
              <p className="mt-1.5 text-[11.5px] leading-snug text-faint">
                If your lips move after you hear the words, slide right to delay the audio. Most webcams need +50 to +120 ms. Applies to new checkpoints.
              </p>
            </Field>
          </div>
        )}
      </Section>

      {screenMode && (
        <Section title="Cursor & privacy">
          <div className="space-y-0.5">
            <Switch
              icon={<MousePointer2 size={14} />}
              label="Show cursor"
              description="Draw the mouse pointer in the video."
              checked={config.showCursor}
              disabled={live}
              disabledReason="Can't change while recording."
              onChange={(v) => update({ showCursor: v })}
            />
            <Switch
              icon={<MousePointerClick size={14} />}
              label="Laser pointer"
              description="Hold the mouse button still until the red ring fills, then move to point. Shown on screen and drawn into the video."
              checked={config.laserPointer}
              onChange={(v) => update({ laserPointer: v })}
            />
            <Switch
              icon={<EyeOff size={14} />}
              label="Hide this app in the video"
              description="Keeps MyEasyRecorder's own windows out of the capture."
              checked={config.hideSelf}
              disabled={live}
              disabledReason="Can't change while recording."
              onChange={(v) => update({ hideSelf: v })}
            />
          </div>
        </Section>
      )}
      {picker && (
        <RegionPicker
          displays={displays}
          initial={target?.kind === "region" ? target : null}
          onCancel={() => setPicker(false)}
          onPick={(t) => {
            setPicker(false);
            update({ screen: t });
          }}
        />
      )}
    </>
  );
}

function CamStatus({ s }: { s: string }) {
  const color = s === "active" ? "text-ok" : s === "starting" ? "text-dim" : "text-pause";
  const text = s === "active" ? "Live" : s === "starting" ? "Starting…" : s === "disconnected" ? "Disconnected" : "Error";
  return <span className={cx("px-1 text-[11.5px] font-medium", color)}>{text}</span>;
}
