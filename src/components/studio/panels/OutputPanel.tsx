import { isLive, useStudio } from "../../../store/studio";
import { resolutionPresets, socialAspects } from "../../../lib/presets";
import { Field, NumberInput, Section, Segmented, Switch } from "../../ui";

export function OutputPanel() {
  const config = useStudio((s) => s.config);
  const env = useStudio((s) => s.env);
  const resolution = useStudio((s) => s.resolution);
  const setResolution = useStudio((s) => s.setResolution);
  const socialAspect = useStudio((s) => s.socialAspect);
  const socialCustom = useStudio((s) => s.socialCustom);
  const setSocialAspect = useStudio((s) => s.setSocialAspect);
  const update = useStudio((s) => s.updateConfig);
  const live = isLive(useStudio((s) => s.recorder.state));
  const hw = env?.ffmpeg?.hardware;

  return (
    <Section title="Recording format">
      {config.mode === "social" ? (
        <>
          <Field label="Aspect ratio" hint={socialAspects.find((a) => a.id === socialAspect)?.hint}>
            <Segmented size="sm" value={socialAspect} disabled={live} onChange={(v) => setSocialAspect(v)} options={socialAspects.map((a) => ({ value: a.id, label: a.label }))} />
          </Field>
          {socialAspect === "custom" && (
            <div className="flex items-center gap-2">
              <NumberInput value={socialCustom.width} min={320} max={3840} onChange={(width) => setSocialAspect("custom", { ...socialCustom, width })} suffix="w" />
              <span className="text-faint">×</span>
              <NumberInput value={socialCustom.height} min={320} max={3840} onChange={(height) => setSocialAspect("custom", { ...socialCustom, height })} suffix="h" />
            </div>
          )}
        </>
      ) : (
        <Field label="Resolution">
          <Segmented size="sm" value={resolution} disabled={live} onChange={setResolution} options={resolutionPresets.map((r) => ({ value: r.id, label: r.label }))} />
        </Field>
      )}
      <Field label="Frame rate">
        <Segmented
          size="sm"
          value={String(config.fps)}
          disabled={live}
          onChange={(v) => update({ fps: Number(v) })}
          options={[
            { value: "24", label: "24" },
            { value: "30", label: "30" },
            { value: "60", label: "60 fps" },
          ]}
        />
      </Field>
      <Switch
        label="Editable layout after recording"
        description="Also keeps the raw screen and camera so you can change a checkpoint's layout in the editor. Uses more disk space."
        checked={config.editableTracks}
        onChange={(v) => update({ editableTracks: v })}
      />
      <div className="tnum flex justify-between text-[11.5px] text-faint">
        <span>
          {config.width}×{config.height} · {config.fps} fps
        </span>
        <span>{hw ? `${hw === "videoToolbox" ? "VideoToolbox" : hw.toUpperCase()} encoder` : env?.ffmpeg ? "x264 encoder" : ""}</span>
      </div>
    </Section>
  );
}
