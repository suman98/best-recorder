import { useEffect, useState } from "react";
import { useStudio } from "../../store/studio";

/** Total recorded seconds (finished checkpoints + live segment), ticking while recording. */
export function useRecordingClock(): number {
  const recorder = useStudio((s) => s.recorder);
  const at = useStudio((s) => s.recorderAt);
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    if (recorder.state !== "recording") return;
    let raf = 0;
    const tick = () => {
      setNow(performance.now());
      raf = window.setTimeout(tick, 100) as unknown as number;
    };
    tick();
    return () => window.clearTimeout(raf);
  }, [recorder.state]);
  const live = recorder.state === "recording" ? Math.max(0, (now - at) / 1000) : 0;
  return recorder.recordedSecs + recorder.activeSecs + live;
}

/** Seconds of the segment currently being recorded. */
export function useSegmentClock(): number {
  const recorder = useStudio((s) => s.recorder);
  const at = useStudio((s) => s.recorderAt);
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    if (recorder.state !== "recording") return;
    const id = window.setInterval(() => setNow(performance.now()), 100);
    return () => window.clearInterval(id);
  }, [recorder.state]);
  return recorder.state === "recording" ? recorder.activeSecs + Math.max(0, (now - at) / 1000) : 0;
}
