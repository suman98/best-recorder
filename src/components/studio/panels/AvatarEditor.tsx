import { useEffect, useState, type ReactNode } from "react";
import { ScanFace, X } from "lucide-react";
import { api } from "../../../lib/api";
import { avatarOptions, defaultFaceShape, faceShapeSliders, palettes } from "../../../lib/face";
import type { Avatar, FaceShape } from "../../../lib/types";
import { Button, Field, Segmented, Select, Slider, Switch } from "../../ui";
import { cx } from "../../../lib/format";
import { BackgroundImagePicker } from "./BackgroundImagePicker";

/**
 * Create or edit a custom avatar. The portrait is rendered by the same renderer the live
 * camera uses, so what you see here is what records.
 */
export function AvatarEditor({ initial, notes, onCancel, onSave }: { initial: Avatar; notes?: string[]; onCancel: () => void; onSave: (a: Avatar) => Promise<void> }) {
  const [a, setA] = useState<Avatar>(initial);
  const [yaw, setYaw] = useState(0.3);
  const [preview, setPreview] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const set = (patch: Partial<Avatar>) => setA((cur) => ({ ...cur, ...patch }));
  const human = a.species === "human";

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onCancel();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel]);

  useEffect(() => {
    let alive = true;
    const t = window.setTimeout(() => {
      api
        .renderAvatar(a, 440, yaw)
        .then((u) => alive && setPreview(u))
        .catch(() => {});
    }, 60);
    return () => {
      alive = false;
      window.clearTimeout(t);
    };
  }, [a, yaw]);

  const save = async () => {
    setSaving(true);
    await onSave({ ...a, name: a.name.trim() || "My avatar" });
    setSaving(false);
  };

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/70 p-8 backdrop-blur-sm" onClick={onCancel}>
      <div
        role="dialog"
        aria-label="Avatar editor"
        className="flex h-[min(720px,100%)] w-[min(980px,100%)] overflow-hidden rounded-lg border border-line-strong bg-panel shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex min-w-0 flex-1 flex-col bg-bg">
          <div className="flex h-12 items-center justify-between border-b border-line px-4">
            <h2 className="text-[13px] font-semibold">{initial.id ? "Edit avatar" : notes ? "Your avatar" : "New avatar"}</h2>
            <button className="rounded-md p-1 text-dim hover:bg-hover hover:text-fg" onClick={onCancel} aria-label="Close">
              <X size={16} />
            </button>
          </div>
          <div className="flex min-h-0 flex-1 items-center justify-center p-6">
            {preview ? <img src={preview} alt="" className="max-h-full max-w-full rounded-lg shadow-lg" draggable={false} /> : <div className="h-[440px] w-[440px] animate-pulse rounded-lg bg-raised" />}
          </div>
          <div className="border-t border-line px-6 py-3">
            <Field label="Turn head" hint="Preview only">
              <Slider value={yaw} min={-0.8} max={0.8} onChange={setYaw} />
            </Field>
          </div>
        </div>

        <div className="flex w-[360px] shrink-0 flex-col border-l border-line">
          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-4 py-4">
            {notes && (
              <div className="flex gap-2.5 rounded-lg border border-accent/40 bg-accent/10 px-3 py-2.5 text-[12px] leading-snug text-dim">
                <ScanFace size={16} className="mt-px shrink-0 text-accent" />
                <div className="space-y-1">
                  <p className="font-medium text-fg">Made from your face. Adjust anything that doesn't look like you.</p>
                  {notes.map((n) => (
                    <p key={n}>{n}</p>
                  ))}
                  <p className="text-faint">No photo is kept, only the shape and colors below.</p>
                </div>
              </div>
            )}
            <Field label="Name">
              <input
                value={a.name}
                maxLength={40}
                onChange={(e) => set({ name: e.target.value })}
                className="h-9 w-full rounded-lg border border-line bg-raised px-3 text-fg focus-visible:border-accent focus-visible:outline-none"
              />
            </Field>
            <Field label="Style">
              <Segmented size="sm" value={a.style} onChange={(style) => set({ style })} options={[...avatarOptions.style]} />
            </Field>
            <div className="grid grid-cols-2 gap-2">
              <Field label="Character">
                <Select value={a.species} onChange={(species) => set({ species })} options={[...avatarOptions.species]} />
              </Field>
              <Field label="Build">
                <Select value={a.build} onChange={(build) => set({ build })} options={[...avatarOptions.build]} />
              </Field>
            </div>
            <ColorField label={human ? "Skin" : a.species === "robot" ? "Plating" : "Fur"} value={a.skin} swatches={human ? palettes.skin : palettes.fur} onChange={(skin) => set({ skin })} />

            <Group title="Hair">
              <Select value={a.hair} onChange={(hair) => set({ hair })} options={[...avatarOptions.hair]} />
              <ColorField value={a.hairColor} swatches={palettes.hair} onChange={(hairColor) => set({ hairColor })} />
            </Group>

            <Group title="Eyes">
              <Select value={a.eyes} onChange={(eyes) => set({ eyes })} options={[...avatarOptions.eyes]} />
              <ColorField value={a.eyeColor} swatches={palettes.eyes} onChange={(eyeColor) => set({ eyeColor })} />
              <Field label="Size" hint={`${Math.round(a.eyeSize * 100)}%`}>
                <Slider value={a.eyeSize} min={0.7} max={1.5} onChange={(eyeSize) => set({ eyeSize })} />
              </Field>
            </Group>

            <Group title="Face">
              <Field label="Resting expression">
                <Select value={a.resting} onChange={(resting) => set({ resting })} options={[...avatarOptions.resting]} />
              </Field>
              {human && <ColorField label="Lips" value={a.lipColor} swatches={palettes.lips} onChange={(lipColor) => set({ lipColor })} />}
              {human && (
                <Field label="Facial hair">
                  <Select value={a.facialHair} onChange={(facialHair) => set({ facialHair })} options={[...avatarOptions.facialHair]} />
                </Field>
              )}
              <div className="space-y-0.5">
                <Switch label="Blush" checked={a.blush} onChange={(blush) => set({ blush })} />
                {human && <Switch label="Freckles" checked={a.freckles} onChange={(freckles) => set({ freckles })} />}
                {human && <Switch label="Earrings" checked={a.earrings} onChange={(earrings) => set({ earrings })} />}
              </div>
            </Group>

            {human && <FaceShapeGroup shape={a.shape ?? defaultFaceShape} onChange={(shape) => set({ shape })} />}

            <Group title="Accessories">
              <div className="grid grid-cols-2 gap-2">
                <Field label="Glasses">
                  <Select value={a.glasses} onChange={(glasses) => set({ glasses })} options={[...avatarOptions.glasses]} />
                </Field>
                <Field label="Headwear">
                  <Select value={a.headwear} onChange={(headwear) => set({ headwear })} options={[...avatarOptions.headwear]} />
                </Field>
              </div>
              <ColorField label="Accessory color" value={a.accessoryColor} swatches={palettes.accessory} onChange={(accessoryColor) => set({ accessoryColor })} />
            </Group>

            <Group title="Clothing">
              <Select value={a.outfit} onChange={(outfit) => set({ outfit })} options={[...avatarOptions.outfit]} />
              <ColorField value={a.outfitColor} swatches={palettes.cloth} onChange={(outfitColor) => set({ outfitColor })} />
              <Field label="Scarf">
                <Select value={a.scarf} onChange={(scarf) => set({ scarf })} options={[...avatarOptions.scarf]} />
              </Field>
              {a.scarf !== "none" && <ColorField value={a.scarfColor} swatches={palettes.scarf} onChange={(scarfColor) => set({ scarfColor })} />}
            </Group>

            <BackdropField a={a} set={set} />
          </div>
          <div className="flex justify-end gap-2 border-t border-line px-4 py-3">
            <Button variant="ghost" onClick={onCancel}>
              Cancel
            </Button>
            <Button variant="primary" onClick={save} disabled={saving}>
              {saving ? "Saving…" : "Save avatar"}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}

