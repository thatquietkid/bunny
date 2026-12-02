import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

/**
 * The settings window and the pill share one frontend bundle. The Tauri window
 * label decides which surface to render; the query parameter is a browser-only
 * preview hook.
 */
export function isSettingsWindow(): boolean {
  if (!isTauri()) {
    return new URLSearchParams(window.location.search).get("view") === "settings";
  }

  try {
    return getCurrentWindow().label === "settings";
  } catch {
    return false;
  }
}
