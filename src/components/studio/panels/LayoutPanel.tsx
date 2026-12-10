import { useState } from "react";
import { Camera, FlipHorizontal, Monitor, RotateCcw } from "lucide-react";
import { useStudio } from "../../../store/studio";
import { backgroundSwatches, screenPresets } from "../../../lib/presets";
import type { CameraBackground, Layout, RecordingMode } from "../../../lib/types";
import { Field, Section, Segmented, Slider, Switch } from "../../ui";
import { cx } from "../../../lib/format";
import { BackgroundImagePicker } from "./BackgroundImagePicker";
import { isAvatarMode } from "../../../lib/face";
import { deriveCustom } from "../../../lib/geometry";

export function LayoutPanel() {
  const mode = useStudio((s) => s.config.mode);
  const layout = useStudio((s) => s.layouts[s.config.mode]);
  const setLayout = useStudio((s) => s.setLayout);
  // A whole avatar character is its own cut-out, so background effects work on every platform.
  const effects = useStudio((s) => !!s.env?.cameraEffectsSupported || (isAvatarMode(s.face.mode) && s.face.placement === "character"));
  const aspect = useStudio((s) => s.config.width / Math.max(1, s.config.height));
  return <LayoutControls mode={mode} layout={layout} setLayout={setLayout} effectsSupported={effects} aspect={aspect} live />;
}

export type SetLayout = (patch: Partial<Layout> | ((l: Layout) => Layout), animate?: boolean) => void;

