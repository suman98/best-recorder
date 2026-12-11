import { useEffect, useState, type ReactNode } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import { Box, Cat, Crosshair, Download, Hand, HandMetal, Loader2, Palette, Pencil, Plus, Power, ScanFace, ShieldCheck, Sparkles, Trash2, Upload, UserRound, Wand } from "lucide-react";
import { useStudio } from "../../../store/studio";
import { api, errorText } from "../../../lib/api";
import {
  applicableEffects,
  cachedPortrait,
  cloneAvatar,
  defaultFaceEffects,
  faceActive,
  faceModes,
  gestureLabel,
  handsStateLabel,
  handStyles,
  isAvatarMode,
  moodLabel,
  needsTracking,
  trackLabel,
  type EffectKey,
} from "../../../lib/face";
import type { Avatar, FaceMode, FaceSettings, FaceStatus, HandReadout, HandSettings, HandsStatus, TrackingEngine } from "../../../lib/types";
import { Banner, Button, Field, Section, Segmented, Select, Slider, Switch } from "../../ui";
import { cx } from "../../../lib/format";
import { AvatarEditor } from "./AvatarEditor";
import { BackgroundImagePicker } from "./BackgroundImagePicker";
import { CameraBackgroundField } from "./LayoutPanel";
import { useSidebarTab } from "../sidebarTab";

const modeIcon: Record<FaceMode, ReactNode> = {
  original: <UserRound size={16} />,
  avatar3d: <Box size={16} />,
  anime: <Sparkles size={16} />,
  cartoon: <Palette size={16} />,
  character: <Cat size={16} />,
  custom: <Wand size={16} />,
};

/** Polls the pipeline's live status while face processing runs. */
function useFaceStatus(enabled: boolean): FaceStatus | null {
  const [status, setStatus] = useState<FaceStatus | null>(null);
  useEffect(() => {
    if (!enabled) {
      setStatus(null);
      return;
    }
    let alive = true;
    const tick = () =>
      api
        .faceStatus()
        .then((s) => alive && setStatus(s))
        .catch(() => {});
    tick();
    const id = window.setInterval(tick, 250);
    return () => {
      alive = false;
      window.clearInterval(id);
    };
  }, [enabled]);
  return status;
}