function BackdropField({ a, set }: { a: Avatar; set: (patch: Partial<Avatar>) => void }) {
  // "Image" stays open while choosing a first picture; a set picture always shows that tab.
  const [wantImage, setWantImage] = useState(false);
  const tab = a.backdropImage || wantImage ? "image" : "color";
  return (
    <Group title="Backdrop">
      <Segmented
        size="sm"
        value={tab}
        onChange={(t) => {
          setWantImage(t === "image");
          if (t === "color") set({ backdropImage: null });
        }}
        options={[
          { value: "color", label: "Color" },
          { value: "image", label: "Image" },
        ]}
      />
      {tab === "color" ? (
        <ColorField value={a.backdrop} swatches={palettes.backdrop} onChange={(backdrop) => set({ backdrop })} />
      ) : (
        <>
          <BackgroundImagePicker
            label="Backdrop picture"
            value={a.backdropImage}
            onChange={(backdropImage) => set({ backdropImage })}
            onRemoved={(id) => a.backdropImage === id && set({ backdropImage: null })}
          />
          {a.backdropImage && (
            <div className="grid grid-cols-2 gap-3">
              <Field label="Blur" hint={`${Math.round((a.backdropBlur ?? 0) * 100)}%`}>
                <Slider value={a.backdropBlur ?? 0} min={0} max={1} onChange={(backdropBlur) => set({ backdropBlur })} />
              </Field>
              <Field label="Dim" hint={`${Math.round((a.backdropDim ?? 0) * 100)}%`}>
                <Slider value={a.backdropDim ?? 0} min={0} max={1} onChange={(backdropDim) => set({ backdropDim })} />
              </Field>
            </div>
          )}
          <p className="text-[11.5px] leading-snug text-faint">
            {a.backdropImage ? "Shows behind the whole character, cropped to fit. Blur or dim it to make the character stand out." : "Add or pick a picture or GIF. The color shows until you do."}
          </p>
        </>
      )}
    </Group>
  );
}

