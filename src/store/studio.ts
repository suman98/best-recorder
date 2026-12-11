import { create } from "zustand";
import { api, errorText, events } from "../lib/api";
import { defaultLayouts, defaultTracking, resolutionPresets, socialAspects } from "../lib/presets";
import { mergeFace } from "../lib/face";
import type {
  AvatarLibrary,
  Environment,
  FaceSettings,
  Layout,
  Meters,
  RecorderStatus,
  RecordingMode,
  SessionManifest,
  SourceList,
  SourcesStatus,
  StudioConfig,
  TrackingSettings,
  ViewportInfo,
} from "../lib/types";

export type View = "studio" | "editor" | "library";

export interface Toast {
  id: number;
  kind: "error" | "info" | "success";
  text: string;
}

interface Persisted {
  config: StudioConfig;
  layouts: Record<RecordingMode, Layout>;
  tracking: TrackingSettings;
  socialAspect: string;
  socialCustom: { width: number; height: number };
  resolution: string;
  face: FaceSettings;
}

const STORAGE_KEY = "mero.studio.v1";

const defaultConfig: StudioConfig = {
  mode: "screen",
  screen: null,
  cameraId: null,
  cameraResolution: 720,
  micEnabled: true,
  micId: null,
  micGain: 1,
  noiseSuppression: true,
  systemAudio: false,
  width: 1920,
  height: 1080,
  fps: 30,
  showCursor: true,
  laserPointer: true,
  hideSelf: true,
  audioDelayMs: 0,
  editableTracks: true,
};

function loadPersisted(): Partial<Persisted> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw ? (JSON.parse(raw) as Partial<Persisted>) : {};
  } catch {
    return {};
  }
}

const idle: RecorderStatus = { state: "idle", sessionId: null, recordedSecs: 0, activeSecs: 0, segmentCount: 0, error: null };

interface StudioStore {
  ready: boolean;
  /** The window is closed (hidden; the app still runs in the Dock). Playback and the live preview stop. */
  appHidden: boolean;
  env: Environment | null;
  sources: SourceList | null;
  loadingSources: boolean;
  status: SourcesStatus | null;
  config: StudioConfig;
  layouts: Record<RecordingMode, Layout>;
  tracking: TrackingSettings;
  socialAspect: string;
  socialCustom: { width: number; height: number };
  resolution: string;
  /** Face transformation (avatars, cartoon look, face effects) for the camera. */
  face: FaceSettings;
  /** Preset and custom avatars, loaded on demand. */
  avatars: AvatarLibrary | null;
  recorder: RecorderStatus;
  recorderAt: number;
  session: SessionManifest | null;
  meters: Meters;
  viewport: ViewportInfo | null;
  screenThumb: string | null;
  view: View;
  editorSessionId: string | null;
  toasts: Toast[];
  busy: boolean;
  /** Seconds left in the pre-roll countdown before recording starts, or null. */
  countdown: number | null;
  /** Floating mini recorder instead of the full studio window. */
  mini: boolean;
  /** Checkpoint panel open below the mini recorder bar. */
  miniExpanded: boolean;
  /** The checkpoint panel opens above the bar (bar sits at the bottom of the screen). */
  miniPanelAbove: boolean;
  /** What the mini bar's drop-down panel shows. */
  miniTab: "checkpoints" | "layout";

  init: () => Promise<void>;
  refreshSources: () => Promise<void>;
  updateConfig: (patch: Partial<StudioConfig>) => void;
  setMode: (mode: RecordingMode) => void;
  setLayout: (patch: Partial<Layout> | ((l: Layout) => Layout), animate?: boolean) => void;
  setTracking: (patch: Partial<TrackingSettings>) => void;
  setFace: (patch: Partial<FaceSettings> | ((f: FaceSettings) => FaceSettings)) => void;
  refreshAvatars: () => Promise<AvatarLibrary | null>;
  setSocialAspect: (id: string, custom?: { width: number; height: number }) => void;
  setResolution: (id: string) => void;
  /** Starts recording after a short countdown; calling it again during the countdown cancels. */
  record: () => Promise<void>;
  cancelCountdown: () => void;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  stop: () => Promise<void>;
  openEditor: (sessionId: string) => void;
  setView: (v: View) => void;
  setMini: (on: boolean) => Promise<void>;
  setMiniExpanded: (on: boolean) => Promise<void>;
  toast: (kind: Toast["kind"], text: string) => void;
  dismissToast: (id: number) => void;
  setScreenThumb: (url: string | null) => void;
  refreshEnvironment: () => Promise<void>;
}

