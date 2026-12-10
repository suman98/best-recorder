import { useRef } from "react";
import { Crosshair, Hand } from "lucide-react";
import { useStudio } from "../../../store/studio";
import { applySocialPlacement, socialPlacementOf, type SocialPlacement } from "../../../lib/presets";
import { Field, Section, Segmented, Slider, Switch } from "../../ui";
import { cx } from "../../../lib/format";

export function SocialPanel() {
  const layout = useStudio((s) => s.layouts.social);
  const setLayout = useStudio((s) => s.setLayout);
  const tracking = useStudio((s) => s.tracking);
  const setTracking = useStudio((s) => s.setTracking);
  const placement = socialPlacementOf(layout);
  const aspect = useStudio((s) => s.config.width / Math.max(1, s.config.height));

  return (
    <>
      <Section title="Camera placement">
        <Segmented<SocialPlacement>
          size="sm"
          value={placement}
          onChange={(p) => setLayout((l) => applySocialPlacement(l, p, aspect), true)}
          options={[
            { value: "top", label: "Top" },
            { value: "bottom", label: "Bottom" },
            { value: "floating", label: "Float" },
            { value: "custom", label: "Custom", title: "Drag and resize the screen and camera in the preview" },
            { value: "none", label: "None" },
          ]}
        />
      </Section>
      <Section
        title="Smart follow"
        action={
          <div className="flex items-center gap-1.5 text-[11.5px] text-dim">
            {tracking.follow ? <Crosshair size={12} className="text-accent" /> : <Hand size={12} className="text-pause" />}
            {tracking.follow ? "Following cursor" : "Manual"}
          </div>
        }
      >
        <ViewportMinimap />
        <Switch
          label="Follow cursor"
          description={tracking.follow ? "The frame tracks your pointer. Drag the map above to aim it yourself." : "The frame stays where you aimed it. Drag the map above to move it."}
          checked={tracking.follow}
          onChange={(follow) => setTracking({ follow, manualCenter: follow ? null : tracking.manualCenter })}
        />
        <Field label="Zoom" hint={`${tracking.zoom.toFixed(2)}×`}>
          <Slider value={tracking.zoom} min={1} max={3} step={0.05} onChange={(zoom) => setTracking({ zoom })} />
        </Field>
        <Field label="Sensitivity" hint={tracking.edgeMargin > 0.3 ? "Eager" : tracking.edgeMargin < 0.14 ? "Calm" : "Balanced"}>
          <Slider value={tracking.edgeMargin} min={0.05} max={0.42} onChange={(edgeMargin) => setTracking({ edgeMargin })} />
        </Field>
        <Field label="Smoothing" hint={`${Math.round(tracking.smoothing * 100)}%`}>
          <Slider value={tracking.smoothing} min={0} max={1} onChange={(smoothing) => setTracking({ smoothing })} />
        </Field>
        <Switch
          label="Dynamic zoom"
          description="Pushes in on clicks and pulls back during fast pointer moves."
          checked={tracking.dynamicZoom}
          onChange={(dynamicZoom) => setTracking({ dynamicZoom })}
        />
      </Section>
    </>
  );
}

/** Whole-screen thumbnail with the live viewport. Drag the frame to aim it manually. */
function ViewportMinimap() {
  const thumb = useStudio((s) => s.screenThumb);
  const vp = useStudio((s) => s.viewport);
  const tracking = useStudio((s) => s.tracking);
  const setTracking = useStudio((s) => s.setTracking);
  const ref = useRef<HTMLDivElement>(null);
  const dragging = useRef(false);
  const aspect = vp ? vp.sourceWidth / vp.sourceHeight : 16 / 10;

  const aim = (e: React.PointerEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const x = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
    const y = Math.min(1, Math.max(0, (e.clientY - r.top) / r.height));
    setTracking({ follow: false, manualCenter: [x, y] });
  };

  return (
    <div
      ref={ref}
      className="relative w-full cursor-move overflow-hidden rounded-lg border border-line bg-bg"
      style={{ aspectRatio: aspect }}
      onPointerDown={(e) => {
        (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        dragging.current = true;
        aim(e);
      }}
      onPointerMove={(e) => dragging.current && aim(e)}
      onPointerUp={() => (dragging.current = false)}
      title="Drag to aim the viewport manually"
    >
      {thumb ? <img src={thumb} className="absolute inset-0 h-full w-full object-cover opacity-70" draggable={false} /> : <div className="absolute inset-0 flex items-center justify-center text-[11.5px] text-faint">Waiting for screen…</div>}
      {vp && (
        <>
          <div
            className={cx("absolute rounded-[2px] border-2 transition-none", tracking.follow ? "border-accent" : "border-pause")}
            style={{
              left: `${(vp.x / vp.sourceWidth) * 100}%`,
              top: `${(vp.y / vp.sourceHeight) * 100}%`,
              width: `${(vp.w / vp.sourceWidth) * 100}%`,
              height: `${(vp.h / vp.sourceHeight) * 100}%`,
              boxShadow: "0 0 0 9999px rgba(0,0,0,0.45)",
            }}
          />
          {vp.cursor && (
            <div
              className="absolute h-2 w-2 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white shadow"
              style={{ left: `${(vp.cursor[0] / vp.sourceWidth) * 100}%`, top: `${(vp.cursor[1] / vp.sourceHeight) * 100}%` }}
            />
          )}
        </>
      )}
    </div>
  );
}