function FaceShapeGroup({ shape, onChange }: { shape: FaceShape; onChange: (s: FaceShape) => void }) {
  const changed = faceShapeSliders.some((s) => Math.abs(shape[s.key]) > 0.005);
  return (
    <Group
      title="Face shape"
      action={
        changed ? (
          <button type="button" className="text-[11.5px] text-dim hover:text-fg" onClick={() => onChange(defaultFaceShape)}>
            Reset
          </button>
        ) : undefined
      }
    >
      {faceShapeSliders.map((s) => {
        const v = shape[s.key];
        const hint = Math.abs(v) < 0.05 ? "Average" : `${v < 0 ? s.low : s.high} ${Math.round(Math.abs(v) * 100)}%`;
        return (
          <Field key={s.key} label={s.label} hint={hint}>
            <Slider value={v} min={-1} max={1} onChange={(x) => onChange({ ...shape, [s.key]: Math.abs(x) < 0.04 ? 0 : x })} />
          </Field>
        );
      })}
    </Group>
  );
}

function Group({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <div className="space-y-2 border-t border-line pt-3">
      <div className="flex items-center justify-between">
        <h4 className="text-[12px] font-semibold text-fg">{title}</h4>
        {action}
      </div>
      {children}
    </div>
  );
}

function ColorField({ label, value, swatches, onChange }: { label?: string; value: string; swatches: readonly string[]; onChange: (v: string) => void }) {
  const body = (
    <div className="flex flex-wrap items-center gap-1.5">
      {swatches.map((c) => (
        <button
          key={c}
          type="button"
          title={c}
          aria-label={c}
          aria-pressed={c.toLowerCase() === value.toLowerCase()}
          onClick={() => onChange(c)}
          className={cx("h-6 w-6 rounded-full border-2 transition-transform hover:scale-110", c.toLowerCase() === value.toLowerCase() ? "border-accent" : "border-line-strong")}
          style={{ background: c }}
        />
      ))}
      <label className="relative h-6 w-6 cursor-pointer overflow-hidden rounded-full border-2 border-dashed border-line-strong" title="Custom color">
        <input type="color" value={value} onChange={(e) => onChange(e.target.value)} className="absolute inset-0 h-full w-full cursor-pointer opacity-0" />
        <span className="block h-full w-full" style={{ background: `conic-gradient(red, yellow, lime, aqua, blue, magenta, red)` }} />
      </label>
    </div>
  );
  return label ? (
    <div>
      <div className="mb-1.5 text-dim">{label}</div>
      {body}
    </div>
  ) : (
    body
  );
}
