import { describe, expect, it } from "vitest";
import { islandWindowSize } from "./windowGeometry";

describe("islandWindowSize", () => {
  it("keeps idle as a compact pill", () => {
    expect(islandWindowSize("idle", false)).toEqual({ width: 120, height: 36 });
  });

  it("gives active states room for their content", () => {
    expect(islandWindowSize("responding", false)).toEqual({ width: 480, height: 224 });
  });

  it("gives the development picker its own space", () => {
    expect(islandWindowSize("idle", true)).toEqual({ width: 480, height: 460 });
  });
});
