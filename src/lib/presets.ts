import { toCustom } from "./geometry";
import type { Layout, RecordingMode, TrackingSettings } from "./types";

export const defaultCamera = {
  x: 0.97,
  y: 0.95,
  size: 0.26,
  aspect: 16 / 9,
  shape: "circle" as const,
  cornerRadius: 0.14,
  borderWidth: 0.004,
  borderColor: "#ffffff",
  mirror: true,
  background: "none" as const,
};

export const baseLayout: Layout = {
  kind: "pip",
  splitSide: "right",
  splitRatio: 0.34,
  screenVisible: true,
  cameraVisible: true,
  camera: defaultCamera,
  padding: 0,
  gap: 0.02,
  screenRadius: 0,
  background: "#0b0d12",
};

export const defaultLayouts: Record<RecordingMode, Layout> = {
  screen: baseLayout,
  camera: { ...baseLayout, kind: "cameraOnly" },
  social: { ...baseLayout, kind: "split", splitSide: "top", splitRatio: 0.34, gap: 0, camera: { ...defaultCamera, size: 0.42, x: 0.5, y: 0.04 } },
};

export interface LayoutPreset {
  id: string;
  label: string;
  /** `aspect` is the canvas width / height. */
  apply: (l: Layout, aspect: number) => Layout;
}

export const screenPresets: LayoutPreset[] = [
  { id: "pip-circle", label: "Bubble", apply: (l) => ({ ...l, kind: "pip", screenVisible: true, cameraVisible: true, camera: { ...l.camera, shape: "circle", size: 0.26 } }) },
  { id: "pip-rect", label: "Card", apply: (l) => ({ ...l, kind: "pip", screenVisible: true, cameraVisible: true, camera: { ...l.camera, shape: "rect", size: 0.3, aspect: 16 / 9 } }) },
  { id: "split-right", label: "Side by side", apply: (l) => ({ ...l, kind: "split", splitSide: "right", splitRatio: 0.34, screenVisible: true, cameraVisible: true }) },
  { id: "split-left", label: "Camera left", apply: (l) => ({ ...l, kind: "split", splitSide: "left", splitRatio: 0.34, screenVisible: true, cameraVisible: true }) },
  { id: "screen", label: "Screen only", apply: (l) => ({ ...l, kind: "screenOnly", screenVisible: true }) },
  { id: "camera", label: "Camera only", apply: (l) => ({ ...l, kind: "cameraOnly", cameraVisible: true }) },
  { id: "custom", label: "Custom", apply: (l, aspect) => ({ ...toCustom(l, aspect), screenVisible: true, cameraVisible: true }) },
];

export type SocialPlacement = "top" | "bottom" | "floating" | "custom" | "none";

export function socialPlacementOf(l: Layout): SocialPlacement {
  if (l.kind === "custom") return "custom";
  if (!l.cameraVisible || l.kind === "screenOnly") return "none";
  if (l.kind === "pip") return "floating";
  if (l.kind === "split") return l.splitSide === "bottom" ? "bottom" : "top";
  return "top";
}

export function applySocialPlacement(l: Layout, p: SocialPlacement, aspect: number): Layout {
  switch (p) {
    case "custom":
      return { ...toCustom(l, aspect), cameraVisible: true, screenVisible: true };
    case "top":
      return { ...l, kind: "split", splitSide: "top", cameraVisible: true, screenVisible: true };
    case "bottom":
      return { ...l, kind: "split", splitSide: "bottom", cameraVisible: true, screenVisible: true };
    case "floating":
      return { ...l, kind: "pip", cameraVisible: true, screenVisible: true, camera: { ...l.camera, shape: "circle", size: Math.max(l.camera.size, 0.36) } };
    case "none":
      return { ...l, kind: "screenOnly", screenVisible: true };
  }
}

export const resolutionPresets = [
  { id: "720p", label: "720p", width: 1280, height: 720 },
  { id: "1080p", label: "1080p", width: 1920, height: 1080 },
  { id: "1440p", label: "1440p", width: 2560, height: 1440 },
  { id: "4k", label: "4K", width: 3840, height: 2160 },
];

export const socialAspects = [
  { id: "9:16", label: "9:16", width: 1080, height: 1920, hint: "TikTok · Reels · Shorts" },
  { id: "4:5", label: "4:5", width: 1080, height: 1350, hint: "Instagram feed" },
  { id: "1:1", label: "1:1", width: 1080, height: 1080, hint: "Square" },
  { id: "custom", label: "Custom", width: 1080, height: 1920, hint: "Any size" },
];

export const exportPresets = [
  { id: "vertical", label: "TikTok / Reels / Shorts", width: 1080, height: 1920 },
  { id: "landscape", label: "Landscape", width: 1920, height: 1080 },
  { id: "square", label: "Square", width: 1080, height: 1080 },
  { id: "source", label: "Original canvas", width: 0, height: 0 },
  { id: "custom", label: "Custom", width: 0, height: 0 },
];

export const defaultTracking: TrackingSettings = {
  zoom: 1.0,
  edgeMargin: 0.22,
  smoothing: 0.55,
  dynamicZoom: false,
  follow: true,
  manualCenter: null,
};

export const backgroundSwatches = ["#0b0d12", "#1b1f27", "#f4f4f5", "#0f2a24", "#2a1520", "#13233d"];
