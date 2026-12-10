import { useRef, type KeyboardEvent, type ReactNode } from "react";
import { Cable, Film, LayoutTemplate, ScanFace } from "lucide-react";
import { useStudio } from "../../store/studio";
import { faceActive } from "../../lib/face";
import { cx } from "../../lib/format";
import { useSidebarTab, type SidebarTab } from "./sidebarTab";
import { SourcesPanel } from "./panels/SourcesPanel";
import { LayoutPanel } from "./panels/LayoutPanel";
import { SocialPanel } from "./panels/SocialPanel";
import { FacePanel } from "./panels/FacePanel";
import { OutputPanel } from "./panels/OutputPanel";

type Dot = "ok" | "warn" | null;

const tabDefs: { id: SidebarTab; label: string; icon: ReactNode; hint: string }[] = [
  { id: "sources", label: "Sources", icon: <Cable size={16} />, hint: "Screen, camera, microphone and cursor" },
  { id: "layout", label: "Layout", icon: <LayoutTemplate size={16} />, hint: "Arrangement, camera frame and background" },
  { id: "face", label: "Face", icon: <ScanFace size={16} />, hint: "Avatars, face effects and tracking" },
  { id: "format", label: "Format", icon: <Film size={16} />, hint: "Resolution, frame rate and file options" },
];

/** Status dots on the tabs, so a problem or an active effect is visible from any tab. */
function useTabDots(): Record<SidebarTab, Dot> {
  const config = useStudio((s) => s.config);
  const status = useStudio((s) => s.status);
  const face = useStudio((s) => s.face);
  const sourceProblem =
    (!!config.cameraId && (!!status?.camera.error || status?.camera.status === "disconnected")) ||
    (config.micEnabled && !!status?.microphone.error) ||
    (config.systemAudio && !!status?.systemAudio.error) ||
    (config.mode !== "camera" && !config.screen);
  return {
    sources: sourceProblem ? "warn" : null,
    layout: null,
    face: faceActive(face) ? "ok" : null,
    format: null,
  };
}

export function Sidebar() {
  const tab = useSidebarTab((s) => s.tab);
  const setTab = useSidebarTab((s) => s.setTab);
  const mode = useStudio((s) => s.config.mode);
  const dots = useTabDots();
  const refs = useRef<Partial<Record<SidebarTab, HTMLButtonElement | null>>>({});

  // Arrow keys move between tabs (WAI-ARIA tabs pattern, automatic activation).
  const onKeyDown = (e: KeyboardEvent) => {
    const i = tabDefs.findIndex((t) => t.id === tab);
    const next =
      e.key === "ArrowRight" ? (i + 1) % tabDefs.length : e.key === "ArrowLeft" ? (i - 1 + tabDefs.length) % tabDefs.length : e.key === "Home" ? 0 : e.key === "End" ? tabDefs.length - 1 : -1;
    if (next < 0) return;
    e.preventDefault();
    const id = tabDefs[next].id;
    setTab(id);
    refs.current[id]?.focus();
  };

  return (
    <aside className="flex w-[324px] shrink-0 flex-col border-l border-line bg-panel">
      <div role="tablist" aria-label="Studio settings" onKeyDown={onKeyDown} className="grid shrink-0 grid-cols-4 gap-0.5 border-b border-line px-2 pt-2">
        {tabDefs.map((t) => {
          const selected = t.id === tab;
          const dot = dots[t.id];
          return (
            <button
              key={t.id}
              ref={(el) => {
                refs.current[t.id] = el;
              }}
              id={`studio-tab-${t.id}`}
              role="tab"
              aria-selected={selected}
              aria-controls={`studio-panel-${t.id}`}
              tabIndex={selected ? 0 : -1}
              title={t.hint}
              onClick={() => setTab(t.id)}
              className={cx(
                "relative -mb-px flex flex-col items-center gap-1 rounded-t-lg border-b-2 pb-2 pt-1.5 text-[11.5px] font-medium transition-colors",
                selected ? "border-accent text-fg" : "border-transparent text-dim hover:bg-hover hover:text-fg",
              )}
            >
              <span className="relative">
                {t.icon}
                {dot && (
                  <span
                    aria-hidden
                    className={cx("absolute -right-1.5 -top-1 h-2 w-2 rounded-full ring-2 ring-panel", dot === "ok" ? "bg-ok" : "bg-pause")}
                  />
                )}
              </span>
              {t.label}
              {dot && <span className="sr-only">{dot === "ok" ? "(on)" : "(needs attention)"}</span>}
            </button>
          );
        })}
      </div>

      <TabPanel id="sources" active={tab}>
        <SourcesPanel />
      </TabPanel>
      <TabPanel id="layout" active={tab}>
        {mode === "social" && <SocialPanel />}
        <LayoutPanel />
      </TabPanel>
      <TabPanel id="face" active={tab}>
        <FacePanel />
      </TabPanel>
      <TabPanel id="format" active={tab}>
        <OutputPanel />
      </TabPanel>
    </aside>
  );
}

/** Every panel stays mounted so each tab keeps its own scroll position and in-progress state. */
function TabPanel({ id, active, children }: { id: SidebarTab; active: SidebarTab; children: ReactNode }) {
  return (
    <div
      role="tabpanel"
      id={`studio-panel-${id}`}
      aria-labelledby={`studio-tab-${id}`}
      hidden={id !== active}
      className="min-h-0 flex-1 overflow-y-auto"
    >
      {children}
    </div>
  );
}
