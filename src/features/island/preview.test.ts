import { describe, expect, it } from "vitest";
import { isPreviewEnabled } from "./preview";

describe("isPreviewEnabled", () => {
  it("requires both a development build and explicit preview flag", () => {
    expect(isPreviewEnabled({ DEV: true, VITE_ISLAND_PREVIEW: "true" })).toBe(true);
    expect(isPreviewEnabled({ DEV: false, VITE_ISLAND_PREVIEW: "true" })).toBe(false);
    expect(isPreviewEnabled({ DEV: true, VITE_ISLAND_PREVIEW: undefined })).toBe(false);
  });
});
