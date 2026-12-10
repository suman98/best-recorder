import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { api, errorText } from "../../lib/api";
import { applySocialPlacement, socialPlacementOf, type SocialPlacement } from "../../lib/presets";
import type { Layout, Segment, SessionManifest } from "../../lib/types";
import { formatShort } from "../../lib/format";
import { Button, Field, Section, Segmented, Slider } from "../ui";
import { LayoutControls, type SetLayout } from "../studio/panels/LayoutPanel";
import { segmentAspect, segmentMode } from "../../lib/session";
import { CustomArranger } from "../studio/CustomArranger";

/**
 * Re-render one checkpoint with a new layout from its source tracks. The preview is a real
 * frame rendered by the same compositor that produces the final video.
 */
export function RelayoutDialog({
  session,
  segment,
  effectsSupported,
  onClose,
  onError,
}: {
  session: SessionManifest;
  segment: Segment;
  effectsSupported: boolean;
  onClose: () => void;
  onError: (msg: string) => void;
}) {
  const initial = segment.layoutEvents[segment.layoutEvents.length - 1]?.layout;
  const [layout, setLayoutState] = useState<Layout | null>(initial ?? null);
  const [t, setT] = useState(Math.min(segment.duration / 2, Math.max(0, segment.trimStart + 0.5)));
  const [preview, setPreview] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [applying, setApplying] = useState(false);
  const stageRef = useRef<HTMLDivElement>(null);
  const [stage, setStage] = useState({ w: 0, h: 0 });

  // The preview's size on screen, for arranging a custom layout over it.
  useLayoutEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setStage({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, [layout !== null]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  useEffect(() => {
    if (!layout) return;
    let cancelled = false;
    setLoading(true);
    const timer = window.setTimeout(() => {
      api
        .relayoutPreview(session.id, segment.id, layout, t)
        .then((url) => !cancelled && setPreview(url))
        .catch((e) => !cancelled && onError(errorText(e)))
        .finally(() => !cancelled && setLoading(false));
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [layout, t, session.id, segment.id, onError]);

  if (!layout) return null;

  const setLayout: SetLayout = (patch) => setLayoutState((prev) => (prev ? (typeof patch === "function" ? patch(prev) : { ...prev, ...patch }) : prev));

  const apply = async () => {
    setApplying(true);
    try {
      await api.relayoutSegment(session.id, segment.id, layout);
      onClose();
    } catch (e) {
      onError(errorText(e));
      setApplying(false);
    }
  };

  const aspect = segmentAspect(session, segment);
  const mode = segmentMode(session, segment);

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/70 p-8 backdrop-blur-sm" onClick={onClose}>
      <div
        className="flex h-[min(760px,100%)] w-[min(1180px,100%)] overflow-hidden rounded-lg border border-line-strong bg-panel shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="flex h-10 shrink-0 items-center justify-between border-b border-line px-4 text-[12px]">
            <span className="font-semibold">Change layout · checkpoint #{segment.number}</span>
            <button onClick={onClose} className="text-faint hover:text-fg" aria-label="Close">
              <X size={14} />
            </button>
          </div>
          <div className="relative flex min-h-0 flex-1 items-center justify-center bg-bg p-6">
            <div ref={stageRef} className="relative max-h-full max-w-full overflow-hidden rounded-md bg-black shadow-xl" style={{ aspectRatio: `${aspect}`, height: aspect < 1 ? "100%" : undefined, width: aspect >= 1 ? "100%" : undefined }}>
              {preview && <img src={preview} className="h-full w-full object-contain" draggable={false} />}
              {layout.kind === "custom" && stage.w > 0 && (
                <CustomArranger layout={layout} setLayout={setLayout} boxW={stage.w} boxH={stage.h} showScreen={layout.screenVisible} showCamera={layout.cameraVisible} />
              )}
              {loading && <div className="pointer-events-none absolute right-2 top-2 rounded bg-black/60 px-1.5 py-0.5 text-[10px] text-white/80">Rendering…</div>}
            </div>
          </div>
          <div className="shrink-0 border-t border-line px-4 py-3">
            <Field label="Preview frame" hint={`${formatShort(t)} / ${formatShort(segment.duration)}`}>
              <Slider value={t} min={0} max={Math.max(0.01, segment.duration - 0.05)} step={0.05} onChange={setT} />
            </Field>
          </div>
        </div>
        <aside className="flex w-[300px] shrink-0 flex-col border-l border-line">
          <div className="min-h-0 flex-1 space-y-0 overflow-y-auto">
            {mode === "social" && <SocialPlacementPicker layout={layout} setLayout={setLayout} aspect={aspect} />}
            <LayoutControls mode={mode} layout={layout} setLayout={setLayout} effectsSupported={effectsSupported} aspect={aspect} />
          </div>
          <div className="space-y-2 border-t border-line p-3">
            <p className="text-[11px] leading-snug text-faint">
              Re-renders this checkpoint from its recorded screen and camera. Audio, trims and order are kept. You can restore the original recording afterwards.
            </p>
            <div className="flex gap-2">
              <Button variant="ghost" onClick={onClose} className="flex-1">
                Cancel
              </Button>
              <Button variant="primary" onClick={apply} disabled={applying} className="flex-1">
                {applying ? "Starting…" : "Apply layout"}
              </Button>
            </div>
          </div>
        </aside>
      </div>
    </div>
  );
}

function SocialPlacementPicker({ layout, setLayout, aspect }: { layout: Layout; setLayout: SetLayout; aspect: number }) {
  return (
    <Section title="Camera placement">
      <Segmented<SocialPlacement>
        size="sm"
        value={socialPlacementOf(layout)}
        onChange={(p) => setLayout((l) => applySocialPlacement(l, p, aspect))}
        options={[
          { value: "top", label: "Top" },
          { value: "bottom", label: "Bottom" },
          { value: "floating", label: "Float" },
          { value: "custom", label: "Custom" },
          { value: "none", label: "Off" },
        ]}
      />
    </Section>
  );
}