/** Layout editing controls, shared by the studio (live) and the checkpoint re-layout editor. */
export function LayoutControls({
  mode,
  layout,
  setLayout,
  effectsSupported,
  aspect,
  live = false,
}: {
  mode: RecordingMode;
  layout: Layout;
  setLayout: SetLayout;
  effectsSupported: boolean;
  /** Canvas width / height. */
  aspect: number;
  live?: boolean;
}) {
  const cam = layout.camera;
  const setCam = (patch: Partial<Layout["camera"]>, animate = false) => setLayout((l) => ({ ...l, camera: { ...l.camera, ...patch } }), animate);
  const pip = layout.kind === "pip";
  const custom = layout.kind === "custom";

  return (
    <>
      {mode === "screen" && (
        <Section title="Layout">
          <div className="grid grid-cols-3 gap-1.5">
            {screenPresets.map((p) => {
              const applied = p.apply(layout, aspect);
              const active =
                applied.kind === layout.kind &&
                (applied.kind !== "pip" || applied.camera.shape === layout.camera.shape) &&
                (applied.kind !== "split" || applied.splitSide === layout.splitSide);
              return (
                <button
                  key={p.id}
                  aria-pressed={active}
                  onClick={() => setLayout((l) => p.apply(l, aspect), true)}
                  className={cx(
                    "flex flex-col items-center gap-1.5 rounded-lg border px-1 pb-2 pt-2.5 text-[12px] transition-colors",
                    active ? "border-accent bg-accent/10 font-medium text-fg" : "border-line bg-raised text-dim hover:border-line-strong hover:text-fg",
                  )}
                >
                  <LayoutGlyph layout={applied} />
                  {p.label}
                </button>
              );
            })}
          </div>
          {live && <p className="text-[11.5px] leading-snug text-faint">You can switch layouts while recording. The transition is part of the video.</p>}
        </Section>
      )}

      {custom && mode !== "camera" && <ArrangeSection layout={layout} setLayout={setLayout} aspect={aspect} live={live} />}

      {mode !== "camera" && (
        <Section title="Camera frame">
          {(pip || custom) && (
            <>
              <Field label="Shape">
                <Segmented
                  size="sm"
                  value={cam.shape}
                  onChange={(shape) => setCam({ shape }, true)}
                  options={[
                    { value: "circle", label: "Circle" },
                    { value: "rect", label: "Rectangle" },
                  ]}
                />
              </Field>
              {pip && (
                <Field label="Size" hint={`${Math.round(cam.size * 100)}%`}>
                  <Slider value={cam.size} min={0.1} max={0.8} onChange={(size) => setCam({ size })} />
                </Field>
              )}
              {cam.shape === "rect" && (
                <>
                  {pip && (
                  <Field label="Aspect">
                    <Segmented
                      size="sm"
                      value={cam.aspect > 1.5 ? "wide" : cam.aspect > 0.9 ? "square" : "tall"}
                      onChange={(v) => setCam({ aspect: v === "wide" ? 16 / 9 : v === "square" ? 1 : 3 / 4 }, true)}
                      options={[
                        { value: "wide", label: "16:9" },
                        { value: "square", label: "1:1" },
                        { value: "tall", label: "3:4" },
                      ]}
                    />
                  </Field>
                  )}
                  <Field label="Rounded corners" hint={`${Math.round(cam.cornerRadius * 200)}%`}>
                    <Slider value={cam.cornerRadius} min={0} max={0.5} onChange={(cornerRadius) => setCam({ cornerRadius })} />
                  </Field>
                </>
              )}
              {pip && (
                <Field label="Position">
                  <AlignGrid x={cam.x} y={cam.y} onPick={(x, y) => setCam({ x, y }, true)} />
                </Field>
              )}
              <Field label="Border" hint={cam.borderWidth === 0 ? "None" : `${(cam.borderWidth * 1000).toFixed(0)}`}>
                <div className="flex items-center gap-2">
                  <div className="flex-1">
                    <Slider value={cam.borderWidth} min={0} max={0.02} step={0.001} onChange={(borderWidth) => setCam({ borderWidth })} />
                  </div>
                  <ColorDot value={cam.borderColor} onChange={(borderColor) => setCam({ borderColor })} />
                </div>
              </Field>
            </>
          )}
          {layout.kind === "split" && (
            <Field label="Camera share" hint={`${Math.round(layout.splitRatio * 100)}%`}>
              <Slider value={layout.splitRatio} min={0.15} max={0.85} onChange={(splitRatio) => setLayout({ splitRatio }, false)} />
            </Field>
          )}
          <CameraBackgroundField cam={cam} supported={effectsSupported} setCam={setCam} />
          <div className="space-y-0.5 border-t border-line pt-2">
            <Switch icon={<FlipHorizontal size={14} />} label="Mirror camera" description="Flip horizontally, like looking in a mirror." checked={cam.mirror} onChange={(mirror) => setCam({ mirror })} />
            <Switch icon={<Camera size={14} />} label="Show camera" checked={layout.cameraVisible} onChange={(cameraVisible) => setLayout({ cameraVisible })} />
            <Switch icon={<Monitor size={14} />} label="Show screen" checked={layout.screenVisible} onChange={(screenVisible) => setLayout({ screenVisible })} />
          </div>
        </Section>
      )}

      <Section title={mode === "camera" ? "Camera" : "Canvas"}>
        {mode === "camera" && (
          <>
            <CameraBackgroundField cam={cam} supported={effectsSupported} setCam={setCam} />
            <Switch icon={<FlipHorizontal size={14} />} label="Mirror camera" description="Flip horizontally, like looking in a mirror." checked={cam.mirror} onChange={(mirror) => setCam({ mirror })} />
          </>
        )}
        {!custom && (
          <Field label="Margin" hint={`${Math.round(layout.padding * 100)}%`}>
            <Slider value={layout.padding} min={0} max={0.12} step={0.005} onChange={(padding) => setLayout({ padding }, false)} />
          </Field>
        )}
        {layout.kind === "split" && (
          <Field label="Spacing" hint={`${Math.round(layout.gap * 100)}%`}>
            <Slider value={layout.gap} min={0} max={0.08} step={0.005} onChange={(gap) => setLayout({ gap }, false)} />
          </Field>
        )}
        <Field label="Corner radius" hint={`${Math.round(layout.screenRadius * 100)}%`}>
          <Slider value={layout.screenRadius} min={0} max={0.08} step={0.002} onChange={(screenRadius) => setLayout({ screenRadius }, false)} />
        </Field>
        <CanvasBackgroundField layout={layout} setLayout={setLayout} />
      </Section>
    </>
  );
}

/** Custom layout: which element is in front, and a way back to a tidy start. */
function ArrangeSection({ layout, setLayout, aspect, live }: { layout: Layout; setLayout: SetLayout; aspect: number; live: boolean }) {
  const c = layout.custom ?? deriveCustom(layout, aspect);
  const setCustom = (patch: Partial<NonNullable<Layout["custom"]>>, animate: boolean) => setLayout((l) => ({ ...l, custom: { ...(l.custom ?? deriveCustom(l, aspect)), ...patch } }), animate);
  return (
    <Section
      title="Arrangement"
      action={
        <button
          type="button"
          className="flex items-center gap-1 text-[11.5px] text-dim hover:text-fg"
          title="Screen full size, camera bubble in the corner"
          onClick={() => setCustom(deriveCustom({ ...layout, kind: "pip", padding: 0 }, aspect), true)}
        >
          <RotateCcw size={11} /> Reset
        </button>
      }
    >
      <Field label="In front">
        <Segmented
          size="sm"
          value={c.screenOnTop ? "screen" : "camera"}
          onChange={(v) => setCustom({ screenOnTop: v === "screen" }, false)}
          options={[
            { value: "camera", label: "Camera" },
            { value: "screen", label: "Screen" },
          ]}
        />
      </Field>
      <p className="text-[11.5px] leading-snug text-faint">
        {live
          ? "Drag the screen and camera in the preview to move them, and drag their edges or corners to resize. They can overlap. Hold Shift to resize freely, Alt to turn off snapping."
          : "Drag the screen and camera in the preview to move and resize them. They can overlap."}
      </p>
    </Section>
  );
}

