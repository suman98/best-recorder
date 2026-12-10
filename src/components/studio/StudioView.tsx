import { useStudio } from "../../store/studio";
import { Banner } from "../ui";
import { PreviewStage } from "./PreviewStage";
import { Transport } from "./Transport";
import { CheckpointTimeline } from "./CheckpointTimeline";
import { Sidebar } from "./Sidebar";
import { PermissionBanners } from "./PermissionBanners";

export function StudioView() {
  return (
    <div className="flex h-full">
      <div className="flex min-w-0 flex-1 flex-col">
        <EnvironmentBanners />
        <PreviewStage />
        <Transport />
        <CheckpointTimeline />
      </div>
      <Sidebar />
    </div>
  );
}

function EnvironmentBanners() {
  const env = useStudio((s) => s.env);
  const status = useStudio((s) => s.status);
  const mode = useStudio((s) => s.config.mode);
  const screenErr = mode !== "camera" ? status?.screen.error : null;

  if (!env) return null;
  return (
    <div className="space-y-2 border-b border-line p-3 empty:hidden">
      {!env.ffmpeg && (
        <Banner kind="error">
          <b>FFmpeg not found.</b> Recording and export need FFmpeg. Install it with <code className="font-mono">brew install ffmpeg</code> (macOS) or set <code className="font-mono">MERO_FFMPEG</code>, then restart.
        </Banner>
      )}
      <PermissionBanners />
      {screenErr && !screenErr.includes("Screen Recording permission") && <Banner kind="error">{screenErr}</Banner>}
    </div>
  );
}
