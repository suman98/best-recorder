// Mirrors the serde types in src-tauri (camelCase JSON).

export type RecordingMode = "screen" | "camera" | "social";
export type LayoutKind = "screenOnly" | "cameraOnly" | "pip" | "split";
export type Side = "left" | "right" | "top" | "bottom";
export type CameraShape = "circle" | "rect";
export type CameraBackground = "none" | "blur" | "remove" | "image";

export interface CameraStyle {
  x: number;
  y: number;
  size: number;
  aspect: number;
  shape: CameraShape;
  cornerRadius: number;
  borderWidth: number;
  borderColor: string;
  mirror: boolean;
  background?: CameraBackground;
  /** Background library image id, used when `background` is "image". */
  backgroundImage?: string | null;
}

export interface Layout {
  kind: LayoutKind;
  splitSide: Side;
  splitRatio: number;
  screenVisible: boolean;
  cameraVisible: boolean;
  camera: CameraStyle;
  padding: number;
  gap: number;
  screenRadius: number;
  background: string;
  /** Background library image id; covers the canvas when set. */
  backgroundImage?: string | null;
}

export type CaptureTarget =
  | { kind: "display"; displayId: number }
  | { kind: "window"; windowId: number }
  | { kind: "region"; displayId: number; x: number; y: number; width: number; height: number };

export interface StudioConfig {
  mode: RecordingMode;
  screen: CaptureTarget | null;
  cameraId: string | null;
  cameraResolution: number;
  micEnabled: boolean;
  micId: string | null;
  micGain: number;
  systemAudio: boolean;
  width: number;
  height: number;
  fps: number;
  showCursor: boolean;
  /** Hold the mouse button still, then move: a laser pointer is drawn into the video. */
  laserPointer: boolean;
  hideSelf: boolean;
  audioDelayMs: number;
  editableTracks: boolean;
}

export interface TrackingSettings {
  zoom: number;
  edgeMargin: number;
  smoothing: number;
  dynamicZoom: boolean;
  follow: boolean;
  manualCenter: [number, number] | null;
}

export interface DisplayInfo {
  id: number;
  name: string;
  width: number;
  height: number;
  x: number;
  y: number;
  pointsWidth: number;
  pointsHeight: number;
  scale: number;
  primary: boolean;
}

