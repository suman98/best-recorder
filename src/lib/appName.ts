import { useEffect, useState } from "react";
import { getName } from "@tauri-apps/api/app";

/** Release bundles are "MyEasyRecorder"; dev builds are "MyEasyRecorderDev". */
export const DEFAULT_APP_NAME = "MyEasyRecorder";

let cached: string | null = null;

export function useAppName(): string {
  const [name, setName] = useState(cached ?? DEFAULT_APP_NAME);
  useEffect(() => {
    if (cached) return;
    getName()
      .then((n) => {
        cached = n;
        setName(n);
      })
      .catch(() => {});
  }, []);
  return name;
}