export function FacePanel() {
  const face = useStudio((s) => s.face);
  const setFace = useStudio((s) => s.setFace);
  const env = useStudio((s) => s.env);
  const hasCamera = useStudio((s) => !!s.config.cameraId && !!s.status?.camera.active);
  const cameraChosen = useStudio((s) => !!s.config.cameraId);
  const avatars = useStudio((s) => s.avatars);
  const refreshAvatars = useStudio((s) => s.refreshAvatars);
  const toast = useStudio((s) => s.toast);
  const setTab = useSidebarTab((s) => s.setTab);
  const [editing, setEditing] = useState<{ avatar: Avatar; notes?: string[] } | null>(null);
  const active = faceActive(face);
  const status = useFaceStatus(active && hasCamera);
  const avatarMode = isAvatarMode(face.mode);

  useEffect(() => {
    if (!avatars) refreshAvatars();
  }, [avatars, refreshAvatars]);

  const turnOff = () => setFace((f) => ({ ...f, mode: "original", effects: defaultFaceEffects }));

  const saveEdited = async (a: Avatar) => {
    try {
      const saved = await api.saveAvatar(a);
      await refreshAvatars();
      setFace((f) => ({ ...f, mode: "custom", avatars: { ...f.avatars, custom: saved.id } }));
      setEditing(null);
      toast("success", `Saved “${saved.name}”.`);
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  return (
    <>
      <Section
        title="Face"
        action={
          active ? (
            <div className="flex items-center gap-1.5">
              {status && <TrackingPill status={status} />}
              <Button variant="ghost" className="h-6 px-2 text-[11.5px]" onClick={turnOff} title="Show your real camera with no face effects">
                <Power size={12} /> Off
              </Button>
            </div>
          ) : undefined
        }
      >
        {!cameraChosen && (
          <Banner
            kind="info"
            action={
              <Button className="h-7 shrink-0 px-2.5 text-[12px]" onClick={() => setTab("sources")}>
                Choose camera
              </Button>
            }
          >
            Avatars and face effects need a camera.
          </Banner>
        )}
        <div className="grid grid-cols-3 gap-1.5" role="radiogroup" aria-label="Face mode">
          {faceModes.map((m) => (
            <button
              key={m.value}
              role="radio"
              aria-checked={face.mode === m.value}
              title={m.description}
              onClick={() => setFace({ mode: m.value })}
              className={cx(
                "flex flex-col items-center gap-1 rounded-lg border px-1 pb-1.5 pt-2 text-[12px] transition-colors",
                face.mode === m.value ? "border-accent bg-accent/10 font-medium text-fg" : "border-line bg-raised text-dim hover:border-line-strong hover:text-fg",
              )}
            >
              {modeIcon[m.value]}
              {m.label}
            </button>
          ))}
        </div>

        {avatarMode && <AvatarPicker face={face} onEdit={(avatar, notes) => setEditing({ avatar, notes })} />}

        {avatarMode && (
          <Field label="Placement">
            <Segmented
              size="sm"
              value={face.placement}
              onChange={(placement) => setFace({ placement })}
              options={[
                { value: "character", label: "Whole character", title: "Head and shoulders on a backdrop of their own" },
                { value: "face", label: "Over my face", title: "Only the head, drawn over yours in the live camera" },
              ]}
            />
          </Field>
        )}

        {avatarMode && face.placement === "character" ? <CharacterBackdropField face={face} setFace={setFace} /> : <CameraBackgroundControl />}

        {face.mode === "cartoon" && (
          <Field label="Cartoon strength" hint={`${Math.round(face.cartoonStrength * 100)}%`}>
            <Slider value={face.cartoonStrength} min={0.1} max={1} onChange={(cartoonStrength) => setFace({ cartoonStrength })} />
          </Field>
        )}

        {status?.tracking === "unavailable" && (
          <Banner kind="warn">
            <b>Face tracking is unavailable.</b> {status.error}
            {avatarMode && !face.privacyShield && " Your real camera shows until tracking works."}
          </Banner>
        )}
        {status?.showing === "fallback" && status.tracking !== "unavailable" && face.placement === "face" && (
          <p className="text-[11.5px] leading-snug text-faint">No face in view, so your camera shows as is. Face the camera to bring the avatar back.</p>
        )}

        {avatarMode && (
          <Switch
            icon={<ShieldCheck size={14} />}
            label="Privacy shield"
            description="Never show your real camera while an avatar is on, even if tracking is lost."
            checked={face.privacyShield}
            onChange={(privacyShield) => setFace({ privacyShield })}
          />
        )}
      </Section>

      {avatarMode && <HandsSection face={face} setFace={setFace} status={status?.hands ?? null} modelsInstalled={env?.faceTracking.hands ?? true} previewing={!!status} />}

      <EffectsSection face={face} setFace={setFace} />

      {needsTracking(face) && (
        <Section
          title="Tracking"
          action={
            <Button variant="ghost" className="h-6 px-2 text-[11.5px]" disabled={status?.tracking !== "tracking"} onClick={() => api.calibrateFace().then(() => toast("info", "Neutral face and head position saved."))} title="Look straight at the camera with a relaxed face, then click">
              <Crosshair size={12} /> Calibrate
            </Button>
          }
        >
          <TrackingReadout status={status} />
          <Field label="Smoothing" hint={face.smoothing < 0.3 ? "Responsive" : face.smoothing > 0.7 ? "Steady" : "Balanced"}>
            <Slider value={face.smoothing} min={0} max={1} onChange={(smoothing) => setFace({ smoothing })} />
          </Field>
          {(avatarMode || face.effects.animatedExpressions) && (
            <Field label="Expressiveness" hint={`${Math.round(face.expressiveness * 100)}%`}>
              <Slider value={face.expressiveness} min={0.3} max={2} onChange={(expressiveness) => setFace({ expressiveness })} />
            </Field>
          )}
          <Field label="Tracking engine">
            <Select<TrackingEngine>
              value={face.engine}
              onChange={(engine) => setFace({ engine })}
              options={[
                { value: "auto", label: "Automatic" },
                ...(env?.faceTracking.mediaPipe ? [{ value: "mediaPipe" as const, label: "MediaPipe Face Mesh (468 points)" }] : []),
                ...(env?.faceTracking.vision ? [{ value: "vision" as const, label: "Apple Vision" }] : []),
              ]}
            />
          </Field>
        </Section>
      )}

      {editing && <AvatarEditor initial={editing.avatar} notes={editing.notes} onCancel={() => setEditing(null)} onSave={saveEdited} />}
    </>
  );
}

/** The camera background (same setting as in the Layout tab), for when your camera shows. */
function CameraBackgroundControl() {
  const cam = useStudio((s) => s.layouts[s.config.mode].camera);
  const setLayout = useStudio((s) => s.setLayout);
  const supported = useStudio((s) => !!s.env?.cameraEffectsSupported);
  return <CameraBackgroundField cam={cam} supported={supported} setCam={(patch) => setLayout((l) => ({ ...l, camera: { ...l.camera, ...patch } }), false)} />;
}

type SetFace = (patch: Partial<FaceSettings> | ((f: FaceSettings) => FaceSettings)) => void;

/** The picture behind a whole character (any avatar); off = the avatar's own backdrop. */
function CharacterBackdropField({ face, setFace }: { face: FaceSettings; setFace: SetFace }) {
  // "Image" stays open while choosing a first picture; a set picture always shows that tab.
  const [wantImage, setWantImage] = useState(false);
  const b = face.backdrop;
  const tab = b.image || wantImage ? "image" : "avatar";
  const set = (patch: Partial<FaceSettings["backdrop"]>) => setFace((f) => ({ ...f, backdrop: { ...f.backdrop, ...patch } }));
  return (
    <Field label="Background">
      <div className="space-y-2.5">
        <Segmented
          size="sm"
          value={tab}
          onChange={(t) => {
            setWantImage(t === "image");
            if (t === "avatar") set({ image: null });
          }}
          options={[
            { value: "avatar", label: "Avatar's own", title: "The backdrop color or picture set in the avatar" },
            { value: "image", label: "Image", title: "Put a picture behind the character" },
          ]}
        />
        {tab === "image" && (
          <>
            <BackgroundImagePicker
              label="Character background picture"
              value={b.image}
              onChange={(image) => set({ image })}
              onRemoved={(id) => b.image === id && set({ image: null })}
            />
            {b.image ? (
              <div className="grid grid-cols-2 gap-3">
                <Field label="Blur" hint={`${Math.round(b.blur * 100)}%`}>
                  <Slider value={b.blur} min={0} max={1} onChange={(blur) => set({ blur })} />
                </Field>
                <Field label="Dim" hint={`${Math.round(b.dim * 100)}%`}>
                  <Slider value={b.dim} min={0} max={1} onChange={(dim) => set({ dim })} />
                </Field>
              </div>
            ) : (
              <p className="text-[11.5px] leading-snug text-faint">Add or pick a picture or GIF. The avatar's own backdrop shows until you do.</p>
            )}
          </>
        )}
      </div>
    </Field>
  );
}

function TrackingPill({ status }: { status: FaceStatus }) {
  const ok = status.tracking === "tracking";
  const warn = status.tracking === "unavailable" || status.tracking === "lost" || status.showing === "fallback";
  if (status.tracking === "off") return null;
  return (
    <span className={cx("inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-medium", ok ? "bg-ok/15 text-ok" : warn ? "bg-pause/15 text-warn-fg" : "bg-raised text-dim")}>
      <span className={cx("h-1.5 w-1.5 rounded-full", ok ? "bg-ok" : warn ? "bg-pause" : "bg-faint")} />
      {trackLabel[status.tracking]}
    </span>
  );
}

function Meter({ label, value, signed = false }: { label: string; value: number; signed?: boolean }) {
  const v = Math.max(signed ? -1 : 0, Math.min(1, value));
  return (
    <div className="flex items-center gap-2 text-[11.5px]">
      <span className="w-[68px] shrink-0 text-faint">{label}</span>
      <div className="relative h-1.5 flex-1 overflow-hidden rounded-full bg-line">
        {signed ? (
          <div className="absolute top-0 h-full rounded-full bg-accent" style={{ left: `${50 + Math.min(0, v) * 50}%`, width: `${Math.abs(v) * 50}%` }} />
        ) : (
          <div className="h-full rounded-full bg-accent" style={{ width: `${v * 100}%` }} />
        )}
      </div>
    </div>
  );
}

function TrackingReadout({ status }: { status: FaceStatus | null }) {
  if (!status) return <p className="text-[11.5px] text-faint">Starts when the camera preview is running.</p>;
  const e = status.expression;
  return (
    <div className="space-y-2 rounded-lg border border-line bg-bg px-3 py-2.5">
      <div className="tnum flex items-center justify-between text-[11.5px] text-dim">
        <span className="flex items-center gap-1.5">
          <ScanFace size={13} />
          {status.engine ?? "—"}
        </span>
        <span>
          {status.fps.toFixed(0)} fps · {(status.trackMs + status.renderMs).toFixed(0)} ms
        </span>
      </div>
      {e ? (
        <>
          <div className="tnum flex justify-between text-[11.5px] text-faint">
            <span>Turn {status.yaw.toFixed(0)}°</span>
            <span>Tilt {status.pitch.toFixed(0)}°</span>
            <span>Roll {status.roll.toFixed(0)}°</span>
          </div>
          <Meter label="Mouth" value={e.mouthOpen} />
          <Meter label="Smile" value={e.smile} signed />
          <Meter label="Eyes open" value={1 - (e.blinkA + e.blinkB) / 2} />
          <Meter label="Brows" value={(e.browA + e.browB) / 2} signed />
          <div className="flex justify-between text-[11.5px]">
            <span className="text-faint">Expression</span>
            <span className="font-medium text-fg">{moodLabel[e.mood]}</span>
          </div>
        </>
      ) : (
        <p className="text-[11.5px] text-faint">{status.tracking === "loading" ? "Loading face models…" : "Look at the camera."}</p>
      )}
      {!status.calibrated && e && <p className="text-[11.5px] leading-snug text-faint">Tip: Calibrate once with a relaxed face for the most natural movement.</p>}
    </div>
  );
}

type HandsChoice = "both" | "left" | "right";

/** Hand tracking: the avatar's arms, hands and fingers follow yours. */
function HandsSection({ face, setFace, status, modelsInstalled, previewing }: { face: FaceSettings; setFace: SetFace; status: HandsStatus | null; modelsInstalled: boolean; previewing: boolean }) {
  const h = face.hands;
  const set = (patch: Partial<HandSettings>) => setFace((f) => ({ ...f, hands: { ...f.hands, ...patch } }));
  const which: HandsChoice = h.left && h.right ? "both" : h.left ? "left" : "right";
  const ok = status?.state === "tracking";
  const warn = status?.state === "unavailable";
  return (
    <Section
      title="Hands"
      action={
        h.enabled && status && status.state !== "off" ? (
          <span className={cx("inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-medium", ok ? "bg-ok/15 text-ok" : warn ? "bg-pause/15 text-warn-fg" : "bg-raised text-dim")}>
            <span className={cx("h-1.5 w-1.5 rounded-full", ok ? "bg-ok" : warn ? "bg-pause" : "bg-faint")} />
            {handsStateLabel[status.state]}
          </span>
        ) : undefined
      }
    >
      <Switch
        icon={<Hand size={14} />}
        label="Track my hands"
        description="The avatar's arms, hands and fingers copy yours. When your hands are out of view its arms rest naturally."
        checked={h.enabled}
        onChange={(enabled) => set({ enabled })}
      />
      {h.enabled && !modelsInstalled && (
        <Banner kind="warn">
          <b>Hand tracking models are not installed.</b> Run <code>pnpm face:models</code> and restart the app. The avatar's arms rest until then.
        </Banner>
      )}
      {h.enabled && warn && modelsInstalled && (
        <Banner kind="warn">
          <b>Hand tracking is unavailable.</b> {status?.error} The avatar keeps going with resting arms.
        </Banner>
      )}
      {h.enabled && (
        <>
          <Field label="Follow">
            <Segmented<HandsChoice>
              size="sm"
              value={which}
              onChange={(v) => set({ left: v !== "right", right: v !== "left" })}
              options={[
                { value: "both", label: "Both hands" },
                { value: "left", label: "Left only", title: "Only your own left hand moves the avatar" },
                { value: "right", label: "Right only", title: "Only your own right hand moves the avatar" },
              ]}
            />
          </Field>
          <Field label="Style">
            <Segmented size="sm" value={h.style} onChange={(style) => set({ style })} options={handStyles.map((s) => ({ value: s.value, label: s.label, title: s.description }))} />
          </Field>
          <Switch
            icon={<HandMetal size={14} />}
            label="Gestures"
            description="Recognize thumbs up, peace, OK, pointing, waving and more, and shape the avatar's fingers crisply to match."
            checked={h.gestures}
            onChange={(gestures) => set({ gestures })}
          />
          <Field label="Movement" hint={`${Math.round(h.intensity * 100)}%`}>
            <Slider value={h.intensity} min={0.5} max={1.5} step={0.05} onChange={(intensity) => set({ intensity })} />
          </Field>
          <Field label="Smoothing" hint={h.smoothing < 0.3 ? "Responsive" : h.smoothing > 0.7 ? "Steady" : "Balanced"}>
            <Slider value={h.smoothing} min={0} max={1} onChange={(smoothing) => set({ smoothing })} />
          </Field>
          <Field label="Sensitivity" hint={h.sensitivity < 0.3 ? "Clear hands only" : h.sensitivity > 0.7 ? "Finds faint hands" : "Balanced"}>
            <Slider value={h.sensitivity} min={0} max={1} onChange={(sensitivity) => set({ sensitivity })} />
          </Field>
          <HandsReadout status={status} previewing={previewing} which={which} />
        </>
      )}
    </Section>
  );
}

function HandsReadout({ status, previewing, which }: { status: HandsStatus | null; previewing: boolean; which: HandsChoice }) {
  if (!previewing || !status) return <p className="text-[11.5px] text-faint">Starts when the camera preview is running.</p>;
  if (status.state === "loading") return <p className="text-[11.5px] text-faint">Loading hand models…</p>;
  if (status.state === "unavailable" || status.state === "off") return null;
  const row = (label: string, r: HandReadout | null, shown: boolean) =>
    shown && (
      <div className="flex justify-between text-[11.5px]">
        <span className="text-faint">{label}</span>
        <span className={cx("tnum", r ? "font-medium text-fg" : "text-faint")}>
          {r ? `${r.gesture ? gestureLabel[r.gesture] : "Moving"} · ${r.fingers} ${r.fingers === 1 ? "finger" : "fingers"}` : "Not in view"}
        </span>
      </div>
    );
  return (
    <div className="space-y-1.5 rounded-lg border border-line bg-bg px-3 py-2.5">
      <div className="tnum flex items-center justify-between text-[11.5px] text-dim">
        <span className="flex items-center gap-1.5">
          <Hand size={13} />
          {status.engine ?? "—"}
        </span>
        <span>
          {status.fps.toFixed(0)} fps · {status.trackMs.toFixed(0)} ms
        </span>
      </div>
      {row("Left hand", status.left, which !== "right")}
      {row("Right hand", status.right, which !== "left")}
      {status.state === "searching" && <p className="text-[11.5px] leading-snug text-faint">Raise your hands into the camera's view.</p>}
    </div>
  );
}

const effectRows: { key: EffectKey; label: string; description: string }[] = [
  { key: "animeEyes", label: "Anime eyes", description: "Bigger, brighter eyes" },
  { key: "smoothSkin", label: "Smooth skin", description: "Softens skin, keeps eyes and mouth sharp" },
  { key: "cartoonShading", label: "Cartoon shading", description: "Flat, painted color bands" },
  { key: "enhance", label: "Enhance", description: "Balanced exposure and livelier color" },
  { key: "lighting", label: "Face lighting", description: "A soft key light that follows your face" },
];

function EffectsSection({ face, setFace }: { face: FaceSettings; setFace: (patch: Partial<FaceSettings> | ((f: FaceSettings) => FaceSettings)) => void }) {
  const can = applicableEffects(face);
  const e = face.effects;
  const set = (patch: Partial<FaceSettings["effects"]>) => setFace((f) => ({ ...f, effects: { ...f.effects, ...patch } }));
  const anyOn = JSON.stringify(e) !== JSON.stringify(defaultFaceEffects);
  return (
    <Section
      title="Face effects"
      action={
        anyOn ? (
          <Button variant="ghost" className="h-6 px-2 text-[11.5px]" onClick={() => set(defaultFaceEffects)}>
            Reset
          </Button>
        ) : undefined
      }
    >
      {isAvatarMode(face.mode) && face.placement === "character" && <p className="text-[11.5px] leading-snug text-faint">The character replaces your camera, so only outlines and animated expressions apply.</p>}
      {effectRows
        .filter((r) => can.has(r.key))
        .map((r) => {
          const v = e[r.key] as number;
          return (
            <Field key={r.key} label={r.label} hint={v > 0.01 ? `${Math.round(v * 100)}%` : "Off"}>
              <Slider value={v} min={0} max={1} onChange={(x) => set({ [r.key]: x < 0.02 ? 0 : x })} />
            </Field>
          );
        })}
      <div className="space-y-0.5">
        <Switch label="Stylized outlines" description="Ink lines around shapes" checked={e.outlines} onChange={(outlines) => set({ outlines })} />
        <Switch
          label="Animated expressions"
          description="Sparkles when you smile, a “!” when surprised, Z’s when sleepy"
          checked={e.animatedExpressions}
          onChange={(animatedExpressions) => set({ animatedExpressions })}
        />
      </div>
    </Section>
  );
}

export function AvatarPortrait({ avatar, size, yaw = 0.25, className }: { avatar: Avatar; size: number; yaw?: number; className?: string }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    cachedPortrait(avatar, size, yaw, api.renderAvatar)
      .then((u) => alive && setSrc(u))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [avatar, size, yaw]);
  return src ? <img src={src} alt={avatar.name} draggable={false} className={className} /> : <div className={cx("animate-pulse bg-raised", className)} />;
}

function AvatarPicker({ face, onEdit }: { face: FaceSettings; onEdit: (a: Avatar, notes?: string[]) => void }) {
  const avatars = useStudio((s) => s.avatars);
  const hasCamera = useStudio((s) => !!s.config.cameraId && !!s.status?.camera.active);
  const [scanning, setScanning] = useState(false);
  const setFace = useStudio((s) => s.setFace);
  const refreshAvatars = useStudio((s) => s.refreshAvatars);
  const toast = useStudio((s) => s.toast);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const mode = face.mode;
  const custom = mode === "custom";
  const list: Avatar[] = !avatars ? [] : custom ? avatars.custom : avatars.presets.filter((a) => a.category === mode);
  const selectedId = mode === "avatar3d" ? face.avatars.avatar3d : mode === "anime" ? face.avatars.anime : mode === "character" ? face.avatars.character : face.avatars.custom;
  const selected = list.find((a) => a.id === selectedId) ?? null;

  useEffect(() => setConfirmDelete(false), [selectedId]);

  const select = (id: string) =>
    setFace((f) => ({
      ...f,
      avatars: {
        ...f.avatars,
        ...(mode === "avatar3d" ? { avatar3d: id } : mode === "anime" ? { anime: id } : mode === "character" ? { character: id } : { custom: id }),
      },
    }));

  const importFile = async () => {
    const path = await open({ multiple: false, directory: false, filters: [{ name: "MyEasyRecorder avatar", extensions: ["json"] }] });
    if (typeof path !== "string") return;
    try {
      const a = await api.importAvatar(path);
      await refreshAvatars();
      setFace((f) => ({ ...f, mode: "custom", avatars: { ...f.avatars, custom: a.id } }));
      toast("success", `Imported “${a.name}”.`);
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  const exportFile = async (a: Avatar) => {
    const path = await save({ defaultPath: `${a.name}.myeasyrecorder-avatar.json`, filters: [{ name: "MyEasyRecorder avatar", extensions: ["json"] }] });
    if (!path) return;
    try {
      await api.exportAvatar(a, path);
      toast("success", "Avatar exported.");
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  const remove = async (a: Avatar) => {
    try {
      await api.deleteAvatar(a.id);
      const lib = await refreshAvatars();
      const next = lib?.custom[0]?.id ?? null;
      setFace((f) => ({ ...f, avatars: { ...f.avatars, custom: next } }));
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  const blank = avatars?.presets.find((a) => a.id === "preset:nova");

  const scanFace = async () => {
    setScanning(true);
    try {
      const scan = await api.avatarFromFace();
      onEdit(scan.avatar, scan.notes);
    } catch (e) {
      toast("error", errorText(e));
    } finally {
      setScanning(false);
    }
  };
  const scanTitle = hasCamera ? "Make a 3D avatar that looks like you from your camera (takes a few seconds)" : "Turn on your camera first";

  return (
    <div className="space-y-2">
      <div className="grid grid-cols-4 gap-1.5">
        {list.map((a) => (
          <button
            key={a.id}
            title={a.name}
            aria-pressed={a.id === selectedId}
            onClick={() => select(a.id)}
            className={cx("group relative overflow-hidden rounded-lg border-2 transition-colors", a.id === selectedId ? "border-accent" : "border-transparent hover:border-line-strong")}
          >
            <AvatarPortrait avatar={a} size={128} className="aspect-square w-full" />
            <span className="absolute inset-x-0 bottom-0 truncate bg-black/55 px-1 py-0.5 text-[10.5px] text-white">{a.name}</span>
          </button>
        ))}
        {custom && blank && (
          <button
            title="Create a new avatar"
            onClick={() => onEdit(cloneAvatar(blank, "My avatar"))}
            className="flex aspect-square flex-col items-center justify-center gap-1 rounded-lg border border-dashed border-line-strong text-[11px] text-dim hover:bg-hover hover:text-fg"
          >
            <Plus size={16} />
            New
          </button>
        )}
        {custom && (
          <button
            title={scanTitle}
            disabled={!hasCamera || scanning}
            onClick={scanFace}
            className="flex aspect-square flex-col items-center justify-center gap-1 rounded-lg border border-dashed border-accent/60 text-center text-[11px] leading-tight text-dim hover:bg-hover hover:text-fg disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent"
          >
            {scanning ? <Loader2 size={16} className="animate-spin" /> : <ScanFace size={16} />}
            {scanning ? "Scanning…" : "From my face"}
          </button>
        )}
      </div>
      {scanning && <p className="text-[11.5px] leading-snug text-dim">Look straight at the camera with a relaxed face and your mouth closed.</p>}
      {custom && list.length === 0 && !scanning && <p className="text-[11.5px] leading-snug text-faint">Make an avatar from your face, create one from scratch, customize a ready-made one, or import an avatar file.</p>}
      {!custom && list.length > 0 && !selected && <p className="text-[11.5px] text-faint">Pick an avatar.</p>}
      <div className="flex flex-wrap gap-1.5">
        {selected && !custom && (
          <Button className="h-7 px-2.5 text-[12px]" onClick={() => onEdit(cloneAvatar(selected, `My ${selected.name}`))} title="Make your own version of this avatar">
            <Pencil size={12} /> Customize
          </Button>
        )}
        {mode === "avatar3d" && (
          <Button className="h-7 px-2.5 text-[12px]" onClick={scanFace} disabled={!hasCamera || scanning} title={scanTitle}>
            {scanning ? <Loader2 size={12} className="animate-spin" /> : <ScanFace size={12} />} {scanning ? "Scanning…" : "From my face"}
          </Button>
        )}
        {selected && custom && (
          <>
            <Button className="h-7 px-2.5 text-[12px]" onClick={() => onEdit(selected)}>
              <Pencil size={12} /> Edit
            </Button>
            <Button className="h-7 px-2.5 text-[12px]" onClick={() => exportFile(selected)} title="Save this avatar to a file">
              <Download size={12} /> Export
            </Button>
            {confirmDelete ? (
              <Button variant="danger" className="h-7 px-2.5 text-[12px]" onClick={() => remove(selected)}>
                <Trash2 size={12} /> Delete “{selected.name}”?
              </Button>
            ) : (
              <Button variant="ghost" className="h-7 px-2.5 text-[12px]" onClick={() => setConfirmDelete(true)}>
                <Trash2 size={12} /> Delete
              </Button>
            )}
          </>
        )}
        {custom && (
          <Button variant="ghost" className="h-7 px-2.5 text-[12px]" onClick={importFile} title="Add an avatar file exported from MyEasyRecorder">
            <Upload size={12} /> Import
          </Button>
        )}
      </div>
    </div>
  );
}
