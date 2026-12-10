import { useSyncExternalStore } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** What the user picked. "system" follows the OS appearance live. */
export type ThemePref = "system" | "light" | "dark";
export type Theme = "light" | "dark";

const KEY = "theme";
const media = window.matchMedia("(prefers-color-scheme: dark)");
const listeners = new Set<() => void>();

function readPref(): ThemePref {
  try {
    const v = localStorage.getItem(KEY);
    if (v === "light" || v === "dark" || v === "system") return v;
  } catch {
    /* storage unavailable */
  }
  return "system";
}

let pref: ThemePref = readPref();

export function resolvedTheme(): Theme {
  return pref === "system" ? (media.matches ? "dark" : "light") : pref;
}

function apply() {
  const t = resolvedTheme();
  const root = document.documentElement;
  root.dataset.theme = t;
  root.classList.toggle("dark", t === "dark");
  listeners.forEach((l) => l());
}

/** Native window chrome (traffic lights, vibrancy) follows the pick; null = follow the OS. */
function applyWindow() {
  try {
    void getCurrentWindow()
      .setTheme(pref === "system" ? null : pref)
      .catch(() => {});
  } catch {
    /* browser preview */
  }
}

export function setThemePref(next: ThemePref) {
  pref = next;
  try {
    localStorage.setItem(KEY, next);
  } catch {
    /* storage unavailable */
  }
  applyWindow();
  apply();
}

/** Call once at startup, before the first render, to avoid a flash of the wrong theme. */
export function initTheme() {
  apply();
  applyWindow();
  media.addEventListener("change", () => {
    if (pref === "system") apply();
  });
  // Keep other windows of the app in step.
  window.addEventListener("storage", (e) => {
    if (e.key !== KEY) return;
    pref = readPref();
    apply();
  });
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function useThemePref(): ThemePref {
  return useSyncExternalStore(subscribe, () => pref);
}

export function useResolvedTheme(): Theme {
  return useSyncExternalStore(subscribe, resolvedTheme);
}
