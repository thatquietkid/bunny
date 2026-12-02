import type { IslandState } from "./model";

export interface IslandWindowSize {
  width: number;
  height: number;
}

export function islandWindowSize(state: IslandState, preview: boolean): IslandWindowSize {
  if (preview) {
    return { width: 480, height: 460 };
  }

  return state === "idle" ? { width: 120, height: 36 } : { width: 480, height: 224 };
}
