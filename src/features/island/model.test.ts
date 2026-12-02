import { describe, expect, it } from "vitest";
import {
  ISLAND_STATES,
  type IslandState,
  defaultViewModel,
  isIslandState,
  statePresentation,
} from "./model";

describe("Island state model", () => {
  it("recognises exactly the seven supported state names", () => {
    expect(ISLAND_STATES).toEqual([
      "idle",
      "listening",
      "transcribing",
      "thinking",
      "acting",
      "responding",
      "error",
    ]);
    expect(isIslandState("responding")).toBe(true);
    expect(isIslandState("recording")).toBe(false);
  });

  it("uses a natural recovery message for a blank error", () => {
    expect(statePresentation(defaultViewModel("error")).primaryText).toBe(
      "That didn't work — let's try again.",
    );
  });

  it("uses a natural recovery message for whitespace-only error text", () => {
    expect(statePresentation(defaultViewModel("error", "   ")).primaryText).toBe(
      "That didn't work — let's try again.",
    );
  });

  it("preserves supplied response text", () => {
    const model = defaultViewModel("responding", "Peru's capital is Lima.");

    expect(statePresentation(model).primaryText).toBe("Peru's capital is Lima.");
  });

  it.each<IslandState>([
    "idle",
    "listening",
    "transcribing",
    "thinking",
    "acting",
    "responding",
    "error",
  ])("provides an accessible presentation for %s", (state) => {
    const presentation = statePresentation(defaultViewModel(state));

    expect(presentation.ariaLabel).not.toHaveLength(0);
    expect(presentation.accent).not.toHaveLength(0);
  });
});