/** Background behind you in the camera (person segmentation), shared with the Face panel. */
export function CameraBackgroundField({
  cam,
  supported,
  setCam,
}: {
  cam: Layout["camera"];
  supported: boolean;
  setCam: (patch: Partial<Layout["camera"]>) => void;
}) {
  const value: CameraBackground = cam.background ?? "none";
  return (
    <div className="space-y-2">
      <Field label="Camera background" hint={supported ? undefined : "macOS only"}>
        <Segmented
          size="sm"
          value={value}
          disabled={!supported}
          onChange={(background) => setCam({ background })}
          options={[
            { value: "none", label: "Original", title: "Keep the room behind you" },
            { value: "blur", label: "Blur", title: "Blur everything behind you" },
            { value: "remove", label: "Remove", title: "Cut yourself out so the canvas shows through" },
            { value: "image", label: "Image", title: "Put a picture behind you" },
          ]}
        />
      </Field>
      {supported && value === "blur" && (
        <Field label="Blur strength" hint={`${Math.round((cam.backgroundBlur ?? 0.5) * 100)}%`}>
          <Slider value={cam.backgroundBlur ?? 0.5} min={0} max={1} onChange={(backgroundBlur) => setCam({ backgroundBlur })} />
        </Field>
      )}
      {supported && value === "image" && (
        <>
          <BackgroundImagePicker
            label="Camera background picture"
            value={cam.backgroundImage}
            onChange={(backgroundImage) => setCam({ backgroundImage })}
            onRemoved={(id) => cam.backgroundImage === id && setCam({ backgroundImage: null })}
          />
          {cam.backgroundImage ? (
            <Field label="Picture blur" hint={(cam.backgroundImageBlur ?? 0) > 0 ? `${Math.round((cam.backgroundImageBlur ?? 0) * 100)}%` : "Off"}>
              <Slider value={cam.backgroundImageBlur ?? 0} min={0} max={1} onChange={(backgroundImageBlur) => setCam({ backgroundImageBlur })} />
            </Field>
          ) : (
            <p className="text-[11.5px] leading-snug text-faint">Add or pick a picture or GIF. Until then your real background shows.</p>
          )}
        </>
      )}
    </div>
  );
}

function CanvasBackgroundField({ layout, setLayout }: { layout: Layout; setLayout: SetLayout }) {
  // "Image" stays open while choosing a first picture; a set image always shows that tab.
  const [wantImage, setWantImage] = useState(false);
  const tab = layout.backgroundImage || wantImage ? "image" : "color";
  return (
    <Field label="Background">
      <div className="space-y-2.5">
        <Segmented
          size="sm"
          value={tab}
          onChange={(t) => {
            setWantImage(t === "image");
            if (t === "color") setLayout({ backgroundImage: null }, false);
          }}
          options={[
            { value: "color", label: "Color" },
            { value: "image", label: "Image" },
          ]}
        />
        {tab === "color" ? (
          <div className="flex items-center gap-1.5">
            {backgroundSwatches.map((c) => (
              <button
                key={c}
                title={c}
                onClick={() => setLayout({ background: c, backgroundImage: null }, false)}
                aria-label={`Background ${c}`}
                aria-pressed={layout.background === c}
                className={cx("h-7 w-7 rounded-md border transition-shadow", layout.background === c ? "border-accent ring-2 ring-accent/60" : "border-line-strong hover:border-dim")}
                style={{ background: c }}
              />
            ))}
            <ColorDot value={layout.background} onChange={(background) => setLayout({ background, backgroundImage: null }, false)} />
          </div>
        ) : (
          <>
            <BackgroundImagePicker
              label="Canvas background picture"
              value={layout.backgroundImage}
              onChange={(backgroundImage) => setLayout({ backgroundImage }, false)}
              onRemoved={(id) => layout.backgroundImage === id && setLayout({ backgroundImage: null }, false)}
            />
            <p className="text-[11.5px] leading-snug text-faint">
              {layout.backgroundImage ? "It shows around your screen and camera. Raise Margin to see more of it." : "Add or pick a picture or GIF. The color shows until you do."}
            </p>
          </>
        )}
      </div>
    </Field>
  );
}