export interface WindowInfo {
  id: number;
  title: string;
  appName: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface CameraInfo {
  id: string;
  name: string;
}

export interface AudioDeviceInfo {
  id: string;
  name: string;
  isDefault: boolean;
}

export interface SourceList {
  displays: DisplayInfo[];
  windows: WindowInfo[];
  cameras: CameraInfo[];
  microphones: AudioDeviceInfo[];
  screenError: string | null;
  cameraError: string | null;
}

export interface SourceState {
  active: boolean;
  status: string | null;
  error: string | null;
  name: string | null;
}

export interface SourcesStatus {
  screen: SourceState;
  camera: SourceState;
  microphone: SourceState;
  systemAudio: SourceState;
}

export type RecorderState =
  | "idle"
  | "preparing"
  | "recording"
  | "pausing"
  | "paused"
  | "resuming"
  | "stopping"
  | "processing"
  | "exporting"
  | "completed"
  | "error";

export interface RecorderStatus {
  state: RecorderState;
  sessionId: string | null;
  recordedSecs: number;
  activeSecs: number;
  segmentCount: number;
  error: string | null;
}

export type SegmentStatus = "recording" | "processing" | "ready" | "failed";

export interface Segment {
  id: string;
  number: number;
  file: string;
  thumbnail: string | null;
  rawVideo: string;
  rawAudio: string[];
  duration: number;
  frames: number;
  trimStart: number;
  trimEnd: number;
  status: SegmentStatus;
  error: string | null;
  createdAt: string;
  layoutEvents: { t: number; layout: Layout }[];
  tracks: string | null;
  originalFile: string | null;
  originalLayoutEvents: { t: number; layout: Layout }[] | null;
  audioDelayMs: number;
  /** Set when this checkpoint was recorded in another mode than the session started in. */
  canvas?: Canvas;
  mode?: RecordingMode;
}

export interface Canvas {
  width: number;
  height: number;
}

export interface SessionManifest {
  version: number;
  id: string;
  title: string;
  createdAt: string;
  updatedAt: string;
  mode: RecordingMode;
  canvas: Canvas;
  fps: number;
  segments: Segment[];
}

export interface ViewportInfo {
  sourceWidth: number;
  sourceHeight: number;
  x: number;
  y: number;
  w: number;
  h: number;
  cursor: [number, number] | null;
  follow: boolean;
}

export interface Meters {
  microphone: number;
  systemAudio: number;
  renderFps: number;
  droppedFrames: number;
}

export interface FfmpegInfo {
  ffmpeg: string;
  ffprobe: string | null;
  version: string;
  hardware: string | null;
  hasX264: boolean;
}

export interface Environment {
  platform: "macos" | "windows" | "linux";
  ffmpeg: FfmpegInfo | null;
  ffmpegError: string | null;
  screenPermission: boolean;
  screenCaptureSupported: boolean;
  systemAudioSupported: boolean;
  cameraEffectsSupported: boolean;
  /** Face tracking engines this installation can use. */
  faceTracking: { mediaPipe: boolean; vision: boolean };
  windowsCaptureSupported: boolean;
  dataDir: string;
  exportsDir: string;
}

export type Quality = "standard" | "high" | "max";
export type EncoderChoice = "auto" | "hardware" | "software";
export type FitMode = "fit" | "fill" | "blur";

export interface ExportOptions {
  width: number;
  height: number;
  fps: number;
  quality: Quality;
  encoder: EncoderChoice;
  fit: FitMode;
  outputPath: string | null;
}

export interface ExportProgress {
  jobId: string;
  sessionId: string;
  progress: number;
  speed: number | null;
  etaSecs: number | null;
  state: "exporting" | "completed" | "cancelled" | "error";
  outputPath: string;
  error: string | null;
}

export interface RelayoutProgress {
  sessionId: string;
  segmentId: string;
  progress: number;
  state: "running" | "completed" | "error";
  error: string | null;
}

// ------------------------------------------------------------------ face transformation

export type FaceMode = "original" | "avatar3d" | "anime" | "cartoon" | "character" | "custom";
export type AvatarPlacement = "character" | "face";
export type TrackingEngine = "auto" | "mediaPipe" | "vision";

/** Effect strengths are 0..1 (0 = off). */
export interface FaceEffects {
  animeEyes: number;
  cartoonShading: number;
  smoothSkin: number;
  enhance: number;
  lighting: number;
  outlines: boolean;
  animatedExpressions: boolean;
}

export interface AvatarSelection {
  avatar3d: string;
  anime: string;
  character: string;
  custom: string | null;
}

export interface FaceSettings {
  mode: FaceMode;
  avatars: AvatarSelection;
  placement: AvatarPlacement;
  effects: FaceEffects;
  cartoonStrength: number;
  smoothing: number;
  expressiveness: number;
  privacyShield: boolean;
  engine: TrackingEngine;
}

export type AvatarStyle = "realistic" | "anime" | "cartoon";
export type Species = "human" | "cat" | "fox" | "bear" | "robot" | "alien";
export type Build = "neutral" | "feminine" | "masculine";
export type HairStyle = "short" | "buzz" | "bob" | "long" | "ponytail" | "bun" | "spiky" | "curly" | "twintails" | "bald";
export type EyeStyle = "round" | "almond" | "sleepy" | "sparkle" | "cat";
export type Glasses = "none" | "round" | "square" | "sunglasses";
export type Headwear = "none" | "beanie" | "cap" | "headphones" | "bow" | "catEars" | "crown";
export type FacialHair = "none" | "stubble" | "beard" | "mustache";
export type Outfit = "tee" | "hoodie" | "suit" | "sweater" | "dress" | "jacket";
export type RestingFace = "neutral" | "smile" | "smirk" | "sleepy";

export interface Avatar {
  id: string;
  name: string;
  style: AvatarStyle;
  species: Species;
  build: Build;
  skin: string;
  hair: HairStyle;
  hairColor: string;
  eyes: EyeStyle;
  eyeColor: string;
  eyeSize: number;
  lipColor: string;
  resting: RestingFace;
  glasses: Glasses;
  headwear: Headwear;
  accessoryColor: string;
  facialHair: FacialHair;
  blush: boolean;
  freckles: boolean;
  earrings: boolean;
  outfit: Outfit;
  outfitColor: string;
  backdrop: string;
}

export interface PresetAvatar extends Avatar {
  /** The avatar mode the preset belongs to. */
  category: FaceMode;
}

export interface AvatarLibrary {
  presets: PresetAvatar[];
  custom: Avatar[];
}

export type Mood = "neutral" | "happy" | "surprised" | "angry" | "sad" | "sleepy";

export interface Expression {
  blinkA: number;
  blinkB: number;
  gazeX: number;
  gazeY: number;
  mouthOpen: number;
  smile: number;
  browA: number;
  browB: number;
  mood: Mood;
  moodStrength: number;
}

export type TrackState = "off" | "loading" | "unavailable" | "searching" | "tracking" | "holding" | "lost";
export type FaceShowing = "camera" | "effects" | "avatar" | "idle" | "fallback";

export interface FaceStatus {
  active: boolean;
  mode: FaceMode;
  engine: string | null;
  tracking: TrackState;
  showing: FaceShowing;
  fps: number;
  trackMs: number;
  renderMs: number;
  error: string | null;
  confidence: number;
  expression: Expression | null;
  yaw: number;
  pitch: number;
  roll: number;
  calibrated: boolean;
}
