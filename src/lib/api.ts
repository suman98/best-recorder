import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Avatar,
  AvatarLibrary,
  FaceScan,
  Environment,
  FaceSettings,
  FaceStatus,
  ExportOptions,
  MediaKind,
  Permissions,
  PermissionState,
  ExportProgress,
  Layout,
  Meters,
  RecorderStatus,
  RelayoutProgress,
  SessionManifest,
  SourceList,
  SourcesStatus,
  StudioConfig,
  TrackingSettings,
  ViewportInfo,
} from "./types";

export const api = {
  environment: () => invoke<Environment>("get_environment"),
  requestScreenPermission: () => invoke<boolean>("request_screen_permission"),
  permissions: () => invoke<Permissions>("get_permissions"),
  /** Shows the system prompt if the user was never asked; returns the resulting state. */
  requestMediaPermission: (kind: MediaKind) => invoke<PermissionState>("request_media_permission", { kind }),
  relaunch: () => invoke<void>("relaunch_app"),
  listSources: () => invoke<SourceList>("list_sources"),
  configure: (config: StudioConfig) => invoke<SourcesStatus>("configure", { config }),
  sourcesStatus: () => invoke<SourcesStatus>("sources_status"),
  setLayout: (layout: Layout, animate: boolean) => invoke<void>("set_layout", { layout, animate }),
  setTracking: (settings: TrackingSettings) => invoke<void>("set_tracking", { settings }),
  startPreview: (channel: Channel<ArrayBuffer>) => invoke<void>("start_preview", { channel }),
  stopPreview: () => invoke<void>("stop_preview"),
  screenSnapshot: (displayId: number) => invoke<string>("screen_snapshot", { displayId }),
  start: () => invoke<RecorderStatus>("start_recording"),
  pause: () => invoke<RecorderStatus>("pause_recording"),
  resume: () => invoke<RecorderStatus>("resume_recording"),
  stop: () => invoke<RecorderStatus>("stop_recording"),
  recorderStatus: () => invoke<RecorderStatus>("recorder_status"),
  listSessions: () => invoke<SessionManifest[]>("list_sessions"),
  getSession: (sessionId: string) => invoke<SessionManifest>("get_session", { sessionId }),
  sessionDir: (sessionId: string) => invoke<string>("session_dir", { sessionId }),
  renameSession: (sessionId: string, title: string) => invoke<SessionManifest>("rename_session", { sessionId, title }),
  deleteSession: (sessionId: string) => invoke<void>("delete_session", { sessionId }),
  deleteSegment: (sessionId: string, segmentId: string) => invoke<SessionManifest>("delete_segment", { sessionId, segmentId }),
  reorderSegments: (sessionId: string, order: string[]) => invoke<SessionManifest>("reorder_segments", { sessionId, order }),
  trimSegment: (sessionId: string, segmentId: string, start: number, end: number) =>
    invoke<SessionManifest>("trim_segment", { sessionId, segmentId, start, end }),
  startExport: (sessionId: string, options: ExportOptions) => invoke<string>("start_export", { sessionId, options }),
  cancelExport: (jobId: string) => invoke<void>("cancel_export", { jobId }),
  relayoutPreview: (sessionId: string, segmentId: string, layout: Layout, t: number) =>
    invoke<string>("relayout_preview", { sessionId, segmentId, layout, t }),
  relayoutSegment: (sessionId: string, segmentId: string, layout: Layout) => invoke<void>("relayout_segment", { sessionId, segmentId, layout }),
  revertSegmentLayout: (sessionId: string, segmentId: string) => invoke<SessionManifest>("revert_segment_layout", { sessionId, segmentId }),
  importBackground: (path: string) => invoke<string>("import_background", { path }),
  listBackgrounds: () => invoke<string[]>("list_backgrounds"),
  deleteBackground: (id: string) => invoke<void>("delete_background", { id }),
  setMiniMode: (on: boolean) => invoke<void>("set_mini_mode", { on }),
  setMiniExpanded: (expanded: boolean) => invoke<boolean>("set_mini_expanded", { expanded }),
  setFaceSettings: (settings: FaceSettings) => invoke<void>("set_face_settings", { settings }),
  faceStatus: () => invoke<FaceStatus>("face_status"),
  calibrateFace: () => invoke<void>("calibrate_face"),
  listAvatars: () => invoke<AvatarLibrary>("list_avatars"),
  saveAvatar: (avatar: Avatar) => invoke<Avatar>("save_avatar", { avatar }),
  deleteAvatar: (id: string) => invoke<void>("delete_avatar", { id }),
  importAvatar: (path: string) => invoke<Avatar>("import_avatar", { path }),
  exportAvatar: (avatar: Avatar, path: string) => invoke<void>("export_avatar", { avatar, path }),
  renderAvatar: (avatar: Avatar, size: number, yaw?: number) => invoke<string>("render_avatar", { avatar, size, yaw }),
  /** Watch the live camera for a few seconds and build an avatar that looks like the face in it. */
  avatarFromFace: () => invoke<FaceScan>("avatar_from_face"),
};

export const events = {
  recorderState: (cb: (s: RecorderStatus) => void) => listen<RecorderStatus>("recorder://state", (e) => cb(e.payload)),
  recorderCompleted: (cb: (id: string) => void) => listen<string>("recorder://completed", (e) => cb(e.payload)),
  sessionUpdated: (cb: (m: SessionManifest) => void) => listen<SessionManifest>("session://updated", (e) => cb(e.payload)),
  sources: (cb: (s: SourcesStatus) => void) => listen<SourcesStatus>("studio://sources", (e) => cb(e.payload)),
  meters: (cb: (m: Meters) => void) => listen<Meters>("studio://meters", (e) => cb(e.payload)),
  viewport: (cb: (v: ViewportInfo) => void) => listen<ViewportInfo>("studio://viewport", (e) => cb(e.payload)),
  exportProgress: (cb: (p: ExportProgress) => void) => listen<ExportProgress>("export://progress", (e) => cb(e.payload)),
  relayoutProgress: (cb: (p: RelayoutProgress) => void) => listen<RelayoutProgress>("relayout://progress", (e) => cb(e.payload)),
  ready: (cb: () => void) => listen("app://ready", () => cb()),
  miniChanged: (cb: (on: boolean) => void) => listen<boolean>("mini://changed", (e) => cb(e.payload)),
  /** The main window was closed (false) or brought back from the Dock (true). */
  appVisibility: (cb: (visible: boolean) => void) => listen<boolean>("app://visibility", (e) => cb(e.payload)),
};

export type { UnlistenFn };

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}

/** URL for a file inside a session directory, served through Tauri's asset protocol. */
export function sessionFileUrl(dataDir: string, sessionId: string, rel: string, bust?: string): string {
  const sep = dataDir.includes("\\") ? "\\" : "/";
  const path = [dataDir, "sessions", sessionId, rel].join(sep);
  const url = convertFileSrc(path);
  return bust ? `${url}?v=${encodeURIComponent(bust)}` : url;
}

/** URL for an image in the background library. */
export function backgroundUrl(dataDir: string, id: string): string {
  const sep = dataDir.includes("\\") ? "\\" : "/";
  return convertFileSrc([dataDir, "backgrounds", id].join(sep));
}

export function sessionFilePath(dataDir: string, sessionId: string, rel: string): string {
  const sep = dataDir.includes("\\") ? "\\" : "/";
  return [dataDir, "sessions", sessionId, rel].join(sep);
}
