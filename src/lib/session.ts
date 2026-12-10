import type { Canvas, RecordingMode, Segment, SessionManifest } from "./types";

/** Canvas a checkpoint was recorded at (the mode can change between checkpoints). */
export const segmentCanvas = (session: SessionManifest, seg: Segment): Canvas => seg.canvas ?? session.canvas;

/** Recording mode of a checkpoint. */
export const segmentMode = (session: SessionManifest, seg: Segment): RecordingMode => seg.mode ?? session.mode;

export const segmentAspect = (session: SessionManifest, seg: Segment) => {
  const c = segmentCanvas(session, seg);
  return c.width / c.height;
};
