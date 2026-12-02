import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import { StatePreview } from "./StatePreview";
import { defaultViewModel } from "./model";

function PreviewHarness() {
  const [model, setModel] = useState(defaultViewModel("idle"));

  return (
    <>
      <output data-testid="selected-state">{model.state}</output>
      <output data-testid="secondary-text">{model.secondaryText}</output>
      <StatePreview selectedState={model.state} onSelect={setModel} />
    </>
  );
}

describe("StatePreview", () => {
  it("selects the requested visual state", () => {
    render(<PreviewHarness />);

    fireEvent.click(screen.getByRole("button", { name: "Show error state" }));

    expect(screen.getByTestId("selected-state")).toHaveTextContent("error");
  });

  it("uses neutral recovery guidance instead of an unavailable hotkey", () => {
    render(<PreviewHarness />);

    fireEvent.click(screen.getByRole("button", { name: "Show error state" }));

    expect(screen.getByTestId("secondary-text")).toHaveTextContent("Try again when you're ready.");
    expect(screen.queryByText(/Ctrl\+Space/)).not.toBeInTheDocument();
  });
});
