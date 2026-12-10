import { useEffect, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { Film, FolderOpen, MonitorPlay, Smartphone, Trash2, Video } from "lucide-react";
import { api, errorText, events, sessionFileUrl, sessionFilePath } from "../../lib/api";
import { useStudio } from "../../store/studio";
import type { SessionManifest } from "../../lib/types";
import { formatDate, formatShort } from "../../lib/format";
import { Button } from "../ui";

const modeIcon = { screen: MonitorPlay, camera: Video, social: Smartphone };

export function LibraryView() {
  const env = useStudio((s) => s.env);
  const openEditor = useStudio((s) => s.openEditor);
  const setView = useStudio((s) => s.setView);
  const toast = useStudio((s) => s.toast);
  const activeId = useStudio((s) => s.recorder.sessionId);
  const [sessions, setSessions] = useState<SessionManifest[] | null>(null);

  useEffect(() => {
    const load = () =>
      api
        .listSessions()
        .then(setSessions)
        .catch((e) => toast("error", errorText(e)));
    load();
    const un = events.sessionUpdated((m) => setSessions((list) => (list ? (list.some((x) => x.id === m.id) ? list.map((x) => (x.id === m.id ? m : x)) : [m, ...list]) : list)));
    return () => {
      un.then((f) => f());
    };
  }, [toast]);

  const remove = async (m: SessionManifest) => {
    if (!(await ask(`Delete “${m.title}” and all of its checkpoints?`, { title: "Delete recording", kind: "warning" }))) return;
    try {
      await api.deleteSession(m.id);
      setSessions((l) => l?.filter((x) => x.id !== m.id) ?? null);
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  if (!sessions || !env) return <div className="flex h-full items-center justify-center text-faint">Loading…</div>;

  if (!sessions.length) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 text-center">
        <Film size={28} className="text-faint" />
        <div className="text-[15px] font-semibold">No recordings yet</div>
        <p className="max-w-sm text-[12.5px] leading-relaxed text-faint">Your recordings show up here once you finish one. They're saved in {env.dataDir}.</p>
        <Button variant="primary" className="mt-1" onClick={() => setView("studio")}>
          Start recording
        </Button>
      </div>
    );
  }

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-[1200px] px-8 py-6">
        <div className="mb-5 flex items-baseline justify-between">
          <h1 className="text-[20px] font-semibold tracking-tight">Recordings</h1>
          <Button variant="ghost" onClick={() => revealItemInDir(env.exportsDir).catch(() => {})}>
            <FolderOpen size={14} /> Open exports folder
          </Button>
        </div>
        <div className="grid grid-cols-[repeat(auto-fill,minmax(250px,1fr))] gap-4">
          {sessions.map((m) => {
            const ready = m.segments.filter((s) => s.status === "ready");
            const thumbSeg = m.segments.find((s) => s.thumbnail);
            const total = ready.reduce((a, s) => a + (s.trimEnd - s.trimStart), 0);
            const failed = m.segments.filter((s) => s.status === "failed").length;
            const Icon = modeIcon[m.mode];
            const live = m.id === activeId;
            return (
              <div key={m.id} className="group overflow-hidden rounded-xl border border-line bg-panel transition-colors hover:border-line-strong">
                <button
                  className="relative block aspect-video w-full bg-black disabled:cursor-not-allowed"
                  onClick={() => !live && openEditor(m.id)}
                  disabled={live}
                  aria-label={live ? `${m.title} (recording in progress)` : `Edit ${m.title}`}
                  title={live ? "Finish the recording to edit it" : "Open in editor"}
                >
                  {thumbSeg?.thumbnail ? (
                    <img src={sessionFileUrl(env.dataDir, m.id, thumbSeg.thumbnail, m.updatedAt)} className="h-full w-full object-contain" draggable={false} />
                  ) : (
                    <div className="flex h-full items-center justify-center text-faint">
                      <Film size={20} />
                    </div>
                  )}
                  <span className="tnum absolute bottom-2 right-2 rounded-md bg-black/75 px-1.5 py-0.5 font-mono text-[11.5px] text-white">{formatShort(total)}</span>
                  {live && <span className="absolute left-2 top-2 rounded-md bg-rec px-2 py-0.5 text-[11px] font-semibold text-white">Recording</span>}
                </button>
                <div className="flex items-start gap-2 p-3">
                  <Icon size={15} className="mt-0.5 shrink-0 text-faint" />
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium">{m.title}</div>
                    <div className="tnum mt-0.5 text-[11.5px] leading-snug text-faint">
                      <div>{formatDate(m.createdAt)}</div>
                      <div>
                        {ready.length} checkpoint{ready.length === 1 ? "" : "s"} · {m.canvas.width}×{m.canvas.height}
                        {failed > 0 && <span className="text-rec-fg"> · {failed} failed</span>}
                      </div>
                    </div>
                  </div>
                  <div className="-mr-1 flex shrink-0">
                    <button className="rounded-md p-1.5 text-faint hover:bg-hover hover:text-fg" title="Show files" aria-label={`Show files for ${m.title}`} onClick={() => revealItemInDir(sessionFilePath(env.dataDir, m.id, "manifest.json")).catch(() => {})}>
                      <FolderOpen size={14} />
                    </button>
                    <button className="rounded-md p-1.5 text-faint hover:bg-hover hover:text-rec disabled:cursor-not-allowed disabled:opacity-30" title="Delete recording" aria-label={`Delete ${m.title}`} disabled={live} onClick={() => remove(m)}>
                      <Trash2 size={14} />
                    </button>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
