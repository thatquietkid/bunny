import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type OpenSettingsListener = () => void;

export async function subscribeToOpenSettings(listener: OpenSettingsListener): Promise<() => void> {
  if (!isTauri()) {
    return () => undefined;
  }

  return listen("island://open-settings", () => listener());
}
