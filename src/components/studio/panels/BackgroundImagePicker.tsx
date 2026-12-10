import { useEffect, useState } from "react";
import { create } from "zustand";
import { open } from "@tauri-apps/plugin-dialog";
import { ImagePlus, Loader2, X } from "lucide-react";
import { api, backgroundUrl, errorText } from "../../../lib/api";
import { useStudio } from "../../../store/studio";
import { cx } from "../../../lib/format";

/** The imported background pictures, shared by every picker (canvas and camera). */
const useLibrary = create<{ ids: string[] | null; load: () => Promise<void>; set: (ids: string[]) => void }>((set) => ({
  ids: null,
  load: async () => set({ ids: await api.listBackgrounds().catch(() => []) }),
  set: (ids) => set({ ids }),
}));

/** Ask for a picture or animated GIF and add it to the library. Returns the new id, or null if cancelled. */
export async function importBackgroundImage(): Promise<string | null> {
  const path = await open({ multiple: false, directory: false, filters: [{ name: "Images and GIFs", extensions: ["jpg", "jpeg", "png", "webp", "gif"] }] });
  if (typeof path !== "string") return null;
  const id = await api.importBackground(path);
  const lib = useLibrary.getState();
  lib.set([id, ...(lib.ids ?? []).filter((x) => x !== id)]);
  return id;
}

/** Library ids (loads once). */
export function useBackgroundLibrary(): string[] | null {
  const ids = useLibrary((s) => s.ids);
  const load = useLibrary((s) => s.load);
  useEffect(() => {
    if (ids === null) load();
  }, [ids, load]);
  return ids;
}

/**
 * Thumbnail row of imported pictures plus an "add" tile. `value` is the selected id (or null).
 * Removing a picture that is in use calls `onRemoved` so the caller can fall back.
 */
export function BackgroundImagePicker({
  value,
  onChange,
  onRemoved,
  label,
}: {
  value: string | null | undefined;
  onChange: (id: string) => void;
  onRemoved?: (id: string) => void;
  label: string;
}) {
  const ids = useBackgroundLibrary();
  const dataDir = useStudio((s) => s.env?.dataDir ?? "");
  const toast = useStudio((s) => s.toast);
  const [busy, setBusy] = useState(false);

  const add = async () => {
    setBusy(true);
    try {
      const id = await importBackgroundImage();
      if (id) onChange(id);
    } catch (e) {
      toast("error", errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (id: string) => {
    try {
      await api.deleteBackground(id);
      useLibrary.getState().set((ids ?? []).filter((x) => x !== id));
      onRemoved?.(id);
    } catch (e) {
      toast("error", errorText(e));
    }
  };

  return (
    <div role="group" aria-label={label} className="grid grid-cols-4 gap-1.5">
      <button
        type="button"
        onClick={add}
        disabled={busy}
        title="Add a picture or an animated GIF from your computer"
        aria-label="Add picture"
        className="flex aspect-video flex-col items-center justify-center gap-0.5 rounded-md border border-dashed border-control text-[11px] text-dim transition-colors hover:border-dim hover:bg-raised hover:text-fg disabled:cursor-wait"
      >
        {busy ? <Loader2 size={14} className="animate-spin" /> : <ImagePlus size={14} />}
        Add
      </button>
      {(ids ?? []).map((id) => (
        <div key={id} className="group relative">
          <button
            type="button"
            onClick={() => onChange(id)}
            aria-pressed={value === id}
            aria-label={`${value === id ? "Selected" : "Use this"} ${id.endsWith(".gif") ? "GIF" : "picture"}`}
            className={cx(
              "block aspect-video w-full overflow-hidden rounded-md border bg-bg transition-shadow",
              value === id ? "border-accent ring-2 ring-accent/60" : "border-line-strong hover:border-dim",
            )}
          >
            <img src={backgroundUrl(dataDir, id)} className="h-full w-full object-cover" draggable={false} alt="" />
          </button>
          {id.endsWith(".gif") && (
            <span className="pointer-events-none absolute bottom-0.5 left-0.5 rounded-[3px] bg-black/70 px-1 text-[9px] font-semibold leading-[14px] tracking-wide text-white">GIF</span>
          )}
          <button
            type="button"
            onClick={() => remove(id)}
            title="Remove from library"
            aria-label="Remove picture"
            className="absolute -right-1.5 -top-1.5 hidden h-5 w-5 items-center justify-center rounded-full border border-line-strong bg-raised text-dim shadow hover:text-rec-fg focus-visible:flex group-hover:flex"
          >
            <X size={11} strokeWidth={2.5} />
          </button>
        </div>
      ))}
    </div>
  );
}