const persisted = loadPersisted();

let configTimer: number | undefined;
let layoutFrame: number | undefined;
let pendingLayout: { layout: Layout; animate: boolean } | null = null;
let faceFrame: number | undefined;
let toastId = 1;

/** Seconds counted down before a new recording starts. */
export const COUNTDOWN_SECS = 3;
let countdownTimer: number | undefined;
let countdownEnd: ((go: boolean) => void) | null = null;
const nextPaint = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())));

export const useStudio = create<StudioStore>((set, get) => {
  const persist = () => {
    const s = get();
    const p: Persisted = {
      config: s.config,
      layouts: s.layouts,
      tracking: s.tracking,
      socialAspect: s.socialAspect,
      socialCustom: s.socialCustom,
      resolution: s.resolution,
      face: s.face,
    };
    localStorage.setItem(STORAGE_KEY, JSON.stringify(p));
  };

  const pushConfig = (delay = 120) => {
    window.clearTimeout(configTimer);
    configTimer = window.setTimeout(async () => {
      try {
        const status = await api.configure(get().config);
        set({ status });
      } catch (e) {
        get().toast("error", errorText(e));
      }
    }, delay);
  };

  const pushLayout = (layout: Layout, animate: boolean) => {
    pendingLayout = { layout, animate: animate || (pendingLayout?.animate ?? false) };
    if (layoutFrame !== undefined) return;
    layoutFrame = requestAnimationFrame(() => {
      layoutFrame = undefined;
      const p = pendingLayout;
      pendingLayout = null;
      if (p) api.setLayout(p.layout, p.animate).catch((e) => get().toast("error", errorText(e)));
    });
  };

  // Slider drags send at most one update per frame; the newest settings always win.
  const pushFace = () => {
    if (faceFrame !== undefined) return;
    faceFrame = requestAnimationFrame(() => {
      faceFrame = undefined;
      api.setFaceSettings(get().face).catch((e) => get().toast("error", errorText(e)));
    });
  };

  return {
    ready: false,
    appHidden: false,
    env: null,
    sources: null,
    loadingSources: false,
    status: null,
    config: { ...defaultConfig, ...(persisted.config ?? {}) },
    layouts: { ...defaultLayouts, ...(persisted.layouts ?? {}) },
    tracking: { ...defaultTracking, ...(persisted.tracking ?? {}), follow: true, manualCenter: null },
    socialAspect: persisted.socialAspect ?? "9:16",
    socialCustom: persisted.socialCustom ?? { width: 1080, height: 1920 },
    resolution: persisted.resolution ?? "1080p",
    face: mergeFace(persisted.face),
    avatars: null,
    recorder: idle,
    recorderAt: performance.now(),
    session: null,
    meters: { microphone: 0, systemAudio: 0, renderFps: 0, droppedFrames: 0 },
    viewport: null,
    screenThumb: null,
    view: "studio",
    editorSessionId: null,
    toasts: [],
    busy: false,
    countdown: null,
    mini: false,
    miniExpanded: false,
    miniPanelAbove: false,
    miniTab: "checkpoints",

    init: async () => {
      events.recorderState((r) => {
        set({ recorder: r, recorderAt: performance.now() });
        // Errors need the full window (toasts, banners).
        if (r.state === "error" && get().mini) get().setMini(false);
        if (r.error && r.state !== "error") get().toast("error", r.error);
        if (r.state === "error" && r.error) get().toast("error", r.error);
      });
      events.recorderCompleted((id) => {
        if (get().mini) get().setMini(false);
        get().toast("success", "Recording saved. Opening the editor…");
        set({ session: null });
        get().openEditor(id);
      });
      events.sessionUpdated((m) => {
        if (m.id === get().recorder.sessionId) set({ session: m });
      });
      events.miniChanged((mini) => set({ mini, miniExpanded: false, miniPanelAbove: false }));
      events.appVisibility((visible) => {
        set({ appHidden: !visible });
        // Nothing keeps playing behind a closed window.
        if (!visible) document.querySelectorAll<HTMLMediaElement>("video, audio").forEach((m) => m.pause());
      });
      events.sources((status) => set({ status }));
      events.meters((meters) => set({ meters }));
      events.viewport((viewport) => set({ viewport }));
      events.ready(() => get().refreshEnvironment());

      await get().refreshEnvironment();
      await get().refreshSources();
      const s = get();
      // Choose sensible defaults for devices that are missing or no longer present.
      const src = s.sources;
      const cfg = { ...s.config };
      if (src) {
        const hasTarget = (() => {
          const t = cfg.screen;
          if (!t) return false;
          if (t.kind === "window") return src.windows.some((w) => w.id === t.windowId);
          return src.displays.some((d) => d.id === t.displayId);
        })();
        if (!hasTarget) cfg.screen = src.displays[0] ? { kind: "display", displayId: src.displays[0].id } : null;
        // Only forget a saved device when the list loaded and it is really gone; an empty
        // list can just mean the device was busy while enumerating.
        if (cfg.cameraId && src.cameras.length > 0 && !src.cameras.some((c) => c.id === cfg.cameraId)) cfg.cameraId = null;
        if (!cfg.cameraId && src.cameras[0] && !persisted.config) cfg.cameraId = src.cameras[0].id;
        if (cfg.micId && src.microphones.length > 0 && !src.microphones.some((m) => m.id === cfg.micId)) cfg.micId = null;
      }
      set({ config: cfg });
      try {
        await api.setLayout(get().layouts[cfg.mode], false);
        await api.setTracking(get().tracking);
        await api.setFaceSettings(get().face);
        const status = await api.configure(cfg);
        const recorder = await api.recorderStatus();
        set({ status, recorder, recorderAt: performance.now(), ready: true });
      } catch (e) {
        set({ ready: true });
        get().toast("error", errorText(e));
      }
    },

    refreshEnvironment: async () => {
      try {
        set({ env: await api.environment() });
      } catch (e) {
        get().toast("error", errorText(e));
      }
    },

    refreshSources: async () => {
      set({ loadingSources: true });
      try {
        set({ sources: await api.listSources() });
      } catch (e) {
        get().toast("error", errorText(e));
      } finally {
        set({ loadingSources: false });
      }
    },

    updateConfig: (patch) => {
      set({ config: { ...get().config, ...patch } });
      persist();
      pushConfig();
    },

    setMode: (mode) => {
      const s = get();
      if (s.config.mode === mode) return;
      // Mid-session the mode (canvas) may only change between checkpoints.
      if (isLive(s.recorder.state) && s.recorder.state !== "paused") return;
      let size = { width: s.config.width, height: s.config.height };
      if (mode === "social") {
        const a = socialAspects.find((x) => x.id === s.socialAspect) ?? socialAspects[0];
        size = a.id === "custom" ? s.socialCustom : { width: a.width, height: a.height };
      } else {
        const r = resolutionPresets.find((x) => x.id === s.resolution) ?? resolutionPresets[1];
        size = { width: r.width, height: r.height };
      }
      set({ config: { ...s.config, mode, ...size } });
      persist();
      api.setLayout(get().layouts[mode], true).catch(() => {});
      pushConfig(0);
    },

    setLayout: (patch, animate = true) => {
      const s = get();
      const mode = s.config.mode;
      const cur = s.layouts[mode];
      const next = typeof patch === "function" ? patch(cur) : { ...cur, ...patch };
      set({ layouts: { ...s.layouts, [mode]: next } });
      persist();
      pushLayout(next, animate);
    },

    setTracking: (patch) => {
      const next = { ...get().tracking, ...patch };
      set({ tracking: next });
      persist();
      api.setTracking(next).catch((e) => get().toast("error", errorText(e)));
    },

    setFace: (patch) => {
      const cur = get().face;
      const next = typeof patch === "function" ? patch(cur) : { ...cur, ...patch };
      set({ face: next });
      persist();
      pushFace();
    },

    refreshAvatars: async () => {
      try {
        const avatars = await api.listAvatars();
        set({ avatars });
        return avatars;
      } catch (e) {
        get().toast("error", errorText(e));
        return null;
      }
    },

    setSocialAspect: (id, custom) => {
      const a = socialAspects.find((x) => x.id === id) ?? socialAspects[0];
      const size = id === "custom" ? (custom ?? get().socialCustom) : { width: a.width, height: a.height };
      set({ socialAspect: id, socialCustom: id === "custom" ? size : get().socialCustom });
      get().updateConfig(size);
    },

    setResolution: (id) => {
      const r = resolutionPresets.find((x) => x.id === id);
      if (!r) return;
      set({ resolution: id });
      get().updateConfig({ width: r.width, height: r.height });
    },

    record: async () => {
      if (get().countdown !== null) return get().cancelCountdown();
      if (get().busy || isLive(get().recorder.state)) return;
      // Without FFmpeg the start fails anyway: report it now rather than after the countdown.
      if (get().env?.ffmpeg) {
        const go = await new Promise<boolean>((resolve) => {
          countdownEnd = resolve;
          let left = COUNTDOWN_SECS;
          set({ countdown: left });
          const tick = () => {
            left -= 1;
            if (left > 0) {
              set({ countdown: left });
              countdownTimer = window.setTimeout(tick, 1000);
            } else {
              countdownEnd = null;
              set({ countdown: null });
              resolve(true);
            }
          };
          countdownTimer = window.setTimeout(tick, 1000);
        });
        if (!go) return;
        // Let the overlay leave the screen before the first frame is captured.
        await nextPaint();
      }
      set({ busy: true });
      try {
        // Make sure the latest config reached the engine before starting.
        window.clearTimeout(configTimer);
        set({ status: await api.configure(get().config) });
        const r = await api.start();
        set({ recorder: r, recorderAt: performance.now(), session: null });
        if (r.sessionId) set({ session: await api.getSession(r.sessionId) });
      } catch (e) {
        get().toast("error", errorText(e));
      } finally {
        set({ busy: false });
      }
    },
    cancelCountdown: () => {
      window.clearTimeout(countdownTimer);
      set({ countdown: null });
      countdownEnd?.(false);
      countdownEnd = null;
    },
    pause: async () => {
      set({ busy: true });
      try {
        set({ recorder: await api.pause(), recorderAt: performance.now() });
      } catch (e) {
        get().toast("error", errorText(e));
      } finally {
        set({ busy: false });
      }
    },
    resume: async () => {
      set({ busy: true });
      try {
        set({ recorder: await api.resume(), recorderAt: performance.now() });
      } catch (e) {
        get().toast("error", errorText(e));
      } finally {
        set({ busy: false });
      }
    },
    stop: async () => {
      set({ busy: true });
      try {
        set({ recorder: await api.stop(), recorderAt: performance.now() });
      } catch (e) {
        get().toast("error", errorText(e));
      } finally {
        set({ busy: false });
      }
    },

    openEditor: (sessionId) => set({ view: "editor", editorSessionId: sessionId }),
    setView: (view) => set({ view }),
    setMini: async (on) => {
      if (on === get().mini) return;
      const { config, env, recorder } = get();
      // The bar must stay out of the video: turn on self-exclusion where the platform has it.
      if (on && !config.hideSelf && env?.platform !== "linux" && !isLive(recorder.state)) {
        get().updateConfig({ hideSelf: true });
      }
      try {
        await api.setMiniMode(on);
        set({ mini: on, miniExpanded: false, miniPanelAbove: false });
      } catch (e) {
        get().toast("error", errorText(e));
      }
    },
    setMiniExpanded: async (on) => {
      if (!get().mini) return;
      // Predict the side so the first frame is right; the backend has the final say.
      const MINI_EXPANDED_HEIGHT = 214;
      const roomBelow = window.screenY + MINI_EXPANDED_HEIGHT <= window.screen.availHeight + ((window.screen as { availTop?: number }).availTop ?? 0);
      set(on ? { miniExpanded: true, miniPanelAbove: !roomBelow } : { miniExpanded: false });
      try {
        const above = await api.setMiniExpanded(on);
        if (get().miniExpanded === on) set({ miniPanelAbove: on && above });
      } catch (e) {
        get().toast("error", errorText(e));
      }
    },
    toast: (kind, text) => {
      const id = toastId++;
      set({ toasts: [...get().toasts.filter((t) => t.text !== text), { id, kind, text }].slice(-4) });
      window.setTimeout(() => get().dismissToast(id), kind === "error" ? 7000 : 3500);
    },
    dismissToast: (id) => set({ toasts: get().toasts.filter((t) => t.id !== id) }),
    setScreenThumb: (url) => {
      const prev = get().screenThumb;
      if (prev && prev !== url) URL.revokeObjectURL(prev);
      set({ screenThumb: url });
    },
  };
});

export const isLive = (s: RecorderStatus["state"]) =>
  s === "preparing" || s === "recording" || s === "pausing" || s === "paused" || s === "resuming" || s === "stopping" || s === "processing";

export const currentLayout = () => {
  const s = useStudio.getState();
  return s.layouts[s.config.mode];
};
