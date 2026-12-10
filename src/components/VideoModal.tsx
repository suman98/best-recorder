import { useEffect, useRef } from "react";
import { X } from "lucide-react";

/** Plays a single file between `start` and `end` seconds. */
export function VideoModal({ title, src, start, end, onClose }: { title: string; src: string; start: number; end: number; onClose: () => void }) {
  const ref = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/70 p-10 backdrop-blur-sm" onClick={onClose}>
      <div className="flex max-h-full max-w-[min(1100px,100%)] flex-col overflow-hidden rounded-lg border border-line-strong bg-panel shadow-2xl" onClick={(e) => e.stopPropagation()}>
        <div className="flex h-9 items-center justify-between border-b border-line px-3 text-[12px] font-medium">
          {title}
          <button onClick={onClose} className="text-faint hover:text-fg" aria-label="Close">
            <X size={14} />
          </button>
        </div>
        <video
          ref={ref}
          src={src}
          controls
          autoPlay
          className="max-h-[75vh] bg-black"
          onLoadedMetadata={(e) => {
            e.currentTarget.currentTime = start;
          }}
          onTimeUpdate={(e) => {
            if (e.currentTarget.currentTime >= end - 0.02) e.currentTarget.pause();
          }}
        />
      </div>
    </div>
  );
}
