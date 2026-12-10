import { useEffect, useRef } from "react";
import { listen } from "@tauri-apps/api/event";

interface LaserFrame {
  /** [u, v, size, alpha] across the window. */
  dots: [number, number, number, number][];
  /** [u, v, progress] of a press about to become the laser. */
  charge: [number, number, number] | null;
}

/**
 * Transparent, click-through window over the captured area: draws the laser pointer live so
 * the presenter sees it, plus a small ring while a press is building up to it.
 */
export function LaserOverlay() {
  const canvas = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const c = canvas.current!;
    const ctx = c.getContext("2d")!;
    const resize = () => {
      const d = window.devicePixelRatio || 1;
      c.width = Math.round(window.innerWidth * d);
      c.height = Math.round(window.innerHeight * d);
    };
    resize();
    window.addEventListener("resize", resize);

    const draw = (f: LaserFrame) => {
      const { width: w, height: h } = c;
      ctx.clearRect(0, 0, w, h);
      // Same proportions as the laser drawn into the video.
      const head = 0.011 * Math.min(w, h);
      for (const [u, v, size, alpha] of f.dots) {
        const x = u * w;
        const y = v * h;
        const r = head * size;
        if (size >= 0.99) {
          const glow = ctx.createRadialGradient(x, y, 0, x, y, r * 2.6);
          glow.addColorStop(0, `rgba(255, 45, 45, ${0.55 * alpha})`);
          glow.addColorStop(1, "rgba(255, 45, 45, 0)");
          ctx.fillStyle = glow;
          ctx.beginPath();
          ctx.arc(x, y, r * 2.6, 0, Math.PI * 2);
          ctx.fill();
        }
        const core = ctx.createRadialGradient(x, y, 0, x, y, r);
        core.addColorStop(0, `rgba(255, 236, 230, ${alpha})`);
        core.addColorStop(0.45, `rgba(255, 70, 60, ${alpha})`);
        core.addColorStop(1, `rgba(230, 20, 20, ${0.85 * alpha})`);
        ctx.fillStyle = core;
        ctx.beginPath();
        ctx.arc(x, y, r, 0, Math.PI * 2);
        ctx.fill();
      }
      if (f.charge) {
        const [u, v, p] = f.charge;
        const x = u * w;
        const y = v * h;
        const d = window.devicePixelRatio || 1;
        const r = 15 * d;
        ctx.lineWidth = 3 * d;
        ctx.lineCap = "round";
        ctx.strokeStyle = "rgba(0, 0, 0, 0.35)";
        ctx.beginPath();
        ctx.arc(x, y, r, 0, Math.PI * 2);
        ctx.stroke();
        ctx.strokeStyle = "rgba(255, 60, 50, 0.95)";
        ctx.beginPath();
        ctx.arc(x, y, r, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * p);
        ctx.stroke();
      }
    };

    const un = listen<LaserFrame>("laser://frame", (e) => draw(e.payload));
    return () => {
      window.removeEventListener("resize", resize);
      un.then((f) => f());
    };
  }, []);

  return <canvas ref={canvas} className="pointer-events-none fixed inset-0 h-full w-full" />;
}
