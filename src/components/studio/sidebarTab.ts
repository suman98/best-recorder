import { create } from "zustand";

export type SidebarTab = "sources" | "layout" | "face" | "format";

const STORAGE_KEY = "mero.sidebarTab";
const tabs: SidebarTab[] = ["sources", "layout", "face", "format"];

function load(): SidebarTab {
  try {
    const v = localStorage.getItem(STORAGE_KEY) as SidebarTab | null;
    if (v && tabs.includes(v)) return v;
  } catch {
    /* storage unavailable */
  }
  return "sources";
}

/** Which studio sidebar tab is open. Kept apart from the studio store so panels can link to each other. */
export const useSidebarTab = create<{ tab: SidebarTab; setTab: (t: SidebarTab) => void }>((set) => ({
  tab: load(),
  setTab: (tab) => {
    try {
      localStorage.setItem(STORAGE_KEY, tab);
    } catch {
      /* storage unavailable */
    }
    set({ tab });
  },
}));
