import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { api } from "../../lib/api";
import { useStudio } from "../../store/studio";
import { LayoutOverlay } from "./LayoutOverlay";
import { cx } from "../../lib/format";

const FRAME = 1;
const SCREEN_THUMB = 2;

/** Live composited preview streamed from the Rust compositor (identical to the recording). */
export function PreviewStage() {
  const { width, height, mode } = useStudio((s) => s.config);
  const state = useStudio((s) => s.recorder.state);
  const status = useStudio((s) => s.status);
  const setScreenThumb = useStudio((s) => s.setScreenThumb);
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [box, setBox] = useState({ w: 0, h: 0 });
  const [hasFrame, setHasFrame] = useState(false);

  // Fit the canvas aspect into the available area.
  useLayoutEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const pad = 28;
      const aw = Math.max(0, el.clientWidth - pad * 2);
      const ah = Math.max(0, el.clientHeight - pad * 2);
      const s = Math.min(aw / width, ah / height);
      setBox({ w: Math.floor(width * s), h: Math.floor(height * s) });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [width, height]);

  const appHidden = useStudio((s) => s.appHidden);
  useEffect(() => {
    // No live preview behind a closed window.
    if (appHidden) return;
    let decoding = false;
    let alive = true;
    const ch = new Channel<ArrayBuffer>();
    ch.onmessage = (buf) => {
      if (!alive) return;
      const bytes = new Uint8Array(buf);
      const kind = bytes[0];
      const blob = new Blob([bytes.subarray(1)], { type: "image/jpeg" });
      if (kind === SCREEN_THUMB) {
        setScreenThumb(URL.createObjectURL(blob));
        return;
      }
      if (kind !== FRAME || decoding) return;
      decoding = true;
      createImageBitmap(blob)
        .then((bmp) => {
          const c = canvasRef.current;
          if (c && alive) {
            if (c.width !== bmp.width || c.height !== bmp.height) {
              c.width = bmp.width;
              c.height = bmp.height;
            }
            c.getContext("2d")?.drawImage(bmp, 0, 0);
            setHasFrame(true);
          }
          bmp.close();
        })
        .catch(() => {})
        .finally(() => {
          decoding = false;
        });
    };
    api.startPreview(ch).catch(() => {});
    return () => {
      alive = false;
      api.stopPreview().catch(() => {});
    };
  }, [setScreenThumb, appHidden]);

  const recording = state === "recording";
  const paused = state === "paused";
  const noSource =
    mode === "camera" ? !status?.camera.active && !status?.camera.status : !status?.screen.active && !status?.camera.active;

  return (
    <div ref={containerRef} className="relative flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-bg">
      <div
        className={cx(
          "relative overflow-hidden rounded-[3px] bg-black shadow-[0_0_0_1px_rgba(255,255,255,0.06),0_20px_60px_rgba(0,0,0,0.5)] transition-shadow",
          recording && "shadow-[0_0_0_2px_var(--color-rec),0_20px_60px_rgba(0,0,0,0.5)]",
          paused && "shadow-[0_0_0_2px_var(--color-pause),0_20px_60px_rgba(0,0,0,0.5)]",
        )}
        style={{ width: box.w, height: box.h }}
      >
        <canvas ref={canvasRef} className="absolute inset-0 h-full w-full" />
        {!hasFrame && (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-1 text-center text-dim">
            <span className="text-[13px] font-medium text-fg">{noSource ? "No source selected" : "Starting preview…"}</span>
            <span className="max-w-[280px] text-[12px] text-faint">
              {noSource ? "Choose a screen or camera in the panel on the right." : "Waiting for the first frame from your sources."}
            </span>
          </div>
        )}
        {box.w > 0 && <LayoutOverlay boxW={box.w} boxH={box.h} />}
      </div>
      <div className="tnum pointer-events-none absolute bottom-2 left-3 text-[11px] text-faint">
        {width}×{height}
      </div>
    </div>
  );
}
