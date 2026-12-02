import type { IslandViewModel } from "../island/model";
import type { NativeSessionStatus } from "../../platform/sessionEvents";

export function sessionStatusToViewModel(status: NativeSessionStatus): IslandViewModel {
  if ((status.severity === "notice" || status.severity === "error") && status.message?.trim()) {
    return { state: "error", primaryText: status.message };
  }

  switch (status.phase) {
    case "arming":
    case "recording":
      return { state: "listening" };
    case "stopping":
      return { state: "transcribing", primaryText: "Finishing capture…" };
    case "idle":
      return { state: "idle" };
  }
}
