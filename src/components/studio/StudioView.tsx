import { openUrl } from "@tauri-apps/plugin-opener";
import { useStudio } from "../../store/studio";
import { Banner, Button } from "../ui";
import { PreviewStage } from "./PreviewStage";
import { Transport } from "./Transport";
import { CheckpointTimeline } from "./CheckpointTimeline";
import { SourcesPanel } from "./panels/SourcesPanel";
import { LayoutPanel } from "./panels/LayoutPanel";
import { OutputPanel } from "./panels/OutputPanel";
import { SocialPanel } from "./panels/SocialPanel";
import { FacePanel } from "./panels/FacePanel";
import { api } from "../../lib/api";

export function StudioView() {
  const mode = useStudio((s) => s.config.mode);
  return (
    <div className="flex h-full">
      <div className="flex min-w-0 flex-1 flex-col">
        <EnvironmentBanners />
        <PreviewStage />
        <Transport />
        <CheckpointTimeline />
      </div>
      <aside className="w-[324px] shrink-0 overflow-y-auto border-l border-line bg-panel">
        <SourcesPanel />
        {mode === "social" && <SocialPanel />}
        <LayoutPanel />
        <FacePanel />
        <OutputPanel />
      </aside>
    </div>
  );
}

function EnvironmentBanners() {
  const env = useStudio((s) => s.env);
  const status = useStudio((s) => s.status);
  const mode = useStudio((s) => s.config.mode);
  const refresh = useStudio((s) => s.refreshSources);
  const updateConfig = useStudio((s) => s.updateConfig);
  const config = useStudio((s) => s.config);
  const screenErr = mode !== "camera" ? status?.screen.error : null;
  const permission = screenErr?.includes("Screen Recording permission");

  if (!env) return null;
  const items: React.ReactNode[] = [];
  if (!env.ffmpeg) {
    items.push(
      <Banner key="ffmpeg" kind="error">
        <b>FFmpeg not found.</b> Recording and export need FFmpeg. Install it with <code className="font-mono">brew install ffmpeg</code> (macOS) or set <code className="font-mono">MERO_FFMPEG</code>, then restart.
      </Banner>,
    );
  }
  if (permission) {
    items.push(
      <Banner
        key="perm"
        kind="warn"
        action={
          <div className="flex shrink-0 gap-1.5">
            <Button
              onClick={async () => {
                await api.requestScreenPermission();
                openUrl("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture").catch(() => {});
              }}
            >
              Open Settings
            </Button>
            <Button
              variant="ghost"
              onClick={async () => {
                await refresh();
                updateConfig({ screen: config.screen });
              }}
            >
              Retry
            </Button>
          </div>
        }
      >
        <b>Screen Recording permission needed.</b> Enable Mero Recorder in System Settings → Privacy &amp; Security → Screen &amp; System Audio Recording. macOS may ask you to reopen the app afterwards.
      </Banner>,
    );
  } else if (screenErr) {
    items.push(
      <Banner key="screen" kind="error">
        {screenErr}
      </Banner>,
    );
  }
  if (!items.length) return null;
  return <div className="space-y-2 border-b border-line p-3">{items}</div>;
}