function ColorDot({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  return (
    <label className="relative h-7 w-7 cursor-pointer overflow-hidden rounded-md border border-line-strong focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-accent" style={{ background: value }} title="Custom color">
      <input type="color" value={value} onChange={(e) => onChange(e.target.value)} className="absolute inset-0 cursor-pointer opacity-0" />
    </label>
  );
}

function AlignGrid({ x, y, onPick }: { x: number; y: number; onPick: (x: number, y: number) => void }) {
  const stops = [0, 0.5, 1];
  return (
    <div className="grid w-[96px] grid-cols-3 gap-1 rounded-lg border border-line bg-bg p-1">
      {stops.map((yy) =>
        stops.map((xx) => {
          const active = Math.abs(x - xx) < 0.04 && Math.abs(y - yy) < 0.04;
          return (
            <button
              key={`${xx}-${yy}`}
              onClick={() => onPick(xx === 0 ? 0.03 : xx === 1 ? 0.97 : 0.5, yy === 0 ? 0.05 : yy === 1 ? 0.95 : 0.5)}
              className={cx("h-5 rounded-[3px] transition-colors", active ? "bg-accent" : "bg-line-strong hover:bg-control")}
              aria-pressed={active}
              aria-label={`${["Top", "Middle", "Bottom"][stops.indexOf(yy)]} ${["left", "center", "right"][stops.indexOf(xx)]}`}
            />
          );
        }),
      )}
    </div>
  );
}

/** Tiny schematic of a layout for the preset buttons. */
export function LayoutGlyph({ layout, w = 52, h = 30 }: { layout: Layout; w?: number; h?: number }) {
  const screen = "var(--color-glyph-screen)";
  const camera = "var(--color-glyph-camera)";
  const parts: React.ReactNode[] = [];
  if (layout.kind === "screenOnly") parts.push(<rect key="s" x={2} y={2} width={w - 4} height={h - 4} rx={2} fill={screen} />);
  if (layout.kind === "cameraOnly") parts.push(<rect key="c" x={2} y={2} width={w - 4} height={h - 4} rx={2} fill={camera} />);
  if (layout.kind === "pip") {
    parts.push(<rect key="s" x={2} y={2} width={w - 4} height={h - 4} rx={2} fill={screen} />);
    if (layout.camera.shape === "circle") parts.push(<circle key="c" cx={w - 10} cy={h - 9} r={6} fill={camera} />);
    else parts.push(<rect key="c" x={w - 20} y={h - 14} width={16} height={10} rx={1.5} fill={camera} />);
  }
  if (layout.kind === "custom") {
    const c = layout.custom;
    const box = (r: { x: number; y: number; w: number; h: number } | undefined, fallback: [number, number, number, number]) =>
      r ? ([2 + r.x * (w - 4), 2 + r.y * (h - 4), r.w * (w - 4), r.h * (h - 4)] as const) : fallback;
    const [sx, sy, sw, sh] = box(c?.screen, [2, 2, w * 0.62, h * 0.62]);
    const [cx_, cy_, cw_, ch_] = box(c?.camera, [w * 0.45, h * 0.38, w * 0.48, h * 0.52]);
    const s = <rect key="s" x={sx} y={sy} width={sw} height={sh} rx={2} fill={screen} stroke="var(--color-glyph-edge)" strokeWidth={0.75} />;
    const cam =
      layout.camera.shape === "circle" ? (
        <circle key="c" cx={cx_ + cw_ / 2} cy={cy_ + ch_ / 2} r={Math.max(2, Math.min(cw_, ch_) / 2)} fill={camera} stroke="var(--color-glyph-edge)" strokeWidth={0.75} />
      ) : (
        <rect key="c" x={cx_} y={cy_} width={cw_} height={ch_} rx={1.5} fill={camera} stroke="var(--color-glyph-edge)" strokeWidth={0.75} />
      );
    parts.push(...(c?.screenOnTop ? [cam, s] : [s, cam]));
  }
  if (layout.kind === "split") {
    const r = 0.34;
    const iw = w - 4;
    const ih = h - 4;
    if (layout.splitSide === "right" || layout.splitSide === "left") {
      const cw = iw * r;
      const cxp = layout.splitSide === "right" ? 2 + iw - cw : 2;
      const sx = layout.splitSide === "right" ? 2 : 2 + cw + 1.5;
      parts.push(<rect key="s" x={sx} y={2} width={iw - cw - 1.5} height={ih} rx={2} fill={screen} />);
      parts.push(<rect key="c" x={cxp} y={2} width={cw} height={ih} rx={2} fill={camera} />);
    } else {
      const ch = ih * r;
      const cy = layout.splitSide === "bottom" ? 2 + ih - ch : 2;
      const sy = layout.splitSide === "bottom" ? 2 : 2 + ch + 1.5;
      parts.push(<rect key="s" x={2} y={sy} width={iw} height={ih - ch - 1.5} rx={2} fill={screen} />);
      parts.push(<rect key="c" x={2} y={cy} width={iw} height={ch} rx={2} fill={camera} />);
    }
  }
  return (
    <svg width={w} height={h} viewBox={`0 0 ${w} ${h}`} className="rounded-[3px] bg-bg">
      {parts}
    </svg>
  );
}
