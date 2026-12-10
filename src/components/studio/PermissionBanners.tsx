import { useCallback, useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useStudio } from "../../store/studio";
import { Banner, Button } from "../ui";
import { api } from "../../lib/api";
import { useAppName } from "../../lib/appName";
import type { MediaKind, Permissions, PermissionState } from "../../lib/types";

const SETTINGS_PANE = {
  screen: "Privacy_ScreenCapture",
  camera: "Privacy_Camera",
  microphone: "Privacy_Microphone",
} as const;

type Kind = keyof typeof SETTINGS_PANE;

function openSettings(kind: Kind) {
  openUrl(`x-apple.systempreferences:com.apple.preference.security?${SETTINGS_PANE[kind]}`).catch(() => {});
}

/** Live OS permission state, re-read whenever the window regains focus (e.g. back from System Settings). */
function usePermissions() {
  const [perms, setPerms] = useState<Permissions | null>(null);
  const refresh = useCallback(async () => {
    try {
      const p = await api.permissions();
      setPerms(p);
      return p;
    } catch {
      return null;
    }
  }, []);
  useEffect(() => {
    refresh();
    const onFocus = () => refresh();
    const onVisible = () => document.visibilityState === "visible" && refresh();
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [refresh]);
  return { perms, refresh };
}

const granted = (s: PermissionState | undefined) => s === undefined || s === "granted" || s === "unsupported";

/** Banners for every OS permission the current setup needs but does not have, each with a button to fix it. */
export function PermissionBanners() {
  const env = useStudio((s) => s.env);
  const mode = useStudio((s) => s.config.mode);
  const cameraId = useStudio((s) => s.config.cameraId);
  const micEnabled = useStudio((s) => s.config.micEnabled);
  const screenErr = useStudio((s) => (s.config.mode !== "camera" ? s.status?.screen.error : null));
  const refreshSources = useStudio((s) => s.refreshSources);
  const updateConfig = useStudio((s) => s.updateConfig);
  const appName = useAppName();
  const { perms, refresh } = usePermissions();

  // When a permission flips to granted, restart the sources so the device actually opens.
  const prev = useRef<Permissions | null>(null);
  useEffect(() => {
    const before = prev.current;
    prev.current = perms;
    if (!before || !perms) return;
    const gained = (["screen", "camera", "microphone"] as const).some((k) => !granted(before[k]) && granted(perms[k]));
    if (gained) {
      refreshSources().then(() => updateConfig({}));
    }
  }, [perms, refreshSources, updateConfig]);

  if (!env || env.platform !== "macos" || !perms) return null;

  const needScreen = mode !== "camera" && (!granted(perms.screen) || !!screenErr?.includes("Screen Recording permission"));
  const needCamera = (mode !== "screen" || !!cameraId) && !granted(perms.camera);
  const needMic = micEnabled && !granted(perms.microphone);

  const askMedia = async (kind: MediaKind) => {
    if (perms[kind] === "notDetermined") {
      await api.requestMediaPermission(kind).catch(() => {});
      const p = await refresh();
      // Answered "Don't Allow" (or the prompt never showed): send them to the settings pane.
      if (p && !granted(p[kind])) openSettings(kind);
    } else {
      openSettings(kind);
    }
  };

  const items: React.ReactNode[] = [];

  if (needScreen) {
    items.push(
      <Banner
        key="screen"
        kind="warn"
        action={
          <div className="flex shrink-0 gap-1.5">
            <Button
              onClick={async () => {
                await api.requestScreenPermission().catch(() => {});
                openSettings("screen");
              }}
            >
              Open Settings
            </Button>
            <Button variant="ghost" onClick={() => api.relaunch()} title={`Reopen ${appName} so macOS applies the permission`}>
              Restart App
            </Button>
          </div>
        }
      >
        <b>Screen Recording permission needed.</b> Enable {appName} in System Settings → Privacy &amp; Security → Screen &amp; System Audio Recording, then restart the app.
      </Banner>,
    );
  }

  const media = (kind: MediaKind, label: string, pane: string, why: string) => {
    const state = perms[kind];
    const restricted = state === "restricted";
    items.push(
      <Banner
        key={kind}
        kind="warn"
        action={
          <Button className="shrink-0" onClick={() => askMedia(kind)}>
            {state === "notDetermined" ? `Allow ${label}` : "Open Settings"}
          </Button>
        }
      >
        <b>{label} permission needed.</b>{" "}
        {restricted
          ? `${label} access is blocked by a device policy on this Mac.`
          : state === "notDetermined"
            ? `${appName} ${why}. macOS will ask once.`
            : `Enable ${appName} in System Settings → Privacy & Security → ${pane}.`}
      </Banner>,
    );
  };

  if (needCamera) media("camera", "Camera", "Camera", "needs the camera for your webcam overlay");
  if (needMic) media("microphone", "Microphone", "Microphone", "needs the microphone to record your voice");

  if (!items.length) return null;
  return <>{items}</>;
}
