import { useEffect } from "react";
import { Clapperboard, LaptopMinimal, LibraryBig, MonitorPlay, Moon, PictureInPicture2, Smartphone, Sun, Video, X } from "lucide-react";
import { isLive, useStudio } from "./store/studio";
import { StudioView } from "./components/studio/StudioView";
import { EditorView } from "./components/editor/EditorView";
import { MiniBar } from "./components/MiniBar";
import { LibraryView } from "./components/library/LibraryView";
import { CountdownOverlay } from "./components/CountdownOverlay";
import { formatClock, cx } from "./lib/format";
import type { RecordingMode } from "./lib/types";
import { useRecordingClock } from "./components/studio/useRecordingClock";
import { useAppName } from "./lib/appName";
import { setThemePref, useThemePref, type ThemePref } from "./lib/theme";

export default function App() {
  const init = useStudio((s) => s.init);
  const view = useStudio((s) => s.view);
  const mini = useStudio((s) => s.mini);

  useEffect(() => {
    init();
  }, [init]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && useStudio.getState().countdown !== null) {
        e.preventDefault();
        useStudio.getState().cancelCountdown();
        return;
      }
      if (!(e.metaKey || e.ctrlKey) || !e.shiftKey) return;
      const s = useStudio.getState();
      const st = s.recorder.state;
      if (e.key.toLowerCase() === "m") {
        e.preventDefault();
        s.setMini(!s.mini);
      } else if (e.key.toLowerCase() === "r") {
        e.preventDefault();
        if (st === "recording" || st === "paused") s.stop();
        else if (!isLive(st)) s.record();
      } else if (e.key.toLowerCase() === "p") {
        e.preventDefault();
        if (st === "recording") s.pause();
        else if (st === "paused") s.resume();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  if (mini) return <MiniBar />;

  return (
    <div className="flex h-full flex-col">
      <TopBar />
      <main className="min-h-0 flex-1">
        {view === "studio" && <StudioView />}
        {view === "editor" && <EditorView />}
        {view === "library" && <LibraryView />}
      </main>
      <CountdownOverlay />
      <Toasts />
    </div>
  );
}

const modes: { value: RecordingMode; label: string; icon: typeof MonitorPlay }[] = [
  { value: "screen", label: "Screen", icon: MonitorPlay },
  { value: "camera", label: "Camera", icon: Video },
  { value: "social", label: "Mobile optimized", icon: Smartphone },
];

function TopBar() {
  const view = useStudio((s) => s.view);
  const setView = useStudio((s) => s.setView);
  const mode = useStudio((s) => s.config.mode);
  const setMode = useStudio((s) => s.setMode);
  const state = useStudio((s) => s.recorder.state);
  const live = isLive(state);
  const modeLocked = live && state !== "paused";
  const clock = useRecordingClock();
  const appName = useAppName();

  return (
    <header data-tauri-drag-region className="flex h-12 shrink-0 items-center border-b border-line bg-panel pl-[84px] pr-3">
      <div data-tauri-drag-region className="flex items-center gap-2 pr-5 text-[13px] font-semibold tracking-tight">
        <span className="relative flex h-4 w-4 items-center justify-center rounded-full border-[1.5px] border-fg/80">
          <span className="h-1.5 w-1.5 rounded-full bg-rec" />
        </span>
        {appName}
      </div>

      <nav className="flex items-center gap-0.5">
        <NavButton active={view === "studio"} onClick={() => setView("studio")} icon={<Clapperboard size={14} />}>
          Studio
        </NavButton>
        <NavButton active={view === "library"} onClick={() => setView("library")} icon={<LibraryBig size={14} />}>
          Library
        </NavButton>
      </nav>

      <div data-tauri-drag-region className="flex flex-1 justify-center">
        {view === "studio" && (
          <div role="group" aria-label="Recording mode" className={cx("flex rounded-lg border border-line bg-bg p-[3px]", modeLocked && "opacity-50")} title={modeLocked ? "Pause to switch modes" : state === "paused" ? "The next checkpoint records in the mode you pick" : undefined}>
            {modes.map((m) => (
              <button
                key={m.value}
                disabled={modeLocked}
                aria-pressed={mode === m.value}
                onClick={() => setMode(m.value)}
                className={cx(
                  "flex h-7 items-center gap-1.5 rounded-md px-3.5 text-[12.5px] font-medium transition-colors disabled:cursor-not-allowed",
                  mode === m.value ? "bg-line-strong text-fg shadow-[0_1px_2px_rgb(0_0_0/0.35)]" : "text-dim enabled:hover:bg-raised enabled:hover:text-fg",
                )}
              >
                <m.icon size={14} />
                {m.label}
              </button>
            ))}
          </div>
        )}
      </div>

      <div className="flex min-w-[150px] items-center justify-end gap-2">
        <ThemeToggle />
        <button
          onClick={() => useStudio.getState().setMini(true)}
          title="Shrink to a small floating recorder that stays out of the video (⌘⇧M)"
          className="flex h-8 items-center gap-1.5 rounded-lg px-3 text-[12.5px] font-medium text-dim transition-colors hover:bg-raised hover:text-fg"
        >
          <PictureInPicture2 size={15} />
          Mini recorder
        </button>
        {live && (
          <button
            onClick={() => setView("studio")}
            className={cx(
              "tnum flex h-8 items-center gap-2 rounded-full px-3.5 text-[12.5px] font-semibold",
              state === "recording" ? "bg-rec/15 text-rec" : "bg-pause/15 text-pause",
            )}
          >
            <span className={cx("h-2 w-2 rounded-full", state === "recording" ? "rec-pulse bg-rec" : "bg-pause")} />
            {state === "recording" ? "Recording" : state === "paused" ? "Paused" : "Working…"}
            <span className="font-mono">{formatClock(clock)}</span>
          </button>
        )}
      </div>
    </header>
  );
}

const themes: { value: ThemePref; label: string; icon: typeof Sun }[] = [
  { value: "system", label: "Match system appearance", icon: LaptopMinimal },
  { value: "light", label: "Light theme", icon: Sun },
  { value: "dark", label: "Dark theme", icon: Moon },
];

function ThemeToggle() {
  const pref = useThemePref();
  return (
    <div role="radiogroup" aria-label="Theme" className="flex rounded-lg border border-line bg-bg p-[3px]">
      {themes.map((t) => (
        <button
          key={t.value}
          role="radio"
          aria-checked={pref === t.value}
          aria-label={t.label}
          title={t.label}
          onClick={() => setThemePref(t.value)}
          className={cx(
            "flex h-6 w-7 items-center justify-center rounded-md transition-colors",
            pref === t.value ? "bg-line-strong text-fg shadow-[0_1px_2px_rgb(0_0_0/0.2)]" : "text-faint hover:bg-raised hover:text-fg",
          )}
        >
          <t.icon size={13} />
        </button>
      ))}
    </div>
  );
}

function NavButton({ active, onClick, icon, children }: { active: boolean; onClick: () => void; icon: React.ReactNode; children: React.ReactNode }) {
  return (
    <button
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      className={cx("flex h-8 items-center gap-1.5 rounded-lg px-3 text-[12.5px] font-medium transition-colors", active ? "bg-hover text-fg" : "text-dim hover:bg-raised hover:text-fg")}
    >
      {icon}
      {children}
    </button>
  );
}

function Toasts() {
  const toasts = useStudio((s) => s.toasts);
  const dismiss = useStudio((s) => s.dismissToast);
  return (
    <div className="pointer-events-none fixed bottom-4 right-4 z-50 flex w-[360px] flex-col gap-2">
      {toasts.map((t) => (
        <div
          key={t.id}
          role="status"
          className={cx(
            "pointer-events-auto flex items-start gap-2.5 rounded-lg border bg-raised px-3.5 py-3 text-[12.5px] leading-snug shadow-2xl",
            t.kind === "error" && "border-rec/40",
            t.kind === "success" && "border-ok/40",
            t.kind === "info" && "border-line-strong",
          )}
        >
          <span className={cx("mt-1 h-1.5 w-1.5 shrink-0 rounded-full", t.kind === "error" ? "bg-rec" : t.kind === "success" ? "bg-ok" : "bg-accent")} />
          <span className="flex-1 text-fg">{t.text}</span>
          <button className="-m-1 rounded p-1 text-faint hover:bg-hover hover:text-fg" onClick={() => dismiss(t.id)} aria-label="Dismiss">
            <X size={14} />
          </button>
        </div>
      ))}
    </div>
  );
}
