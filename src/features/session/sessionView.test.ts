import { describe, expect, it } from "vitest";
import { sessionStatusToViewModel } from "./sessionView";

describe("sessionStatusToViewModel", () => {
  it("maps native lifecycle without inventing a transcript", () => {
    expect(sessionStatusToViewModel({ phase: "arming", severity: "none" }).state).toBe("listening");
    expect(sessionStatusToViewModel({ phase: "recording", severity: "none" }).state).toBe("listening");
    expect(sessionStatusToViewModel({ phase: "stopping", severity: "none" })).toMatchObject({
      state: "transcribing",
      primaryText: "Finishing capture…",
    });
  });

  it("renders a hydrated hotkey conflict as an error", () => {
    expect(
      sessionStatusToViewModel({
        phase: "idle",
        severity: "error",
        message: "Ctrl+Space is unavailable. Another app may be using it.",
      }),
    ).toMatchObject({
      state: "error",
      primaryText: "Ctrl+Space is unavailable. Another app may be using it.",
    });
  });
});
